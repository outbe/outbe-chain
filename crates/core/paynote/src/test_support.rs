//! Proving and pool-seeding fixtures for PayNote, shared by this crate's own
//! tests and by downstream modules that consume notes (`nodfactory`, …).
//!
//! The `test-utils` feature enables this module. The notes and the provers
//! live in [`crate::client`], which client applications use directly. This
//! module wraps them for tests: small integer keys, and a panic in place of an
//! error.

use alloy_primitives::{Address, B256, U256};
use alloy_sol_types::SolCall;
use outbe_primitives::storage::hashmap::HashMapStorageProvider;
use outbe_zk::codec::field_to_b256;
use outbe_zk::paynote::PublicInputs;

use crate::client;
use crate::hash::{empty_subtrees, note_sn};
use crate::precompile::IPayNote;
use crate::runtime;
use crate::schema::{PayNoteContract, PAYNOTE_ROOT_WINDOW, PAYNOTE_TREE_DEPTH};
use crate::sol_ext::{IERC165, IERC20};
use crate::Field;
use crate::PayNoteTree;

pub use crate::client::{LockedNote, Note};

/// The settlement receiver of the pool tests: a sub-call stub, see [`seed_pool`].
pub const RECEIVER: Address = Address::new([0x5e; 20]);

/// The entity that the pool tests settle at [`RECEIVER`].
pub const ENTITY_ID: U256 = U256::from_limbs([7, 0, 0, 0]);

/// Stubs every sub-call to succeed with empty data, and [`RECEIVER`] to answer the
/// ERC-165 probe with `true`.
pub fn stub_receiver(provider: &mut HashMapStorageProvider) {
    provider.enable_sub_call_stub();
    provider.stub_sub_call_at_selector(
        RECEIVER,
        IERC165::supportsInterfaceCall::SELECTOR,
        U256::ONE.to_be_bytes::<32>().into(),
    );
}

/// Makes the next settlement see the receiver pull exactly `amount` of `asset`.
/// The pool reads its balance as `amount` before the call and as zero after it.
pub fn stub_settlement_pull(provider: &mut HashMapStorageProvider, asset: Address, amount: U256) {
    provider.stub_sub_call_sequence_at_selector(
        asset,
        IERC20::balanceOfCall::SELECTOR,
        [amount, U256::ZERO].map(|balance| balance.to_be_bytes::<32>().into()),
    );
}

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

/// Seed an initialized pool holding exactly `leaves`, mirroring what a
/// sequence of deposits would have produced. The function bypasses `deposit`
/// because the in-memory storage cannot serve its ERC20/VaultRouter sub-calls.
///
/// It also stubs the sub-calls of a settlement at [`RECEIVER`], which answers
/// the ERC-165 probe with `true`. Every other call succeeds and returns empty
/// data. [`stub_settlement_pull`] makes the receiver appear to pull the spend.
pub fn seed_pool(provider: &mut HashMapStorageProvider, chain_id: u64, leaves: &[Field]) {
    stub_receiver(provider);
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

/// One deposited note plus a spend proof over it. This is everything a
/// consuming module needs to exercise a spend. The module does not need to know
/// how to build notes.
pub struct SpendFixture {
    /// The leaf to seed into the pool via [`seed_pool`] before spending.
    pub commitment: Field,
    /// Combined public-inputs-plus-proof bytes of the spend.
    pub proof: Vec<u8>,
    /// The statement the proof carries.
    pub public: PublicInputs,
    /// The tree that gives the membership path.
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
