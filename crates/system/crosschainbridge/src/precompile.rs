//! Dispatch for the CrosschainBridge precompile, the owner of every multi-chain
//! contract.

use alloy_primitives::{Address, Bytes, U256};
use alloy_sol_types::{sol, SolInterface};
use outbe_primitives::dispatch::{dispatch_call, mutate, reject_value_unless_payable};
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::crosschain_bridge::OwnerCalls;

use crate::schema::CrosschainBridgeContract;

/// Selectors that accept native value: none. The route table binds this list
/// to the address's `ValuePolicy` at compile time.
pub const PAYABLE_SELECTORS: &[[u8; 4]] = &[];

sol! {
    #![sol(alloy_sol_types = alloy_sol_types, extra_derives(Debug, PartialEq))]
    interface ICrosschainBridge {
        error CallerNotAllowed(address caller);
        error NotInitialized();
        error InvalidAddress();
        error InvalidDomain();
        error EmptyCalls();
        error InvalidGasLimit();
        error LoopbackNonceExhausted();
        error InsufficientBalance(uint256 required, uint256 available);
        error UndecodableReturn(string value);

        /// A remote call through the Interchain Account router. `sendId` is the Hyperlane
        /// message id, `dstChainId` the Hyperlane domain of the destination. `feeMinor` pays
        /// for `gasLimit` gas on the destination.
        event RemoteCallSent(bytes32 indexed sendId, uint32 indexed dstChainId, uint256 feeMinor, uint256 gasLimit);
        /// A call on Outbe as the owner.
        event LocalCallApplied(address indexed target, uint256 valueMinor);
    }
}

/// Dispatch for the CrosschainBridge precompile: the owner calls of node code,
/// admitted from a frame in the allowed-caller list.
pub fn dispatch(
    storage: StorageHandle,
    data: &[u8],
    caller: Address,
    value: U256,
) -> Result<Bytes> {
    reject_value_unless_payable(data, PAYABLE_SELECTORS, &value)?;
    CrosschainBridgeContract::require_allowed_caller(caller)?;
    let mut bridge = CrosschainBridgeContract::new(storage.clone());
    dispatch_call(data, OwnerCalls::abi_decode, |call| match call {
        OwnerCalls::callLocal(c) => mutate(&storage, c, caller, |_, c| {
            bridge.call_local(c.call.to, c.call.value, c.call.data)
        }),
        OwnerCalls::callRemote(c) => mutate(&storage, c, caller, |_, c| {
            bridge.call_remote(c.domain, &c.calls, c.gasLimit)
        }),
    })
}
