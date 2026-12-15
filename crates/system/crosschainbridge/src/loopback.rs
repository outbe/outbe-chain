//! Outbe Loopback Adapter for owner calls to the local domain.

use alloy_primitives::{keccak256, B256};
use alloy_sol_types::SolValue;
use outbe_primitives::error::Result;
use outbe_system_common::crosschain_bridge::Call;

use crate::errors::CrosschainBridgeError;
use crate::schema::CrosschainBridgeContract;

impl CrosschainBridgeContract<'_> {
    /// The enclosing dispatch checkpoint commits the nonce and the entire batch together.
    pub(super) fn dispatch_loopback(&mut self, domain: u32, calls: &[Call]) -> Result<B256> {
        let nonce = self
            .loopback_nonce
            .read()?
            .checked_add(1)
            .ok_or(CrosschainBridgeError::LoopbackNonceExhausted)?;
        self.loopback_nonce.write(nonce)?;
        for call in calls {
            self.call_local(call.to, call.value, call.data.clone())?;
        }
        Ok(keccak256((domain, self.address, nonce).abi_encode()))
    }
}
