//! Atomic issue, settlement and forfeit of a Credis.
use crate::{
    errors::CredisFactoryError,
    precompile::ICredisFactory,
    schema::{CredisFactoryContract, CredisReservation},
    sol_ext::{IReferenceCurrency, IERC20},
    token,
};
use alloy_primitives::{Address, B256, U256};
use alloy_sol_types::SolCall;
use outbe_credis::runtime::effective_state;
use outbe_credis::{CredisContract, CredisState};
use outbe_paynote::api::SettlementDomain;
use outbe_paynote::errors::PayNoteError;

use crate::rules::{self, Forfeit, IssueCredisParams};
use outbe_credis::precompile::ICredis;
use outbe_primitives::{error::Result, storage::StorageHandle};
use outbe_system_common::addresses::{CREDIS_ADDRESS, CREDIS_FACTORY_ADDRESS};

/// The caller's live reservation. Returns it with the block time.
fn live_reservation(
    storage: &StorageHandle<'_>,
    caller: Address,
    reservation_id: U256,
) -> Result<(CredisReservation, u64)> {
    let r = CredisFactoryContract::new(storage.clone()).reservation(reservation_id)?;
    let now = storage.now_secs()?;
    let error = if r.owner != caller {
        CredisFactoryError::CredisReservationOwnerMismatch
    } else if now > r.expires_at {
        CredisFactoryError::CredisReservationExpired
    } else {
        return Ok((r, now));
    };
    Err(error.into())
}

/// Reject an asset whose decimals or currency changed after the reservation quoted it.
fn ensure_asset_metadata(storage: &StorageHandle<'_>, r: &CredisReservation) -> Result<()> {
    let decimals = storage.staticcall(r.asset, IERC20::decimalsCall {}.abi_encode().into())?;
    let decimals = IERC20::decimalsCall::abi_decode_returns_validate(&decimals)
        .map_err(|_| CredisFactoryError::AssetDecimalsUndecodable)?;
    let currency = storage.staticcall(
        r.asset,
        IReferenceCurrency::isoCodeCall {}.abi_encode().into(),
    )?;
    let currency = IReferenceCurrency::isoCodeCall::abi_decode_returns_validate(&currency)
        .map_err(|_| CredisFactoryError::AssetCurrencyUndecodable)?;
    if currency != r.issuance_currency || decimals != r.asset_decimals {
        return Err(CredisFactoryError::AssetMetadataChanged.into());
    }
    Ok(())
}

