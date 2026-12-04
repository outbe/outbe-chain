//! Proving and pool-seeding fixtures for PayNote, shared by this crate's own
//! tests and by downstream modules that consume notes (`nodfactory`, …).
//!
//! The `test-utils` feature enables this module. The notes and the provers
//! live in [`crate::client`], which client applications use directly. This
//! module wraps them for tests: small integer keys, and a panic in place of an
//! error.

use alloy_primitives::{Address, B256, U256};
use outbe_primitives::storage::hashmap::HashMapStorageProvider;
use outbe_system_common::addresses::VAULT_ROUTER_ADDRESS;
use outbe_zk::codec::field_to_b256;
use outbe_zk::paynote::PublicInputs;

use crate::client;
use crate::hash::{empty_subtrees, note_sn};
use crate::precompile::IPayNote;
use crate::runtime;
use crate::schema::{PayNoteContract, PAYNOTE_ROOT_WINDOW, PAYNOTE_TREE_DEPTH};
use crate::Field;
use crate::PayNoteTree;

pub use crate::client::{LockedNote, Note};

pub fn note(chain_id: u64, key: u64, asset: Address, amount: U256) -> Note {
    Note::new(chain_id, Field::from(key), asset, amount).unwrap()
}

/// See [`Note::change`].
pub fn change_note(chain_id: u64, note: &Note, spend_amount: U256) -> Option<Note> {
    note.change(chain_id, spend_amount).unwrap()
}

/// See [`client::spend_proof`]. Panics where the client returns an error.
///
/// The tree is a parameter because a note's auth path only exists relative to
/// the pool state it is spent against. That state includes any change leaf an
/// earlier spend appended.
pub fn spend_proof(
    chain_id: u64,
    tree: &PayNoteTree,
    leaf_index: u32,
    note: &Note,
    context: B256,
    spend_amount: U256,
) -> Vec<u8> {
    client::spend_proof(chain_id, tree, leaf_index, note, context, spend_amount).unwrap()
}

/// See [`client::merge_proof`].
pub fn merge_proof(chain_id: u64, tree: &PayNoteTree, inputs: &[&Note], output: &Note) -> Vec<u8> {
    client::merge_proof(chain_id, tree, inputs, output).unwrap()
}

/// The locked note of `amount` that the holder of `sender_key` sends to
/// `recipient_pk`, the [`note_sn`] of the recipient's key.
pub fn locked_note(
    chain_id: u64,
    (recipient_pk, sender_key, rho): (Field, u64, u64),
    deadline: u64,
    asset: Address,
    amount: U256,
) -> LockedNote {
    let sender_serial = note_sn(Field::from(sender_key)).unwrap();
    let parties = (recipient_pk, sender_serial, Field::from(rho));
    LockedNote::new(chain_id, parties, deadline, asset, amount).unwrap()
}

/// The announcement of `locked` that its sender seals to `view_key`, under the
/// one-time secret `ephemeral`.
pub fn announcement(
    chain_id: u64,
    locked: &LockedNote,
    view_key: outbe_zk::primitive::curve::Affine,
    ephemeral: u64,
) -> client::Announcement {
    let bundle = client::ReceiverBundle {
        chain_id,
        recipient_pk: locked.recipient_pk,
        view_key,
    };
    client::seal_announcement(
        &bundle,
        &ephemeral.into(),
        field_to_b256(&locked.commitment).unwrap(),
        &locked.details(),
    )
    .unwrap()
}

/// The deposit that the holder of `key` makes, and the ordinary note it appends.
pub fn deposit_call(
    chain_id: u64,
    key: u64,
    asset: Address,
    amount: U256,
) -> (IPayNote::depositCall, Note) {
    let note = note(chain_id, key, asset, amount);
    let call = IPayNote::depositCall {
        asset,
        amountMinor: amount,
        noteSn: field_to_b256(&note.serial).unwrap(),
    };
    (call, note)
}

/// See [`client::transfer_proof`].
pub fn transfer_proof(
    chain_id: u64,
    tree: &PayNoteTree,
    leaf_index: u32,
    note: &Note,
    transfer: (&LockedNote, &client::Announcement),
) -> Vec<u8> {
    client::transfer_proof(chain_id, tree, leaf_index, note, transfer).unwrap()
}

/// See [`client::transfer_complete_proof`]. `output` is the ordinary note the proof creates.
pub fn transfer_complete_proof(
    chain_id: u64,
    tree: &PayNoteTree,
    leaf_index: u32,
    locked: &LockedNote,
    (auth_key, not_before): (u64, u64),
    output: &Note,
) -> Vec<u8> {
    let auth = (Field::from(auth_key), not_before);
    client::transfer_complete_proof(chain_id, tree, leaf_index, locked, auth, output.serial)
        .unwrap()
}

