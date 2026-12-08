//! Unit and dispatch tests for the PayNote precompile.
//!
//! The round-trip tests are the most important ones. They prove a real
//! `outbe.paynote` statement from **Rust-computed** public inputs and
//! verify it through the production decoder. If `hash.rs` drifted from the
//! frozen noir library `outbe-paynote-lib`, the Rust root/nullifier would disagree with
//! the in-circuit ones and proving would fail. That failure is what pins the
//! mirror.
//!
//! `deposit` makes VaultRouter and ERC20 sub-calls. The in-memory storage
//! provider cannot model the token state of these calls. Thus, these tests
//! cover only the pre-mutation guards of `deposit`. The EVM-level test
//! `crates/runtime/tests/paynote_deposit.rs` covers the full custody path.
//! Spends use stubbed sub-calls (see [`seed_pool`]). Thus, these tests pin the
//! calls that a spend makes. The EVM-level tests of the factories cover a
//! settlement at a real receiver.

mod merge;
mod registry;
mod transfer;

use alloy_primitives::{Address, B256, U256};
use alloy_sol_types::SolCall;
use ark_ff::Zero;
use outbe_primitives::error::PrecompileError;
use outbe_primitives::storage::hashmap::HashMapStorageProvider;
use outbe_zk::noir::paynote::{Paynote, PublicInputs};
use outbe_zk::paynote::{COMBINED_LEN as PAYNOTE_COMBINED_LEN, PROOF_WORDS as PAYNOTE_PROOF_WORDS};
use outbe_zk::CircuitId as _;

use crate::hash::empty_subtrees;
use crate::precompile::{base_gas, dispatch, IPayNote, PAYABLE_SELECTORS};
use crate::runtime;
use crate::schema::{
    PayNoteContract, PAYNOTE_ROOT_WINDOW, PAYNOTE_TREE_CAPACITY, PAYNOTE_TREE_DEPTH,
};
use crate::Field;

use outbe_zk::codec::field_to_b256;

use crate::PayNoteTree;

const CHAIN_ID: u64 = 31_337;
const OTHER_CHAIN_ID: u64 = 19_280_501;

const ALICE: Address = Address::new([0x11; 20]);
const USDC: Address = Address::new([0x33; 20]);

/// The statement of the pool tests: a settlement of [`ENTITY_ID`] at [`RECEIVER`].
fn statement() -> B256 {
    crate::context::settle_context(RECEIVER, ENTITY_ID, &[]).unwrap()
}

/// Settles `proof` under [`statement`].
fn redeem(
    storage: &outbe_primitives::storage::StorageHandle<'_>,
    proof: &[u8],
) -> Result<runtime::PayNoteClaim, PrecompileError> {
    runtime::settle(storage, RECEIVER, ENTITY_ID, &[], proof)
}

/// See [`stub_settlement_pull`], for USDC.
fn stub_pull(provider: &mut HashMapStorageProvider, amount: u128) {
    stub_settlement_pull(provider, USDC, U256::from(amount));
}
const WBTC: Address = Address::new([0x44; 20]);

fn b256(field: Field) -> B256 {
    field_to_b256(&field).unwrap()
}

fn assert_revert<T: std::fmt::Debug>(result: Result<T, PrecompileError>, expected: &str) {
    match result {
        Err(PrecompileError::Revert(message)) => assert_eq!(message, expected),
        other => panic!("expected revert `{expected}`, got {other:?}"),
    }
}
// ---- proving fixtures -----------------------------------------------------
//
// Note derivation, proving, and pool seeding live in
// `test_support` so downstream consumers of notes can reuse them.

use crate::client::{new_tree, witness};
use crate::test_support::{
    note, note_and_spend_proof, seed_pool, stub_settlement_pull, ENTITY_ID, RECEIVER,
};

/// Prove a spend of `spend_amount` out of a single-leaf tree holding `amount`
/// of `asset`. Return the combined proof and the statement it carries.
fn prove_spend(
    chain_id: u64,
    asset: Address,
    amount: u128,
    spend_amount: u128,
) -> (Vec<u8>, PublicInputs, PayNoteTree) {
    let fixture = note_and_spend_proof(
        chain_id,
        asset,
        statement(),
        U256::from(amount),
        U256::from(spend_amount),
    );
    (fixture.proof, fixture.public, fixture.tree)
}

// ---- selectors, value policy, gas -----------------------------------------

#[test]
fn only_deposit_takes_native_value() {
    assert_eq!(PAYABLE_SELECTORS, &[IPayNote::depositCall::SELECTOR]);

    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    provider.enter(|storage| {
        let data = IPayNote::currentRootCall {}.abi_encode();
        let result = dispatch(storage, &data, ALICE, U256::from(1u64));
        assert!(
            result.is_err(),
            "a non-payable selector must reject credited value"
        );
    });
}

#[test]
fn unknown_selector_is_priced_out_of_gas() {
    assert_eq!(base_gas(&[0xde, 0xad, 0xbe, 0xef]), u64::MAX);
    assert_eq!(
        base_gas(&IPayNote::currentRootCall {}.abi_encode()),
        crate::precompile::PAYNOTE_VIEW_BASE_GAS
    );
}

