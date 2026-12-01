//! Desis runtime: auction lifecycle and clearing algorithm.

use alloy_primitives::{Address, B256, U256};
use outbe_primitives::block::BlockRuntimeContext;
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;
use outbe_promislimit::PromisLimitContract;
use outbe_system_common::time::EmissionDate;
use outbe_system_common::units::SCALE_1E6_U64;

use outbe_intexfactory::schema::IssuanceParams;
use outbe_intexfactory::SeriesId;

use crate::constants::{
    ADVANCE_DAY_BASE_GAS, ADVANCE_FAIL_GAS, ADVANCE_REVEAL_END_GAS, ADVANCE_START_GAS,
    BIDS_FANIN_TIMEOUT_SECS, BID_QUANTITY_FLOOR_BPS, CANCELED_BELOW_ONE_UNIT, CANCELED_LATE_START,
    CANCELED_NO_LIMIT, CANCELED_NO_TARGETS, CANCELED_UNPRICED, CLEARING_BID_GAS,
    CLEARING_FIXED_GAS, CLEARING_HISTORY_DAYS, CLEARING_MIN_BIDS, CLEARING_PAGE_GAS,
    COMMIT_WINDOW_SECONDS, IGNORED_CONFLICT, IGNORED_NOT_FOUND, IGNORED_OBSOLETE,
    INTEX_ISSUANCE_WINDOW_SECONDS, MAX_BID_PAGES, MAX_INTEX_AUCTION_WINNERS_PAGES,
    MAX_PAYLOAD_ARRAY_LEN, MAX_TARGET_CHAINS, MIN_COMMIT_WINDOW_SECONDS,
    RESULT_DELIVERY_MARGIN_SECONDS, REVEAL_WINDOW_SECONDS,
};
use crate::errors::DesisError;
use crate::precompile::IDesis;
use crate::schema::{
    AuctionConfig, AuctionStage, ClearingResult, DesisContract, IntexAuctionBidData,
    ReferenceCurrencyPrice,
};
use outbe_intexfactory::transport::outbox::Label;
use outbe_intexfactory::transport::wire::{
    MSG_INTEX_AUCTION_CANCEL, MSG_INTEX_AUCTION_CLEARING_START, MSG_INTEX_AUCTION_RESULT,
    MSG_INTEX_AUCTION_START, MSG_INTEX_AUCTION_WINNERS,
};

// ---------------------------------------------------------------------------
// Auction lifecycle
// ---------------------------------------------------------------------------

/// 00:00 UTC of the day after the emission day, where its schedule starts.
pub(crate) fn auction_anchor(emission_day: EmissionDate) -> Result<u32> {
    if !emission_day.is_valid() {
        return Err(DesisError::InvalidEmissionDay(emission_day).into());
    }
    let anchor = emission_day
        .next()
        .and_then(EmissionDate::start_timestamp)
        .map_err(crate::errors::date_step_error)?;
    u32::try_from(anchor).map_err(|_| DesisError::DesisLimitAnchorExceedsU32.into())
}

/// Whether the day has no result yet: scheduled, or started and not past its reveal stage.
fn is_open(contract: &DesisContract<'_>, emission_day: EmissionDate) -> Result<bool> {
    Ok(match contract.read_stage(emission_day)? {
        AuctionStage::None => contract.sched_active_slot.read(&emission_day)? != 0,
        AuctionStage::CommittingBids | AuctionStage::RevealingBids => true,
        _ => false,
    })
}

/// Whether the day can still take its Desis limit: open, with no limit yet and not being canceled.
pub(crate) fn takes_desis_limit(
    storage: &StorageHandle<'_>,
    emission_day: EmissionDate,
) -> Result<bool> {
    let contract = storage.contract::<DesisContract>();
    Ok(is_open(&contract, emission_day)?
        && contract.desis_limit_set.read(&emission_day)? == 0
        && contract.cancel_reason.read(&emission_day)? == 0)
}

