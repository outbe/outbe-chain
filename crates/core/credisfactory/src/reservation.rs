//! The Credis reservation of a CCA: its quote, its escrow, its payment and its cancel.
//!
//! The factory holds the full escrow of a reservation: the amount of the vault, the COEN of
//! the CCA and the payment. The issue or a cancel deletes the reservation in one step.

use alloy_primitives::{Address, U256};
use alloy_sol_types::SolCall;
use outbe_credis::CredisContract;
use outbe_oracle::api::{self, current_vwap_24h_snapshot, vwap_24h};
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::addresses::{CREDIS_FACTORY_ADDRESS, VAULT_ROUTER_ADDRESS};
use outbe_system_common::time::first_full_day;
use outbe_system_common::{math::scaled_math::checked_quote, units::MAX_ASSET_DECIMALS};

use crate::call::emit;
use crate::errors::CredisFactoryError;
use crate::precompile::ICredisFactory;
use crate::schema::{CredisFactoryContract, CredisReservation};
use crate::sol_ext::{IReferenceCurrency, IERC20};
use crate::token;

/// How long a reservation can issue its Credis. After that, only a cancel ends it.
pub const RESERVATION_TTL_SECS: u64 = 15 * 60;

/// `createCredisReservation`: an active CCA fixes the terms of one Credis for `owner`. The
/// factory takes exactly the COEN quantity from `value` and returns the rest to the CCA. The
/// vault gives `amount` of `asset` into the escrow.
pub(crate) fn create_credis_reservation(
    storage: StorageHandle<'_>,
    caller: Address,
    call: ICredisFactory::createCredisReservationCall,
    value: U256,
) -> Result<U256> {
    let ICredisFactory::createCredisReservationCall {
        owner,
        asset,
        amountMinor: amount,
        referenceCurrency: reference_currency,
        ccaReceiver: cca_receiver,
        omnibus,
    } = call;
    storage.with_checkpoint(|| {
        outbe_ccaregistry::api::require_active_cca(&storage, caller)?;
        if [owner, asset, cca_receiver, omnibus]
            .iter()
            .any(|a| a.is_zero())
        {
            return Err(CredisFactoryError::ZeroAddress.into());
        }
        if amount.is_zero() {
            return Err(CredisFactoryError::InvalidAmount.into());
        }
        let expires_at = storage
            .now_secs()?
            .checked_add(RESERVATION_TTL_SECS)
            .ok_or(CredisFactoryError::TimestampOverflow)?;

        let mut reservation = quote(&storage, asset, amount, reference_currency)?;
        let collateral = reservation.collateral_minor;
        // The payable route has already credited `value` to the factory. The value is a
        // maximum: the price of the block decides the quantity.
        let rest =
            value
                .checked_sub(collateral)
                .ok_or(CredisFactoryError::CollateralValueTooLow {
                    required: collateral,
                    sent: value,
                })?;
        if !rest.is_zero() {
            storage.transfer_balance(CREDIS_FACTORY_ADDRESS, caller, rest)?;
        }
        // The router checks that the vault can give the amount.
        outbe_vaultrouter::api::withdraw(&storage, asset, amount, CREDIS_FACTORY_ADDRESS)?;

        let contract = CredisFactoryContract::new(storage.clone());
        reservation.id = contract.next_reservation_id()?;
        reservation.owner = owner;
        reservation.cca = caller;
        reservation.expires_at = expires_at;
        reservation.cca_receiver = cca_receiver;
        reservation.omnibus = omnibus;
        contract.reservations.create(&reservation)?;

        emit(
            &storage,
            &ICredisFactory::CredisReservationCreated {
                credisReservationId: reservation.id,
                owner,
                cca: caller,
                asset,
                amountMinor: amount,
                collateralMinor: collateral,
                expiresAt: expires_at,
            },
        )?;
        Ok(reservation.id)
    })
}

/// `fundCredisReservation`: the sender pays the payment of the reservation into the escrow,
/// ahead of the issue. One reservation takes one payment.
pub(crate) fn fund_credis_reservation(
    storage: StorageHandle<'_>,
    caller: Address,
    id: U256,
) -> Result<()> {
    storage.with_checkpoint(|| {
        let contract = CredisFactoryContract::new(storage.clone());
        let mut reservation = contract.reservation(id)?;
        if storage.now_secs()? > reservation.expires_at {
            return Err(CredisFactoryError::ReservationExpired.into());
        }
        if !reservation.payer.is_zero() {
            return Err(CredisFactoryError::ReservationAlreadyFunded.into());
        }
        reservation.payer = caller;
        contract.reservations.update(&reservation)?;
        token::pull_exact(
            &storage,
            reservation.asset,
            caller,
            reservation.amount_minor,
        )?;
        emit(
            &storage,
            &ICredisFactory::CredisReservationFunded {
                credisReservationId: id,
                payer: caller,
                asset: reservation.asset,
                amountMinor: reservation.amount_minor,
            },
        )
    })
}

