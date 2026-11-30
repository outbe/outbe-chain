//! Entry points for the begin-block system phases. A non-fatal bridge failure
//! is best effort: the step logs it and emits its Failed event. Node-local
//! storage or fatal invariant failures propagate and abort the block.

use alloy_primitives::{Bytes, U256};
use alloy_sol_types::SolCall;
use outbe_primitives::block::BlockRuntimeContext;
use outbe_primitives::error::{PrecompileError, Result};
use outbe_system_common::addresses::HYPERLANE_CONTROLLER_ADDRESS;
use outbe_validatorset::contract::ValidatorSet;

use crate::precompile::IHyperlaneController;
use crate::schema::HyperlaneControllerContract;

fn should_propagate_hyperlane_error(error: &PrecompileError) -> bool {
    error.is_node_local()
        || matches!(
            error,
            PrecompileError::Fatal(_) | PrecompileError::FatalWithCause(_)
        )
}

/// Mirrors the active validator set into the Hyperlane ISMs by sub-calling
/// the controller's `sync()`. The epoch boundary step is the only caller.
/// The sub-call uses a child frame, so the controller, not the system tx, is
/// the `msg.sender` of its `callLocal` and `callRemote` calls to the owner
/// (`CROSSCHAIN_BRIDGE_ADDRESS`).
pub fn sync_validators(ctx: &BlockRuntimeContext) -> Result<()> {
    let call = IHyperlaneController::syncCall {}.abi_encode().into();
    if let Err(error) = ctx
        .storage
        .call(HYPERLANE_CONTROLLER_ADDRESS, U256::ZERO, call)
    {
        if should_propagate_hyperlane_error(&error) {
            return Err(error);
        }
        tracing::warn!(
            target: "outbe::hyperlane",
            block = ctx.block.block_number,
            %error,
            "hyperlane validator sync skipped"
        );
        HyperlaneControllerContract::new(ctx.storage.clone()).emit(
            IHyperlaneController::ValidatorsAndThresholdApplyFailed {
                errorData: revert_data(error),
            },
        )?;
    }
    Ok(())
}

/// In the first block of each epoch: gives the liveness verdict of the epoch
/// that ended and jails the validators whose Hyperlane agent does not do its
/// work. The boundary step runs before this step in the same block. It
/// already sent the validator set to the ISMs, so the ISMs get the set
/// without the jailed validators at the next epoch boundary. At most one
/// rotation per epoch is in flight: Hyperlane does not keep the delivery
/// order of two rotations.
pub fn run_liveness_window(ctx: &BlockRuntimeContext) -> Result<()> {
    let epoch = ValidatorSet::new(ctx.storage.clone()).epoch_snapshot()?;
    if epoch.start_block != ctx.block.block_number {
        return Ok(());
    }
    let mut controller = HyperlaneControllerContract::new(ctx.storage.clone());
    match ctx.storage.with_checkpoint(|| controller.check_liveness()) {
        Ok(jailed) if !jailed.is_empty() => {
            tracing::info!(
                target: "outbe::hyperlane",
                block = ctx.block.block_number,
                ?jailed,
                "validators jailed for hyperlane liveness"
            );
        }
        Ok(_) => {}
        Err(error) if should_propagate_hyperlane_error(&error) => return Err(error),
        Err(error) => {
            tracing::warn!(
                target: "outbe::hyperlane",
                block = ctx.block.block_number,
                %error,
                "hyperlane liveness window skipped"
            );
            controller.emit(IHyperlaneController::LivenessCheckFailed {
                errorData: revert_data(error),
            })?;
        }
    }
    Ok(())
}

/// The raw revert data of `error`, or its text when it has none.
fn revert_data(error: PrecompileError) -> Bytes {
    match error {
        PrecompileError::RevertBytes(bytes) => bytes,
        other => Bytes::from(other.to_string().into_bytes()),
    }
}

/// Begin-block step of the Hyperlane liveness verdict.
pub struct HyperlaneModule;

impl outbe_primitives::block::ProtocolModule for HyperlaneModule {
    const NAME: &'static str = "hyperlane_slash";

    fn begin_block(ctx: &BlockRuntimeContext<'_>) -> Result<()> {
        run_liveness_window(ctx)
    }
}
