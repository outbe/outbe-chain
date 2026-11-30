//! Local storage helpers for the Desis module.

use alloy_primitives::U256;
use outbe_primitives::error::Result;
use outbe_primitives::storage::dsl::{Map, Value};
use outbe_system_common::time::EmissionDate;

use crate::schema::{
    AuctionConfig, AuctionStage, DesisContract, IntexAuctionBidData, IntexCallTrigger,
    ReferenceCurrencyPrice,
};

impl<'storage> DesisContract<'storage> {
    pub(crate) fn track_intake_chain(&self, day: EmissionDate, chain: u32) -> Result<()> {
        let key = Self::chain_key(day, chain);
        if self.intake_chain_member.read(&key)? != 0 {
            return Ok(());
        }
        // Registry indices are u32, matching the chain identifier domain. Reject overflow.
        let count = self.intake_chain_count.read(&day)?;
        let next = count
            .checked_add(1)
            .ok_or(crate::DesisError::InvalidCleanupState)?;
        self.intake_chain_at
            .write(&Self::chain_key(day, count), chain)?;
        self.intake_chain_member.write(&key, 1)?;
        self.intake_chain_count.write(&day, next)
    }

    /// Queue a terminal day once, without consulting any remote contract.
    pub fn queue_intake_cleanup(&self, day: EmissionDate) -> Result<()> {
        if day.value() == 0
            || !matches!(
                self.read_stage(day)?,
                AuctionStage::Completed | AuctionStage::Canceled | AuctionStage::Failed
            )
        {
            return Err(crate::DesisError::InvalidCleanupState.into());
        }
        match self.cleanup_pending.read(&day)? {
            1 | 2 => return Ok(()),
            0 => {}
            _ => return Err(crate::DesisError::InvalidCleanupState.into()),
        }
        let head = self.cleanup_head.read()?;
        let tail = self.cleanup_tail.read()?;
        if (head == 0) != (tail == 0) {
            return Err(crate::DesisError::InvalidCleanupState.into());
        }
        if tail == 0 {
            self.cleanup_head.write(day.value())?;
        } else {
            self.cleanup_next
                .write(&EmissionDate::new(tail), day.value())?;
        }
        self.cleanup_tail.write(day.value())?;
        self.cleanup_pending.write(&day, 1)
    }

    // --- AuctionStage ---

    pub(crate) fn read_stage(&self, emission_day: EmissionDate) -> Result<AuctionStage> {
        let raw = self.auction_stage.read(&emission_day)?;
        AuctionStage::from_u8(raw).map_err(Into::into)
    }

    pub(crate) fn write_stage(
        &self,
        emission_day: EmissionDate,
        stage: AuctionStage,
    ) -> Result<()> {
        self.auction_stage.write(&emission_day, stage as u8)
    }

    // --- AuctionConfig ---

    pub(crate) fn read_auction_config(&self, emission_day: EmissionDate) -> Result<AuctionConfig> {
        let promis_load_minor = self.config_promis_load_minor.read(&emission_day)?;
        Ok(AuctionConfig {
            promis_load_minor: u128::try_from(promis_load_minor)
                .map_err(|_| crate::DesisError::InvalidEmissionDay(emission_day))?,
            call_trigger: IntexCallTrigger {
                call_window_seconds: self.config_call_window_seconds.read(&emission_day)?,
                call_threshold_seconds: self.config_call_threshold_seconds.read(&emission_day)?,
                call_notice_period_seconds: self
                    .config_call_notice_period_seconds
                    .read(&emission_day)?,
                transit_margin_seconds: self.config_transit_margin_seconds.read(&emission_day)?,
            },
            min_bid_rate: self.config_min_bid_rate.read(&emission_day)?,
            min_bid_quantity: self.config_min_bid_quantity.read(&emission_day)? as u16,
            bid_bond_minor: u128::try_from(self.config_bid_bond_minor.read(&emission_day)?)
                .map_err(|_| crate::DesisError::InvalidEmissionDay(emission_day))?,
            reference_prices: self.read_reference_prices(emission_day)?,
        })
    }

