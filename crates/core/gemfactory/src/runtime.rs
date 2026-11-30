use alloy_primitives::{Address, B256, U256};
use alloy_sol_types::{SolCall, SolEvent};
use outbe_core_common::addresses::INTEX_NFT1155_ADDRESS;
use outbe_core_common::markup::marked_up;
use outbe_gem::precompile::IGem::{GemBurned, GemIssued, GemSettled};
use outbe_gem::{api as gem_api, CallTerms, GemAddParams, GemContract, GemParams, GemView};
use outbe_intex::{IntexState, SeriesId};
use outbe_oracle::api::{current_vwap_24h_snapshot, get_utc_day_vwap_for_iso, vwap_24h};
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::addresses::{AGENT_REWARD_ADDRESS, GEM_FACTORY_ADDRESS};
use outbe_system_common::stablecoin::iso_4217_alpha;

use outbe_core_common::pow;

use crate::errors::GemFactoryError;
use crate::precompile::IGemFactory::{
    GemFactoryPositionCreated, GemFactoryPositionRedeemed, GemSeriesOpened,
};
use crate::schema::{GemFactoryContract, GemFactoryPosition, GemIssueParams};
use crate::sol_ext::IIntexNFT1155;
use outbe_vaultrouter::settlement::{self, Currencies, SettlementCost, SettlementPayment};

/// Issues one reward gem priced at `entry_price`, with its call price on
/// `call_anchor_price_minor`. The caller resolves both at the hour of the issue.
pub fn issue_gem(storage: &StorageHandle<'_>, params: GemIssueParams) -> Result<U256> {
    let GemIssueParams {
        owner,
        promis_load_minor: promis_load,
        issuance_currency,
        reference_currency,
        entry_price_minor: entry_price,
        call_anchor_price_minor: call_anchor,
    } = params;
    if owner.is_zero() {
        return Err(GemFactoryError::InvalidOwner.into());
    }
    if entry_price.is_zero() || call_anchor.is_zero() {
        return Err(GemFactoryError::OracleUnavailable.into());
    }
    if promis_load.is_zero() {
        return Err(GemFactoryError::ZeroPromisLoad.into());
    }
    check_gem_currencies(issuance_currency, reference_currency)?;

    let issued_at = storage.now_secs()?;
    let params = GemAddParams {
        issuer: AGENT_REWARD_ADDRESS,
        owner,
        promis_load_minor: promis_load,
        entry_price_minor: entry_price,
        issuance_currency,
        reference_currency,
        issued_at,
        call_terms: None,
        at_market_price: true,
    };
    let gem_id = add_gem_with_call_anchor(storage, params, call_anchor)?;

    let factory = GemFactoryContract::new(storage.clone());
    let prev_total = factory.total_gems_issued.read()?;
    let new_total = prev_total
        .checked_add(U256::from(1))
        .ok_or(GemFactoryError::Overflow)?;
    factory.total_gems_issued.write(new_total)?;

    emit_gem_issued(storage, gem_id)?;

    Ok(gem_id)
}

/// Issues a gem whose call price marks up its own entry.
pub(crate) fn add_gem(storage: &StorageHandle<'_>, params: GemAddParams) -> Result<U256> {
    let call_anchor = params.entry_price_minor;
    add_gem_with_call_anchor(storage, params, call_anchor)
}

/// Issues a gem on the live profile: the group it opens seals the profile's call terms.
fn add_gem_with_call_anchor(
    storage: &StorageHandle<'_>,
    mut params: GemAddParams,
    call_anchor_price_minor: U256,
) -> Result<U256> {
    if params.owner.is_zero() {
        return Err(GemFactoryError::InvalidOwner.into());
    }
    params.call_terms = derived_call_terms(
        call_anchor_price_minor,
        params.reference_currency,
        outbe_gem::config::read(storage)?,
    )?;
    let (gem_id, opened_new_sub_series) = gem_api::add_gem_opening_sub_series(storage, params)?;
    if opened_new_sub_series {
        emit_gem_series_opened(storage, gem_id, call_anchor_price_minor)?;
    }
    Ok(gem_id)
}

fn emit_gem_series_opened(
    storage: &StorageHandle<'_>,
    gem_id: U256,
    entry_price_minor: U256,
) -> Result<()> {
    let gem = load_view(storage, gem_id)?;
    emit_event(
        storage,
        GemSeriesOpened {
            seriesId: gem.item.series_id.into(),
            subSeriesId: gem.item.sub_series_id,
            issuanceCurrency: gem.item.issuance_currency,
            referenceCurrency: gem.item.reference_currency,
            entryPriceMinor: entry_price_minor,
            callPriceMinor: gem.terms.call_price_minor,
            callWindow: u64::from(gem.terms.call_window_seconds),
            callThreshold: u64::from(gem.terms.call_threshold_seconds),
            callNoticePeriod: u64::from(gem.terms.call_notice_period_seconds),
        },
    )
}

