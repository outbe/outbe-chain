//! EVM-level integration test for `IPayNote.transferPayNote` and
//! `IPayNote.completePayNoteTransfer`.
//!
//! Runs the whole transfer flow through the real EVM with real proofs, on
//! native COEN notes. Alice deposits a note, locks part of it to Bob's public
//! key, and the locked note is then accepted, declined or returned. Bob also
//! withdraws straight from the locked note with one proof.
//!
//! What this pins that unit tests cannot:
//!   * the note an accept, decline or return creates is an ordinary note: its
//!     owner withdraws real value with the frozen spend circuit.
//!   * the pool clock, not the prover, opens the sender's return.
//!   * a transfer and its resolution move no value out of the pool.
//!   * the recipient needs nothing from the sender but the pool's own event:
//!     the announcement in `PayNoteTransferred` is enough to resolve the note.

use alloy_primitives::{Address, U256};
use alloy_sol_types::{SolCall, SolEvent};
use evm2::evm::{AccountInfo, CacheDB, EmptyDB};
use outbe_evm::test_support::EvmWorld;
use outbe_paynote::api::withdraw_context;
use outbe_paynote::client::open_announcement;
use outbe_paynote::hash::note_sn;
use outbe_paynote::precompile::IPayNote;
use outbe_paynote::runtime::PAYNOTE_TRANSFER_TIMELOCK_SECS;
use outbe_paynote::test_support::{
    announcement, change_note, deposit_call, locked_note, note, spend_proof,
    transfer_complete_proof, transfer_proof, transfer_redeem_proof, LockedNote, Note,
};
use outbe_paynote::{Field, PayNoteTree};
use outbe_primitives::chain::CHAIN_ID;
use outbe_primitives::storage::{SubCallInput, SubCallOutput, SubCallStatus};
use outbe_system_common::addresses::PAYNOTE_ADDRESS;
use outbe_zk::codec::field_to_b256;
use outbe_zk::primitive::curve::{mul_generator, Affine, Scalar};

const ALICE: Address = Address::new([0x11; 20]);
const BOB: Address = Address::new([0x22; 20]);
const RELAYER: Address = Address::new([0x77; 20]);
const TIMESTAMP: u64 = 1_700_000_000;
const DEADLINE: u64 = TIMESTAMP + PAYNOTE_TRANSFER_TIMELOCK_SECS;
const NOTE_AMOUNT: u64 = 1_000;
const SENT: u64 = 400;
const ALICE_COEN: u64 = 1_000_000;
/// Key of Alice's deposited note.
const ALICE_KEY: u64 = 17;
/// Bob's secret. Alice knows only its `note_sn`.
const BOB_KEY: u64 = 21;
const ALICE_RETURN_KEY: u64 = 22;
/// Bob's view secret. Alice knows only its public key.
const BOB_VIEW_KEY: u64 = 5;
/// Key of the note Bob accepts into.
const BOB_NOTE_KEY: u64 = 23;
/// Leaves after the transfer: Alice's note, the locked note, her change.
const LOCKED_LEAF: u32 = 1;
const RESOLVED_LEAF: u32 = 3;

fn call(world: &mut EvmWorld, caller: Address, value: U256, calldata: Vec<u8>) -> bool {
    let input = SubCallInput {
        target: PAYNOTE_ADDRESS,
        value,
        calldata: calldata.into(),
        gas_limit: 10_000_000,
        is_static: false,
    };
    let out: SubCallOutput = world
        .run(caller, input)
        .expect("call must not fail fatally");
    matches!(out.status, SubCallStatus::Success)
}

fn native_balance(world: &mut EvmWorld, account: Address) -> U256 {
    world
        .evm
        .state_mut()
        .account(&account)
        .map_or(U256::ZERO, |account| account.balance())
}

fn is_spent(world: &mut EvmWorld, nullifier: Field) -> bool {
    let nullifier = field_to_b256(&nullifier).unwrap();
    world.view(ALICE, PAYNOTE_ADDRESS, IPayNote::isSpentCall { nullifier })
}

/// A world where Alice holds native COEN.
fn world() -> EvmWorld {
    let mut db = CacheDB::new(EmptyDB::default());
    db.insert_account_info(
        &ALICE,
        AccountInfo {
            balance: U256::from(ALICE_COEN),
            ..Default::default()
        },
    );
    EvmWorld::new(db, std::sync::Arc::new(outbe_runtime::OutbeRuntime::new())).at(TIMESTAMP)
}

/// The note of `SENT` native COEN that Alice locks to Bob, knowing only his
/// public key.
fn locked_to_bob() -> LockedNote {
    let bob_pk = note_sn(Field::from(BOB_KEY)).unwrap();
    locked_note(
        CHAIN_ID,
        (bob_pk, ALICE_RETURN_KEY, 777),
        DEADLINE,
        Address::ZERO,
        U256::from(SENT),
    )
}