// ---- formula + tree parity ------------------------------------------------

#[test]
fn asset_separates_otherwise_identical_notes() {
    // The commitment binds the asset for this reason: a note funded in one
    // token must not be spendable as another token.
    let usdc = note(CHAIN_ID, 17, USDC, U256::from(100));
    let wbtc = note(CHAIN_ID, 17, WBTC, U256::from(100));
    assert_eq!(usdc.serial, wbtc.serial, "serial is asset-independent");
    assert_ne!(usdc.commitment, wbtc.commitment);
    assert_ne!(usdc.nullifier, wbtc.nullifier);
}

#[test]
fn one_serial_two_amounts_stay_independently_spendable() {
    // The nullifier binds the commitment, not the serial. Thus two notes that
    // share a serial do not alias onto one nullifier and block each other.
    let a = note(CHAIN_ID, 17, USDC, U256::from(40));
    let b = note(CHAIN_ID, 17, USDC, U256::from(60));
    assert_eq!(a.serial, b.serial);
    assert_ne!(a.commitment, b.commitment);
    assert_ne!(a.nullifier, b.nullifier);
}

#[test]
fn empty_leaf_is_chain_specific_and_nonzero() {
    let here = empty_subtrees(CHAIN_ID, PAYNOTE_TREE_DEPTH).unwrap();
    let there = empty_subtrees(OTHER_CHAIN_ID, PAYNOTE_TREE_DEPTH).unwrap();
    assert!(!here[0].is_zero());
    assert_ne!(here[0], there[0], "empty leaf must bind the chain");
    assert_ne!(
        here[PAYNOTE_TREE_DEPTH], there[PAYNOTE_TREE_DEPTH],
        "so must the empty root"
    );
}

#[test]
fn incremental_append_matches_naive_recompute() {
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    let mut reference = new_tree(CHAIN_ID).unwrap();
    let leaves: Vec<Field> = (0..5)
        .map(|i| note(CHAIN_ID, 100 + i, USDC, U256::from(10 + u128::from(i))).commitment)
        .collect();

    seed_pool(&mut provider, CHAIN_ID, &leaves);
    for leaf in &leaves {
        reference.append(*leaf).unwrap();
    }

    provider.enter(|storage| {
        let paynote: PayNoteContract<'_> = storage.contract();
        assert_eq!(paynote.leaf_count.read().unwrap(), leaves.len() as u64);
        assert_eq!(
            paynote.current_root.read().unwrap(),
            b256(reference.root()),
            "O(depth) frontier append must agree with recompute-from-leaves"
        );
    });
}

#[test]
fn root_window_retains_only_the_last_entries() {
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    // One seeded empty root plus enough appends to overflow the window.
    let leaves: Vec<Field> = (0..PAYNOTE_ROOT_WINDOW + 4)
        .map(|i| note(CHAIN_ID, 1_000 + u64::from(i), USDC, U256::from(7)).commitment)
        .collect();
    seed_pool(&mut provider, CHAIN_ID, &leaves);

    provider.enter(|storage| {
        let paynote: PayNoteContract<'_> = storage.contract();
        let roots = paynote.recent_roots.read_all().unwrap();
        assert_eq!(roots.len(), PAYNOTE_ROOT_WINDOW as usize);
        assert!(
            roots.contains(&paynote.current_root.read().unwrap()),
            "the live root must always be acceptable"
        );
    });
}

#[test]
fn tree_capacity_bound_exceeds_u32() {
    // The depth-32 capacity does not fit u32. A u32 leaf counter would wrap on
    // the final append instead of reporting a full tree.
    assert_eq!(PAYNOTE_TREE_CAPACITY, 1u64 << 32);
    assert!(PAYNOTE_TREE_CAPACITY > u64::from(u32::MAX));
}

// ---- deposit guards -------------------------------------------------------

#[test]
fn deposit_guards_fire_before_any_sub_call() {
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    let serial = b256(Field::from(17u64));

    provider.enter(|storage| {
        let result = runtime::deposit(storage, ALICE, (USDC, U256::ZERO, U256::ZERO), serial);
        assert_revert(result, "PayNote deposit amount must be non-zero");
    });
    let mismatch = "PayNote msg.value must equal amount for native COEN and be zero for ERC20";
    for (asset, value) in [(Address::ZERO, 99u64), (Address::ZERO, 0), (USDC, 100)] {
        provider.enter(|storage| {
            let funds = (asset, U256::from(100), U256::from(value));
            assert_revert(runtime::deposit(storage, ALICE, funds, serial), mismatch);
        });
    }
    provider.enter(|storage| {
        let result = runtime::deposit(
            storage,
            ALICE,
            (USDC, U256::from(100), U256::ZERO),
            B256::ZERO,
        );
        assert_revert(result, "PayNote noteSn must be non-zero");
    });
    provider.enter(|storage| {
        // All-ones is above the BN254 modulus, so it is not a canonical word.
        let result = runtime::deposit(
            storage,
            ALICE,
            (USDC, U256::from(100), U256::ZERO),
            B256::repeat_byte(0xff),
        );
        assert_revert(result, "PayNote noteSn is not a canonical BN254 field");
    });
}

