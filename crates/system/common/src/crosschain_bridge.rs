//! Owner calls through CrosschainBridge (`CROSSCHAIN_BRIDGE_ADDRESS`), the owner of every
//! multi-chain contract. Node code calls these functions directly. Each one puts a one-time
//! transient ticket for its calldata and calls the bridge, so the bridge runs the call in its
//! own frame and the callee sees the bridge as `msg.sender`. A call that comes without the
//! ticket, for example from a transaction, reverts.

use alloy_primitives::{keccak256, Address, Bytes, B256, U256};
use alloy_sol_types::{sol, SolCall};
use outbe_primitives::error::{PrecompileError, Result};
use outbe_primitives::storage::StorageHandle;

use crate::addresses::CROSSCHAIN_BRIDGE_ADDRESS;

sol! {
    #![sol(extra_derives(Debug, PartialEq))]
    interface ICrosschainBridgeOwnerCalls {
        /// One owner call.
        struct Call {
            address to;
            uint256 value;
            bytes data;
        }

        /// Calls `call.to` on Outbe as the owner. The owner balance pays `call.value`.
        function callLocal(Call call) external returns (bytes memory);

        /// Runs `calls` on `domain` through the Interchain Account of the owner, in one
        /// message. The owner balance pays the dispatch fee for `gasLimit` gas on `domain`.
        function callRemote(uint32 domain, Call[] calls, uint256 gasLimit)
            external
            returns (bytes32 messageId);
    }
}

pub use ICrosschainBridgeOwnerCalls::{
    callLocalCall, callRemoteCall, Call, ICrosschainBridgeOwnerCallsCalls as OwnerCalls,
};

/// Transient slot of the bridge that holds the ticket of the next owner call.
pub const TICKET_SLOT: U256 = U256::ZERO;

/// Destination gas of a remote call without its own limit. The IGP default of 50000 is less
/// than an Interchain Account call uses.
pub const DEFAULT_REMOTE_GAS_LIMIT: u64 = 200_000;

/// The ticket that admits `calldata` once.
pub fn ticket(calldata: &[u8]) -> U256 {
    U256::from_be_bytes(keccak256(calldata).0)
}

/// A zero-value call of `to`.
pub fn call(to: Address, data: impl Into<Bytes>) -> Call {
    Call {
        to,
        value: U256::ZERO,
        data: data.into(),
    }
}

/// The owner calls `call.to` on Outbe and returns its return data.
pub fn call_local(storage: &StorageHandle<'_>, call: Call) -> Result<Bytes> {
    let returned = enter(storage, callLocalCall { call }.abi_encode())?;
    callLocalCall::abi_decode_returns(&returned).map_err(|_| PrecompileError::RevertBytes(returned))
}

/// The owner runs `calls` on `domain` through its Interchain Account, paying for
/// [`DEFAULT_REMOTE_GAS_LIMIT`] destination gas.
pub fn call_remote(storage: &StorageHandle<'_>, domain: u32, calls: Vec<Call>) -> Result<B256> {
    call_remote_with_gas_limit(storage, domain, calls, DEFAULT_REMOTE_GAS_LIMIT)
}

/// As [`call_remote`], paying for `gas_limit` destination gas.
pub fn call_remote_with_gas_limit(
    storage: &StorageHandle<'_>,
    domain: u32,
    calls: Vec<Call>,
    gas_limit: u64,
) -> Result<B256> {
    let data = callRemoteCall {
        domain,
        calls,
        gasLimit: U256::from(gas_limit),
    }
    .abi_encode();
    let returned = enter(storage, data)?;
    callRemoteCall::abi_decode_returns(&returned).map_err(|_| PrecompileError::RevertBytes(returned))
}

fn enter(storage: &StorageHandle<'_>, data: Vec<u8>) -> Result<Bytes> {
    storage.tstore(CROSSCHAIN_BRIDGE_ADDRESS, TICKET_SLOT, ticket(&data))?;
    let result = storage.call(CROSSCHAIN_BRIDGE_ADDRESS, U256::ZERO, data.into());
    let cleared = storage.tstore(CROSSCHAIN_BRIDGE_ADDRESS, TICKET_SLOT, U256::ZERO);
    let returned = result?;
    cleared?;
    Ok(returned)
}
