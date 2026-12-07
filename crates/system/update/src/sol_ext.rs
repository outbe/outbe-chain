//! Outbound sub-call ABI surface: the upgrade function of our UUPS proxies.
//! This is NOT the precompile's own inbound ABI (`precompile::IUpdate`).

use alloy_sol_types::sol;

sol!("../../../contracts/shared/src/IUUPSUpgradeable.sol");