/// Native COEN needs no vault or token sub-call: the payable route credits the
/// pool, and the deposit only books the commitment.
#[test]
fn native_deposit_books_the_commitment() {
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    let amount = U256::from(100);
    let fixture = crate::test_support::note(CHAIN_ID, 17, Address::ZERO, amount);
    provider.enter(|storage| {
        let funds = (Address::ZERO, amount, amount);
        runtime::deposit(storage.clone(), ALICE, funds, b256(fixture.serial)).unwrap();
        let paynote: PayNoteContract<'_> = storage.contract();
        assert_eq!(paynote.leaf_count.read().unwrap(), 1);
        assert!(paynote.commitments.read(&b256(fixture.commitment)).unwrap());
    });
}

// ---- settle guards --------------------------------------------------------

#[test]
fn consume_on_a_pristine_pool_reverts() {
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    crate::test_support::stub_receiver(&mut provider);
    let (proof, _, _) = prove_spend(CHAIN_ID, USDC, 100, 100);
    provider.enter(|storage| {
        assert_revert(redeem(&storage, &proof), "PayNote is not initialized");
    });
}

#[test]
fn consume_rejects_a_root_outside_the_window() {
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    let (proof, _, _) = prove_spend(CHAIN_ID, USDC, 100, 100);
    // A pool holding a different leaf never produced the proof's root.
    seed_pool(
        &mut provider,
        CHAIN_ID,
        &[note(CHAIN_ID, 999, USDC, U256::from(5)).commitment],
    );
    provider.enter(|storage| {
        assert_revert(redeem(&storage, &proof), "PayNote root is not recent");
    });
}

#[test]
fn consume_rejects_a_foreign_chain_statement() {
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    let (proof, _, tree) = prove_spend(OTHER_CHAIN_ID, USDC, 100, 100);
    seed_pool(&mut provider, CHAIN_ID, tree.leaves());
    provider.enter(|storage| {
        assert_revert(
            redeem(&storage, &proof),
            "PayNote chain ID does not match runtime",
        );
    });
}

#[test]
fn consume_rejects_a_malformed_proof() {
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    seed_pool(
        &mut provider,
        CHAIN_ID,
        &[note(CHAIN_ID, 999, USDC, U256::from(5)).commitment],
    );
    provider.enter(|storage| {
        let result = redeem(&storage, &[0u8; 8]);
        assert!(
            matches!(result, Err(PrecompileError::Revert(ref m)) if m.starts_with("PayNote proof is malformed")),
            "got {result:?}"
        );
    });
}

// ---- real-proof round trips ----------------------------------------------

#[test]
fn full_spend_round_trip_books_the_nullifier_and_no_change() {
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    let (proof, public, tree) = prove_spend(CHAIN_ID, USDC, 100, 100);

    // The frozen circuit's transcript is fixed-length. This is what pins
    // `PAYNOTE_PROOF_WORDS`.
    assert_eq!(
        proof.len(),
        PAYNOTE_COMBINED_LEN,
        "combined proof length must match the pinned frozen wire"
    );
    assert_eq!(proof.len(), 4 + (9 + PAYNOTE_PROOF_WORDS) * 32);
    assert!(
        public.change_commitment.is_zero(),
        "full spend has no change"
    );

    seed_pool(&mut provider, CHAIN_ID, tree.leaves());
    stub_pull(&mut provider, 100);
    provider.enter(|storage| {
        let claim = redeem(&storage, &proof).expect("valid full spend");
        assert_eq!(claim.asset, USDC);
        assert_eq!(claim.context, statement());
        assert_eq!(claim.spend_amount, 100);

        let paynote: PayNoteContract<'_> = storage.contract();
        assert!(paynote
            .spent_nullifiers
            .read(&b256(public.nullifier))
            .unwrap());
        assert_eq!(
            paynote.leaf_count.read().unwrap(),
            1,
            "a full spend appends nothing"
        );
    });
}

#[test]
fn replaying_a_spent_proof_reverts() {
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    let (proof, _, tree) = prove_spend(CHAIN_ID, USDC, 100, 100);
    seed_pool(&mut provider, CHAIN_ID, tree.leaves());

    stub_pull(&mut provider, 100);
    provider.enter(|storage| {
        redeem(&storage, &proof).expect("first spend");
    });
    provider.enter(|storage| {
        assert_revert(
            redeem(&storage, &proof),
            "PayNote nullifier has already been spent",
        );
    });
}

#[test]
fn partial_spend_appends_exactly_the_circuit_derived_change() {
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    let (proof, public, tree) = prove_spend(CHAIN_ID, USDC, 100, 40);
    assert!(
        !public.change_commitment.is_zero(),
        "partial spend must publish change"
    );

    seed_pool(&mut provider, CHAIN_ID, tree.leaves());
    stub_pull(&mut provider, 40);
    provider.enter(|storage| {
        let claim = redeem(&storage, &proof).expect("valid partial spend");
        assert_eq!(claim.spend_amount, 40);

        let paynote: PayNoteContract<'_> = storage.contract();
        assert_eq!(
            paynote.leaf_count.read().unwrap(),
            2,
            "the change note is appended"
        );
        assert!(
            paynote
                .commitments
                .read(&b256(public.change_commitment))
                .unwrap(),
            "the appended leaf is the circuit-derived change commitment"
        );

        // The resulting root must also match a recomputation over both leaves.
        let mut reference = new_tree(CHAIN_ID).unwrap();
        reference.append(tree.leaves()[0]).unwrap();
        reference.append(public.change_commitment).unwrap();
        assert_eq!(paynote.current_root.read().unwrap(), b256(reference.root()));
    });
}

