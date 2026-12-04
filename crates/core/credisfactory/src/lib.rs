//! Credis factory precompile (`0x1009`). Runs the steps of a Credis. Its collateral is
//! native COEN that the Credis module holds:
//!
//! - `issueCredis` issues the Credis of a reservation. A PayNote spend moves the collateral
//!   to the Credis module.
//! - `settleCredis` applies fee-first payments and sends the freed collateral to the owner.
//! - `forfeitCredis` lets the owner give up an Issued or Called Credis. Its outstanding
//!   collateral burns into the Promis Limit.
//! - [`call`] is the daily Cycle-triggered price-path scan. It calls the groups of
//!   Credis whose breach window filled.
//! - [`close`] closes a called group after its settlement window. It burns the sum of the
//!   outstanding collateral of the group into the Promis Limit, one time.

pub mod call;
pub(crate) mod call_state;
pub mod close;
pub mod errors;
pub mod hooks;
pub mod precompile;
pub mod rules;
pub mod runtime;
mod sol_ext;

pub use hooks::CredisFactoryModule;

#[cfg(test)]
mod tests;
