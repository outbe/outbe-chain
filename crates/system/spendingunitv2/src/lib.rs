//! Native precompile for `SpendingUnitV2` (`0x000000000000000000000000000000000000EE19`).

pub mod errors;
pub mod precompile;
pub mod runtime;
pub mod schema;
mod settlement;
pub mod worldwide_day;

pub use errors::SpendingUnitV2Error;
pub use precompile::ISpendingUnitV2;
pub use runtime::{
    seal_id, settlement_id, settlement_message, BN254_FR_MODULUS, MAX_SEALS, POOL_RETENTION_DAYS,
    VERSION,
};
pub use schema::{SpendingUnitV2Contract, SpendingUnitV2Record};
pub use worldwide_day::{day_number, today_utc_plus_14};

#[cfg(test)]
mod tests;