#[test]
fn a_settlement_lets_the_receiver_pull_exactly_the_spent_amount() {
    use crate::sol_ext::{ISettlementReceiver, IERC165, IERC20};
    use outbe_system_common::addresses::PAYNOTE_ADDRESS;
    use outbe_vaultrouter::settlement::SETTLEMENT_RECEIVER_INTERFACE_ID;

    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    let (proof, _, tree) = prove_spend(CHAIN_ID, USDC, 100, 40);
    seed_pool(&mut provider, CHAIN_ID, tree.leaves());
    stub_pull(&mut provider, 40);
    provider.enter(|storage| redeem(&storage, &proof).unwrap());

    // The pool probes the receiver and approves it for only the spent amount.
    // Then it calls the receiver, checks its own balance around the call and
    // clears the allowance. The change of 60 stays in the pool.
    let calls: Vec<_> = provider
        .sub_call_inputs()
        .iter()
        .map(|input| (input.target, input.calldata.clone()))
        .collect();
    let probe = IERC165::supportsInterfaceCall {
        interfaceId: SETTLEMENT_RECEIVER_INTERFACE_ID.into(),
    };
    let balance = IERC20::balanceOfCall {
        account: PAYNOTE_ADDRESS,
    };
    let approve = |amount: u64| IERC20::approveCall {
        spender: RECEIVER,
        amount: U256::from(amount),
    };
    let settle = ISettlementReceiver::settleCall {
        id: ENTITY_ID,
        asset: USDC,
        amountCapMinor: U256::from(40),
        data: Default::default(),
    };
    assert_eq!(
        calls,
        [
            (RECEIVER, probe.abi_encode().into()),
            (USDC, balance.abi_encode().into()),
            (USDC, approve(40).abi_encode().into()),
            (RECEIVER, settle.abi_encode().into()),
            (USDC, balance.abi_encode().into()),
            (USDC, approve(0).abi_encode().into()),
        ]
    );
    assert_eq!(provider.sub_call_inputs()[0].gas_limit, 30_000);
    assert!(provider.sub_call_inputs()[0].is_static);
}

#[test]
fn a_receiver_that_takes_another_amount_leaves_the_note_unspent() {
    let (proof, public, tree) = prove_spend(CHAIN_ID, USDC, 100, 40);
    // The receiver takes less, nothing, or more through an allowance of its own.
    for pulled in [39u64, 0, 41] {
        let mut provider = HashMapStorageProvider::new(CHAIN_ID);
        seed_pool(&mut provider, CHAIN_ID, tree.leaves());
        provider.stub_sub_call_sequence_at_selector(
            USDC,
            crate::sol_ext::IERC20::balanceOfCall::SELECTOR,
            [100, 100 - pulled].map(|balance| U256::from(balance).to_be_bytes::<32>().into()),
        );
        let before = provider.storage.clone();

        provider.enter(|storage| {
            assert_revert(
                redeem(&storage, &proof),
                "PayNote receiver did not take exactly the spent amount",
            )
        });
        assert_eq!(provider.storage, before, "{pulled}");
        assert!(provider.get_ordered_events().is_empty());
        assert_unspent(&mut provider, &public);
    }
}

#[test]
fn a_receiver_without_the_settlement_interface_is_rejected_before_the_proof() {
    let (proof, public, tree) = prove_spend(CHAIN_ID, USDC, 100, 40);
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    seed_pool(&mut provider, CHAIN_ID, tree.leaves());
    // An account with no code answers the probe with empty data.
    let other = Address::repeat_byte(0x5f);
    provider.enter(|storage| {
        assert_revert(
            runtime::settle(&storage, other, ENTITY_ID, &[], &proof),
            "PayNote receiver does not support PayNote settlement",
        );
        for receiver in [
            Address::ZERO,
            outbe_system_common::addresses::PAYNOTE_ADDRESS,
        ] {
            assert_revert(
                runtime::settle(&storage, receiver, ENTITY_ID, &[], &proof),
                "PayNote receiver must not be zero or the pool",
            );
        }
    });
    assert_eq!(provider.sub_call_inputs().len(), 1, "only the probe ran");
    assert_unspent(&mut provider, &public);
}

