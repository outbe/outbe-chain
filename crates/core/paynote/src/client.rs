//! Off-chain side of the PayNote pool: membership witnesses and transfer
//! announcements.
//!
//! Feed ordered `NewNote` commitments into the shared [`PayNoteTree`]. Callers validate
//! event indexes and compare its root with the pool before using a witness.
//!
//! A sender seals the details of a locked note with [`seal_announcement`]. A
//! recipient scans `NoteTransferred` events with [`open_announcement`].

use alloy_primitives::{Address, B256, U256};
use outbe_core_common::confidential_tee::{
    chacha20poly1305_decrypt, chacha20poly1305_encrypt, hkdf_sha256,
};
use outbe_system_common::addresses::PAYNOTE_ADDRESS;
use outbe_zk::codec::{field_from_b256, field_to_b256};
use outbe_zk::paynote_merge::{
    alloy::{PublicInputs, Witness},
    MAX_MERGE_INPUTS,
};
use outbe_zk::primitive::curve::{coords, mul_generator, Affine, Scalar};
use outbe_zk::primitive::exchange::shared;

use crate::Field;
use crate::{
    context::{ANNOUNCEMENT_KEY_LEN, ANNOUNCEMENT_METADATA_LEN},
    errors::PayNoteError,
    hash::{empty_leaf, paynote_domain, transfer_commitment, transfer_lock},
    precompile::IPayNote,
    schema::PAYNOTE_TREE_DEPTH,
    PayNoteTree,
};

/// What a recipient publishes in place of an address, in the style of an
/// ERC-5564 stealth meta-address:
/// `st:outbe:0x<chain id, 8 bytes><recipient key><view key x><view key y>`.
///
/// It names no account, so a payer learns nothing about the addresses the
/// recipient uses. The payer locks a note to `recipient_pk` and encrypts the
/// note details to `view_key` with [`seal_announcement`]. The pool publishes
/// them, so the two parties need no channel of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiverBundle {
    /// The chain the recipient accepts notes on.
    pub chain_id: u64,
    /// The `note_sn` of a key the recipient holds. A transfer lock names it.
    pub recipient_pk: Field,
    /// Grumpkin public key that the note details are encrypted to.
    pub view_key: Affine,
}

const BUNDLE_PREFIX: &str = "st:outbe:0x";

impl ReceiverBundle {
    /// Read a bundle that a recipient published for `chain_id`.
    pub fn parse(text: &str, chain_id: u64) -> Result<Self, PayNoteError> {
        let invalid = |message: &str| PayNoteError::InvalidInput(message.into());
        let hex = text
            .strip_prefix(BUNDLE_PREFIX)
            .ok_or_else(|| invalid("receiver bundle must start with st:outbe:0x"))?;
        let bytes: [u8; 104] = alloy_primitives::hex::decode(hex)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| invalid("receiver bundle must hold 104 hex-encoded bytes"))?;
        let (chain, words) = bytes.split_at(8);
        if chain != chain_id.to_be_bytes() {
            return Err(invalid("receiver bundle is for another chain"));
        }
        let word = |index: usize| {
            field_from_b256(&B256::from_slice(&words[index * 32..][..32]))
                .map_err(|_| invalid("receiver bundle holds a non-canonical field"))
        };
        let (recipient_pk, view_key) = (word(0)?, Affine::new_unchecked(word(1)?, word(2)?));
        if recipient_pk == Field::from(0) {
            return Err(invalid("receiver bundle has a zero recipient key"));
        }
        // Grumpkin has cofactor one, so a point on the curve is in the group.
        if !view_key.is_on_curve() {
            return Err(invalid("receiver bundle view key is not on the curve"));
        }
        Ok(Self {
            chain_id,
            recipient_pk,
            view_key,
        })
    }
}