/// See [`client::transfer_redeem_proof`].
pub fn transfer_redeem_proof(
    chain_id: u64,
    tree: &PayNoteTree,
    leaf_index: u32,
    locked: &LockedNote,
    (auth_key, not_before): (u64, u64),
    spend: (B256, U256),
    change_key: u64,
) -> (Vec<u8>, Option<Note>) {
    let auth = (Field::from(auth_key), not_before);
    client::transfer_redeem_proof(
        chain_id,
        tree,
        leaf_index,
        locked,
        auth,
        spend,
        Field::from(change_key),
    )
    .unwrap()
}

/// Seed an initialized pool holding exactly `leaves`, mirroring what a
/// sequence of deposits would have produced. Bypasses `deposit` because its
/// ERC20/VaultRouter sub-calls cannot be served in-memory.
///
/// It also stubs the sub-calls of a spend. The ERC20 `approve` call succeeds
/// and returns empty data. The VaultRouter `depositFrom` call returns zero
/// shares.
pub fn seed_pool(provider: &mut HashMapStorageProvider, chain_id: u64, leaves: &[Field]) {
    provider.enable_sub_call_stub();
    provider.stub_sub_call_at(VAULT_ROUTER_ADDRESS, U256::ZERO.to_be_bytes::<32>().into());
    provider.enter(|storage| {
        let paynote: PayNoteContract<'_> = storage.contract();
        let zeros = empty_subtrees(chain_id, PAYNOTE_TREE_DEPTH).unwrap();
        let empty_root = field_to_b256(&zeros[PAYNOTE_TREE_DEPTH]).unwrap();
        paynote.current_root.write(empty_root).unwrap();
        paynote.recent_roots.setup(PAYNOTE_ROOT_WINDOW).unwrap();
        paynote.recent_roots.push(empty_root).unwrap();
        for leaf in leaves {
            runtime::append(&paynote, &zeros, *leaf).unwrap();
            paynote
                .commitments
                .write(&field_to_b256(leaf).unwrap(), true)
                .unwrap();
        }
    });
}

/// One deposited note plus a spend proof over it: everything a consuming
/// module needs to exercise `api::redeem_pay_note` without knowing how notes are built.
pub struct SpendFixture {
    /// The leaf to seed into the pool via [`seed_pool`] before spending.
    pub commitment: Field,
    /// Combined public-inputs-plus-proof bytes for [`crate::api::redeem_pay_note`].
    pub proof: Vec<u8>,
    /// The statement the proof carries.
    pub public: PublicInputs,
    /// The tree the membership path was taken from.
    pub tree: PayNoteTree,
}

/// Builds a note of `note_amount` in `asset` and proves a `spend_amount` spend
/// of it bound to `context`, over a tree holding that note alone.
///
/// Proving is real Barretenberg work, roughly half a second per call. Thus
/// callers should build one fixture per assertion, not one per iteration.
pub fn note_and_spend_proof(
    chain_id: u64,
    asset: Address,
    context: B256,
    note_amount: U256,
    spend_amount: U256,
) -> SpendFixture {
    let n = note(chain_id, 17, asset, note_amount);
    let mut tree = client::new_tree(chain_id).unwrap();
    let leaf_index = u32::try_from(tree.append(n.commitment).unwrap().0).unwrap();
    let proof = spend_proof(chain_id, &tree, leaf_index, &n, context, spend_amount);

    SpendFixture {
        commitment: n.commitment,
        public: outbe_zk::paynote::decode_public_inputs(&proof).unwrap(),
        proof,
        tree,
    }
}

/// Seeds two funded notes, merges them through the public dispatch and proves a
/// full ordinary spend of the output. Returns that spend proof and the output
/// nullifier. Consumer tests use this to cover the real merge -> settlement
/// boundary with no token transfer or mock verifier.
pub fn merged_note_spend_proof(
    provider: &mut HashMapStorageProvider,
    chain_id: u64,
    asset: Address,
    context: B256,
    amount: U256,
) -> (Vec<u8>, Field) {
    use alloy_sol_types::SolCall;
    assert!(amount > U256::ONE);
    let inputs = [
        note(chain_id, 17, asset, U256::ONE),
        note(chain_id, 18, asset, amount - U256::ONE),
    ];
    let output = note(chain_id, 99, asset, amount);
    let mut tree = client::new_tree(chain_id).unwrap();
    for input in &inputs {
        tree.append(input.commitment).unwrap();
    }
    seed_pool(provider, chain_id, tree.leaves());
    let merge = merge_proof(chain_id, &tree, &inputs.iter().collect::<Vec<_>>(), &output);
    provider.enter(|storage| {
        crate::precompile::dispatch(
            storage,
            &crate::precompile::IPayNote::mergePayNotesCall {
                proof: merge.into(),
            }
            .abi_encode(),
            Address::repeat_byte(0x77),
            U256::ZERO,
        )
        .unwrap()
    });
    tree.append(output.commitment).unwrap();
    (
        spend_proof(chain_id, &tree, 2, &output, context, amount),
        output.nullifier,
    )
}