/// Alice deposits a note of `NOTE_AMOUNT` native COEN and locks `SENT` of it
/// to Bob. Returns the world, the pool tree and the locked
/// note.
fn transferred() -> (EvmWorld, PayNoteTree, LockedNote) {
    let mut world = world();
    let amount = U256::from(NOTE_AMOUNT);
    let (deposit, source) = deposit_call(CHAIN_ID, ALICE_KEY, Address::ZERO, amount);
    assert!(call(&mut world, ALICE, amount, deposit.abi_encode()));
    let mut tree = outbe_paynote::client::new_tree(CHAIN_ID).unwrap();
    tree.append(source.commitment).unwrap();

    let locked = locked_to_bob();
    let bob_view_key = Affine::from(mul_generator(&Scalar::from(BOB_VIEW_KEY)));
    let sealed = announcement(CHAIN_ID, &locked, bob_view_key, 9);
    let proof = transfer_proof(CHAIN_ID, &tree, 0, &source, (&locked, &sealed));
    let transfer = IPayNote::transferPayNoteCall {
        proof: proof.into(),
        ephemeralPubKey: sealed.ephemeral_pub_key.into(),
        metadata: sealed.metadata.into(),
        kycProof: Default::default(),
    };
    assert!(call(&mut world, RELAYER, U256::ZERO, transfer.abi_encode()));
    assert!(is_spent(&mut world, source.nullifier));
    tree.append(locked.commitment).unwrap();
    let change = change_note(CHAIN_ID, &source, locked.amount).unwrap();
    tree.append(change.commitment).unwrap();
    assert_eq!(native_balance(&mut world, PAYNOTE_ADDRESS), amount);
    (world, tree, locked)
}

/// The holder of `auth_key` resolves the locked note into a note under
/// `output_key`. Returns whether the pool accepted, and the output note.
fn resolve(
    world: &mut EvmWorld,
    tree: &PayNoteTree,
    locked: &LockedNote,
    (auth_key, not_before): (u64, u64),
    output_key: u64,
) -> (bool, Note) {
    let output = note(CHAIN_ID, output_key, Address::ZERO, locked.amount);
    let proof = transfer_complete_proof(
        CHAIN_ID,
        tree,
        LOCKED_LEAF,
        locked,
        (auth_key, not_before),
        &output,
    );
    let data = IPayNote::completePayNoteTransferCall {
        proof: proof.into(),
    };
    (call(world, RELAYER, U256::ZERO, data.abi_encode()), output)
}

/// The owner of the resolved note withdraws all of it to `recipient`.
fn withdraw_all(world: &mut EvmWorld, mut tree: PayNoteTree, owned: &Note, recipient: Address) {
    tree.append(owned.commitment).unwrap();
    let before = native_balance(world, recipient);
    let proof = spend_proof(
        CHAIN_ID,
        &tree,
        RESOLVED_LEAF,
        owned,
        withdraw_context(recipient).unwrap(),
        owned.amount,
    );
    let data = IPayNote::withdrawCall {
        proof: proof.into(),
        recipient,
    };
    assert!(call(world, RELAYER, U256::ZERO, data.abi_encode()));
    assert_eq!(native_balance(world, recipient), before + owned.amount);
    assert_eq!(
        native_balance(world, PAYNOTE_ADDRESS),
        U256::from(NOTE_AMOUNT - SENT)
    );
}

#[test]
fn the_recipient_accepts_a_transfer_and_withdraws_it() {
    let (mut world, tree, locked) = transferred();
    let (accepted, completed) = resolve(&mut world, &tree, &locked, (BOB_KEY, 0), BOB_NOTE_KEY);
    assert!(accepted);
    assert!(is_spent(&mut world, locked.nullifier));
    assert_eq!(
        native_balance(&mut world, PAYNOTE_ADDRESS),
        U256::from(NOTE_AMOUNT)
    );
    withdraw_all(&mut world, tree, &completed, BOB);
}

