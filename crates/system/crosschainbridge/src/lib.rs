//! `crosschainbridge` - the owner of every multi-chain contract (`0x...EE15`).
//!
//! The precompile at the owner address is in this crate. It owns the ERC-7786
//! hub, the gateway adapters, the token bridges and the Hyperlane core
//! contracts: on Outbe directly, on every other chain through its Interchain
//! Account.
//!
//! - `runtime` runs the owner calls (`call_local`, `call_remote`). A remote
//!   call pays no dispatch fee: the HyperlaneRelay of Outbe asks none for the
//!   Interchain Account router, and only this address sends through it.
//! - Node code makes the owner calls through `outbe_system_common::crosschain_bridge`:
//!   the HyperlaneController (`0x...EE14`) for its ISM rotation, bootstrap and
//!   Hyperlane chain votes, Update for an approved `upgradeContracts` proposal,
//!   and the Intex messages of Desis and IntexFactory. The precompile admits an
//!   owner call only from a frame in [`constants::ALLOWED_CALLERS`].
//!
//! Local batches run synchronously as the bridge. Only their nonce is stored.

pub mod constants;
pub mod errors;
mod loopback;
pub mod precompile;
pub mod runtime;
pub mod schema;

#[cfg(test)]
mod tests;