/// The call anchor marked up by the call rate, plus the profile's other call terms.
///
/// `None` when the anchor is zero: a zero call price would fire on the first scan. The
/// profile is read exactly here. Every later check reads the group's sealed copy, so
/// a retune cannot re-term an already-issued gem.
pub(crate) fn derived_call_terms(
    call_anchor_price_minor: U256,
    reference_currency: u16,
    params: GemParams,
) -> Result<Option<CallTerms>> {
    if call_anchor_price_minor.is_zero() {
        return Ok(None);
    }
    let call_price = marked_up(call_anchor_price_minor, params.call_rate)
        .ok_or(GemFactoryError::CallPriceOverflow)?;
    Ok(Some(CallTerms {
        call_price_minor: call_price,
        reference_currency,
        call_rate: params.call_rate,
        call_window_seconds: params.call_window_seconds,
        call_threshold_seconds: params.call_threshold_seconds,
        call_notice_period_seconds: params.call_notice_period_seconds,
    }))
}

/// Announce a new gem with its series, sub-series, currencies and cleartext load payload.
fn emit_gem_issued(storage: &StorageHandle<'_>, gem_id: U256) -> Result<()> {
    let gem = load_view(storage, gem_id)?;
    GemContract::new(storage.clone()).emit(GemIssued {
        gemId: gem_id,
        owner: gem.item.owner,
        seriesId: gem.item.series_id.into(),
        subSeriesId: gem.item.sub_series_id,
        issuanceCurrency: gem.item.issuance_currency,
        referenceCurrency: gem.item.reference_currency,
        payload: gem.item.promis_load_minor.to_be_bytes::<32>().into(),
    })
}

fn load_view(storage: &StorageHandle<'_>, gem_id: U256) -> Result<GemView> {
    gem_api::get_view(storage, gem_id)?.ok_or_else(|| GemFactoryError::GemNotFound.into())
}

/// Create a GemFactory position from the merchant's selected `units` of Issued Intex.
/// The merchant can transfer a partial holding. Its Promis capacity equals the source
/// load times the burned units.
/// Return the issued `gem_factory_position_id`.
pub fn create_gem_factory_position(
    storage: &StorageHandle<'_>,
    caller: Address,
    source_series_id: SeriesId,
    units: U256,
) -> Result<U256> {
    if caller.is_zero() {
        return Err(GemFactoryError::InvalidOwner.into());
    }

    let series = outbe_intex::api::find_series(storage, source_series_id)?
        .ok_or(GemFactoryError::SourceIntexNotFound)?;
    if outbe_intex::api::state(storage, &series)? != IntexState::Issued {
        return Err(GemFactoryError::SourceIntexNotIssued.into());
    }

    let issued_at = storage.now_secs()?;
    let gem_factory_position_id = GemFactoryContract::generate_gem_factory_position_id(
        source_series_id,
        caller,
        storage.block_number()?,
    );

    send_intex_to_gem_factory(
        storage,
        caller,
        source_series_id,
        units,
        gem_factory_position_id,
    )?;
    let capacity = series
        .promis_load_minor
        .checked_mul(units)
        .ok_or(GemFactoryError::Overflow)?;

    // Their load moved into the position, so the source series cannot forfeit them.
    let gem_factory_units = u32::try_from(units).map_err(|_| GemFactoryError::Overflow)?;
    outbe_intex::api::record_gem_factory_units(storage, source_series_id, gem_factory_units)?;
    outbe_intex::api::release_if_spent(storage, source_series_id)?;

    let mut factory = GemFactoryContract::new(storage.clone());
    let position = GemFactoryPosition {
        gem_factory_position_id,
        owner: caller,
        source_series_id,
        remaining_capacity_minor: capacity,
        issued_at,
        expires_at: issued_at
            .saturating_add(outbe_gem::config::read(storage)?.gem_factory_position_validity),
    };
    factory.add_position(&position)?;

    let prev_sent = factory.total_capacity_minor.read()?;
    let new_sent = prev_sent
        .checked_add(capacity)
        .ok_or(GemFactoryError::Overflow)?;
    factory.total_capacity_minor.write(new_sent)?;

    emit_event(
        storage,
        GemFactoryPositionCreated {
            gemFactoryPositionId: gem_factory_position_id,
            owner: caller,
            sourceSeriesId: source_series_id.into(),
            issuanceCurrency: series.issuance_currency,
            referenceCurrency: series.reference_currency,
            payload: capacity.to_be_bytes::<32>().into(),
        },
    )?;

    Ok(gem_factory_position_id)
}