/// Bob holds only his keys. He finds the note in the pool's event, rebuilds
/// it from the announcement and accepts it.
#[test]
fn the_recipient_resolves_a_transfer_from_its_announcement_alone() {
    let (mut world, tree, sent) = transferred();
    let bob_pk = note_sn(Field::from(BOB_KEY)).unwrap();
    let event = world
        .logs()
        .iter()
        .filter(|log| log.address == PAYNOTE_ADDRESS)
        .find_map(|log| IPayNote::PayNoteTransferred::decode_log_data(&log.data).ok())
        .unwrap();
    let details = open_announcement(&Scalar::from(BOB_VIEW_KEY), bob_pk, CHAIN_ID, &event).unwrap();

    let commitment = outbe_zk::codec::field_from_b256(&event.lockedCommitment).unwrap();
    let found = LockedNote {
        recipient_pk: bob_pk,
        sender_serial: details.sender_serial,
        rho: details.rho,
        lock: outbe_paynote::hash::transfer_lock(bob_pk, details.sender_serial, details.rho)
            .unwrap(),
        deadline: event.deadline,
        asset: event.asset,
        amount: details.amount,
        commitment,
        // The event carries the nullifier of Alice's spent note, not this one.
        nullifier: outbe_paynote::hash::note_nullifier(commitment, details.rho).unwrap(),
        kyc_commitment: details.kyc_commitment,
    };
    assert_eq!(found.nullifier, sent.nullifier);
    let (accepted, completed) = resolve(&mut world, &tree, &found, (BOB_KEY, 0), BOB_NOTE_KEY);
    assert!(accepted);
    withdraw_all(&mut world, tree, &completed, BOB);
}

#[test]
fn a_declined_transfer_is_the_senders_again_at_once() {
    let (mut world, tree, locked) = transferred();
    // Bob sends the value to the return serial Alice put in the lock.
    let (accepted, returned) = resolve(&mut world, &tree, &locked, (BOB_KEY, 0), ALICE_RETURN_KEY);
    assert!(accepted);
    assert_eq!(returned.serial, locked.sender_serial);
    withdraw_all(&mut world, tree, &returned, ALICE);
}

#[test]
fn the_sender_takes_the_note_back_only_after_the_timelock() {
    let (mut world, tree, locked) = transferred();
    // The circuit accepts a sender only with `not_before >= deadline`, and the
    // pool rejects a `not_before` ahead of its clock.
    let return_auth = (ALICE_RETURN_KEY, DEADLINE);
    let (accepted, _) = resolve(&mut world, &tree, &locked, return_auth, ALICE_RETURN_KEY);
    assert!(!accepted);
    assert!(!is_spent(&mut world, locked.nullifier));

    let mut world = world.at(DEADLINE);
    let (accepted, returned) = resolve(&mut world, &tree, &locked, return_auth, ALICE_RETURN_KEY);
    assert!(accepted);
    // The note has one nullifier, so the recipient is now too late.
    let (accepted, _) = resolve(&mut world, &tree, &locked, (BOB_KEY, 0), BOB_NOTE_KEY);
    assert!(!accepted);
    withdraw_all(&mut world, tree, &returned, ALICE);
}

/// Bob withdraws part of a transfer with one proof and no accept first. The
/// rest stays in the pool as his change note.
#[test]
fn the_recipient_withdraws_from_a_transfer_with_one_proof() {
    let (mut world, mut tree, locked) = transferred();
    let pool = U256::from(NOTE_AMOUNT);
    let paid = U256::from(150);
    let spend = |auth, recipient: Address| {
        let payment = (withdraw_context(recipient).unwrap(), paid);
        let (proof, change) = transfer_redeem_proof(
            CHAIN_ID,
            &tree,
            LOCKED_LEAF,
            &locked,
            auth,
            payment,
            BOB_NOTE_KEY,
        );
        let data = IPayNote::withdrawCall {
            proof: proof.into(),
            recipient,
        };
        (data.abi_encode(), change.unwrap())
    };

    // Alice is the sender, so the pool clock keeps her out before the deadline.
    let (early, _) = spend((ALICE_RETURN_KEY, DEADLINE), ALICE);
    assert!(!call(&mut world, RELAYER, U256::ZERO, early));
    assert!(!is_spent(&mut world, locked.nullifier));

    let (withdraw, change) = spend((BOB_KEY, 0), BOB);
    assert!(call(&mut world, RELAYER, U256::ZERO, withdraw.clone()));
    assert_eq!(native_balance(&mut world, BOB), paid);
    assert_eq!(native_balance(&mut world, PAYNOTE_ADDRESS), pool - paid);
    assert!(is_spent(&mut world, locked.nullifier));
    assert!(!call(&mut world, RELAYER, U256::ZERO, withdraw));

    // The change is an ordinary note: Bob withdraws the rest of it.
    tree.append(change.commitment).unwrap();
    let context = withdraw_context(BOB).unwrap();
    let proof = spend_proof(
        CHAIN_ID,
        &tree,
        RESOLVED_LEAF,
        &change,
        context,
        change.amount,
    );
    let data = IPayNote::withdrawCall {
        proof: proof.into(),
        recipient: BOB,
    };
    assert!(call(&mut world, RELAYER, U256::ZERO, data.abi_encode()));
    assert_eq!(native_balance(&mut world, BOB), locked.amount);
    assert_eq!(
        native_balance(&mut world, PAYNOTE_ADDRESS),
        pool - locked.amount
    );
}
