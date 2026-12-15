use outbe_macros::{contract, storage_schema};
use outbe_system_common::addresses::CROSSCHAIN_BRIDGE_ADDRESS;

#[storage_schema]
#[contract(addr = CROSSCHAIN_BRIDGE_ADDRESS)]
pub struct CrosschainBridgeContract {
    /// Distinguishes identical local batches, including those sent in the same block.
    #[attribute(order = 0)]
    pub loopback_nonce: outbe_primitives::storage::dsl::Value<u64>,
}