/// `desis_limit_minor` is the Desis limit, already narrowed to the auction domain.
pub(crate) fn record_desis_limit(
    storage: &StorageHandle<'_>,
    limit: crate::api::DesisLimit,
    desis_limit_minor: u128,
) -> Result<()> {
    let crate::api::DesisLimit {
        emission_day,
        has_limit,
        ..
    } = limit;
    let contract = storage.contract::<DesisContract>();
    contract
        .pending_desis_limit_minor
        .write(&emission_day, U256::from(desis_limit_minor))?;
    contract
        .has_desis_limit
        .write(&emission_day, u8::from(has_limit))?;
    contract.desis_limit_set.write(&emission_day, 1)
}

/// Cancels a day that has no result yet. A started day is canceled in this call. A day that has
/// not started keeps the reason, and its start cancels it. A cancel that reverts keeps the reason
/// too, and the next block step of Desis carries it out.
pub(crate) fn cancel_auction(
    storage: &StorageHandle<'_>,
    emission_day: EmissionDate,
    reason: u8,
) -> Result<()> {
    let contract = storage.contract::<DesisContract>();
    if !matches!(
        contract.read_stage(emission_day)?,
        AuctionStage::CommittingBids | AuctionStage::RevealingBids
    ) {
        return request_cancel(storage, emission_day, reason);
    }
    match storage
        .with_checkpoint(|| schedule::cancel_started_auction(storage, emission_day, reason))
    {
        Err(
            error @ (outbe_primitives::error::PrecompileError::Revert(_)
            | outbe_primitives::error::PrecompileError::RevertBytes(_)),
        ) => {
            tracing::warn!(target: "outbe::desis", %emission_day, error = ?error, "cancel deferred to the block step");
            request_cancel(storage, emission_day, reason)?;
            wake_now(&contract, storage.now_secs()?)
        }
        result => result,
    }
}

/// Ask the next schedule step of a day that has no result yet to cancel it.
pub(crate) fn request_cancel(
    storage: &StorageHandle<'_>,
    emission_day: EmissionDate,
    reason: u8,
) -> Result<()> {
    let contract = storage.contract::<DesisContract>();
    if is_open(&contract, emission_day)? && contract.cancel_reason.read(&emission_day)? == 0 {
        contract.cancel_reason.write(&emission_day, reason)?;
    }
    Ok(())
}

/// Cancels a started auction whose Desis limit cannot hold one: no limit, or below one Intex unit.
/// A day that has not started checks its limit at its start.
pub(crate) fn cancel_unsellable_limit(
    storage: &StorageHandle<'_>,
    emission_day: EmissionDate,
) -> Result<()> {
    let contract = storage.contract::<DesisContract>();
    if !matches!(
        contract.read_stage(emission_day)?,
        AuctionStage::CommittingBids | AuctionStage::RevealingBids
    ) {
        return Ok(());
    }
    let promis_load_minor = u128::try_from(contract.config_promis_load_minor.read(&emission_day)?)
        .map_err(|_| DesisError::InvalidEmissionDay(emission_day))?;
    match desis_limit_cancel_reason(&contract, emission_day, promis_load_minor)? {
        Some(reason) => cancel_auction(storage, emission_day, reason),
        None => Ok(()),
    }
}

/// The cancel reason of the day's Desis limit at `promis_load_minor`, if it cannot hold an auction.
pub(crate) fn desis_limit_cancel_reason(
    contract: &DesisContract<'_>,
    emission_day: EmissionDate,
    promis_load_minor: u128,
) -> Result<Option<u8>> {
    if contract.desis_limit_set.read(&emission_day)? == 0 {
        return Ok(None);
    }
    if contract.has_desis_limit.read(&emission_day)? == 0 {
        return Ok(Some(CANCELED_NO_LIMIT));
    }
    let limit = contract.pending_desis_limit_minor.read(&emission_day)?;
    Ok((limit < U256::from(promis_load_minor)).then_some(CANCELED_BELOW_ONE_UNIT))
}

/// Table bound, not a policy: the widest rung the load can climb to.
const PROMIS_LOAD_MAX_EXPONENT: u32 = 21;

/// A stored zero reads as "never set", so the load never steps onto it.
const PROMIS_LOAD_MIN_EXPONENT: u32 = 1;

const POW10: [u128; PROMIS_LOAD_MAX_EXPONENT as usize + 1] = {
    let mut table = [1u128; PROMIS_LOAD_MAX_EXPONENT as usize + 1];
    let mut i = 1;
    while i < table.len() {
        table[i] = table[i - 1] * 10;
        i += 1;
    }
    table
};

