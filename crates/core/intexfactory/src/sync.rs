//! The series a chain gets when it leaves Off, sent from the end of `series_ids` down: the live
//! ones, and the forfeited ones issued before the chain last went Off.

use outbe_intex::schema::IntexState;
use outbe_intex::SeriesRecord;
use outbe_primitives::block::BlockRuntimeContext;
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::pass_budget::PassBudget;

use crate::constants::MAX_SERIES_PER_MESSAGE;
use crate::errors::IntexFactoryError;
use crate::runtime::to_wire_price;
use crate::schema::IntexFactoryContract;
use crate::transport::outbox::Label;
use crate::transport::wire::{
    encode_intex_series_sync, IntexSeriesPayload as IntexSeriesParams, MSG_INTEX_SERIES_SYNC,
};

/// Fixes the series a chain that leaves Off gets: every series held now.
pub(crate) fn start(storage: &StorageHandle<'_>, chain_id: u32) -> Result<()> {
    let total = outbe_intex::api::total_series(storage)?;
    let cursor = IntexFactoryContract::new(storage.clone()).sync_cursor;
    if total == 0 {
        return cursor.clear(&chain_id);
    }
    cursor.write(&chain_id, total)
}

pub(crate) fn stop(storage: &StorageHandle<'_>, chain_id: u32) -> Result<()> {
    let factory = IntexFactoryContract::new(storage.clone());
    factory.off_at.write(&chain_id, storage.now_secs()?)?;
    factory.sync_cursor.clear(&chain_id)
}

/// Puts the next sync messages of each joining chain into the outbox, one write of the sweep
/// budget per message. A series moved by a removal is at most sent twice, never skipped.
pub fn send_series_sync(ctx: &BlockRuntimeContext) -> Result<()> {
    let storage = &ctx.storage;
    let factory = IntexFactoryContract::new(storage.clone());
    let now = storage.now_secs()?;
    let mut budget = PassBudget::per_block();
    for chain_id in crate::targets::series_target_chains(storage)? {
        let stored = factory.sync_cursor.read(&chain_id)?;
        if stored == 0 {
            continue;
        }
        let off_at = factory.off_at.read(&chain_id)?;
        let mut cursor = stored.min(outbe_intex::api::total_series(storage)?);
        while cursor > 0 && budget.fits_writes(1) {
            let batch = next_batch(storage, &mut cursor, now, off_at, &mut budget)?;
            if batch.series.is_empty() {
                break;
            }
            budget.admit_writes(1);
            batch.push(storage, chain_id)?;
        }
        if cursor == 0 {
            factory.sync_cursor.clear(&chain_id)?;
        } else if cursor != stored {
            factory.sync_cursor.write(&chain_id, cursor)?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct Batch {
    series: Vec<IntexSeriesParams>,
    called_at: Vec<u64>,
}

impl Batch {
    fn push(&self, storage: &StorageHandle<'_>, chain_id: u32) -> Result<()> {
        crate::outbox::push_to(
            storage,
            &[chain_id],
            Label::new(MSG_INTEX_SERIES_SYNC, 0, [self.series.len() as u32, 0, 0]),
            crate::transport::gas::intex_series(self.series.len()),
            &encode_intex_series_sync(&self.series, &self.called_at)?,
        )
    }
}

/// The series below `cursor` the chain gets, walking down, up to one message and the visits left.
fn next_batch(
    storage: &StorageHandle<'_>,
    cursor: &mut u32,
    now: u64,
    off_at: u64,
    budget: &mut PassBudget,
) -> Result<Batch> {
    let mut batch = Batch::default();
    while *cursor > 0 && batch.series.len() < MAX_SERIES_PER_MESSAGE && budget.visit() {
        *cursor -= 1;
        let id = outbe_intex::api::series_id_at(storage, *cursor)?;
        let record = outbe_intex::api::get_series(storage, id)?;
        let stamp = outbe_intex::api::call_stamp(storage, &record)?;
        let called_at = match stamp.state(now) {
            IntexState::Forfeited if record.issued_at >= off_at => continue,
            IntexState::Forfeited | IntexState::Called => stamp.called_at,
            IntexState::Issued => 0,
        };
        batch.series.push(payload(&record)?);
        batch.called_at.push(called_at);
    }
    Ok(batch)
}

fn payload(record: &SeriesRecord) -> Result<IntexSeriesParams> {
    Ok(IntexSeriesParams {
        seriesId: record.series_id.into(),
        emissionDay: record.emission_day.into(),
        issuedAt: record.issued_at,
        totalUnits: record.total_units,
        promisLoadMinor: u128::try_from(record.promis_load_minor)
            .map_err(|_| IntexFactoryError::PromisOverflow)?,
        entryPriceMinor: to_wire_price(record.entry_price_minor)?,
        callNoticePeriod: record.call_notice_period_seconds,
        issuanceCurrency: record.issuance_currency,
        referenceCurrency: record.reference_currency,
        callWindow: record.call_window_seconds,
        callThreshold: record.call_threshold_seconds,
        callPriceMinor: to_wire_price(record.call_price_minor)?,
        transitMargin: record.transit_margin_seconds,
    })
}
