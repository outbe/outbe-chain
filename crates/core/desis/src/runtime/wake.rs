//! When the block step of Desis wakes: the earliest time at which an auction has a step due.
//! The times live with the auctions; the slot only keeps their minimum, so an empty block reads
//! one value.

use super::clearing::clearing_due;
use super::schedule::{day_windows, due_cancel, first_untaken_day};
use super::*;

/// Whether an auction has a step due at `now`. A slot that was never computed is due.
pub(crate) fn wake_due(storage: &StorageHandle<'_>, now: u64) -> Result<bool> {
    Ok(storage.contract::<DesisContract>().next_wake_at.read()? <= now)
}

/// Wakes the next block step of Desis.
pub(crate) fn wake_now(contract: &DesisContract<'_>, now: u64) -> Result<()> {
    if contract.next_wake_at.read()? > now {
        contract.next_wake_at.write(now)?;
    }
    Ok(())
}

/// Stores the earliest time at which an auction has a step due: the start of the next day to
/// take, or a step of a scheduled day. A time at or before `now` means that work is left.
pub(crate) fn set_next_wake(storage: &StorageHandle<'_>, genesis_day: u32, now: u64) -> Result<()> {
    let contract = storage.contract::<DesisContract>();
    let next_day = EmissionDate::new(first_untaken_day(&contract, genesis_day, now)?);
    let mut wake = u64::from(auction_anchor(next_day)?);
    for day in contract.sched_active_days()? {
        wake = wake.min(day_wake(storage, &contract, day, now)?);
    }
    if contract.next_wake_at.read()? != wake {
        contract.next_wake_at.write(wake)?;
    }
    Ok(())
}

fn day_wake(
    storage: &StorageHandle<'_>,
    contract: &DesisContract<'_>,
    emission_day: EmissionDate,
    now: u64,
) -> Result<u64> {
    let stage = contract.read_stage(emission_day)?;
    let (anchor, windows) = day_windows(emission_day)?;
    if due_cancel(contract, emission_day, stage, windows, now)?.is_some() {
        return Ok(now);
    }
    Ok(match stage {
        AuctionStage::None => anchor,
        AuctionStage::CommittingBids => windows.commit_end.min(windows.last_clearing),
        AuctionStage::RevealingBids => windows.reveal_end.min(windows.last_clearing),
        AuctionStage::CollectingBids if clearing_due(storage, contract, emission_day, now)? => now,
        AuctionStage::CollectingBids => {
            let retry_at = contract.clearing_retry_at.read(&emission_day)?;
            let next_try = if retry_at > now {
                retry_at
            } else {
                contract.clearing_deadline.read(&emission_day)?
            };
            next_try.min(windows.last_clearing)
        }
        _ => now,
    })
}