    pub(crate) fn read_reference_prices(
        &self,
        emission_day: EmissionDate,
    ) -> Result<Vec<ReferenceCurrencyPrice>> {
        let count = self.reference_price_count.read(&emission_day)?;
        let mut rows = Vec::with_capacity(count as usize);
        for index in 0..count {
            let key = Self::reference_price_key(emission_day, index);
            rows.push(ReferenceCurrencyPrice {
                iso_code: self.reference_price_iso.read(&key)? as u16,
                entry_price_minor: self.reference_entry_price_minor.read(&key)?,
                call_price_minor: self.reference_call_price_minor.read(&key)?,
            });
        }
        Ok(rows)
    }

    /// Written once per day, at auction start: the price rows are keyed by index and
    /// the tail beyond `reference_price_count` is never cleared.
    pub(crate) fn write_auction_config(
        &self,
        emission_day: EmissionDate,
        cfg: &AuctionConfig,
    ) -> Result<()> {
        self.config_promis_load_minor
            .write(&emission_day, U256::from(cfg.promis_load_minor))?;
        self.config_call_window_seconds
            .write(&emission_day, cfg.call_trigger.call_window_seconds)?;
        self.config_call_threshold_seconds
            .write(&emission_day, cfg.call_trigger.call_threshold_seconds)?;
        self.config_call_notice_period_seconds
            .write(&emission_day, cfg.call_trigger.call_notice_period_seconds)?;
        self.config_transit_margin_seconds
            .write(&emission_day, cfg.call_trigger.transit_margin_seconds)?;
        self.config_min_bid_rate
            .write(&emission_day, cfg.min_bid_rate)?;
        self.config_min_bid_quantity
            .write(&emission_day, u32::from(cfg.min_bid_quantity))?;
        self.config_bid_bond_minor
            .write(&emission_day, U256::from(cfg.bid_bond_minor))?;
        self.reference_price_count
            .write(&emission_day, cfg.reference_prices.len() as u32)?;
        for (index, row) in cfg.reference_prices.iter().enumerate() {
            let key = Self::reference_price_key(emission_day, index as u32);
            self.reference_price_iso
                .write(&key, u32::from(row.iso_code))?;
            self.reference_entry_price_minor
                .write(&key, row.entry_price_minor)?;
            self.reference_call_price_minor
                .write(&key, row.call_price_minor)?;
        }
        Ok(())
    }

    // --- bid storage (per chain) ---

    pub(crate) fn append_bid(
        &self,
        emission_day: EmissionDate,
        chain_id: u32,
        bid: &IntexAuctionBidData,
    ) -> Result<u32> {
        let chain_key = Self::chain_key(emission_day, chain_id);
        let index = self.chain_bid_count.read(&chain_key)?;
        self.write_bid_at(emission_day, chain_id, index, bid)?;
        self.chain_bid_count.write(&chain_key, index + 1)?;
        let day_count = self.day_bid_count.read(&emission_day)?;
        self.day_bid_count.write(&emission_day, day_count + 1)?;
        Ok(index)
    }

    pub(crate) fn read_bid_at(
        &self,
        emission_day: EmissionDate,
        chain_id: u32,
        index: u32,
    ) -> Result<IntexAuctionBidData> {
        let key = Self::bid_key(emission_day, chain_id, index);
        let packed = self.bid_packed.read(&key)?;
        let limbs = packed.as_limbs();
        Ok(IntexAuctionBidData {
            bidder_address: self.bid_bidder.read(&key)?,
            intex_bid_rate: limbs[0] as u32,
            timestamp: limbs[1] as u32,
            intex_quantity: (limbs[1] >> 32) as u16,
            issuance_currency: (limbs[1] >> 48) as u16,
            reference_currency: limbs[2] as u16,
        })
    }

    fn write_bid_at(
        &self,
        emission_day: EmissionDate,
        chain_id: u32,
        index: u32,
        bid: &IntexAuctionBidData,
    ) -> Result<()> {
        let key = Self::bid_key(emission_day, chain_id, index);
        self.bid_bidder.write(&key, bid.bidder_address)?;
        // The currency pair rides the free limbs of the same word: no new map and no
        // attribute-order change.
        let packed = U256::from_limbs([
            u64::from(bid.intex_bid_rate),
            (u64::from(bid.issuance_currency) << 48)
                | (u64::from(bid.intex_quantity) << 32)
                | u64::from(bid.timestamp),
            u64::from(bid.reference_currency),
            0,
        ]);
        self.bid_packed.write(&key, packed)
    }

