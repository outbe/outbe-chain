//! Statement bound into a PayNote proof: a settlement, a withdrawal or a
//! transfer announcement.
//!
//! The circuits treat `context` as an opaque non-zero field. This module is the
//! only place that defines what that field means. For a spend, the field is the
//! canonical BN254 element of `keccak256(domain || target || units || snapshot)`.
//! For a transfer, it is that of `keccak256(domain || ephemeral key || metadata)`.

use alloy_primitives::{keccak256, Address, B256, U256};
use ark_ff::Zero;
use outbe_primitives::error::{PrecompileError, Result};
use outbe_zk::codec::{self, field_from_b256, field_from_be_bytes};

use crate::errors::PayNoteError;

/// Which product a spend proof is allowed to settle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SettlementDomain {
    Nod = 1,
    Gem = 2,
    Intex = 3,
}

/// One owner's units of an Intex series, `keccak256(abi.encodePacked(bytes14 seriesId,
/// address owner))`. A series has many owners, so the series alone names no one's units.
pub fn intex_holding_target(series_id: &[u8; 14], owner: Address) -> B256 {
    let mut preimage = [0u8; 34];
    preimage[..14].copy_from_slice(series_id);
    preimage[14..].copy_from_slice(owner.as_slice());
    keccak256(preimage)
}

/// Domain byte of a withdrawal. It is distinct from every [`SettlementDomain`],
/// so a settlement proof is never a withdrawal proof, nor the reverse.
const WITHDRAW_DOMAIN: u8 = 4;

fn domain_byte(domain: SettlementDomain) -> u8 {
    match domain {
        SettlementDomain::Nod => 1,
        SettlementDomain::Gem => 2,
        SettlementDomain::Intex => 3,
    }
}

/// Canonical context word for one settlement.
///
/// `target` is the nod or gem id as 32 big-endian bytes, or an Intex holding from
/// [`intex_holding_target`]. `units` is 1 for a nod or gem and the selected amount
/// for an Intex holding. `snapshot` is the quote's VWAP id, or zero on the
/// reference rail.
///
/// A reduction that lands on zero is a prove-time error. The circuit rejects it,
/// so a caller must not attempt to bind that statement.
pub fn settlement_context(
    domain: SettlementDomain,
    target: B256,
    units: U256,
    snapshot: U256,
) -> Result<B256> {
    context_word(domain_byte(domain), target, units, snapshot)
}

/// Canonical context word for a withdrawal to `recipient`: domain 4, the
/// recipient left-padded to 32 bytes as the target, zero units and snapshot.
/// The proof already binds the asset and the amount as public inputs.
pub fn withdraw_context(recipient: Address) -> Result<B256> {
    context_word(
        WITHDRAW_DOMAIN,
        recipient.into_word(),
        U256::ZERO,
        U256::ZERO,
    )
}

/// Domain byte of the collateral of a Credis. It is no [`SettlementDomain`], so
/// no settlement accepts such a proof.
const CREDIS_COLLATERAL_DOMAIN: u8 = 6;

/// Canonical context word for the collateral of the Credis of one reservation:
/// domain 6, the reservation id as the target, the collateral as the units and
/// a zero snapshot. A proof for one reservation backs no other.
pub fn credis_collateral_context(reservation_id: U256, collateral_minor: U256) -> Result<B256> {
    context_word(
        CREDIS_COLLATERAL_DOMAIN,
        B256::from(reservation_id),
        collateral_minor,
        U256::ZERO,
    )
}

/// Domain byte of a transfer announcement, distinct from every spend domain.
const TRANSFER_DOMAIN: u8 = 5;

/// Length of the ephemeral public key of an announcement: Grumpkin `x || y`.
pub const ANNOUNCEMENT_KEY_LEN: usize = 64;

/// Length of the KYC commitment that ends the metadata of an announcement.
pub const ANNOUNCEMENT_KYC_LEN: usize = 32;

/// Length of the metadata of an announcement: the view tag, the 96-byte
/// encrypted note details, the 16-byte authentication tag and the KYC
/// commitment in the clear.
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
/// the `kycProof` argument of `transfer`. Once the KYC circuit exists, a
/// non-zero commitment must require a proof there. That proof will expose the same
/// commitment and bind the transfer's public nullifier, which shows that the
/// holder of the registered identity is the one who spends the note.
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

    fn word(byte: u8) -> B256 {
        B256::from(U256::from(byte))
    }

    #[test]
    fn context_is_keccak_reduced_into_a_canonical_field() {
        let nod =
            settlement_context(SettlementDomain::Nod, word(0x11), U256::ONE, U256::ZERO).unwrap();
        assert_eq!(
            nod,
            B256::from(alloy_primitives::hex!(
                "0bf6bb50d4732574255428c9866829f136b25b93d46ac49c0206ce5f94297742"
            ))
        );

        let snapshot = U256::from_be_bytes(alloy_primitives::hex!(
            "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20"
        ));
        let gem =
            settlement_context(SettlementDomain::Gem, word(0x22), U256::ONE, snapshot).unwrap();
        assert_eq!(
            gem,
            B256::from(alloy_primitives::hex!(
                "09dc3b5852005bdecf313136d31d59cf27e5c6a69b8b6ef2ab345a1d75c219d5"
            ))
        );

        let series = *b"20260212-TRY-U";
        let intex = settlement_context(
            SettlementDomain::Intex,
            intex_holding_target(&series, Address::repeat_byte(0x11)),
            U256::from(7u64),
            U256::ZERO,
        )
        .unwrap();
        assert_eq!(
            intex,
            B256::from(alloy_primitives::hex!(
                "07e18d77ea9350ab0fbf2364d42dae5b1e94f52095d59cfde4203768b94ac30c"
            ))
        );
        assert_ne!(nod, gem);
        assert_ne!(nod, intex);
    }

    #[test]
    fn an_intex_holding_is_one_owner_of_one_series() {
        let series = *b"20260212-TRY-U";
        let alice = Address::repeat_byte(0x11);
        let holding = intex_holding_target(&series, alice);
        assert_eq!(
            holding,
            B256::from(alloy_primitives::hex!(
                "b223804dfc85ac8e666b4809ab0c62869c05aaf876089b738b890ef06994ee8f"
            ))
        );
        assert_ne!(
            holding,
            intex_holding_target(&series, Address::repeat_byte(0x22))
        );
        assert_ne!(holding, intex_holding_target(b"20260212-TRY-V", alice));
    }

    #[test]
    fn the_domain_byte_changes_the_word() {
        let target = intex_holding_target(b"20260212-TRY-U", Address::repeat_byte(0x11));
        let nod = settlement_context(SettlementDomain::Nod, target, U256::from(7u64), U256::ZERO)
            .unwrap();
        let intex = settlement_context(
            SettlementDomain::Intex,
            target,
            U256::from(7u64),
            U256::ZERO,
        )
        .unwrap();
        assert_ne!(nod, intex);
    }
}