/// The owner issues the Credis of its reservation. `value` is the value of the command: the
/// collateral, exactly the COEN quantity of the reservation. The payable route has put it
/// into this factory, and the issue moves it to the Credis module. Every term, the call
/// terms included, comes from the reservation. The same step moves the payment to the
/// receiving account of the CCA, the COEN of the CCA to the owner and the amount of the
/// vault to the omnibus account.
pub fn issue_credis(
    storage: StorageHandle<'_>,
    caller: Address,
    reservation_id: U256,
    value: U256,
) -> Result<(U256, U256)> {
    storage.with_checkpoint(|| {
        let (r, now) = live_reservation(&storage, caller, reservation_id)?;
        let collateral_minor = r.collateral_minor;
        if value != collateral_minor {
            return Err(CredisFactoryError::CollateralValueMismatch {
                required: collateral_minor,
                sent: value,
            }
            .into());
        }
        outbe_ccaregistry::api::require_active_cca(&storage, r.cca)?;
        ensure_asset_metadata(&storage, &r)?;
        storage.transfer_balance(CREDIS_FACTORY_ADDRESS, CREDIS_ADDRESS, collateral_minor)?;
        let mut credis = CredisContract::new(storage.clone());
        let (id, newly_opened) = rules::issue_in_series(
            &mut credis,
            IssueCredisParams {
                owner: r.owner,
                cca: r.cca,
                asset: r.asset,
                asset_decimals: r.asset_decimals,
                issuance_currency: r.issuance_currency,
                reference_currency: r.reference_currency,
                policy_rate: r.policy_rate,
                amount_minor: r.amount_minor,
                entry_price_minor: r.entry_price_minor,
                collateral_minor,
                issued_at: now,
                series_id: r.series_id,
                sub_series: r.sub_series,
                call_start_day: r.call_start_day,
                call_price_minor: r.call_price_minor,
                call_window_seconds: r.call_window_seconds,
                call_threshold_seconds: r.call_threshold_seconds,
                call_notice_period_seconds: r.call_notice_period_seconds,
            },
        )?;
        let opened = credis.get_credis(id)?;
        CredisFactoryContract::new(storage.clone())
            .reservations
            .delete(reservation_id)?;
        // The payment comes from the escrow, or from the owner when the escrow holds none.
        if r.payer.is_zero() {
            token::transfer_from(&storage, r.asset, r.owner, r.cca_receiver, r.amount_minor)?;
        } else {
            token::transfer(&storage, r.asset, r.cca_receiver, r.amount_minor)?;
        }
        // The COEN of the CCA goes to the owner as ordinary funds.
        storage.transfer_balance(CREDIS_FACTORY_ADDRESS, r.owner, collateral_minor)?;
        token::transfer(&storage, r.asset, r.omnibus, r.amount_minor)?;
        if credis.get_credis(id)? != opened {
            return Err(CredisFactoryError::CredisChangedDuringIssuance.into());
        }
        crate::call::emit(
            &storage,
            &ICredisFactory::CredisReservationRedeemed {
                credisReservationId: reservation_id,
                owner: r.owner,
                credisId: id,
            },
        )?;
        if newly_opened {
            storage.emit_event(
                CREDIS_FACTORY_ADDRESS,
                alloy_sol_types::SolEvent::encode_log_data(&ICredisFactory::CredisSeriesOpened {
                    seriesId: opened.series_id.into(),
                    subSeriesId: u16::from(opened.sub_series),
                    issuanceCurrency: opened.issuance_currency,
                    referenceCurrency: opened.reference_currency,
                    entryPriceMinor: opened.entry_price_minor,
                    callPriceMinor: opened.call_price_minor,
                    callWindow: u64::from(opened.terms.call_window_seconds),
                    callThreshold: u64::from(opened.terms.call_threshold_seconds),
                    callNoticePeriod: u64::from(opened.terms.call_notice_period_seconds),
                }),
            )?;
        }
        storage.emit_event(
            CREDIS_ADDRESS,
            alloy_sol_types::SolEvent::encode_log_data(&ICredis::CredisIssued {
                credisId: id,
                owner: r.owner,
                seriesId: opened.series_id.into(),
                subSeriesId: u16::from(opened.sub_series),
                issuanceCurrency: opened.issuance_currency,
                referenceCurrency: opened.reference_currency,
                cca: r.cca,
                asset: r.asset,
                amountMinor: r.amount_minor,
                collateralMinor: collateral_minor,
                policyRate: opened.policy_rate,
            }),
        )?;
        Ok((id, r.amount_minor))
    })
}

/// A settlement quote: the full payoff, and the fee in it that is also the smallest payment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SettlementQuote {
    pub payoff_minor: U256,
    pub fee_minor: U256,
}

/// What paying `credis_id` off now takes: outstanding amount plus accrued fee.
/// Zero once it is Forfeited by its deadline. A deleted Credis has no record to quote.
pub fn quote_settlement(storage: &StorageHandle<'_>, credis_id: U256) -> Result<SettlementQuote> {
    let record = CredisContract::new(storage.clone()).get_credis(credis_id)?;
    let now = storage.now_secs()?;
    match effective_state(&record, now)? {
        CredisState::Settled | CredisState::Forfeited => Ok(SettlementQuote::default()),
        CredisState::Issued | CredisState::Called => {
            let fee_minor = CredisContract::accrued_fee(&record, now)?;
            let payoff_minor = record
                .outstanding_amount_minor
                .checked_add(fee_minor)
                .ok_or(CredisFactoryError::PayoffOverflow)?;
            Ok(SettlementQuote {
                payoff_minor,
                fee_minor,
            })
        }
    }
}

