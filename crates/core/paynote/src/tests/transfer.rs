use super::*;
use crate::client::{open_announcement, TransferDetails};
use crate::runtime::PAYNOTE_TRANSFER_TIMELOCK_SECS;
use crate::test_support::{announcement, change_note, claim_proof, locked_note, transfer_proof};
use alloy_primitives::Bytes;
use alloy_sol_types::SolEvent;
use outbe_system_common::addresses::PAYNOTE_ADDRESS;
use outbe_zk::primitive::curve::{mul_generator, Affine, Scalar};

const NOW: u64 = 1_700_000_000;
const DEADLINE: u64 = NOW + PAYNOTE_TRANSFER_TIMELOCK_SECS;
const BOB_KEY: u64 = 21;
const ALICE_REFUND_KEY: u64 = 22;
/// Bob's view secret. Alice knows only its public key.
const BOB_VIEW_KEY: u64 = 5;

#[test]
fn the_transfer_circuits_are_pinned() {
    use outbe_zk::paynote_claim::PaynoteClaim;
    use outbe_zk::paynote_transfer::PaynoteTransfer;
    assert_eq!(PaynoteTransfer::LABEL, "outbe.paynote.transfer");
    assert_eq!(PaynoteTransfer::VERSION, "1.0.0");
    assert_eq!(
        PaynoteTransfer::CIRCUIT_HASH,
        alloy_primitives::hex!("26519b37eb3cde904e5deea9af92bd5829614b40649b3aaca52a8402c224de88")
    );
    assert_eq!(
        PaynoteTransfer::VK_HASH,
        alloy_primitives::hex!("7f44d9c2b6758590dce4c47faec47303e5b5b4b93c77f0438caa6f7762de4d18")
    );
    assert_eq!(PaynoteClaim::LABEL, "outbe.paynote.claim");
    assert_eq!(PaynoteClaim::VERSION, "1.0.0");
    assert_eq!(
        PaynoteClaim::CIRCUIT_HASH,
        alloy_primitives::hex!("4ed49f5cebfaba07a1436169f0afdfdcd25c996c07c9ffcd2dde99dd1aaec3be")
    );
    assert_eq!(
        PaynoteClaim::VK_HASH,
        alloy_primitives::hex!("8aa8965c7c0861018d974c13995eb9ae4f11a9dbfdad370e138f02cba07954f1")
    );
}

