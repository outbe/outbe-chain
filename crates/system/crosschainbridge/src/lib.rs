//! `crosschainbridge` - the owner of every multi-chain contract (`0x...EE15`).
//!
//! The precompile at the owner address is in this crate. It owns the ERC-7786
//! hub, the gateway adapters, the token bridges and the Hyperlane core
//! contracts: on Outbe directly, on every other chain through its Interchain
//! Account.
//!
//! - `runtime` runs the owner calls (`call_local`, `call_remote`) and pays
//!   remote dispatch fees from the address balance. `fund` adds value
//!   to that balance.
//! - Node code makes the owner calls through `outbe_system_common::crosschain_bridge`:
//!   the HyperlaneController (`0x...EE14`) for its ISM rotation, bootstrap and
//!   Hyperlane chain votes, Update for an approved `upgradeContracts` proposal,
//!   Desis and IntexFactory for their Intex messages. The precompile admits an
//!   owner call only with the transient ticket of its calldata.
//!
//! It has no vote target and no persistent storage; transient slot 0 holds the
//! ticket of the next owner call.

pub mod errors;
pub mod precompile;
pub mod runtime;
pub mod schema;

#[cfg(test)]
mod tests;
