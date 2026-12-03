//! Dispatch for the CrosschainBridge precompile, the owner of every multi-chain
//! contract.

use alloy_primitives::{Address, Bytes, U256};
use alloy_sol_types::{sol, SolCall, SolInterface};
use outbe_primitives::dispatch::{
    dispatch_call, mutate, mutate_void_payable, reject_value_unless_payable, view,
    PayableCallContext,
};
use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::crosschain_bridge::OwnerCalls;

use crate::schema::CrosschainBridgeContract;

/// Selectors that accept native value: only `fund`, the top-up of the balance
/// that pays Interchain Account dispatch fees. The route table binds this list
/// to the address's `ValuePolicy` at compile time.
pub const PAYABLE_SELECTORS: &[[u8; 4]] = &[ICrosschainBridge::fundCall::SELECTOR];

sol!(
    #![sol(alloy_sol_types = alloy_sol_types, extra_derives(Debug, PartialEq))]
    "../../../contracts/precompiles/src/ICrosschainBridge.sol"
);

/// Dispatch for the CrosschainBridge precompile.
pub fn dispatch(
    storage: StorageHandle,
    data: &[u8],
    caller: Address,
    value: U256,
) -> Result<Bytes> {
    reject_value_unless_payable(data, PAYABLE_SELECTORS, &value)?;
    if data
        .get(..4)
        .and_then(|selector| <[u8; 4]>::try_from(selector).ok())
        .is_some_and(OwnerCalls::valid_selector)
    {
        return dispatch_owner_call(storage, data, caller);
    }
    dispatch_call(
        data,
        ICrosschainBridge::ICrosschainBridgeCalls::abi_decode,
        |call| {
            use ICrosschainBridge::ICrosschainBridgeCalls::*;
            let mut bridge = CrosschainBridgeContract::new(storage.clone());
            match call {
                fund(c) => mutate_void_payable(
                    &storage,
                    c,
                    PayableCallContext {
                        selectors: PAYABLE_SELECTORS,
                        sender: caller,
                        value,
                    },
                    |sender, _, amount| bridge.fund(sender, amount),
                ),
                remoteAccount(c) => view(c, |c| bridge.remote_account(c.domain)),
            }
        },
    )
}

/// An owner call of node code, admitted once by the ticket of its calldata.
fn dispatch_owner_call(storage: StorageHandle, data: &[u8], caller: Address) -> Result<Bytes> {
    let mut bridge = CrosschainBridgeContract::new(storage.clone());
    bridge.take_ticket(data)?;
    dispatch_call(data, OwnerCalls::abi_decode, |call| match call {
        OwnerCalls::callLocal(c) => mutate(&storage, c, caller, |_, c| {
            bridge.call_local(c.call.to, c.call.value, c.call.data)
        }),
        OwnerCalls::callRemote(c) => mutate(&storage, c, caller, |_, c| {
            bridge.call_remote(c.domain, &c.calls, c.gasLimit)
        }),
    })
}