/// Alice locks 40 of a 100 note to Bob. The pool checks the deadline against
/// its clock, books the locked note and the change, and Bob's accept turns the
/// locked note into an ordinary one. The clock guards and replay are checked
/// on the way.
#[test]
fn a_transfer_locks_a_note_that_only_a_timely_proof_resolves() {
    let source = note(CHAIN_ID, 17, USDC, U256::from(100));
    let bob_pk = crate::hash::note_sn(Field::from(BOB_KEY)).unwrap();
    let mut locked = locked_note(
        CHAIN_ID,
        (bob_pk, ALICE_REFUND_KEY, 777),
        DEADLINE,
        USDC,
        U256::from(40),
    );
    // Alice attaches her KYC: a salted commitment to the value `kyc_inner`.
    let kyc_inner = Field::from(4242_u64);
    locked.kyc_commitment = crate::hash::kyc_commitment(kyc_inner, locked.rho).unwrap();
    let mut tree = new_tree(CHAIN_ID).unwrap();
    tree.append(source.commitment).unwrap();
    let bob_view = Scalar::from(BOB_VIEW_KEY);
    let sealed = announcement(CHAIN_ID, &locked, Affine::from(mul_generator(&bob_view)), 9);
    let transfer = transfer_proof(CHAIN_ID, &tree, 0, &source, (&locked, &sealed));
    let (key, metadata): (Bytes, Bytes) = (
        sealed.ephemeral_pub_key.clone().into(),
        sealed.metadata.clone().into(),
    );

    let mut provider = HashMapStorageProvider::new(CHAIN_ID);
    seed_pool(&mut provider, CHAIN_ID, tree.leaves());
    provider.enter(|storage| {
        // One second late leaves the recipient less than the timelock.
        storage.set_block_timestamp(U256::from(NOW + 1)).unwrap();
        assert_revert(
            runtime::transfer(&storage, &transfer, (&key, &metadata), &Bytes::new()),
            "PayNote transfer deadline is earlier than the 30-day timelock",
        );
        storage.set_block_timestamp(U256::from(NOW)).unwrap();
        // A relayer cannot swap the announcement: the proof binds it.
        let mut forged = sealed.metadata.clone();
        forged[1] ^= 1;
        let mismatch = |forged: Vec<u8>| {
            let forged =
                runtime::transfer(&storage, &transfer, (&key, &forged.into()), &Bytes::new());
            assert!(
                matches!(&forged, Err(PrecompileError::Revert(message)) if message.contains("does not match the expected")),
                "{forged:?}"
            );
        };
        mismatch(forged);
        // Nor the KYC commitment, which is the last word of the metadata.
        let mut other_kyc = sealed.metadata.clone();
        other_kyc[144] ^= 1;
        mismatch(other_kyc);
        let mut not_a_field = sealed.metadata.clone();
        not_a_field[113..].fill(0xff);
        assert_revert(
            runtime::transfer(
                &storage,
                &transfer,
                (&key, &not_a_field.into()),
                &Bytes::new(),
            ),
            "PayNote transfer KYC commitment is not a canonical field",
        );
        assert_revert(
            runtime::transfer(
                &storage,
                &transfer,
                (&key, &metadata.slice(1..)),
                &Bytes::new(),
            ),
            "PayNote transfer announcement must be a 64-byte key and 145 bytes of metadata",
        );
        // The pool has no KYC verifier yet, so it takes no KYC proof.
        assert_revert(
            runtime::transfer(&storage, &transfer, (&key, &metadata), &Bytes::from([1])),
            "PayNote KYC proofs are not supported yet",
        );
        let data = IPayNote::transferCall {
            proof: transfer.clone().into(),
            ephemeralPubKey: key.clone(),
            metadata: metadata.clone(),
            kycProof: Bytes::new(),
        }
        .abi_encode();
        assert_eq!(base_gas(&data), crate::precompile::PAYNOTE_MERGE_BASE_GAS);
        dispatch(storage.clone(), &data, WBTC, U256::ZERO).unwrap(); // unrelated relayer

        let c: PayNoteContract<'_> = storage.contract();
        assert!(c.spent_nullifiers.read(&b256(source.nullifier)).unwrap());
        assert_eq!(c.leaf_count.read().unwrap(), 3);
        assert!(c.commitments.read(&b256(locked.commitment)).unwrap());
        assert_revert(
            runtime::transfer(&storage, &transfer, (&key, &metadata), &Bytes::new()),
            "PayNote nullifier has already been spent",
        );
    });
    // Bob finds the note in the event with his view key. Another key does not.
    let event = provider
        .get_events(PAYNOTE_ADDRESS)
        .iter()
        .find_map(|log| IPayNote::NoteTransferred::decode_log_data(log).ok())
        .unwrap();
    assert_eq!(
        open_announcement(&bob_view, bob_pk, CHAIN_ID, &event),
        Some(TransferDetails {
            amount: locked.amount,
            sender_serial: locked.sender_serial,
            rho: locked.rho,
            kyc_commitment: locked.kyc_commitment,
        })
    );
    // Bob checks the commitment against the value Alice discloses to him.
    assert_eq!(
        crate::hash::kyc_commitment(kyc_inner, locked.rho).unwrap(),
        locked.kyc_commitment
    );
    assert_ne!(
        crate::hash::kyc_commitment(kyc_inner, Field::from(778_u64)).unwrap(),
        locked.kyc_commitment
    );
    assert_eq!(
        open_announcement(&Scalar::from(6_u64), bob_pk, CHAIN_ID, &event),
        None
    );
    tree.append(locked.commitment).unwrap();
    let change = change_note(CHAIN_ID, &source, locked.amount).unwrap();
    tree.append(change.commitment).unwrap();

    let claimed = note(CHAIN_ID, 23, USDC, locked.amount);
    // A claim dated one second ahead of the pool clock.
    let early = claim_proof(CHAIN_ID, &tree, 1, &locked, (BOB_KEY, NOW + 1), &claimed);
    let claim = claim_proof(CHAIN_ID, &tree, 1, &locked, (BOB_KEY, 0), &claimed);
    provider.enter(|storage| {
        assert_eq!(
            b256(tree.root()),
            storage
                .contract::<PayNoteContract<'_>>()
                .current_root
                .read()
                .unwrap()
        );
        assert_revert(
            runtime::resolve_transfer(&storage, &early),
            "PayNote claim not_before is in the future",
        );
        let data = IPayNote::resolveTransferCall {
            proof: claim.clone().into(),
        }
        .abi_encode();
        dispatch(storage.clone(), &data, WBTC, U256::ZERO).unwrap();
        let c: PayNoteContract<'_> = storage.contract();
        assert!(c.spent_nullifiers.read(&b256(locked.nullifier)).unwrap());
        assert!(c.commitments.read(&b256(claimed.commitment)).unwrap());
        assert_revert(
            runtime::resolve_transfer(&storage, &claim),
            "PayNote nullifier has already been spent",
        );
    });
}
