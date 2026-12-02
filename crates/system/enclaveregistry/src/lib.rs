//! Native precompile for `EnclaveRegistry` (`0x000000000000000000000000000000000000EE17`).

pub mod errors;
pub mod precompile;
pub mod runtime;
pub mod schema;
pub mod snp;
mod verification;
mod views;

pub use errors::EnclaveRegistryError;
pub use precompile::IEnclaveRegistry;
pub use runtime::{verify_ed25519_strict, DEFAULT_MAX_SCHEMA, DEFAULT_RETIRING_GRACE, MIN_SCHEMA};
pub use schema::{DeploymentRecord, EnclaveRegistryContract, ProviderPolicyRecord};

#[cfg(test)]
mod tests;
