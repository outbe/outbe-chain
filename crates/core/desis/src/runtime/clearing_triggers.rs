//! What starts a clearing: the Cycle tick at 08:00 and the delivery of a day's last bids.

use super::clearing::{fetch_targets, force_clear, partition_chains};
use super::*;

/// Cycle `force_clear_desis` trigger, at 08:00: a day that collects bids clears with the chains
/// that sent them, one day per run. A clearing that reverts fails the day, since it would revert
/// again. Returns `false` while another collecting day is left, so the Cycle runs it again in the
/// next block.
pub fn force_clear_desis(ctx: &BlockRuntimeContext) -> Result<bool> {
    let storage = ctx.storage.clone();
    let mut done = false;
    for day in storage.contract::<DesisContract>().sched_active_days()? {
        if storage.contract::<DesisContract>().read_stage(day)? != AuctionStage::CollectingBids {
            continue;
        }
        if done {
            return Ok(false);
        }
        done = match try_clear(&storage, day, ctx.block.timestamp)? {
            Clearing::Cleared => true,
            Clearing::NotDue => false,
            Clearing::Reverted => {
                storage.with_checkpoint(|| schedule::fail_day(&storage, day))?;
                true
            }
        };
    }
    Ok(true)
}

/// Clears a collecting day in the delivery that completes its last chain. A clearing that
/// reverts leaves the day to the 08:00 tick. Running out of gas reverts the whole delivery, so
/// the relayer's estimate covers the clearing.
pub(super) fn clear_on_last_bids(
    storage: &StorageHandle<'_>,
    emission_day: EmissionDate,
) -> Result<()> {
    if event_clearing_fits(storage, emission_day)? {
        try_clear(
            storage,
            emission_day,
            storage.timestamp()?.saturating_to::<u64>(),
        )?;
    }
    Ok(())
}

/// Whether a collecting day has all its chains and fits the delivery that brings its last bids:
/// at most [`EVENT_CLEARING_MAX_BIDS`] bids in at most [`EVENT_CLEARING_MAX_PAIRS`] currency pairs.
fn event_clearing_fits(storage: &StorageHandle<'_>, emission_day: EmissionDate) -> Result<bool> {
    let contract = storage.contract::<DesisContract>();
    if contract.read_stage(emission_day)? != AuctionStage::CollectingBids
        || contract.day_bid_count.read(&emission_day)? > EVENT_CLEARING_MAX_BIDS
    {
        return Ok(false);
    }
    let snapshot = fetch_targets(storage, emission_day)?;
    if !partition_chains(&contract, emission_day, &snapshot)?
        .1
        .is_empty()
    {
        return Ok(false);
    }
    let pairs: std::collections::BTreeSet<(u16, u16)> = contract
        .read_chains_bids(emission_day, &snapshot)?
        .iter()
        .map(|(_, bid)| (bid.issuance_currency, bid.reference_currency))
        .collect();
    Ok(pairs.len() <= EVENT_CLEARING_MAX_PAIRS)
}

/// What a clearing attempt did.
enum Clearing {
    Cleared,
    NotDue,
    /// The clearing reverted and rolled back.
    Reverted,
}

/// Runs `force_clear` in a checkpoint.
fn try_clear(
    storage: &StorageHandle<'_>,
    emission_day: EmissionDate,
    now: u64,
) -> Result<Clearing> {
    match storage.with_checkpoint(|| force_clear(storage.clone(), emission_day, now)) {
        Ok(Some(_)) => Ok(Clearing::Cleared),
        Ok(None) => Ok(Clearing::NotDue),
        Err(
            error @ (outbe_primitives::error::PrecompileError::Revert(_)
            | outbe_primitives::error::PrecompileError::RevertBytes(_)),
        ) => {
            tracing::warn!(target: "outbe::desis", day = %emission_day, error = ?error, "clearing reverted");
            Ok(Clearing::Reverted)
        }
        Err(error) => Err(error),
    }
}