/// Burn `units` of the merchant's Issued Intex into the position. Reverts on
/// zero units or more than the merchant holds.
fn send_intex_to_gem_factory(
    storage: &StorageHandle<'_>,
    owner: Address,
    series_id: SeriesId,
    units: U256,
    gem_factory_position_id: U256,
) -> Result<()> {
    storage.call(
        INTEX_NFT1155_ADDRESS,
        U256::ZERO,
        IIntexNFT1155::sendIntexToGemFactoryCall {
            owner,
            seriesId: series_id.into(),
            units,
            gemFactoryPositionId: gem_factory_position_id,
        }
        .abi_encode()
        .into(),
    )?;
    Ok(())
}

/// Issue one Merchant gem to a customer, draining the position's capacity.
pub fn issue_merchant_gem(
    storage: &StorageHandle<'_>,
    params: crate::schema::MerchantGemIssueParams,
) -> Result<U256> {
    let crate::schema::MerchantGemIssueParams {
        caller,
        gem_factory_position_id,
        owner,
        promis_load_minor: promis_load,
        issuance_currency,
        reference_currency,
    } = params;
    if owner.is_zero() {
        return Err(GemFactoryError::InvalidOwner.into());
    }
    if promis_load.is_zero() {
        return Err(GemFactoryError::ZeroPromisLoad.into());
    }
    check_gem_currencies(issuance_currency, reference_currency)?;

    let mut factory = GemFactoryContract::new(storage.clone());
    let mut record = factory
        .positions
        .get(gem_factory_position_id)?
        .ok_or(GemFactoryError::GemFactoryPositionNotFound)?;
    if record.owner != caller {
        return Err(GemFactoryError::NotGemFactoryPositionOwner.into());
    }

    let now = storage.now_secs()?;
    if now >= record.expires_at {
        return Err(GemFactoryError::ExpiredGemFactoryPosition.into());
    }
    let remaining = record
        .remaining_capacity_minor
        .checked_sub(promis_load)
        .ok_or(GemFactoryError::InsufficientCapacity)?;

    // Never below the source Intex, valued on its emission day in the gem's currency.
    let market_price = read_market_price(storage, reference_currency)?;
    let source_price = read_day_price(storage, record.source_series_id.day(), reference_currency)?;
    let entry_price = market_price.max(source_price);

    let gem_id = add_gem(
        storage,
        GemAddParams {
            issuer: caller,
            owner,
            promis_load_minor: promis_load,
            entry_price_minor: entry_price,
            issuance_currency,
            reference_currency,
            issued_at: now,
            call_terms: None,
            at_market_price: entry_price == market_price,
        },
    )?;

    record.remaining_capacity_minor = remaining;
    factory.positions.update(&record)?;
    factory.take_expiry_day_capacity(record.expiry_day()?, promis_load)?;

    let prev_total = factory.total_gems_issued.read()?;
    let new_total = prev_total
        .checked_add(U256::from(1))
        .ok_or(GemFactoryError::Overflow)?;
    factory.total_gems_issued.write(new_total)?;

    emit_gem_issued(storage, gem_id)?;
    emit_event(
        storage,
        GemFactoryPositionRedeemed {
            gemFactoryPositionId: gem_factory_position_id,
            owner: record.owner,
            promisLoadMinor: promis_load,
            gemId: gem_id,
        },
    )?;

    Ok(gem_id)
}

/// Settles a gem paying its cost from `payer` in `asset` by ERC20 transfer. Anyone
/// may pay for a gem. It stays with its owner. An issuance-currency payment must
/// name the VWAP snapshot required at this block, and the cost must fit the payer's cap.
pub fn settle_gem(
    storage: &StorageHandle<'_>,
    gem_id: U256,
    payment: SettlementPayment,
    amount_cap_minor: U256,
) -> Result<()> {
    let SettlementPayment {
        payer,
        asset,
        snapshot_id,
    } = payment;
    let gem = load_view(storage, gem_id)?;
    require_settleable(storage, &gem)?;

    let quote = settlement::quote(storage, asset, currencies(&gem), &settlement_cost(&gem))?;
    quote.require_snapshot(snapshot_id)?;
    settlement::require_funds(storage, payer, asset, amount_cap_minor)?;
    quote.require_within_cap(amount_cap_minor)?;
    storage.clone().with_checkpoint(|| {
        // Settle before payment so a token callback cannot settle the gem twice.
        // A failed payment rolls the state back.
        let (item, group) =
            gem_api::load_pair(storage, gem_id)?.ok_or(GemFactoryError::GemNotFound)?;
        gem_api::record_settled(storage, item, group)?;
        settlement::collect(storage, payer, asset, quote.payment_minor)?;
        GemContract::new(storage.clone()).emit(GemSettled {
            gemId: gem_id,
            owner: gem.item.owner,
            issuanceCurrency: gem.item.issuance_currency,
            referenceCurrency: gem.item.reference_currency,
            asset,
            amountMinor: quote.payment_minor,
        })
    })
}