#[test]
fn a_proof_settles_only_the_receiver_entity_and_data_it_binds() {
    let (proof, public, tree) = prove_spend(CHAIN_ID, USDC, 100, 40);
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    seed_pool(&mut provider, CHAIN_ID, tree.leaves());
    let other = Address::repeat_byte(0x5f);
    provider.stub_sub_call_at_selector(
        other,
        crate::sol_ext::IERC165::supportsInterfaceCall::SELECTOR,
        U256::ONE.to_be_bytes::<32>().into(),
    );
    provider.enter(|storage| {
        for (receiver, id, data) in [
            (other, ENTITY_ID, &[][..]),
            (RECEIVER, ENTITY_ID + U256::ONE, &[][..]),
            (RECEIVER, ENTITY_ID, &[1u8][..]),
        ] {
            let result = runtime::settle(&storage, receiver, id, data, &proof);
            assert!(
                matches!(result, Err(PrecompileError::Revert(ref m)) if m.starts_with("PayNote context ")),
                "got {result:?}"
            );
        }
    });
    assert_unspent(&mut provider, &public);
}

fn assert_unspent(provider: &mut HashMapStorageProvider, public: &PublicInputs) {
    provider.enter(|storage| {
        let paynote: PayNoteContract<'_> = storage.contract();
        assert!(!paynote
            .spent_nullifiers
            .read(&b256(public.nullifier))
            .unwrap());
    });
}

#[test]
fn a_change_the_pool_cannot_append_leaves_the_note_unspent() {
    let (proof, public, tree) = prove_spend(CHAIN_ID, USDC, 100, 40);
    let full_spend = prove_spend(CHAIN_ID, USDC, 100, 100).0;
    for (tree_full, expected) in [
        (true, "PayNote commitment tree is full"),
        (false, "PayNote commitment already exists"),
    ] {
        let mut provider = HashMapStorageProvider::new(CHAIN_ID);
        seed_pool(&mut provider, CHAIN_ID, tree.leaves());
        provider.enter(|storage| {
            let paynote: PayNoteContract<'_> = storage.contract();
            if tree_full {
                paynote.leaf_count.write(PAYNOTE_TREE_CAPACITY).unwrap();
            } else {
                paynote
                    .commitments
                    .write(&b256(public.change_commitment), true)
                    .unwrap();
            }
        });
        let before = provider.storage.clone();
        provider.enter(|storage| assert_revert(redeem(&storage, &proof), expected));
        assert_eq!(provider.storage, before, "{expected}");
        assert!(provider.get_ordered_events().is_empty());
        assert_unspent(&mut provider, &public);

        // A full spend appends nothing, so neither condition blocks it.
        stub_pull(&mut provider, 100);
        provider.enter(|storage| redeem(&storage, &full_spend).unwrap());
    }
}

#[test]
fn a_failure_after_the_nullifier_is_booked_rolls_the_whole_spend_back() {
    let (proof, public, tree) = prove_spend(CHAIN_ID, USDC, 100, 40);
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    seed_pool(&mut provider, CHAIN_ID, tree.leaves());
    let before = provider.storage.clone();

    let mut probe = HashMapStorageProvider::new(CHAIN_ID);
    seed_pool(&mut probe, CHAIN_ID, tree.leaves());
    probe.fail_after_mutation_at(usize::MAX);
    stub_pull(&mut probe, 40);
    probe.enter(|storage| redeem(&storage, &proof).unwrap());
    let mutations = probe.clear_mutation_failure();
    assert!(
        mutations >= 4,
        "nullifier, change leaf, its commitment and events"
    );

    for operation in 0..mutations {
        provider.fail_after_mutation_at(operation);
        stub_pull(&mut provider, 40);
        let error = provider
            .enter(|storage| redeem(&storage, &proof))
            .unwrap_err();
        assert!(matches!(error, PrecompileError::Storage(_)), "{error:?}");
        assert_eq!(provider.clear_mutation_failure(), operation + 1);
        assert_eq!(provider.storage, before, "storage at {operation}");
        assert!(provider.get_ordered_events().is_empty());
        assert_unspent(&mut provider, &public);
    }

    stub_pull(&mut provider, 40);
    provider.enter(|storage| redeem(&storage, &proof).unwrap());
    assert_eq!(provider.storage, probe.storage);
}

#[test]
fn full_width_u256_spend_round_trip() {
    assert_eq!(Paynote::VERSION, "1.0.0");
    assert_eq!(
        Paynote::CIRCUIT_HASH,
        alloy_primitives::hex!("e7216d1f70288b290aaa27e894100c47d48d8562a1d77a720061898c6bdf25a3")
    );
    assert_eq!(
        Paynote::VK_HASH,
        alloy_primitives::hex!("53c1f38158245aceab7897f5c4aabb4e41e8199a0569f52a9b9d43f7d2a3d6fd")
    );

    let note_amount = (U256::from(1) << 200) + U256::from(100);
    let spend_amount = (U256::from(1) << 199) + U256::from(40);
    let fixture = note_and_spend_proof(CHAIN_ID, USDC, statement(), note_amount, spend_amount);
    assert_eq!(fixture.proof.len(), PAYNOTE_COMBINED_LEN);

    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    seed_pool(&mut provider, CHAIN_ID, &[fixture.commitment]);
    stub_settlement_pull(&mut provider, USDC, spend_amount);
    provider.enter(|storage| {
        let claim = redeem(&storage, &fixture.proof).expect("valid U256 spend");
        assert_eq!(claim.spend_amount, spend_amount);
        let paynote: PayNoteContract<'_> = storage.contract();
        assert!(paynote
            .commitments
            .read(&b256(fixture.public.change_commitment))
            .unwrap());
    });
}