pub(crate) fn promis_load_minor(exponent: u32) -> u128 {
    POW10[exponent.min(PROMIS_LOAD_MAX_EXPONENT) as usize]
}

/// Whole decades `rate` has moved from `reference`: positive up, negative down.
pub(crate) fn decades_moved(rate: U256, reference: U256) -> i32 {
    let (high, low, sign) = if rate >= reference {
        (rate, reference, 1)
    } else {
        (reference, rate, -1)
    };
    let ten = U256::from(10u8);
    let mut decades = 0;
    let mut next = low.saturating_mul(ten);
    while next <= high && decades < PROMIS_LOAD_MAX_EXPONENT as i32 {
        decades += 1;
        next = next.saturating_mul(ten);
    }
    sign * decades
}

/// One checked currency: today's rate against the price it was captured at.
struct LoadMove {
    iso_code: u16,
    rate: U256,
    reference: U256,
    decades: i32,
}

/// The currency that moved furthest, the lowest ISO on a tie. Moves both ways hold.
fn load_trigger(moves: &[LoadMove]) -> Option<&LoadMove> {
    if moves.iter().any(|m| m.decades > 0) && moves.iter().any(|m| m.decades < 0) {
        return None;
    }
    moves
        .iter()
        .filter(|m| m.decades != 0)
        .fold(None, |best: Option<&LoadMove>, m| match best {
            Some(b) if b.decades.abs() >= m.decades.abs() => Some(b),
            _ => Some(m),
        })
}

/// COEN dearer by a decade means ten times fewer PROMIS per Intex.
pub(crate) fn stepped_exponent(current: u32, decades: i32) -> u32 {
    let shift = decades.unsigned_abs();
    if decades > 0 {
        current.saturating_sub(shift).max(PROMIS_LOAD_MIN_EXPONENT)
    } else {
        current.saturating_add(shift).min(PROMIS_LOAD_MAX_EXPONENT)
    }
}

/// The row's move against its capture, or `None` when the capture is missing or stale.
fn captured_move(
    contract: &DesisContract<'_>,
    row: &ReferenceCurrencyPrice,
    current: u32,
) -> Result<Option<LoadMove>> {
    let reference = contract.promis_load_reference_minor.read(&row.iso_code)?;
    if reference.is_zero()
        || contract
            .promis_load_reference_exponent
            .read(&row.iso_code)?
            != current
    {
        return Ok(None);
    }
    Ok(Some(LoadMove {
        iso_code: row.iso_code,
        rate: row.entry_price_minor,
        reference,
        decades: decades_moved(row.entry_price_minor, reference),
    }))
}

fn capture_reference(
    contract: &mut DesisContract<'_>,
    row: &ReferenceCurrencyPrice,
    exponent: u32,
) -> Result<()> {
    contract
        .promis_load_reference_minor
        .write(&row.iso_code, row.entry_price_minor)?;
    contract
        .promis_load_reference_exponent
        .write(&row.iso_code, exponent)
}

/// Every priced currency is checked. A currency without a valid capture takes
/// one and sits the day out. The launch rung comes from the Intex profile the
/// first time the ladder has no stored position.
pub(crate) fn set_intex_promis_load(
    contract: &mut DesisContract<'_>,
    emission_day: EmissionDate,
    reference_prices: &[ReferenceCurrencyPrice],
) -> Result<u128> {
    let launch_exponent = if contract.promis_load_exponent.read()? == 0 {
        outbe_intex::config::read(&contract.storage)?.promis_load_launch_exponent
    } else {
        0
    };
    set_intex_promis_load_with_launch(contract, emission_day, reference_prices, launch_exponent)
}