impl core::fmt::Display for ReceiverBundle {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let (x, y) = coords(&self.view_key).map_err(|_| core::fmt::Error)?;
        write!(f, "{BUNDLE_PREFIX}{:016x}", self.chain_id)?;
        for field in [self.recipient_pk, x, y] {
            let word = field_to_b256(&field).map_err(|_| core::fmt::Error)?;
            write!(f, "{}", alloy_primitives::hex::encode(word))?;
        }
        Ok(())
    }
}

/// What the recipient of a locked note needs to resolve it, besides the asset
/// and the deadline that `NoteTransferred` already publishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransferDetails {
    pub amount: U256,
    /// The sender's refund serial. The recipient declines into it.
    pub sender_serial: Field,
    /// The sender's nonce. It blinds the lock and keys the nullifier.
    pub rho: Field,
}

/// The two values `IPayNote.transfer` publishes beside the proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Announcement {
    /// The sender's one-time Grumpkin public key, `x || y`.
    pub ephemeral_pub_key: Vec<u8>,
    /// The view tag, then the encrypted [`TransferDetails`].
    pub metadata: Vec<u8>,
}

const VIEW_TAG_INFO: &[u8] = b"outbe/paynote/announcement/tag/v1";
const MEMO_KEY_INFO: &[u8] = b"outbe/paynote/announcement/key/v1";
/// The memo key is derived per locked note and used once, so the nonce is fixed.
const MEMO_NONCE: [u8; 12] = [0; 12];

/// The view tag and the memo key that both parties derive from the shared
/// secret, as in ERC-5564. The key also depends on the locked commitment, so
/// no two notes share one.
fn announcement_keys(
    secret: &Scalar,
    public: &Affine,
    locked_commitment: &B256,
) -> Result<(u8, [u8; 32]), PayNoteError> {
    let invalid = |message: &str| PayNoteError::InvalidInput(message.into());
    let shared = shared(secret, public)
        .ok()
        .and_then(|x| field_to_b256(&x).ok())
        .ok_or_else(|| invalid("announcement shared secret is not a curve point"))?;
    let derive = |salt: &[u8], info| {
        hkdf_sha256(salt, shared.as_slice(), info)
            .map_err(|_| invalid("announcement key derivation failed"))
    };
    Ok((
        derive(&[], VIEW_TAG_INFO)?[0],
        derive(locked_commitment.as_slice(), MEMO_KEY_INFO)?,
    ))
}

/// Encrypt the details of the note `locked_commitment` to the recipient's view
/// key. `ephemeral` must be a fresh secret for each transfer.
///
/// Bind the result in the transfer proof with
/// [`crate::context::transfer_context`].
pub fn seal_announcement(
    bundle: &ReceiverBundle,
    ephemeral: &Scalar,
    locked_commitment: B256,
    details: &TransferDetails,
) -> Result<Announcement, PayNoteError> {
    let invalid = |message: &str| PayNoteError::InvalidInput(message.into());
    let word = |field: &Field| field_to_b256(field).map_err(|_| PayNoteError::Hash);
    let (x, y) = coords(&Affine::from(mul_generator(ephemeral)))
        .map_err(|_| invalid("announcement ephemeral key must be non-zero"))?;
    let ephemeral_pub_key = [word(&x)?, word(&y)?].concat();
    let (view_tag, key) = announcement_keys(ephemeral, &bundle.view_key, &locked_commitment)?;
    let memo = [
        B256::from(details.amount),
        word(&details.sender_serial)?,
        word(&details.rho)?,
    ]
    .concat();
    let mut metadata = vec![view_tag];
    metadata.extend(
        chacha20poly1305_encrypt(&key, &MEMO_NONCE, &memo)
            .map_err(|_| invalid("announcement encryption failed"))?,
    );
    Ok(Announcement {
        ephemeral_pub_key,
        metadata,
    })
}

