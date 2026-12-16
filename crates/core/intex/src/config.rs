//! Genesis-selectable parameter profile for Intex: `MAINNET` (real timings),
//! `TESTNET` (short timings) and `E2E` (short notice and transit margin) are fixed
//! here. A chain picks one via the `config_profile` selector byte seeded from genesis.
//! An unset byte resolves by network, so only mainnet runs MAINNET.

use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::time::SECONDS_PER_DAY_U32;

use crate::constants::{
    CALL_NOTICE_PERIOD, CALL_RATE_PCT, CALL_THRESHOLD, CALL_WINDOW, TRANSIT_MARGIN,
};
use crate::errors::IntexError;
use crate::schema::IntexContract;

pub use outbe_core_common::profile::{PROFILE_AUTO, PROFILE_E2E, PROFILE_MAINNET, PROFILE_TESTNET};

/// Resolved Intex protocol parameters. Periods are seconds. Rates are
/// percentage points over [`outbe_core_common::markup::PRICE_RATE_DEN`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntexParams {
    pub call_window_seconds: u32,
    pub call_threshold_seconds: u32,
    pub call_notice_period_seconds: u32,
    pub transit_margin_seconds: u32,
    pub call_rate: u16,
    /// Launch rung of the Promis load ladder (`10^promis_load_launch_exponent` minor units).
    pub promis_load_launch_exponent: u32,
}

impl IntexParams {
    /// Real protocol timings. This is the default on mainnet.
    pub const MAINNET: Self = Self {
        call_window_seconds: CALL_WINDOW,
        call_threshold_seconds: CALL_THRESHOLD,
        call_notice_period_seconds: CALL_NOTICE_PERIOD,
        transit_margin_seconds: TRANSIT_MARGIN,
        call_rate: CALL_RATE_PCT,
        promis_load_launch_exponent: 12,
    };

    /// Short timings for dev/test. `called` is day-granular (daily VWAP scan),
    /// so window/threshold stay whole multiples of a day.
    pub const TESTNET: Self = Self {
        call_window_seconds: 3 * SECONDS_PER_DAY_U32,
        call_threshold_seconds: 2 * SECONDS_PER_DAY_U32,
        call_notice_period_seconds: 3 * SECONDS_PER_DAY_U32,
        transit_margin_seconds: TRANSIT_MARGIN,
        call_rate: 4,
        promis_load_launch_exponent: 12,
    };

    /// TESTNET terms with a notice and a transit margin the end-to-end tests wait out
    /// in real time.
    pub const E2E: Self = Self {
        call_notice_period_seconds: 1_800,
        transit_margin_seconds: 60,
        ..Self::TESTNET
    };

    pub fn from_selector(selector: u8, chain_id: u64) -> Result<Self> {
        outbe_core_common::profile::select(
            selector,
            chain_id,
            Self::MAINNET,
            Self::TESTNET,
            Self::E2E,
        )
        .ok_or_else(|| IntexError::UnknownProfileSelector(selector).into())
    }
}

/// Resolve the profile a chain was seeded with.
pub fn read(storage: &StorageHandle<'_>) -> Result<IntexParams> {
    read_from(&IntexContract::new(storage.clone()), storage.chain_id()?)
}

pub(crate) fn read_from(intex: &IntexContract<'_>, chain_id: u64) -> Result<IntexParams> {
    IntexParams::from_selector(intex.config_profile.read()?, chain_id)
}