/// Collect payment first, then send the freed share of the collateral to the owner as native
/// COEN.
/// A zero `asset` pays in the asset of the Credis.
pub fn settle_credis(
    storage: StorageHandle<'_>,
    caller: Address,
    credis_id: U256,
    asset: Address,
    amount: U256,
) -> Result<(U256, U256)> {
    settle_with(
        &storage,
        credis_id,
        asset,
        amount,
        |before, paid_asset, repayment| {
            let payment = payment_in(&storage, before, paid_asset, repayment.amount_minor)?;
            outbe_vaultrouter::settlement::collect(&storage, caller, paid_asset, payment)?;
            Ok(())
        },
    )
}

/// Settle a Credis with a PayNote. The pool spends the note and routes the spent amount into
/// the reserve vault of its asset. The proof must bind this Credis, the note must be in the
/// asset of the Credis, and the spent amount must be exactly what the settlement takes: the
/// accrued fee plus a part of the outstanding amount, or all of it. Any address may relay
/// the proof.
///
/// NB: `settle_credis` accepts another asset while the asset of the Credis has no vault.
/// The pool routes a note only into a vault of its own asset, so this command does not.
pub fn settle_credis_with_paynote(
    storage: StorageHandle<'_>,
    credis_id: U256,
    paynote_proof: &[u8],
) -> Result<(U256, U256)> {
    storage.with_checkpoint(|| {
        let claim = outbe_paynote::api::redeem_pay_note(&storage, paynote_proof)?;
        let expected = outbe_paynote::api::settlement_context(
            SettlementDomain::Credis,
            B256::from(credis_id),
            U256::ONE,
            U256::ZERO,
        )?;
        if claim.context != expected {
            return Err(PayNoteError::ContextMismatch {
                expected,
                actual: claim.context,
            }
            .into());
        }
        let spent = claim.spend_amount;
        settle_with(
            &storage,
            credis_id,
            claim.asset,
            spent,
            |before, asset, repayment| {
                if asset != before.asset {
                    return Err(CredisFactoryError::SettlementAssetNotAllowed.into());
                }
                // The pool routed the whole spend into the vault, so none can go back.
                if repayment.amount_minor != spent {
                    return Err(PayNoteError::CostMismatch {
                        covered: spent,
                        required: repayment.amount_minor,
                    }
                    .into());
                }
                Ok(())
            },
        )
    })
}

/// One settlement of `credis_id` with `amount` as the maximum. `collect` moves the payment of
/// the repayment, or rejects it. Then the freed share of the collateral goes to the owner.
fn settle_with(
    storage: &StorageHandle<'_>,
    credis_id: U256,
    asset: Address,
    amount: U256,
    collect: impl FnOnce(&outbe_credis::CredisView, Address, &rules::Repayment) -> Result<()>,
) -> Result<(U256, U256)> {
    storage.with_checkpoint(|| {
        if amount.is_zero() {
            return Err(CredisFactoryError::InvalidAmount.into());
        }
        let mut credis = CredisContract::new(storage.clone());
        let before = credis.get_credis(credis_id)?;
        let paid_asset = if asset.is_zero() { before.asset } else { asset };
        let now = storage.now_secs()?;
        let repayment = rules::settle(&mut credis, credis_id, amount, now, paid_asset)?;
        if repayment.closed && rules::in_issue_block(&credis, &before)? {
            return Err(CredisFactoryError::CannotFullySettleInIssueBlock.into());
        }
        let after = live_record(&credis, credis_id)?;
        let released = freed_collateral(&before, after.as_ref(), &repayment)?;
        collect(&before, paid_asset, &repayment)?;
        if live_record(&credis, credis_id)? != after {
            return Err(CredisFactoryError::CredisChangedDuringPayment.into());
        }
        if !released.is_zero() {
            storage.transfer_balance(CREDIS_ADDRESS, before.owner, released)?;
        }
        Ok((repayment.settled_amount_minor, repayment.settled_fee_minor))
    })
}

/// The record of `credis_id`, or `None` once the full settlement deleted it.
fn live_record(
    credis: &CredisContract<'_>,
    credis_id: U256,
) -> Result<Option<outbe_credis::CredisView>> {
    if credis.credis_exists(credis_id)? {
        return Ok(Some(credis.get_credis(credis_id)?));
    }
    Ok(None)
}

