//! Statement bound into a PayNote proof: a settlement, a withdrawal or a
//! transfer announcement.
//!
//! The circuits treat `context` as an opaque non-zero field. This module is the
//! only place that defines what that field means. For a spend, the field is the
//! canonical BN254 element of `keccak256(domain || target || units || snapshot)`.
//! See [`settle_context`] and [`withdraw_context`] for what the three words hold.
//! For a transfer, the field is the canonical BN254 element of
//! `keccak256(domain || ephemeral key || metadata)`.

use alloy_primitives::{keccak256, Address, B256, U256};
use ark_ff::Zero;
use outbe_primitives::error::{PrecompileError, Result};
use outbe_zk::codec::{self, field_from_b256, field_from_be_bytes};

use crate::errors::PayNoteError;

/// Domain byte of a withdrawal. It is distinct from [`SETTLE_DOMAIN`], so a
/// settlement proof is never a withdrawal proof, nor the reverse.
const WITHDRAW_DOMAIN: u8 = 4;

/// Domain byte of a settlement at a receiver. 1, 2, 3 and 6 were the domains of
/// the per-factory settlements and stay unused.
const SETTLE_DOMAIN: u8 = 7;

/// Canonical context word for the settlement of entity `id` at `receiver` with
/// the extra arguments `data`. The preimage holds:
/// - domain 7.
/// - the receiver, left-padded to 32 bytes, as the target.
/// - `id` as the units.
/// - `keccak256(data)` as the snapshot.
///
/// The proof already binds the asset and the amount as public inputs.
///
/// A reduction that lands on zero is a prove-time error. The circuit rejects it,
/// so a caller must not attempt to bind that statement.
pub fn settle_context(receiver: Address, id: U256, data: &[u8]) -> Result<B256> {
    context_word(
        SETTLE_DOMAIN,
        receiver.into_word(),
        id,
        keccak256(data).into(),
    )
}

/// Canonical context word for a withdrawal to `recipient`. The preimage holds
/// domain 4, the recipient left-padded to 32 bytes as the target, and zero for
/// the units and the snapshot. The proof already binds the asset and the amount
/// as public inputs.
pub fn withdraw_context(recipient: Address) -> Result<B256> {
    context_word(
        WITHDRAW_DOMAIN,
        recipient.into_word(),
        U256::ZERO,
        U256::ZERO,
    )
}

/// Domain byte of a transfer announcement, distinct from every spend domain.
const TRANSFER_DOMAIN: u8 = 5;

/// Length of the ephemeral public key of an announcement: Grumpkin `x || y`.
pub const ANNOUNCEMENT_KEY_LEN: usize = 64;

/// Length of the KYC commitment that ends the metadata of an announcement.
pub const ANNOUNCEMENT_KYC_LEN: usize = 32;

/// Length of the metadata of an announcement. The metadata holds the view tag,
/// the 96-byte encrypted note details, the 16-byte authentication tag and the
/// KYC commitment in the clear.
pub const ANNOUNCEMENT_METADATA_LEN: usize = 1 + 96 + 16 + ANNOUNCEMENT_KYC_LEN;

/// Canonical context word for a transfer that publishes this announcement.
///
/// Both lengths are fixed, so the pool does bounded work on values it never
/// opens. The metadata ends with the sender's KYC commitment
/// ([`crate::hash::kyc_commitment`]): a canonical field word, or zero for a
/// transfer without KYC. The word is part of the preimage, so the transfer
/// proof binds it and nobody can replace it.
///
/// TODO: the pool does not verify a non-zero commitment yet, and it ignores
/// the `kycProof` argument of `transferPayNote`. Once the KYC circuit exists, a
/// non-zero commitment must require a proof there. That proof will expose the
/// same commitment and bind the public nullifier of the transfer. This shows
/// that the holder of the registered identity spends the note.
pub fn transfer_context(ephemeral_pub_key: &[u8], metadata: &[u8]) -> Result<B256> {
    if ephemeral_pub_key.len() != ANNOUNCEMENT_KEY_LEN
        || metadata.len() != ANNOUNCEMENT_METADATA_LEN
    {
        return Err(PayNoteError::InvalidInput(
            "transfer announcement must be a 64-byte key and 145 bytes of metadata".into(),
        )
        .into());
    }
    let kyc = &metadata[ANNOUNCEMENT_METADATA_LEN - ANNOUNCEMENT_KYC_LEN..];
    if field_from_b256(&B256::from_slice(kyc)).is_err() {
        return Err(PayNoteError::InvalidInput(
            "transfer KYC commitment is not a canonical field".into(),
        )
        .into());
    }
    let mut preimage = [0u8; 1 + ANNOUNCEMENT_KEY_LEN + ANNOUNCEMENT_METADATA_LEN];
    preimage[0] = TRANSFER_DOMAIN;
    preimage[1..=ANNOUNCEMENT_KEY_LEN].copy_from_slice(ephemeral_pub_key);
    preimage[1 + ANNOUNCEMENT_KEY_LEN..].copy_from_slice(metadata);
    reduce(keccak256(preimage))
}

fn context_word(domain: u8, target: B256, units: U256, snapshot: U256) -> Result<B256> {
    let mut preimage = [0u8; 97];
    preimage[0] = domain;
    preimage[1..33].copy_from_slice(target.as_slice());
    preimage[33..65].copy_from_slice(&units.to_be_bytes::<32>());
    preimage[65..97].copy_from_slice(&snapshot.to_be_bytes::<32>());
    reduce(keccak256(preimage))
}

fn reduce(hash: B256) -> Result<B256> {
    let reduced = field_from_be_bytes(hash.as_slice());
    if reduced.is_zero() {
        return Err(PayNoteError::InvalidInput("context collapses to zero".into()).into());
    }
    codec::field_to_b256(&reduced).map_err(|error| PrecompileError::Fatal(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settle_context_is_keccak_reduced_into_a_canonical_field() {
        let receiver = Address::repeat_byte(0x11);
        let preimage = [
            &[7u8][..],
            receiver.into_word().as_slice(),
            &U256::from(5u64).to_be_bytes::<32>(),
            keccak256(b"data").as_slice(),
        ]
        .concat();
        let word = settle_context(receiver, U256::from(5u64), b"data").unwrap();
        assert_eq!(word, reduce(keccak256(preimage)).unwrap());
        assert!(field_from_b256(&word).is_ok());

        // Each bound value changes the word. A withdrawal to the receiver gives
        // a different word too.
        for other in [
            settle_context(Address::repeat_byte(0x12), U256::from(5u64), b"data"),
            settle_context(receiver, U256::from(6u64), b"data"),
            settle_context(receiver, U256::from(5u64), b""),
            withdraw_context(receiver),
        ] {
            assert_ne!(word, other.unwrap());
        }
    }
}