/// Settles a gem by spending a PayNote bound to this gem and the snapshot of the
/// quote. The note must spend exactly the cost. Any caller may relay it. The pool
/// routes the spent amount into the reserve vault.
pub fn settle_gem_with_paynote(
    storage: &StorageHandle<'_>,
    gem_id: U256,
    paynote_proof: &[u8],
) -> Result<()> {
    let gem = load_view(storage, gem_id)?;
    require_settleable(storage, &gem)?;
    storage.clone().with_checkpoint(|| {
        // Settle before the spend, as `settle_gem` does.
        let (item, group) =
            gem_api::load_pair(storage, gem_id)?.ok_or(GemFactoryError::GemNotFound)?;
        gem_api::record_settled(storage, item, group)?;
        let statement = (
            outbe_paynote::api::SettlementDomain::Gem,
            B256::from(gem_id),
            U256::ONE,
        );
        let (claim, quote) =
            outbe_paynote::api::settle(storage, paynote_proof, statement, |asset| {
                settlement::quote(storage, asset, currencies(&gem), &settlement_cost(&gem))
            })?;
        GemContract::new(storage.clone()).emit(GemSettled {
            gemId: gem_id,
            owner: gem.item.owner,
            issuanceCurrency: gem.item.issuance_currency,
            referenceCurrency: gem.item.reference_currency,
            asset: claim.asset,
            amountMinor: quote.payment_minor,
        })
    })
}

/// A gem the owner may pay for: an uncalled one, or a called one until its deadline.
pub(crate) fn require_settleable(storage: &StorageHandle<'_>, gem: &GemView) -> Result<()> {
    if gem.item.is_settled() {
        return Err(GemFactoryError::GemAlreadySettled.into());
    }
    if gem.group_called_at != 0 && storage.now_secs()? > gem.settlement_deadline() {
        return Err(GemFactoryError::SettlementDeadlinePassed.into());
    }
    Ok(())
}

/// Burns a settled gem for Promis mining.
pub(crate) fn burn_settled(storage: &StorageHandle<'_>, gem_id: U256) -> Result<()> {
    let (item, group) = gem_api::load_pair(storage, gem_id)?.ok_or(GemFactoryError::GemNotFound)?;
    if !item.body().is_settled() {
        return Err(GemFactoryError::GemNotSettled.into());
    }
    let owner = item.body().owner;
    gem_api::remove_gem(storage, item, group)?;
    GemContract::new(storage.clone()).emit(GemBurned {
        gemId: gem_id,
        owner,
    })
}

fn currencies(gem: &GemView) -> Currencies {
    Currencies {
        issuance: gem.item.issuance_currency,
        reference: gem.item.reference_currency,
    }
}

/// One gem: its entry price times its Promis load.
pub(crate) fn settlement_cost(gem: &GemView) -> SettlementCost {
    SettlementCost {
        entry_price_minor: gem.item.entry_price_minor,
        load_minor: gem.item.promis_load_minor,
        units: U256::ONE,
    }
}

#[cfg(test)]
pub(crate) fn settlement_units(
    gem: &GemView,
    rate: Option<(U256, U256)>,
    asset_decimals: u8,
) -> Result<U256> {
    outbe_core_common::settlement::settlement_cost_units(
        &settlement_cost(gem),
        rate,
        asset_decimals,
    )
    .map_err(|e| settlement::SettlementError::Rounding(e).into())
}

/// What settlement charges in a six-decimal reference-currency asset.
#[cfg(test)]
pub(crate) fn gem_cost_minor(gem: &GemView) -> Result<U256> {
    settlement_units(
        gem,
        None,
        outbe_system_common::units::PROTOCOL_AMOUNT_DECIMALS,
    )
}

/// What settling `gem_id` with `asset` costs, in which currency, and the VWAP
/// snapshot an issuance-currency payment must name (zero on the reference rail).
pub fn quote_settlement(
    storage: &StorageHandle<'_>,
    gem_id: U256,
    asset: Address,
) -> Result<(u16, U256, U256)> {
    let gem = load_view(storage, gem_id)?;
    let quote = settlement::quote(storage, asset, currencies(&gem), &settlement_cost(&gem))?;
    Ok((
        quote.settlement_currency,
        quote.payment_minor,
        quote.snapshot_id(),
    ))
}

