//! Only the daily Cycle task may settle an auction.

use super::clearing::force_clear;
use super::*;

/// Cycle `force_clear_desis` trigger, at 08:00: a day that collects bids clears with the chains
/// that sent them, one day per run. A clearing that reverts fails the day, since it would revert
/// again. Returns `false` while another collecting day is left, so the Cycle runs it again in the
/// next block.
pub fn force_clear_desis(ctx: &BlockRuntimeContext) -> Result<bool> {
    let storage = ctx.storage.clone();
    let mut done = false;
    let mut pending = false;
    for day in storage.contract::<DesisContract>().sched_active_days()? {
        if storage.contract::<DesisContract>().read_stage(day)? != AuctionStage::CollectingBids {
            continue;
        }
        // An older pending Cycle slot can also see a newly collecting day.
        // Late starts use MAX and can settle as soon as all targets report.
        let deadline = storage
            .contract::<DesisContract>()
            .clearing_deadline
            .read(&day)?;
        if deadline != u64::MAX && ctx.block.timestamp < deadline {
            continue;
        }
        if done {
            return Ok(false);
        }
        done = match try_clear(&storage, day, ctx.block.timestamp)? {
            Clearing::Cleared => true,
            Clearing::NotDue => {
                // A late start can share the 08:00 slot with this task. Keep the slot
                // until all targets report or the result delivery window closes.
                pending |= ctx.block.timestamp < schedule::last_clearing(day)?;
                false
            }
            Clearing::Reverted => {
                storage.with_checkpoint(|| schedule::fail_day(&storage, day))?;
                true
            }
        };
    }
    Ok(!pending)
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
