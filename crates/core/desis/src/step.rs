//! The block step of Desis, after the Cycle: the auctions with a step due, one cleanup page, then
//! the outbox.

use std::panic::{catch_unwind, AssertUnwindSafe};

use alloy_sol_types::SolCall;
use outbe_primitives::block::BlockRuntimeContext;
use outbe_primitives::error::{PrecompileError, Result};
use outbe_system_common::addresses::DESIS_ADDRESS;
use outbe_system_common::time::timestamp_to_date_key;

use crate::constants::{ADVANCE_AUCTIONS_BUDGET_GAS, CLEANUP_BUDGET_GAS, CLEARING_BUDGET_GAS};
use crate::precompile::IDesis;

#[cfg(any(test, feature = "test-utils"))]
thread_local! {
    static PART_GAS_SAMPLES: core::cell::RefCell<Vec<(&'static str, u64)>> =
        const { core::cell::RefCell::new(Vec::new()) };
}

/// Drains the gross gas of each part of the block step: `advance`, `complete`, `wake`, `cleanup`.
#[cfg(any(test, feature = "test-utils"))]
pub fn take_step_gas_samples() -> Vec<(&'static str, u64)> {
    PART_GAS_SAMPLES.with(|samples| core::mem::take(&mut *samples.borrow_mut()))
}

/// The begin-block step of Desis. It sub-calls `flush()` last, so Desis is the caller of
/// CrosschainBridge. A failed flush leaves the messages for the next block.
pub struct DesisModule;

impl outbe_primitives::block::ProtocolModule for DesisModule {
    const NAME: &'static str = "desis";

    fn begin_block(ctx: &BlockRuntimeContext<'_>) -> Result<()> {
        run(ctx)?;
        match outbe_intexfactory::transport::outbox::run_flush_step(
            &ctx.storage,
            DESIS_ADDRESS,
            IDesis::flushCall {}.abi_encode().into(),
        ) {
            Err(error @ PrecompileError::Fatal(_)) => {
                tracing::warn!(target: "outbe::desis", %error, "outbox flush skipped");
                Ok(())
            }
            result => result,
        }
    }
}

/// Runs the auctions when the wake time came, then one cleanup page. A part that fails rolls back
/// alone, and the next block tries it again. Only a failure of this node, or the step running out
/// of gas, ends the step.
pub(crate) fn run(ctx: &BlockRuntimeContext<'_>) -> Result<()> {
    let now = ctx.block.timestamp;
    if crate::runtime::wake_due(&ctx.storage, now)? {
        let genesis_day = timestamp_to_date_key(ctx.block.genesis_timestamp);
        isolated(ctx, Some(ADVANCE_AUCTIONS_BUDGET_GAS), "advance", |ctx| {
            crate::runtime::advance_intex_auctions(ctx)
        })?;
        isolated(ctx, None, "complete", |ctx| {
            crate::runtime::complete_one(ctx, Some(CLEARING_BUDGET_GAS))
        })?;
        isolated(ctx, None, "wake", |ctx| {
            crate::runtime::set_next_wake(&ctx.storage, genesis_day, now)
        })?;
    }
    isolated(ctx, Some(CLEANUP_BUDGET_GAS), "cleanup", |ctx| {
        crate::cleanup::run_cleanup(ctx.storage.clone())
    })
}

pub(crate) fn isolated(
    ctx: &BlockRuntimeContext<'_>,
    budget_gas: Option<u64>,
    part: &'static str,
    run: impl FnOnce(&BlockRuntimeContext<'_>) -> Result<()>,
) -> Result<()> {
    let guarded = || match catch_unwind(AssertUnwindSafe(|| run(ctx))) {
        Ok(result) => result,
        Err(_) => {
            tracing::error!(target: "outbe::desis", part, block_number = ctx.block.block_number, "desis step panicked");
            Err(PrecompileError::revert("desis step panicked"))
        }
    };
    #[cfg(any(test, feature = "test-utils"))]
    let before = ctx.storage.gas_used()?;
    let result = match budget_gas {
        Some(gas) => ctx.storage.with_trigger_budget(gas, guarded),
        None => ctx.storage.with_checkpoint(guarded),
    };
    #[cfg(any(test, feature = "test-utils"))]
    {
        let consumed = ctx.storage.gas_used()?.saturating_sub(before);
        PART_GAS_SAMPLES.with(|samples| samples.borrow_mut().push((part, consumed)));
    }
    match result {
        Err(error) if !ends_the_step(&error) => {
            tracing::error!(target: "outbe::desis", part, block_number = ctx.block.block_number, error = ?error, "desis step part rolled back");
            Ok(())
        }
        result => result,
    }
}

/// A failure of this node, a corrupt read of its own store, a misused work budget, or the step out
/// of gas. Every other failure rolls back only its part.
fn ends_the_step(error: &PrecompileError) -> bool {
    error.is_node_local()
        || matches!(
            error,
            PrecompileError::BodyReadCorruption(_)
                | PrecompileError::TriggerScope(_)
                | PrecompileError::OutOfGas
        )
}