/// `cancelCredisReservation`: the CCA ends its unused reservation at any time, and any address
/// after `expiresAt`. The COEN goes back to the CCA, the amount of the vault to the vault and
/// the payment to its payer, all or none.
pub(crate) fn cancel_credis_reservation(
    storage: StorageHandle<'_>,
    caller: Address,
    id: U256,
) -> Result<()> {
    storage.with_checkpoint(|| {
        let contract = CredisFactoryContract::new(storage.clone());
        let reservation = contract.reservation(id)?;
        if caller != reservation.cca && storage.now_secs()? <= reservation.expires_at {
            return Err(CredisFactoryError::NotReservationCca.into());
        }
        contract.reservations.delete(id)?;

        let (asset, amount) = (reservation.asset, reservation.amount_minor);
        storage.transfer_balance(
            CREDIS_FACTORY_ADDRESS,
            reservation.cca,
            reservation.collateral_minor,
        )?;
        // The router pulls exactly `amount` from the escrow, so no allowance stays.
        token::approve(&storage, asset, VAULT_ROUTER_ADDRESS, amount)?;
        outbe_vaultrouter::api::deposit_from(&storage, CREDIS_FACTORY_ADDRESS, asset, amount)?;
        if !reservation.payer.is_zero() {
            token::transfer(&storage, asset, reservation.payer, amount)?;
        }
        emit(
            &storage,
            &ICredisFactory::CredisReservationCanceled {
                credisReservationId: id,
                owner: reservation.owner,
                cca: reservation.cca,
                asset,
                amountMinor: amount,
                collateralMinor: reservation.collateral_minor,
            },
        )
    })
}

/// `getCredisReservation`: the reservation held under `id`, or a zeroed record when none.
pub fn credis_reservation_of(storage: &StorageHandle<'_>, id: U256) -> Result<CredisReservation> {
    let contract = CredisFactoryContract::new(storage.clone());
    Ok(contract.reservations.get(id)?.unwrap_or(CredisReservation {
        id,
        ..Default::default()
    }))
}

/// A token call to an address with no code would succeed and move nothing.
fn require_code(storage: &StorageHandle<'_>, token: Address) -> Result<()> {
    if storage.with_account_info(token, |info| Ok(info.is_empty_code_hash()))? {
        return Err(CredisFactoryError::InvalidAsset.into());
    }
    Ok(())
}

/// Quote once, ahead of each move of value. The issue never refreshes these terms.
fn quote(
    storage: &StorageHandle<'_>,
    asset: Address,
    amount: U256,
    reference_currency: u16,
) -> Result<CredisReservation> {
    require_code(storage, asset)?;
    let data = storage.staticcall(asset, IERC20::decimalsCall {}.abi_encode().into())?;
    let decimals = IERC20::decimalsCall::abi_decode_returns_validate(&data)
        .map_err(|_| CredisFactoryError::AssetDecimalsUndecodable)?;
    if decimals > MAX_ASSET_DECIMALS {
        return Err(CredisFactoryError::UnsupportedAssetDecimals.into());
    }
    let data = storage.staticcall(
        asset,
        IReferenceCurrency::isoCodeCall {}.abi_encode().into(),
    )?;
    let currency = IReferenceCurrency::isoCodeCall::abi_decode_returns_validate(&data)
        .map_err(|_| CredisFactoryError::AssetCurrencyUndecodable)?;
    api::check_reference_currency(reference_currency)?;
    // NB: Part 4.3 of the requirements uses the 15-minute VWAP, which the oracle does not have
    // yet. The COEN quantity and the entry price use the 24-hour VWAP.
    let snapshot = current_vwap_24h_snapshot(storage.clone())?;
    let valuation = vwap_24h(storage.clone(), currency, snapshot)?
        .filter(|v| !v.is_zero())
        .ok_or(CredisFactoryError::CollateralPriceUnavailable)?;
    let entry_price_minor = vwap_24h(storage.clone(), reference_currency, snapshot)?
        .filter(|v| !v.is_zero())
        .ok_or(CredisFactoryError::ReferencePriceUnavailable)?;
    let collateral_minor = checked_quote(amount, decimals, valuation)?;
    let call_terms = outbe_credis::config::read(storage)?;
    let now = storage.now_secs()?;
    let (policy_rate, published_at) = api::get_policy_rate(storage.clone(), currency)?;
    if now.saturating_sub(published_at) > u64::from(call_terms.max_policy_rate_age_seconds) {
        return Err(CredisFactoryError::PolicyRateTooOld.into());
    }
    let call_start_day = first_full_day(now).map_err(crate::rules::date_step_error)?;
    let series_id = CredisContract::series_of(now, currency, reference_currency)
        .map_err(|_| CredisFactoryError::AssetCurrencyUndecodable)?;
    Ok(CredisReservation {
        asset,
        amount_minor: amount,
        collateral_minor,
        snapshot_id: snapshot.to_u256(),
        entry_price_minor,
        call_price_minor: crate::rules::compute_call_price(
            entry_price_minor,
            call_terms.call_rate,
        )?,
        policy_rate,
        issuance_currency: currency,
        asset_decimals: decimals,
        reference_currency,
        series_id,
        sub_series: CredisContract::sub_series_of(now),
        call_start_day,
        call_window_seconds: call_terms.call_window_seconds,
        call_threshold_seconds: call_terms.call_threshold_seconds,
        call_notice_period_seconds: call_terms.call_notice_period_seconds,
        ..Default::default()
    })
}

impl From<CredisReservation> for ICredisFactory::CredisReservation {
    fn from(r: CredisReservation) -> Self {
        Self {
            cca: r.cca,
            owner: r.owner,
            asset: r.asset,
            amountMinor: r.amount_minor,
            collateralMinor: r.collateral_minor,
            issuanceCurrency: r.issuance_currency,
            referenceCurrency: r.reference_currency,
            entryPriceMinor: r.entry_price_minor,
            callPriceMinor: r.call_price_minor,
            policyRate: r.policy_rate,
            assetDecimals: r.asset_decimals,
            snapshotId: r.snapshot_id,
            seriesId: r.series_id.into(),
            subSeries: r.sub_series,
            ccaReceiver: r.cca_receiver,
            omnibus: r.omnibus,
            expiresAt: r.expires_at,
            payer: r.payer,
        }
    }
}