/// The full terms of a Gem Factory position.
pub fn gem_factory_position_data(
    storage: &StorageHandle<'_>,
    gem_factory_position_id: U256,
) -> Result<crate::precompile::IGemFactory::GemFactoryPositionData> {
    let factory = GemFactoryContract::new(storage.clone());
    let record = factory
        .positions
        .get(gem_factory_position_id)?
        .ok_or(GemFactoryError::GemFactoryPositionNotFound)?;
    Ok(crate::precompile::IGemFactory::GemFactoryPositionData {
        gemFactoryPositionId: record.gem_factory_position_id,
        owner: record.owner,
        sourceIntexId: outbe_intex::intex_id(record.source_series_id),
        sourceSeriesId: record.source_series_id.into(),
        remainingCapacityMinor: factory.remaining_capacity(&record)?,
        issuedAt: record.issued_at,
        expiresAt: record.expires_at,
    })
}

pub fn mine_promis(
    storage: &StorageHandle<'_>,
    params: crate::schema::GemMiningProof,
    auth: outbe_promisfactory::api::ModifyAuth,
) -> Result<U256> {
    let crate::schema::GemMiningProof { gem_id, nonce } = params;
    let item = gem_api::get_item(storage, gem_id)?.ok_or(GemFactoryError::GemNotFound)?;
    // Anyone may submit. The owner's modify key authorizes the mint.
    if !item.is_settled() {
        return Err(GemFactoryError::GemNotSettled.into());
    }
    // Mining deletes the gem, and its issuer could issue the same id again in this block.
    if item.is_issued_in(storage.block_number()?) {
        return Err(GemFactoryError::CannotMineInIssueBlock.into());
    }

    validate_pow(gem_id, item.owner, nonce)?;

    // Burn, mint and the mining event are one transition: a rejected or
    // failed mint leaves the settled Gem in place so the owner can retry.
    storage.clone().with_checkpoint(|| {
        burn_settled(storage, gem_id)?;

        // The Promis is confidential: the mint runs inside the enclave, authorized by
        // the gem owner's Promis modify key. The client's `mac`/`opNonce` must bind the
        // minted amount (`item.promis_load_minor`), so the client precomputes it.
        outbe_promisfactory::api::mint_from_gem(
            storage.clone(),
            gem_id,
            item.owner,
            item.promis_load_minor,
            auth,
        )?;

        Ok(item.promis_load_minor)
    })
}

/// Any ISO 4217 code issues a gem; only an oracle reference currency can call and price it.
fn check_gem_currencies(issuance_currency: u16, reference_currency: u16) -> Result<()> {
    if iso_4217_alpha(issuance_currency).is_none() {
        return Err(GemFactoryError::InvalidCurrency {
            currency: issuance_currency,
        }
        .into());
    }
    outbe_oracle::api::check_reference_currency(reference_currency)
}

/// COEN price of `iso_code` at this hour: the 24-hour VWAP up to the last whole UTC hour.
fn read_market_price(storage: &StorageHandle<'_>, iso_code: u16) -> Result<U256> {
    let snapshot = current_vwap_24h_snapshot(storage.clone())?;
    vwap_24h(storage.clone(), iso_code, snapshot)?
        .ok_or_else(|| GemFactoryError::OracleUnavailable.into())
}

/// COEN price of `iso_code` on the closed UTC day `day`.
fn read_day_price(storage: &StorageHandle<'_>, day: u32, iso_code: u16) -> Result<U256> {
    get_utc_day_vwap_for_iso(storage.clone(), day, iso_code)?
        .ok_or_else(|| GemFactoryError::OracleUnavailable.into())
}

pub(crate) fn emit_event<E: SolEvent>(storage: &StorageHandle<'_>, event: E) -> Result<()> {
    storage.emit_event(GEM_FACTORY_ADDRESS, event.encode_log_data())
}

/// PoW gate for `mine_promis`. The preimage is
/// `OUTBE_GEM_MINING_V1 || gemId || owner || miningSequence=0 || nonce`. The caller is not in it.
pub fn validate_pow(gem_id: U256, owner: Address, nonce: u64) -> Result<()> {
    pow::validate_mining_pow(
        pow::MiningDomain::Gem,
        gem_id,
        owner,
        pow::SINGLE_MINING_SEQUENCE,
        nonce,
    )
    .map_err(|e| GemFactoryError::from(e).into())
}
