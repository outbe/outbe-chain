//! Outbound sub-call ABI surfaces.
//!
//! The Hyperlane contract interfaces that the controller reads through
//! `StorageHandle::staticcall`. This is NOT the precompile's own inbound ABI
//! (`precompile::IHyperlaneController`).

use alloy_sol_types::sol;

sol!("../../../contracts/crosschain/src/interfaces/IHyperlaneCore.sol");