#[test]
fn the_merge_circuit_is_pinned() {
    use outbe_zk::paynote_merge::PaynoteMerge;
    assert_eq!(PaynoteMerge::LABEL, "outbe.paynote.merge");
    assert_eq!(PaynoteMerge::VERSION, "1.0.0");
    assert_eq!(
        PaynoteMerge::CIRCUIT_HASH,
        alloy_primitives::hex!("f98705c0d09e11886d701704f7711956ad3d40026c8cf60b2706f2692d068006")
    );
    assert_eq!(
        PaynoteMerge::VK_HASH,
        alloy_primitives::hex!("818bf5dc6cb9f1f8f55186f2c5684ef804dcd571d7eefd205c1f25649d602abd")
    );
}

#[test]
fn note_hashes_match_known_answers() {
    use crate::hash::{note_commitment, note_nullifier, note_sn};
    let spend_key = Field::from(17u64);
    let serial = note_sn(spend_key).unwrap();
    let amount = (U256::from(1) << 200) + U256::from(100);
    let commitment = note_commitment(CHAIN_ID, serial, USDC, amount).unwrap();
    let nullifier = note_nullifier(commitment, spend_key).unwrap();
    assert_eq!(
        b256(serial),
        alloy_primitives::b256!("0f35b19d42814cf1a8537456508387afd5aa95683c85d7391a701038a6ec71b1")
    );
    assert_eq!(
        b256(commitment),
        alloy_primitives::b256!("028fbf70b0d0d472b78ddb7fe58bc963966b7bf2e45c012feceac9c6ecb5d9a9")
    );
    assert_eq!(
        b256(nullifier),
        alloy_primitives::b256!("2128c37317f20aa992287b2055d86628181dc8db1d7dab90568103e8c38c06ec")
    );
}

#[test]
fn two_contexts_of_one_note_share_one_nullifier() {
    let first = note_and_spend_proof(
        CHAIN_ID,
        USDC,
        statement(),
        U256::from(100u64),
        U256::from(100u64),
    );
    let other_id = ENTITY_ID + U256::ONE;
    let second = note_and_spend_proof(
        CHAIN_ID,
        USDC,
        crate::context::settle_context(RECEIVER, other_id, &[]).unwrap(),
        U256::from(100u64),
        U256::from(100u64),
    );
    assert_eq!(first.public.nullifier, second.public.nullifier);
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    seed_pool(&mut provider, CHAIN_ID, &[first.commitment]);
    stub_pull(&mut provider, 100);
    provider.enter(|storage| {
        redeem(&storage, &first.proof).unwrap();
        assert_revert(
            runtime::settle(&storage, RECEIVER, other_id, &[], &second.proof),
            "PayNote nullifier has already been spent",
        );
    });
}

#[test]
fn a_substituted_context_fails_verification() {
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    let (mut proof, _, tree) = prove_spend(CHAIN_ID, USDC, 100, 100);
    // The context word of a settlement the proof was not made for.
    const CONTEXT: std::ops::Range<usize> = 4 + 4 * 32..4 + 5 * 32;
    assert_eq!(&proof[CONTEXT], statement().as_slice());
    let other_id = ENTITY_ID + U256::ONE;
    let other = crate::context::settle_context(RECEIVER, other_id, &[]).unwrap();
    proof[CONTEXT].copy_from_slice(other.as_slice());
    seed_pool(&mut provider, CHAIN_ID, tree.leaves());
    provider.enter(|storage| {
        assert_revert(
            runtime::settle(&storage, RECEIVER, other_id, &[], &proof),
            "PayNote proof is invalid",
        );
    });
}

#[test]
fn a_substituted_change_commitment_fails_verification() {
    const CHANGE: std::ops::Range<usize> = 4 + 8 * 32..4 + 9 * 32;
    let (proof, public, tree) = prove_spend(CHAIN_ID, USDC, 100, 40);
    assert_eq!(&proof[CHANGE], b256(public.change_commitment).as_slice());
    let foreign = note(CHAIN_ID, 23, USDC, U256::from(60)).commitment;
    for substitute in [foreign, Field::zero()] {
        let mut forged = proof.clone();
        forged[CHANGE].copy_from_slice(b256(substitute).as_slice());
        let mut provider = HashMapStorageProvider::new(CHAIN_ID);
        seed_pool(&mut provider, CHAIN_ID, tree.leaves());
        let before = provider.storage.clone();
        provider.enter(|storage| {
            assert_revert(redeem(&storage, &forged), "PayNote proof is invalid");
        });
        assert_eq!(provider.storage, before);
        assert_unspent(&mut provider, &public);
    }
}

#[test]
fn a_note_cannot_be_spent_as_a_different_asset() {
    // Bind the proof to USDC, then seed a pool with a leaf built for WBTC.
    // Membership fails, so the pool rejects the spend.
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    let (proof, _, _) = prove_spend(CHAIN_ID, USDC, 100, 100);
    seed_pool(
        &mut provider,
        CHAIN_ID,
        &[note(CHAIN_ID, 17, WBTC, U256::from(100)).commitment],
    );
    provider.enter(|storage| {
        assert_revert(redeem(&storage, &proof), "PayNote root is not recent");
    });
}