/// Same ladder as [`set_intex_promis_load`], with the launch rung supplied by the caller.
/// A stored position ignores `launch_exponent`.
pub(crate) fn set_intex_promis_load_with_launch(
    contract: &mut DesisContract<'_>,
    emission_day: EmissionDate,
    reference_prices: &[ReferenceCurrencyPrice],
    launch_exponent: u32,
) -> Result<u128> {
    let stored = contract.promis_load_exponent.read()?;
    let current = match stored {
        0 => launch_exponent,
        k => k.min(PROMIS_LOAD_MAX_EXPONENT),
    };
    // A day nobody priced captures nothing: the chain has not taken a position yet.
    if reference_prices.is_empty() {
        return Ok(promis_load_minor(current));
    }
    // Taking the first position is not a step. The config and START message carry it.
    if stored == 0 {
        contract.promis_load_exponent.write(current)?;
        contract.emit(IDesis::IntexPromisLoadSet {
            emissionDay: emission_day.into(),
            unitPromisLoadMinor: U256::from(promis_load_minor(current)),
            referenceCurrency: 0,
            entryPriceMinor: U256::ZERO,
            baseEntryPriceMinor: U256::ZERO,
        })?;
    }
    let mut moves = Vec::with_capacity(reference_prices.len());
    let mut uncaptured = Vec::new();
    for row in reference_prices {
        match captured_move(contract, row, current)? {
            Some(m) => moves.push(m),
            None => uncaptured.push(row),
        }
    }
    let stepped = load_trigger(&moves)
        .map(|t| (t, stepped_exponent(current, t.decades)))
        .filter(|(_, exponent)| *exponent != current);
    let Some((trigger, exponent)) = stepped else {
        for row in uncaptured {
            capture_reference(contract, row, current)?;
        }
        return Ok(promis_load_minor(current));
    };
    contract.emit(IDesis::IntexPromisLoadSet {
        emissionDay: emission_day.into(),
        unitPromisLoadMinor: U256::from(promis_load_minor(exponent)),
        referenceCurrency: trigger.iso_code,
        entryPriceMinor: trigger.rate,
        baseEntryPriceMinor: trigger.reference,
    })?;
    contract.promis_load_exponent.write(exponent)?;
    for row in reference_prices {
        capture_reference(contract, row, exponent)?;
    }
    Ok(promis_load_minor(exponent))
}

/// Fold the prior-clearing bid floor and the genesis commit bond into the config,
/// so the persisted config carries the same values the wire message ships.
fn fold_profile(
    storage: &StorageHandle<'_>,
    contract: &DesisContract<'_>,
    config: &mut AuctionConfig,
) -> Result<()> {
    // minBidQty = 4% of the prior clearing's issued count, restated at today's
    // load. The same PROMIS splits into ten times more Intexes one decade down
    // the ladder, so a floor left at yesterday's scale could sit above the whole
    // of today's tirage and clear the day to nothing.
    let min_bid_qty: u16 = {
        let last_emission_day = contract.read_last_cleared_emission_day()?;
        let today_load = config.promis_load_minor;
        if last_emission_day.value() == 0 || today_load == 0 {
            0
        } else {
            let prev_issued = u128::from(contract.read_last_clearing_issued_count()?);
            let prev_load =
                u128::try_from(contract.config_promis_load_minor.read(&last_emission_day)?)
                    .map_err(|_| DesisError::InvalidEmissionDay(last_emission_day))?;
            let scaled = prev_issued
                .checked_mul(prev_load)
                .and_then(|v| v.checked_mul(u128::from(BID_QUANTITY_FLOOR_BPS)))
                .ok_or(DesisError::MinIntexAuctionBidQuantityScalingOverflow)?;
            let derived = scaled / (10_000 * today_load);
            derived.min(u128::from(u16::MAX)) as u16
        }
    };
    config.min_bid_quantity = min_bid_qty;
    config.bid_bond_minor = outbe_intex::config::read(storage)?.bid_bond_minor;
    Ok(())
}

/// Fix the day's call terms from IntexFactory: the call price of each row and the
/// call trigger. The trigger does not depend on a price, so a day without rows gets
/// it too. After the start, only the stored config gives these terms.
fn fix_call_terms(storage: &StorageHandle<'_>, config: &mut AuctionConfig) -> Result<()> {
    let terms = outbe_intexfactory::api::call_terms(storage)?;
    config.call_trigger = terms.call_trigger;
    for row in &mut config.reference_prices {
        row.call_price_minor = terms.call_price(row.entry_price_minor)?;
    }
    Ok(())
}

