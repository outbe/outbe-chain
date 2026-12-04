//! External CREATE3 contract addresses owned by `core` domains.

use alloy_primitives::{address, Address};

/// IntexNFT1155: the Intex ERC-1155 series balance ledger, not a precompile. CREATE3 proxy under salt
/// "IntexNFT1155v8.0.0", deployer 0x2Af7d3C5…1c05, factory 0xe78edad9…d14b.
#[cfg(not(feature = "e2e-test"))]
pub const INTEX_NFT1155_ADDRESS: Address = address!("0x601792eAD5E18B7c1a56d0dfE0d4c7c0Cc73A217");
#[cfg(feature = "e2e-test")]
pub const INTEX_NFT1155_ADDRESS: Address = address!("0x587e2CFbFFDfCfDffF66bE813613aeC8f0178FE6");

/// The ERC-7786 hub on Outbe, which delivers the messages of the target chains. CREATE3 proxy
/// under salt "ERC7786Bridgev8.0.0", same deployer and factory.
#[cfg(not(feature = "e2e-test"))]
pub const ERC7786_HUB_ADDRESS: Address = address!("0x972af8B0E409d745d8F5ca2F7531586128a6408F");
#[cfg(feature = "e2e-test")]
pub const ERC7786_HUB_ADDRESS: Address = address!("0x2cFdf7b8b56300d97F90f51Dc489dbc77dC15555");

/// IntexAuctionTargetRouter, the same address on every target chain and on Outbe. CREATE3 proxy
/// under salt "IntexAuctionTargetRouterv8.0.0", same deployer and factory.
#[cfg(not(feature = "e2e-test"))]
pub const INTEX_AUCTION_TARGET_ROUTER_ADDRESS: Address =
    address!("0x5BD3c9051630082b56d8D09777FEC5598016860F");
#[cfg(feature = "e2e-test")]
pub const INTEX_AUCTION_TARGET_ROUTER_ADDRESS: Address =
    address!("0xC4C3A0b904D4F928BD7BA41bc8aE7Ce976A8Cb8b");

/// WCOEN on Outbe. CREATE3 proxy under salt "WCOENv8.0.0", same deployer and factory.
#[cfg(not(feature = "e2e-test"))]
pub const WCOEN_ADDRESS: Address = address!("0x9dC5964751984d913e19A5c5E4cCF17B1dC75013");
#[cfg(feature = "e2e-test")]
pub const WCOEN_ADDRESS: Address = address!("0x5C8E0466cCD1f66A85f167Fa3ec75E5F48C7145F");

/// The WCOEN token bridge, the same address on every chain. CREATE3 proxy under salt
/// "WCOENBridgev8.0.0", same deployer and factory.
#[cfg(not(feature = "e2e-test"))]
pub const WCOEN_BRIDGE_ADDRESS: Address = address!("0x819eAaF036b4265E65074130BDa93ac0F8C8Fd88");
#[cfg(feature = "e2e-test")]
pub const WCOEN_BRIDGE_ADDRESS: Address = address!("0x189b63A6583Ffd67082D15456F0fACD0CBb2B631");