/// Try to open the announcement of one `NoteTransferred` event as the holder of
/// `view_secret`. Returns the note details only if the note is locked to
/// `recipient_pk`.
///
/// `None` means the note is for someone else or its announcement is malformed.
/// A returned note is one the recipient can resolve: the details recompute the
/// locked commitment of the event. The caller still checks that the event comes
/// from the pool.
pub fn open_announcement(
    view_secret: &Scalar,
    recipient_pk: Field,
    chain_id: u64,
    event: &IPayNote::NoteTransferred,
) -> Option<TransferDetails> {
    if event.ephemeralPubKey.len() != ANNOUNCEMENT_KEY_LEN
        || event.metadata.len() != ANNOUNCEMENT_METADATA_LEN
    {
        return None;
    }
    let field = |bytes: &[u8]| field_from_b256(&B256::from_slice(bytes)).ok();
    let (x, y) = event.ephemeralPubKey.split_at(32);
    let ephemeral = Affine::new_unchecked(field(x)?, field(y)?);
    // Grumpkin has cofactor one, so a point on the curve is in the group.
    if !ephemeral.is_on_curve() {
        return None;
    }
    let (view_tag, key) =
        announcement_keys(view_secret, &ephemeral, &event.lockedCommitment).ok()?;
    let (tag, sealed) = event.metadata.split_first()?;
    if *tag != view_tag {
        return None;
    }
    let memo = chacha20poly1305_decrypt(&key, &MEMO_NONCE, sealed).ok()?;
    if memo.len() != 96 {
        return None;
    }
    let details = TransferDetails {
        amount: U256::from_be_slice(&memo[..32]),
        sender_serial: field(&memo[32..64])?,
        rho: field(&memo[64..])?,
    };
    let lock = transfer_lock(recipient_pk, details.sender_serial, details.rho).ok()?;
    let commitment =
        transfer_commitment(chain_id, lock, event.deadline, event.asset, details.amount).ok()?;
    (field_to_b256(&commitment).ok()? == event.lockedCommitment).then_some(details)
}

/// Start a PayNote tree with the chain-specific empty leaf.
pub fn new_tree(chain_id: u64) -> Result<PayNoteTree, PayNoteError> {
    PayNoteTree::new(
        paynote_domain(),
        empty_leaf(chain_id).map_err(|_| PayNoteError::Hash)?,
        PAYNOTE_TREE_DEPTH,
    )
    .map_err(|error| PayNoteError::InvalidInput(error.to_string()))
}

/// Find a deposited commitment and return its circuit index and siblings.
pub fn witness(
    tree: &PayNoteTree,
    commitment: Field,
) -> Result<(u32, [Field; PAYNOTE_TREE_DEPTH]), PayNoteError> {
    if tree.depth() != PAYNOTE_TREE_DEPTH {
        return Err(PayNoteError::InvalidInput(
            "wrong PayNote tree depth".into(),
        ));
    }
    let position = tree
        .leaves()
        .iter()
        .position(|leaf| *leaf == commitment)
        .ok_or_else(|| {
            PayNoteError::InvalidInput(
                "note commitment is not on-chain; deposit or change is not yet confirmed".into(),
            )
        })?;
    // The depth-32 circuit uses u32 positions. Do not truncate generic IMT indices.
    let index = u32::try_from(position).map_err(|_| PayNoteError::TreeFull)?;
    let path = tree
        .inclusion_path(u64::from(index))
        .map_err(|error| PayNoteError::InvalidInput(error.to_string()))?;
    if path.domain != paynote_domain()
        || path
            .root(commitment)
            .map_err(|error| PayNoteError::InvalidInput(error.to_string()))?
            != tree.root()
    {
        return Err(PayNoteError::InvalidInput(
            "Merkle path root mismatch".into(),
        ));
    }
    let siblings = path
        .siblings
        .try_into()
        .map_err(|_| PayNoteError::InvalidInput("wrong PayNote path depth".into()))?;
    Ok((index, siblings))
}