    /// Load the chains' bids into memory, tagged with their source chain.
    pub(crate) fn read_chains_bids(
        &self,
        emission_day: EmissionDate,
        chain_ids: &[u32],
    ) -> Result<Vec<(u32, IntexAuctionBidData)>> {
        let mut bids = Vec::new();
        for &chain_id in chain_ids {
            let count = self
                .chain_bid_count
                .read(&Self::chain_key(emission_day, chain_id))?;
            for i in 0..count {
                bids.push((chain_id, self.read_bid_at(emission_day, chain_id, i)?));
            }
        }
        Ok(bids)
    }

    // --- clearing fan-in gate (dense active set) ---

    /// Append a day to the gate-active set (idempotent).
    pub(crate) fn push_gate_active(&mut self, emission_day: EmissionDate) -> Result<()> {
        self.gate_active().push(emission_day)
    }

    /// Remove a day from the gate-active set via swap-remove (idempotent).
    pub(crate) fn remove_gate_active(&mut self, emission_day: EmissionDate) -> Result<()> {
        self.gate_active().remove(emission_day)
    }

    /// Append a day to the schedule-active set (idempotent).
    pub(crate) fn push_sched_active(&mut self, emission_day: EmissionDate) -> Result<()> {
        self.sched_active().push(emission_day)
    }

    /// Remove a day from the schedule-active set via swap-remove (idempotent).
    pub(crate) fn remove_sched_active(&mut self, emission_day: EmissionDate) -> Result<()> {
        self.sched_active().remove(emission_day)
    }

    /// The days with a scheduled auction that has no end state yet.
    pub(crate) fn sched_active_days(&self) -> Result<Vec<EmissionDate>> {
        (0..self.sched_active_count.read()?)
            .map(|index| Ok(self.sched_active_at.read(&index)?.into()))
            .collect()
    }

    fn gate_active(&self) -> DenseDaySet<'_, 'storage> {
        DenseDaySet {
            count: &self.gate_active_count,
            at: &self.gate_active_at,
            slot: &self.gate_active_slot,
        }
    }

    fn sched_active(&self) -> DenseDaySet<'_, 'storage> {
        DenseDaySet {
            count: &self.sched_active_count,
            at: &self.sched_active_at,
            slot: &self.sched_active_slot,
        }
    }

    // --- last cleared series ---

    pub(crate) fn read_last_cleared_emission_day(&self) -> Result<EmissionDate> {
        self.last_cleared_emission_day.read()
    }

    pub(crate) fn write_last_cleared_emission_day(&self, emission_day: EmissionDate) -> Result<()> {
        self.last_cleared_emission_day.write(emission_day)
    }

    pub(crate) fn read_last_clearing_issued_count(&self) -> Result<u32> {
        self.last_clearing_issued_count.read()
    }

    pub(crate) fn write_last_clearing_issued_count(&self, count: u32) -> Result<()> {
        self.last_clearing_issued_count.write(count)
    }
}

/// A dense set of days: `at` lists them by index, `slot` maps a day to its index + 1.
struct DenseDaySet<'a, 'storage> {
    count: &'a Value<'storage, u32>,
    at: &'a Map<'storage, u32, u32>,
    slot: &'a Map<'storage, EmissionDate, u32>,
}

impl DenseDaySet<'_, '_> {
    fn push(&self, emission_day: EmissionDate) -> Result<()> {
        if self.slot.read(&emission_day)? != 0 {
            return Ok(());
        }
        let count = self.count.read()?;
        self.at.write(&count, emission_day.value())?;
        // store index + 1 so that 0 unambiguously means "absent".
        self.slot.write(&emission_day, count + 1)?;
        self.count.write(count + 1)?;
        Ok(())
    }

    fn remove(&self, emission_day: EmissionDate) -> Result<()> {
        let slot1 = self.slot.read(&emission_day)?;
        if slot1 == 0 {
            return Ok(());
        }
        let idx = slot1 - 1;
        let last = self.count.read()? - 1;
        if idx != last {
            let last_day: EmissionDate = self.at.read(&last)?.into();
            self.at.write(&idx, last_day.value())?;
            self.slot.write(&last_day, idx + 1)?;
        }
        self.at.clear(&last)?;
        self.slot.clear(&emission_day)?;
        self.count.write(last)?;
        Ok(())
    }
}
