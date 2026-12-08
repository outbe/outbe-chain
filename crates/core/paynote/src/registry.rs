//! Rules of the PayNote handle registry that the pool and its clients share.
//! The rules cover the handle format, the receiver key checks and the signed
//! message.
//!
//! The state transition lives in [`crate::runtime::set_pay_note_receiver`].

use alloy_primitives::{keccak256, Address, B256, U256};
use alloy_sol_types::{sol, Eip712Domain, SolStruct};
use k256::ecdsa::{RecoveryId, Signature, SigningKey, VerifyingKey};
use outbe_system_common::addresses::PAYNOTE_ADDRESS;
use outbe_zk::codec::field_from_b256;
use outbe_zk::primitive::curve::Affine;

use crate::errors::PayNoteError;
use crate::Field;

/// Bounds of a handle, in bytes. A handle is ASCII, so these are characters too.
pub const HANDLE_MIN_LEN: usize = 3;
pub const HANDLE_MAX_LEN: usize = 32;

/// `r || s || v`.
pub const SIGNATURE_LEN: usize = 65;

sol! {
    /// The EIP-712 message the owner of a handle signs for each change.
    struct SetPayNoteReceiver {
        string handle;
        bytes32 recipientPk;
        bytes32 viewX;
        bytes32 viewY;
        address newOwner;
        uint64 nonce;
    }
}

fn invalid(message: &str) -> PayNoteError {
    PayNoteError::InvalidInput(message.into())
}

/// The storage key of `handle`, or an error if the handle is malformed.
///
/// A handle may contain only lowercase ASCII letters, digits, `.`, `-` and `_`.
/// Thus two handles that look the same are the same bytes.
pub fn handle_key(handle: &str) -> Result<B256, PayNoteError> {
    let allowed = |byte: &u8| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_');
    if !(HANDLE_MIN_LEN..=HANDLE_MAX_LEN).contains(&handle.len())
        || !handle.as_bytes().iter().all(allowed)
    {
        return Err(invalid(
            "handle must be 3 to 32 characters from a-z, 0-9, '.', '-' and '_'",
        ));
    }
    Ok(keccak256(handle))
}

/// Checks the keys of a receiver: canonical field words, a non-zero recipient
/// key and a view key on the Grumpkin curve.
pub fn receiver_keys(
    recipient_pk: &B256,
    view_x: &B256,
    view_y: &B256,
) -> Result<(Field, Affine), PayNoteError> {
    let field = |word: &B256| {
        field_from_b256(word).map_err(|_| invalid("receiver key is not a canonical field"))
    };
    let (recipient_pk, view_key) = (
        field(recipient_pk)?,
        Affine::new_unchecked(field(view_x)?, field(view_y)?),
    );
    if recipient_pk == Field::from(0) {
        return Err(invalid("receiver has a zero recipient key"));
    }
    // Grumpkin has cofactor one, so a point on the curve is in the group.
    if !view_key.is_on_curve() {
        return Err(invalid("receiver view key is not on the curve"));
    }
    Ok((recipient_pk, view_key))
}

/// The digest the owner signs to set `keys` (`recipientPk`, `viewX`, `viewY`)
/// for `handle`. `nonce` is the current nonce of the handle.
pub fn set_pay_note_receiver_digest(
    chain_id: u64,
    handle: &str,
    keys: [B256; 3],
    new_owner: Address,
    nonce: u64,
) -> B256 {
    let domain = Eip712Domain::new(
        Some("PayNoteRegistry".into()),
        Some("1".into()),
        Some(U256::from(chain_id)),
        Some(PAYNOTE_ADDRESS),
        None,
    );
    SetPayNoteReceiver {
        handle: handle.into(),
        recipientPk: keys[0],
        viewX: keys[1],
        viewY: keys[2],
        newOwner: new_owner,
        nonce,
    }
    .eip712_signing_hash(&domain)
}

fn address_of(key: &VerifyingKey) -> Address {
    let point = key.to_encoded_point(false);
    // The first byte of an uncompressed point is the 0x04 tag.
    Address::from_slice(&keccak256(&point.as_bytes()[1..])[12..])
}

/// The address whose key signed `digest`. Rejects a signature that is not
/// 65 bytes `r || s || v` with `v` 27 or 28 and a low `s`.
pub fn recover_signer(digest: &B256, signature: &[u8]) -> Result<Address, PayNoteError> {
    let bad = || invalid("receiver signature is invalid");
    let (rs, v) = match signature.split_at_checked(SIGNATURE_LEN - 1) {
        Some((rs, [v @ (27 | 28)])) => (rs, *v),
        _ => return Err(bad()),
    };
    let recovery_id = RecoveryId::from_byte(v - 27).ok_or_else(bad)?;
    let signature = Signature::from_slice(rs).map_err(|_| bad())?;
    if signature.normalize_s().is_some() {
        return Err(bad());
    }
    VerifyingKey::recover_from_prehash(digest.as_slice(), &signature, recovery_id)
        .map(|key| address_of(&key))
        .map_err(|_| bad())
}

/// The owner address of the secp256k1 secret `owner_key`.
pub fn owner_address(owner_key: &B256) -> Result<Address, PayNoteError> {
    SigningKey::from_slice(owner_key.as_slice())
        .map(|key| address_of(key.verifying_key()))
        .map_err(|_| invalid("owner key is not a secp256k1 secret"))
}

/// Signs `digest` with `owner_key`, in the form [`recover_signer`] accepts.
pub fn sign(digest: &B256, owner_key: &B256) -> Result<Vec<u8>, PayNoteError> {
    let key = SigningKey::from_slice(owner_key.as_slice())
        .map_err(|_| invalid("owner key is not a secp256k1 secret"))?;
    let (signature, recovery_id) = key
        .sign_prehash_recoverable(digest.as_slice())
        .map_err(|_| invalid("owner key cannot sign"))?;
    let mut bytes = signature.to_vec();
    bytes.push(27 + recovery_id.to_byte());
    Ok(bytes)
}
