//! One offer issues one encrypted Nod: its nominal, its load and its terms.

#![deny(clippy::float_arithmetic)]

use alloy_primitives::{Address, U256};
use outbe_core_common::nod_encryption::{EncryptedNodGroupLoadV1, EncryptedNodV1, NodTermsV1};
use outbe_core_common::series_id::SeriesId;
use outbe_tee::resident::StateKeyHandle;
use serde::{Deserialize, Serialize};

use super::compute::{compute_nominal, parse_canonical_amount};
use super::errors::{display_text, OfferError, OfferResult, ProcessError};
use super::protocol::{EncryptedOffer, OfferZkExpectedHashes};
use super::zk_claim::derive_expected_hashes;
use super::{open_offer, OfferKeyMaterial};
use crate::constants::LOAD_RATE_PCT;
use outbe_core_common::confidential_tee::ComputeError;

/// An offer and the public terms its Nod gets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueNodAtOfferRequestV1 {
    pub chain_id: u64,
    pub offer: EncryptedOffer,
    /// Emission day of the series, `YYYYMMDD`.
    pub emission_day: u32,
    /// 24-hour VWAP of the reference currency at the offer hour.
    pub entry_price_minor: U256,
    /// The Metadosis limit of the emission day: the loads of its Nods never sum above it.
    pub metadosis_limit_minor: U256,
    /// The load sum of the Nods of the offer's Worldwide Day so far, none before its first Nod.
    pub day_load: Option<EncryptedNodGroupLoadV1>,
}

/// Outcome of one offer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodAtOfferStatusV1 {
    Issued,
    /// The load rounds down to zero minor units.
    LoadBelowOneMinorUnit,
    /// The loads of the day already take its whole Metadosis limit.
    MetadosisLimitReached,
    Rejected {
        reason: String,
    },
}

/// Public result of one offer. Only an issued offer carries the Nod and the claims.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodAtOfferResultV1 {
    pub status: NodAtOfferStatusV1,
    pub nod: Option<EncryptedNodV1>,
    pub su_hashes: Vec<String>,
    pub wallet_addresses: Vec<String>,
    pub sra_addresses: Vec<String>,
    pub zk_expected_hashes: Option<OfferZkExpectedHashes>,
}

impl NodAtOfferResultV1 {
    fn refused(status: NodAtOfferStatusV1) -> Self {
        Self {
            status,
            nod: None,
            su_hashes: Vec::new(),
            wallet_addresses: Vec::new(),
            sra_addresses: Vec::new(),
            zk_expected_hashes: None,
        }
    }
}

/// `floor(nominal × 32 / 100)`, without overflow.
#[must_use]
pub fn nod_load_of(nominal: U256) -> U256 {
    let rate = U256::from(LOAD_RATE_PCT);
    let hundred = U256::from(100u64);
    (nominal / hundred) * rate + (nominal % hundred) * rate / hundred
}

/// The load sum of the Nods of the offer's Worldwide Day, read only from that day's own record.
fn day_load_sum(
    nod_state_key: &StateKeyHandle,
    request: &IssueNodAtOfferRequestV1,
) -> OfferResult<U256> {
    let Some(record) = &request.day_load else {
        return Ok(U256::ZERO);
    };
    if record.chain_id != request.chain_id
        || record.scope != crate::offers::worldwide_day_load_scope(request.offer.worldwide_day)
    {
        return Err(ProcessError::DayLoadMismatch.into());
    }
    crate::nod_encryption::read_nod_group_load(nod_state_key, record)
        .map_err(|err| ProcessError::DayLoadUnreadable(err).into())
}

/// The load of a Nod of `nominal`: 32% of it within the rest of the Metadosis limit of the day,
/// or the status that refuses the offer.
fn capped_load(
    nod_state_key: &StateKeyHandle,
    request: &IssueNodAtOfferRequestV1,
    nominal: U256,
) -> OfferResult<Result<U256, NodAtOfferStatusV1>> {
    let load = nod_load_of(nominal);
    if load.is_zero() {
        return Ok(Err(NodAtOfferStatusV1::LoadBelowOneMinorUnit));
    }
    let rest = request
        .metadosis_limit_minor
        .saturating_sub(day_load_sum(nod_state_key, request)?);
    if rest.is_zero() {
        return Ok(Err(NodAtOfferStatusV1::MetadosisLimitReached));
    }
    Ok(Ok(load.min(rest)))
}

