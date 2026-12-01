//! Native precompile for `AttestersRegistry` (`0x000000000000000000000000000000000000EE16`).

pub mod errors;
pub mod precompile;
pub mod runtime;
pub mod schema;

pub use errors::AttestersRegistryError;
pub use precompile::IAttestersRegistry;
pub use schema::{AttesterRecord, AttestersRegistryContract};

#[cfg(test)]
mod tests;