/// The collateral the settlement freed, checked against the repayment.
fn freed_collateral(
    before: &outbe_credis::CredisView,
    after: Option<&outbe_credis::CredisView>,
    repayment: &rules::Repayment,
) -> Result<U256> {
    let outstanding = after.map_or(U256::ZERO, |record| record.outstanding_collateral_minor);
    let released = before
        .outstanding_collateral_minor
        .checked_sub(outstanding)
        .ok_or(CredisFactoryError::CollateralIncreased)?;
    if released != repayment.freed_collateral_minor {
        return Err(CredisFactoryError::CollateralReleaseMismatch.into());
    }
    Ok(released)
}

/// The payment of `amount_minor` (Credis asset units) in `paid_asset`. Another asset is
/// allowed only while the Credis asset has no vault, and it pays at par in its own units.
fn payment_in(
    storage: &StorageHandle<'_>,
    record: &outbe_credis::Credis,
    paid_asset: Address,
    amount_minor: U256,
) -> Result<U256> {
    if paid_asset == record.asset {
        return Ok(amount_minor);
    }
    let router = outbe_vaultrouter::VaultRouterContract::new(storage.clone());
    let allowed = router.first_vault(record.asset)?.is_none()
        && router.first_vault(paid_asset)?.is_some()
        && iso_code(storage, paid_asset)? == record.issuance_currency;
    if !allowed {
        return Err(CredisFactoryError::SettlementAssetNotAllowed.into());
    }
    outbe_core_common::settlement::floor_to_asset_units(
        amount_minor,
        U256::ONE,
        record.asset_decimals,
        decimals(storage, paid_asset)?,
    )
    .map_err(|_| CredisFactoryError::SettlementAssetNotAllowed.into())
}

fn decimals(storage: &StorageHandle<'_>, asset: Address) -> Result<u8> {
    let out = storage.staticcall(asset, IERC20::decimalsCall {}.abi_encode().into())?;
    IERC20::decimalsCall::abi_decode_returns_validate(&out)
        .map_err(|_| CredisFactoryError::AssetDecimalsUndecodable.into())
}

fn iso_code(storage: &StorageHandle<'_>, asset: Address) -> Result<u16> {
    let out = storage.staticcall(
        asset,
        IReferenceCurrency::isoCodeCall {}.abi_encode().into(),
    )?;
    IReferenceCurrency::isoCodeCall::abi_decode_returns_validate(&out)
        .map_err(|_| CredisFactoryError::AssetCurrencyUndecodable.into())
}

/// The owner forfeits an Issued or Called Credis.
pub fn forfeit_by_owner(
    storage: StorageHandle<'_>,
    caller: Address,
    credis_id: U256,
) -> Result<Forfeit> {
    burn_forfeited_collateral(storage, credis_id, |credis, record| {
        rules::validate_forfeit_by_owner(credis, record, caller)
    })
}

/// Burns only the outstanding collateral of this Credis from the Credis module and adds it to
/// the Promis Limit, together.
fn burn_forfeited_collateral(
    storage: StorageHandle<'_>,
    credis_id: U256,
    validate: impl FnOnce(&CredisContract<'_>, &outbe_credis::CredisView) -> Result<()>,
) -> Result<Forfeit> {
    storage.with_checkpoint(|| {
        let mut credis = CredisContract::new(storage.clone());
        let before = credis.get_credis(credis_id)?;
        validate(&credis, &before)?;
        if before.outstanding_amount_minor.is_zero() {
            return Err(CredisFactoryError::NothingOutstanding.into());
        }
        let outstanding = before.outstanding_collateral_minor;
        if !outstanding.is_zero() {
            outbe_promislimit::PromisLimitContract::new(storage.clone())
                .burn(outbe_promislimit::BurnSource::CredisCollateral, outstanding)?;
        }
        let forfeit = rules::delete_forfeited(&mut credis, before.record)?;
        if forfeit.forfeited_collateral_minor != outstanding || credis.credis_exists(credis_id)? {
            return Err(CredisFactoryError::ForfeitureCollateralMismatch.into());
        }
        Ok(forfeit)
    })
}
