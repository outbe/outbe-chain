//! The vote that sets the mode of an Intex target chain, applied at the tally:
//! `{"operation":"setTargetChain","chainId":97,"mode":"off" | "series" | "auctions"}`.

use alloy_primitives::{Address, U256};
use outbe_hyperlanecontroller::HyperlaneControllerContract;
use outbe_intexfactory::targets::{self, TargetMode};
use outbe_intexfactory::IntexFactoryContract;
use outbe_primitives::block::BlockRuntimeContext;
use outbe_primitives::error::{PrecompileError, Result};
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::addresses::DESIS_ADDRESS;
use outbe_system_common::vote_target::{
    decode_proposal_payload, decode_stored_proposal_payload, TargetExecutionOutcome, VoteTarget,
    VoteTargetContext, VoteTargetError,
};
use serde::Deserialize;

use crate::{DesisContract, DesisError};

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Mode {
    Off,
    Series,
    Auctions,
}

impl From<Mode> for TargetMode {
    fn from(mode: Mode) -> Self {
        match mode {
            Mode::Off => Self::Off,
            Mode::Series => Self::Series,
            Mode::Auctions => Self::Auctions,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(
    tag = "operation",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum Action {
    SetTargetChain { chain_id: u32, mode: Mode },
}

impl Action {
    fn decode(payload: &[u8]) -> Result<Self> {
        let action: Self =
            serde_json::from_slice(payload).map_err(|_| VoteTargetError::InvalidPayload)?;
        let Self::SetTargetChain { chain_id, .. } = action;
        if chain_id == 0 {
            return Err(VoteTargetError::InvalidPayload.into());
        }
        Ok(action)
    }

    fn apply(&self, storage: &StorageHandle<'_>) -> Result<()> {
        let Self::SetTargetChain { chain_id, mode } = *self;
        set_target_chain(storage, chain_id, mode.into())
    }
}

/// Sets the mode of `chain_id` once the checks of the vote pass.
pub(crate) fn set_target_chain(
    storage: &StorageHandle<'_>,
    chain_id: u32,
    mode: TargetMode,
) -> Result<()> {
    let entry = targets::target_mode(storage, chain_id)?;
    let current = entry.unwrap_or(TargetMode::Off);
    if current == mode {
        return Err(DesisError::TargetChainModeUnchanged(chain_id, mode as u8).into());
    }
    if current == TargetMode::Off {
        let ism = HyperlaneControllerContract::new(storage.clone())
            .ism_by_domain
            .read(&chain_id)?;
        if ism.is_zero() {
            return Err(DesisError::TargetChainUnknownToHyperlane(chain_id).into());
        }
        if !outboxes_empty(storage, chain_id)? {
            return Err(DesisError::TargetChainOutboxNotEmpty(chain_id).into());
        }
        if entry.is_none() && targets::is_full(storage)? {
            free_an_entry(storage)?;
        }
    }
    if mode == TargetMode::Off {
        if current != TargetMode::Series {
            return Err(DesisError::TargetChainNotInSeries(chain_id).into());
        }
        for day in DesisContract::new(storage.clone()).sched_active_days()? {
            if targets::day_targets(storage, day)?.contains(&chain_id) {
                return Err(DesisError::TargetChainInOpenDay(chain_id, day).into());
            }
        }
    }
    targets::set_target_chain(storage, chain_id, mode)
}

fn outboxes_empty(storage: &StorageHandle<'_>, chain_id: u32) -> Result<bool> {
    Ok(IntexFactoryContract::new(storage.clone())
        .outbox()
        .len(chain_id)?
        == 0
        && DesisContract::new(storage.clone()).outbox().len(chain_id)? == 0)
}

/// Removes the first chain in Off with nothing left to drop; with none, the registry stays full.
fn free_an_entry(storage: &StorageHandle<'_>) -> Result<()> {
    for chain_id in targets::off_target_chains(storage)? {
        if outboxes_empty(storage, chain_id)? {
            return targets::remove_off_target_chain(storage, chain_id);
        }
    }
    Ok(())
}

/// Validator-only, zero-value vote target of Desis.
pub struct DesisVoteTarget;

impl VoteTarget for DesisVoteTarget {
    fn target_module(&self) -> Address {
        DESIS_ADDRESS
    }

    fn validate(&self, payload: &[u8], _context: VoteTargetContext) -> Result<()> {
        decode_proposal_payload(payload)?;
        Action::decode(payload).map(|_| ())
    }

    fn handle_approved(
        &self,
        ctx: &BlockRuntimeContext,
        _proposal_id: U256,
        payload: &[u8],
        _context: VoteTargetContext,
    ) -> Result<TargetExecutionOutcome> {
        decode_stored_proposal_payload(payload, "Desis")?;
        let action = Action::decode(payload)
            .map_err(|_| VoteTargetError::stored_payload_invalid("Desis"))?;
        match ctx.storage.with_checkpoint(|| action.apply(&ctx.storage)) {
            Ok(()) => Ok(TargetExecutionOutcome::Applied),
            Err(error @ (PrecompileError::Revert(_) | PrecompileError::RevertBytes(_))) => {
                Ok(TargetExecutionOutcome::Error {
                    reason: error.to_string(),
                })
            }
            Err(error) => Err(error),
        }
    }
}