// ---- withdrawal -----------------------------------------------------------

const BOB: Address = Address::new([0x22; 20]);

/// A 40-of-100 USDC spend bound to a withdrawal to `BOB`.
fn withdrawal() -> crate::test_support::SpendFixture {
    note_and_spend_proof(
        CHAIN_ID,
        USDC,
        crate::context::withdraw_context(BOB).unwrap(),
        U256::from(100u64),
        U256::from(40u64),
    )
}

fn withdraw_call(proof: &[u8], recipient: Address) -> Vec<u8> {
    IPayNote::withdrawCall {
        proof: proof.to_vec().into(),
        recipient,
    }
    .abi_encode()
}

#[test]
fn anyone_may_relay_a_withdrawal_that_pays_only_the_bound_recipient() {
    use crate::sol_ext::IERC20;
    use alloy_sol_types::SolEvent;
    use outbe_system_common::addresses::PAYNOTE_ADDRESS;

    let fixture = withdrawal();
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    seed_pool(&mut provider, CHAIN_ID, &[fixture.commitment]);
    let data = withdraw_call(&fixture.proof, BOB);
    assert_eq!(base_gas(&data), crate::precompile::PAYNOTE_MERGE_BASE_GAS);
    assert!(!PAYABLE_SELECTORS.contains(&IPayNote::withdrawCall::SELECTOR));

    // ALICE relays. She is neither the recipient nor a settlement factory.
    provider.enter(|storage| dispatch(storage, &data, ALICE, U256::ZERO).unwrap());

    // The only sub-call pays the spent 40 to BOB. Nothing reaches the vault.
    let calls: Vec<_> = provider
        .sub_call_inputs()
        .iter()
        .map(|input| (input.target, input.calldata.clone()))
        .collect();
    let pay = IERC20::transferCall {
        to: BOB,
        amount: U256::from(40),
    };
    assert_eq!(calls, [(USDC, pay.abi_encode().into())]);

    let nullifier = b256(fixture.public.nullifier);
    let withdrawn = IPayNote::PayNoteWithdrawn {
        nullifier,
        recipient: BOB,
    };
    assert!(provider
        .get_ordered_events()
        .iter()
        .any(|log| log.address == PAYNOTE_ADDRESS && log.data == withdrawn.encode_log_data()));
    provider.enter(|storage| {
        let paynote: PayNoteContract<'_> = storage.contract();
        assert!(paynote.spent_nullifiers.read(&nullifier).unwrap());
        assert!(paynote
            .commitments
            .read(&b256(fixture.public.change_commitment))
            .unwrap());
        assert_revert(
            runtime::withdraw(&storage, &fixture.proof, BOB),
            "PayNote nullifier has already been spent",
        );
    });
}

#[test]
fn a_withdrawal_pays_no_one_but_the_recipient_the_proof_binds() {
    let fixture = withdrawal();
    // A settlement proof over the same note.
    let (settlement, _, _) = prove_spend(CHAIN_ID, USDC, 100, 40);
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    seed_pool(&mut provider, CHAIN_ID, &[fixture.commitment]);
    let before = provider.storage.clone();

    provider.enter(|storage| {
        for (proof, recipient) in [(&fixture.proof, ALICE), (&settlement, BOB)] {
            let error = runtime::withdraw(&storage, proof, recipient).unwrap_err();
            assert!(
                matches!(&error, PrecompileError::Revert(m) if m.contains("does not match")),
                "{error:?}"
            );
        }
        for recipient in [
            Address::ZERO,
            outbe_system_common::addresses::PAYNOTE_ADDRESS,
        ] {
            assert_revert(
                runtime::withdraw(&storage, &fixture.proof, recipient),
                "PayNote recipient must not be zero or the pool",
            );
        }
    });
    assert_eq!(provider.storage, before);
    assert!(provider.sub_call_inputs().is_empty());
}

#[test]
fn a_failed_payout_leaves_the_note_unspent() {
    let fixture = withdrawal();
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    seed_pool(&mut provider, CHAIN_ID, &[fixture.commitment]);
    provider.stub_sub_call_revert_at(USDC, Default::default());
    let before = provider.storage.clone();

    let result = provider.enter(|storage| runtime::withdraw(&storage, &fixture.proof, BOB));
    assert!(result.is_err(), "{result:?}");
    assert_eq!(provider.storage, before);
    assert!(provider.get_ordered_events().is_empty());
    assert_unspent(&mut provider, &fixture.public);
}