/// Decrypt `request.offer`, price it and encrypt its Nod. A failed offer is not an error.
pub fn issue_nod_at_offer(
    key: &OfferKeyMaterial<'_>,
    nod_state_key: &StateKeyHandle,
    resident_chain_id: u64,
    request: &IssueNodAtOfferRequestV1,
) -> NodAtOfferResultV1 {
    issue(key, nod_state_key, resident_chain_id, request).unwrap_or_else(|err| {
        NodAtOfferResultV1::refused(NodAtOfferStatusV1::Rejected {
            reason: display_text(&err),
        })
    })
}

fn issue(
    key: &OfferKeyMaterial<'_>,
    nod_state_key: &StateKeyHandle,
    resident_chain_id: u64,
    request: &IssueNodAtOfferRequestV1,
) -> OfferResult<NodAtOfferResultV1> {
    let offer = &request.offer;
    if request.chain_id != resident_chain_id
        || offer
            .zk_context
            .as_ref()
            .is_some_and(|context| context.chain_id != resident_chain_id)
    {
        return Err(ProcessError::OfferProofChainMismatch.into());
    }
    let payload = open_offer(key, offer)?;
    let owner = payload
        .creator
        .parse::<Address>()
        .map_err(|_| OfferError::from(ProcessError::InvalidCreatorAddress))?;
    if owner != offer.owner {
        return Err(ProcessError::CreatorIsNotTheSender.into());
    }
    let amount = parse_canonical_amount(&payload.amount_base, &payload.amount_micro)?;
    if amount.amount_minor.is_zero() {
        return Err(ProcessError::AmountNotPositive.into());
    }
    let zk_expected_hashes = derive_expected_hashes(offer, &payload, &amount)?;
    let nominal = match compute_nominal(
        amount.amount_minor,
        offer.issuance_wwd_vwap_minor,
        offer.reference_wwd_vwap_minor,
        offer.reference_scurve_minor,
    ) {
        Ok((nominal, _)) => nominal,
        Err(ComputeError::NominalRoundsToZero) => U256::ZERO,
        Err(err) => return Err(err.into()),
    };
    let load = match capped_load(nod_state_key, request, nominal)? {
        Ok(load) => load,
        Err(status) => return Ok(NodAtOfferResultV1::refused(status)),
    };
    let series_id = SeriesId::for_pair(
        request.emission_day,
        offer.issuance_currency,
        offer.reference_currency,
    )
    .map_err(|_| ProcessError::InvalidSeries)?;
    let terms = NodTermsV1 {
        chain_id: request.chain_id,
        nod_id: outbe_core_common::nod_rules::derive_nod_id(series_id, owner),
        owner,
        emission_day: request.emission_day,
        entry_price_minor: request.entry_price_minor,
        issuance_currency: offer.issuance_currency,
        reference_currency: offer.reference_currency,
    };
    let nod = crate::nod_encryption::encrypt_nod(nod_state_key, terms, load, nominal)
        .map_err(ProcessError::NodEncryptionFailed)?;
    Ok(NodAtOfferResultV1 {
        status: NodAtOfferStatusV1::Issued,
        nod: Some(nod),
        su_hashes: payload.su_hashes,
        wallet_addresses: payload.wallet_addresses,
        sra_addresses: payload.sra_addresses,
        zk_expected_hashes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_is_32_percent_of_the_nominal_rounded_down() {
        assert_eq!(nod_load_of(U256::from(100u64)), U256::from(32u64));
        assert_eq!(nod_load_of(U256::from(3u64)), U256::ZERO);
        assert_eq!(nod_load_of(U256::from(4u64)), U256::ONE);
        assert_eq!(
            nod_load_of(U256::from(1_000_003u64)),
            U256::from(320_000u64)
        );
        assert_eq!(
            nod_load_of(U256::MAX),
            U256::MAX / U256::from(100u64) * U256::from(32u64) + U256::from(11u64)
        );
    }
}