/// What one AUCTION_STAGE_START message announces.
#[derive(Clone, Copy)]
pub(crate) struct IntexAuctionStart<'a> {
    pub(crate) emission_day: EmissionDate,
    pub(crate) config: &'a AuctionConfig,
    pub(crate) commit_end: u32,
    pub(crate) reveal_end: u32,
    pub(crate) issuance_end: u32,
}

/// Puts AUCTION_STAGE_START into the outbox for every chain in Auctions, which become the
/// chains of the day.
fn send_intex_auction_start(
    storage: &StorageHandle<'_>,
    start: IntexAuctionStart<'_>,
) -> Result<()> {
    let message = intex_auction_start_params(start)?;
    let payload = outbe_intexfactory::transport::wire::encode_intex_auction_start(&message)?;
    let chains = outbe_intexfactory::targets::freeze_day_targets(storage, start.emission_day)?;
    crate::outbox::push_to(
        storage,
        &chains,
        Label::new(MSG_INTEX_AUCTION_START, message.emission_day, [0; 3]),
        outbe_intexfactory::transport::gas::intex_auction_start(message.prices.len()),
        &payload,
    )
}

/// Puts AUCTION_CANCEL into the outbox for every chain the day started on.
fn send_intex_auction_cancel(
    storage: &StorageHandle<'_>,
    emission_day: EmissionDate,
    reason: u8,
) -> Result<()> {
    let chains = outbe_intexfactory::targets::day_targets(storage, emission_day)?;
    crate::outbox::push_to(
        storage,
        &chains,
        Label::new(MSG_INTEX_AUCTION_CANCEL, emission_day.value(), [0; 3]),
        outbe_intexfactory::transport::gas::INTEX_AUCTION_CANCEL,
        &outbe_intexfactory::transport::wire::encode_intex_auction_cancel(
            emission_day.value(),
            reason,
        ),
    )
}

/// The AUCTION_STAGE_START payload. Every condition comes from the stored day config.
pub(crate) fn intex_auction_start_params(
    start: IntexAuctionStart<'_>,
) -> Result<outbe_intexfactory::transport::wire::IntexAuctionStart> {
    let IntexAuctionStart {
        emission_day,
        config,
        commit_end,
        reveal_end,
        issuance_end,
    } = start;
    let mut prices = Vec::with_capacity(config.reference_prices.len());
    for row in &config.reference_prices {
        prices.push(
            outbe_intexfactory::transport::wire::ReferenceCurrencyPrice {
                iso_code: row.iso_code,
                entry_price_minor: outbe_intexfactory::to_wire_price(row.entry_price_minor)?,
                call_price_minor: outbe_intexfactory::to_wire_price(row.call_price_minor)?,
            },
        );
    }
    Ok(outbe_intexfactory::transport::wire::IntexAuctionStart {
        emission_day: emission_day.value(),
        commit_end,
        reveal_end,
        issuance_end,
        promis_load_minor: config.promis_load_minor,
        min_bid_rate: config.min_bid_rate,
        prices,
        call_notice_period: config.call_trigger.call_notice_period_seconds,
        call_window: config.call_trigger.call_window_seconds,
        call_threshold: config.call_trigger.call_threshold_seconds,
        min_bid_quantity: config.min_bid_quantity,
        bid_bond_minor: config.bid_bond_minor,
    })
}

mod algorithm;
mod bids;
mod clearing;
mod schedule;
mod wake;

#[cfg(test)]
pub(crate) use algorithm::rate_lock;
pub use bids::receive_bids_message;
#[cfg(test)]
pub(crate) use bids::{collect_intex_auction_bids, complete_intex_auction_bids, Inbound};
pub use clearing::complete_intex_auctions;
pub(crate) use clearing::complete_one;
#[cfg(test)]
pub(crate) use clearing::force_clear;
#[cfg(test)]
pub(crate) use clearing::{
    clearing_run_gas, intex_auction_winners_page_count, intex_auction_winners_pages,
    issuance_groups, IntexAuctionWinnersPage,
};
pub use schedule::advance_intex_auctions;
#[cfg(test)]
pub(crate) use schedule::advance_intex_auctions_at;
#[cfg(any(test, feature = "test-utils"))]
pub(crate) use schedule::take_due_days;
pub(crate) use wake::{set_next_wake, wake_due, wake_now};