#[test]
fn client_witnesses_match_runtime_roots() {
    let mut tree = new_tree(CHAIN_ID).unwrap();
    assert!(tree.leaves().is_empty());
    assert!(witness(&tree, Field::from(1)).is_err());
    for i in 1..=9 {
        let mut provider = HashMapStorageProvider::new(CHAIN_ID);
        tree.append(Field::from(i)).unwrap();
        seed_pool(&mut provider, CHAIN_ID, tree.leaves());
        provider.enter(|storage| {
            let paynote: PayNoteContract<'_> = storage.contract();
            assert_eq!(paynote.current_root.read().unwrap(), b256(tree.root()));
        });
        for (index, leaf) in tree.leaves().iter().enumerate() {
            let (actual_index, siblings) = witness(&tree, *leaf).unwrap();
            assert_eq!(actual_index, u32::try_from(index).unwrap());
            let root = PayNoteTree::root_from_inclusion_path(
                crate::hash::paynote_domain(),
                *leaf,
                u64::from(actual_index),
                &siblings,
            )
            .unwrap();
            assert_eq!(root, tree.root());
        }
    }
    assert!(witness(&tree, Field::from(10)).is_err());
    for (domain, depth) in [
        (crate::hash::paynote_domain(), PAYNOTE_TREE_DEPTH - 1),
        (Field::from(42), PAYNOTE_TREE_DEPTH),
    ] {
        let mut wrong_tree = PayNoteTree::new(domain, Field::from(0), depth).unwrap();
        wrong_tree.append(Field::from(1)).unwrap();
        assert!(witness(&wrong_tree, Field::from(1)).is_err());
    }
}

#[test]
fn any_address_may_settle_through_the_abi() {
    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    let (proof, public, tree) = prove_spend(CHAIN_ID, USDC, 100, 100);
    seed_pool(&mut provider, CHAIN_ID, tree.leaves());
    let data = IPayNote::settleCall {
        receiver: RECEIVER,
        id: ENTITY_ID,
        data: Default::default(),
        proof: proof.into(),
    }
    .abi_encode();
    assert_eq!(base_gas(&data), crate::precompile::PAYNOTE_MERGE_BASE_GAS);

    stub_pull(&mut provider, 100);
    provider.enter(|storage| {
        let ret = dispatch(storage.clone(), &data, ALICE, U256::ZERO).unwrap();
        assert!(ret.is_empty());
        let paynote: PayNoteContract<'_> = storage.contract();
        assert!(paynote
            .spent_nullifiers
            .read(&b256(public.nullifier))
            .unwrap());
    });
}

#[test]
fn a_receiver_bundle_round_trips_and_rejects_malformed_text() {
    use crate::client::ReceiverBundle;
    use outbe_zk::primitive::curve::{mul_generator, Affine, Scalar};

    let view_key = Affine::from(mul_generator(&Scalar::from(5_u64)));
    let bundle = ReceiverBundle {
        chain_id: CHAIN_ID,
        recipient_pk: crate::hash::note_sn(Field::from(31_u64)).unwrap(),
        view_key,
    };
    let text = bundle.to_string();
    assert_eq!(ReceiverBundle::parse(&text, CHAIN_ID).unwrap(), bundle);

    let off_curve = ReceiverBundle {
        view_key: Affine::new_unchecked(view_key.x, view_key.y + Field::from(1_u64)),
        ..bundle
    };
    let zero_key = ReceiverBundle {
        recipient_pk: Field::zero(),
        ..bundle
    };
    for (malformed, chain_id) in [
        (text.clone(), CHAIN_ID + 1),
        (text.replacen("st:outbe", "st:eth", 1), CHAIN_ID),
        (format!("{text}00"), CHAIN_ID),
        (text.replace("0x", "0xzz"), CHAIN_ID),
        (off_curve.to_string(), CHAIN_ID),
        (zero_key.to_string(), CHAIN_ID),
    ] {
        assert!(
            ReceiverBundle::parse(&malformed, chain_id).is_err(),
            "{malformed}"
        );
    }
}

/// Each event ID is keccak256 of the canonical signature. Indexers match on
/// these, so a changed name, field type or field order must show here.
#[test]
fn the_event_ids_match_their_signatures() {
    use alloy_primitives::keccak256;
    use alloy_sol_types::SolEvent;

    use crate::precompile::IPayNoteRegistry;

    let ids = [
        (
            IPayNote::PayNoteCreated::SIGNATURE_HASH,
            "PayNoteCreated(bytes32,uint32,bytes32,address,uint256)",
        ),
        (
            IPayNote::PayNoteRedeemed::SIGNATURE_HASH,
            "PayNoteRedeemed(address,bytes32,bytes32,uint256)",
        ),
        (
            IPayNote::PayNoteWithdrawn::SIGNATURE_HASH,
            "PayNoteWithdrawn(bytes32,address)",
        ),
        (
            IPayNote::PayNoteTransferred::SIGNATURE_HASH,
            "PayNoteTransferred(address,bytes32,bytes32,uint64,bytes,bytes)",
        ),
        (
            IPayNote::PayNoteTransferCompleted::SIGNATURE_HASH,
            "PayNoteTransferCompleted(address,bytes32,bytes32)",
        ),
        (
            IPayNote::PayNotesMerged::SIGNATURE_HASH,
            "PayNotesMerged(address,bytes32,bytes32[])",
        ),
        (
            IPayNoteRegistry::PayNoteReceiverSet::SIGNATURE_HASH,
            "PayNoteReceiverSet(string,bytes32,bytes32,bytes32,address,uint64)",
        ),
    ];
    for (id, signature) in ids {
        assert_eq!(id, keccak256(signature), "{signature}");
    }
}
