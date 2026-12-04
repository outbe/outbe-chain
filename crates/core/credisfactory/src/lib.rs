//! Credis factory precompile (`0x1009`). Runs the steps of a Credis. Its collateral is
//! native COEN that the Credis module holds:
//!
//! - `createCredisReservation` fixes the terms of one Credis. The factory holds its escrow:
//!   the amount of the vault, the COEN of the CCA and, after `fundCredisReservation`, the
//!   payment. `cancelCredisReservation` returns the three.
//! - `issueCredis` issues the Credis of a reservation. The value of the command is the
//!   collateral, and it goes to the Credis module.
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
pub mod credis_reservation;
pub mod errors;
pub mod hooks;
pub mod precompile;
pub mod rules;
pub mod runtime;
pub mod schema;
mod sol_ext;
mod state;
mod token;

pub use hooks::CredisFactoryModule;
pub use schema::{CredisFactoryContract, CredisReservation};

#[cfg(test)]
mod tests;
