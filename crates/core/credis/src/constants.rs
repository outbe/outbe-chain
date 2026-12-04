//! Module-local protocol constants for Credis.

use outbe_system_common::time::SECONDS_PER_DAY_U32;

pub const TOKEN_NAME: &str = "Credis";
pub const TOKEN_SYMBOL: &str = "CREDIS";
pub const TOKEN_DESCRIPTION: &str = concat!(
    "Credis is a soul-bound right on the Outbe network, held by its owner and backed by ",
    "a collateral of COEN. Its owner settles it in the original asset, fee first, and each ",
    "settlement frees collateral in proportion to the amount it covers. A called Credis must be ",
    "settled by its settlement deadline, otherwise it is forfeited."
);

/// The most ids that one `cleanupCredis` command takes.
pub const MAX_CLEANUP_IDS: usize = 64;

/// The PROD call price adds 64% to the entry price. A sustained breach arms the call.
pub const CALL_RATE_PCT: u16 = 64;

/// Evaluation window for the call, in closed UTC days: the daily scan looks
/// back this far over the official daily reference series. Distinct from
/// [`CALL_NOTICE_PERIOD`], which is the settlement window the call itself opens.
pub const CALL_LOOKBACK_DAYS: u32 = 28;

/// Qualifying days within the lookback window that arm a call. A day at or
/// below the call price does not count. A day with no published price also
/// does not count. Thus the window absorbs up to
/// `CALL_LOOKBACK_DAYS - CALL_THRESHOLD_DAYS` of either. Mirrors gem's
/// `CALL_WINDOW` / `CALL_THRESHOLD` pair.
pub const CALL_THRESHOLD_DAYS: u32 = 21;

/// [`CALL_LOOKBACK_DAYS`] in seconds: the PROD `call_window_seconds`.
pub const CALL_WINDOW: u32 = CALL_LOOKBACK_DAYS * SECONDS_PER_DAY_U32;

/// [`CALL_THRESHOLD_DAYS`] in seconds: the PROD `call_threshold_seconds`.
pub const CALL_THRESHOLD: u32 = CALL_THRESHOLD_DAYS * SECONDS_PER_DAY_U32;

/// Settlement window that the call opens, in seconds: the PROD
/// `call_notice_period_seconds`.
pub const CALL_NOTICE_PERIOD: u32 = 7 * SECONDS_PER_DAY_U32;

/// Oldest policy rate a reservation accepts, in seconds since its source published it.
pub const MAX_POLICY_RATE_AGE: u32 = 7 * SECONDS_PER_DAY_U32;

pub const SECONDS_PER_HOUR: u64 = 3_600;

/// Day count convention for fee accrual: simple, ACT/365.
pub const DAYS_PER_YEAR: u64 = 365;