/// Build the fixed-capacity merge witness from private `(amount, spend_key)`
/// pairs. All notes must belong to this tree, chain and exact asset. Amounts
/// stay in the witness. The public statement contains only their commitments'
/// canonical nullifiers. The caller must save the fresh output key durably.
pub fn merge_witness(
    tree: &PayNoteTree,
    chain_id: u64,
    asset: Address,
    inputs: &[(U256, B256)],
    output_spend_key: B256,
) -> Result<(PublicInputs, Witness), PayNoteError> {
    use crate::hash::{note_commitment, note_nullifier, note_sn};
    let invalid = |message: &str| PayNoteError::InvalidInput(message.into());
    let field = |word: &B256| {
        field_from_b256(word).map_err(|_| invalid("spend key is not a canonical field"))
    };
    let word = |value: &Field| field_to_b256(value).map_err(|_| PayNoteError::Hash);
    if !(2..=MAX_MERGE_INPUTS).contains(&inputs.len()) {
        return Err(invalid("merge requires 2..4 inputs"));
    }
    if output_spend_key.is_zero() || inputs.iter().any(|(_, key)| *key == output_spend_key) {
        return Err(invalid("merge output key must be fresh and nonzero"));
    }
    let output_key = field(&output_spend_key)?;
    let mut witness = Witness {
        note_amounts: [U256::ZERO; MAX_MERGE_INPUTS],
        note_spend_keys: [B256::ZERO; MAX_MERGE_INPUTS],
        leaf_indices: [0; MAX_MERGE_INPUTS],
        auth_paths: [[B256::ZERO; PAYNOTE_TREE_DEPTH]; MAX_MERGE_INPUTS],
        output_spend_key,
    };
    let mut public = PublicInputs {
        chain_id,
        pool: PAYNOTE_ADDRESS,
        root: word(&tree.root())?,
        // The input count is at most the fixed four-slot proof capacity.
        input_count: u32::try_from(inputs.len()).map_err(|_| invalid("too many merge inputs"))?,
        asset,
        nullifiers: [B256::ZERO; MAX_MERGE_INPUTS],
        output_commitment: B256::ZERO,
    };
    let mut total = U256::ZERO;
    let mut commitments = Vec::with_capacity(inputs.len());
    for (i, &(amount, key_word)) in inputs.iter().enumerate() {
        if amount.is_zero() || key_word.is_zero() {
            return Err(invalid("merge input amount and key must be nonzero"));
        }
        total = total
            .checked_add(amount)
            .ok_or_else(|| invalid("merge amount overflow"))?;
        let key = field(&key_word)?;
        let serial = note_sn(key).map_err(|_| PayNoteError::Hash)?;
        let commitment =
            note_commitment(chain_id, serial, asset, amount).map_err(|_| PayNoteError::Hash)?;
        let nullifier = note_nullifier(commitment, key).map_err(|_| PayNoteError::Hash)?;
        if serial == Field::from(0)
            || commitment == Field::from(0)
            || nullifier == Field::from(0)
            || commitments.contains(&commitment)
            || public.nullifiers[..i].contains(&word(&nullifier)?)
        {
            return Err(invalid("merge input is zero or duplicated"));
        }
        commitments.push(commitment);
        let (index, path) = self::witness(tree, commitment)?;
        witness.note_amounts[i] = amount;
        witness.note_spend_keys[i] = key_word;
        witness.leaf_indices[i] = index;
        for (target, sibling) in witness.auth_paths[i].iter_mut().zip(path) {
            *target = word(&sibling)?;
        }
        public.nullifiers[i] = word(&nullifier)?;
    }
    let serial = note_sn(output_key).map_err(|_| PayNoteError::Hash)?;
    let output = note_commitment(chain_id, serial, asset, total).map_err(|_| PayNoteError::Hash)?;
    let nullifier = note_nullifier(output, output_key).map_err(|_| PayNoteError::Hash)?;
    if serial == Field::from(0)
        || output == Field::from(0)
        || nullifier == Field::from(0)
        || tree.leaves().contains(&output)
    {
        return Err(invalid("merge output is zero or already in the tree"));
    }
    public.output_commitment = word(&output)?;
    Ok((public, witness))
}
