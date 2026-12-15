//! Sends a message of a module to `receiveFromOutbe` of IntexAuctionTargetRouter on each target
//! chain, as a remote owner call of CrosschainBridge, at the moment the module makes it.

use alloy_primitives::{Bytes, B256};
use alloy_sol_types::{sol, SolCall};
use outbe_core_common::addresses::INTEX_AUCTION_TARGET_ROUTER_ADDRESS;
use outbe_primitives::error::{PassFailure, PrecompileError, Result};
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::crosschain_bridge;

use crate::transport::gas::ica_gas_limit;

/// Gas a send must have left. A caller that runs low, for example a delivery sent with too little
/// gas, fails the work that made the message instead of losing the message in a deep frame.
pub const SEND_GAS_RESERVE: u64 = 1_000_000;

sol! {
    function receiveFromOutbe(bytes message) external;
}

/// What the Sent and SendFailed events of a message carry: its type, its day and up to three
/// more fields of that type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Label {
    pub msg_type: u8,
    pub emission_day: u32,
    pub fields: [u32; 3],
}

impl Label {
    pub fn new(msg_type: u8, emission_day: u32, fields: [u32; 3]) -> Self {
        Self {
            msg_type,
            emission_day,
            fields,
        }
    }
}

/// What the send of a message to one chain did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Sent { chain_id: u32, message_id: B256 },
    Failed { chain_id: u32, error_data: Bytes },
}

/// Remote reverts are reported per chain. A synchronous local failure, exhausted gas
/// or a node-local error must unwind the work that produced the message.
pub fn send_to(
    storage: &StorageHandle<'_>,
    chains: &[u32],
    message_gas: u64,
    payload: &Bytes,
    mut on_outcome: impl FnMut(Outcome) -> Result<()>,
) -> Result<()> {
    let active = crate::targets::series_target_chains(storage)?;
    for &chain_id in chains.iter().filter(|chain_id| active.contains(chain_id)) {
        require_reserve(storage)?;
        let local = u64::from(chain_id) == storage.chain_id()?;
        // The EVM accepts a call to an empty address. This endpoint returns no
        // acknowledgement, so prevent a false success before the router is deployed.
        if local
            && storage.with_account_info(INTEX_AUCTION_TARGET_ROUTER_ADDRESS, |info| {
                Ok(info.is_empty_code_hash())
            })?
        {
            return Err(PrecompileError::revert(
                "local Intex router is not deployed",
            ));
        }
        let outcome = match storage
            .with_checkpoint(|| send(storage, chain_id, message_gas, payload))
        {
            Ok(message_id) => Outcome::Sent {
                chain_id,
                message_id,
            },
            Err(error) if !local && error.pass_failure() == PassFailure::Skip => Outcome::Failed {
                chain_id,
                error_data: revert_data(error),
            },
            Err(error) => return Err(error),
        };
        on_outcome(outcome)?;
    }
    Ok(())
}

/// A Cycle task short of the reserve stays pending; any other caller fails.
fn require_reserve(storage: &StorageHandle<'_>) -> Result<()> {
    if let Some(left) = storage.trigger_budget_remaining()? {
        if left < SEND_GAS_RESERVE {
            return Err(PrecompileError::TriggerBudgetExceeded {
                consumed_gas: SEND_GAS_RESERVE,
                budget_gas: left,
            });
        }
    }
    if storage
        .metered_gas_remaining()?
        .is_some_and(|left| left < SEND_GAS_RESERVE)
    {
        return Err(PrecompileError::OutOfGas);
    }
    Ok(())
}

fn send(
    storage: &StorageHandle<'_>,
    chain_id: u32,
    message_gas: u64,
    payload: &Bytes,
) -> Result<B256> {
    let call = crosschain_bridge::call(
        INTEX_AUCTION_TARGET_ROUTER_ADDRESS,
        receiveFromOutbeCall {
            message: payload.clone(),
        }
        .abi_encode(),
    );
    crosschain_bridge::call_remote_with_gas_limit(
        storage,
        chain_id,
        vec![call],
        ica_gas_limit(message_gas),
    )
}

fn revert_data(error: PrecompileError) -> Bytes {
    match error {
        PrecompileError::RevertBytes(bytes) => bytes,
        other => Bytes::from(other.to_string().into_bytes()),
    }
}
