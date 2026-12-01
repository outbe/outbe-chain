//! A part of the block step of Desis that fails rolls back alone; only a failure of the node ends
//! the step.

use super::*;
use outbe_primitives::block::{BlockContext, BlockRuntimeContext};
use outbe_primitives::error::{PrecompileError, Result};

const RECIPIENT: Address = Address::repeat_byte(0x93);
const MARK_DAY: u32 = 20_231_113;

fn block<'s>(s: &StorageHandle<'s>) -> BlockRuntimeContext<'s> {
    BlockRuntimeContext::new(
        BlockContext {
            block_gas_limit: 0,
            user_gas_used: 0,
            block_number: 1,
            timestamp: NOW,
            chain_id: CHAIN_ID,
            genesis_hash: alloy_primitives::B256::ZERO,
            genesis_timestamp: NOW,
            proposer: Address::ZERO,
            validators: Vec::new(),
        },
        s.clone(),
    )
}

/// Storage metered as in production, so that a work budget applies.
fn metered_storage<R>(f: impl FnOnce(StorageHandle) -> R) -> R {
    let mut provider = fixture_provider(&[SRC_CHAIN]);
    provider.enable_production_storage_gas_metering();
    provider.set_gas_limit(32_000_000);
    StorageHandle::enter(&mut provider, f)
}

fn write_page(ctx: &BlockRuntimeContext) -> Result<()> {
    ctx.storage
        .contract::<DesisContract>()
        .next_auction_day
        .write(MARK_DAY)?;
    ctx.storage.increase_balance(RECIPIENT, U256::ONE)
}

fn rolled_back(ctx: &BlockRuntimeContext) -> bool {
    ctx.storage.balance(RECIPIENT).unwrap().is_zero()
        && ctx
            .storage
            .contract::<DesisContract>()
            .next_auction_day
            .read()
            .unwrap()
            == 0
}

#[test]
fn a_revert_a_budget_overrun_and_a_panic_roll_the_part_back() {
    let mut page_cost = 0;
    metered_storage(|s| {
        let ctx = block(&s);
        let before = ctx.storage.gas_used().unwrap();
        ctx.storage
            .with_trigger_budget(100_000, || write_page(&ctx))
            .unwrap();
        page_cost = ctx.storage.gas_used().unwrap() - before;
    });
    assert!(page_cost > 1);
    metered_storage(|s| {
        let ctx = block(&s);
        for failure in 0..6 {
            let budget = if failure == 1 { page_cost - 1 } else { 100_000 };
            crate::step::isolated(&ctx, Some(budget), "test", |ctx| {
                write_page(ctx)?;
                match failure {
                    0 => Err(crate::DesisError::InvalidTotalPages.into()),
                    1 => Ok(()),
                    2 => panic!("part panic"),
                    3 => Err(PrecompileError::Revert("part revert".into())),
                    4 => Err(PrecompileError::WriteProtection),
                    _ => Err(outbe_primitives::storage::SubCallError::InvalidTarget.into()),
                }
            })
            .unwrap();
            assert!(rolled_back(&ctx), "failure {failure}");
        }
    });
}

#[test]
fn a_corrupt_cleanup_queue_rolls_back_only_the_cleanup() {
    metered_storage(|s| {
        let ctx = block(&s);
        let contract = ctx.storage.contract::<DesisContract>();
        contract.cleanup_tail.write(MARK_DAY).unwrap();
        crate::step::run(&ctx).unwrap();
        assert_eq!(contract.cleanup_tail.read().unwrap(), MARK_DAY);
        assert_eq!(contract.cleanup_head.read().unwrap(), 0);
        assert_ne!(contract.next_wake_at.read().unwrap(), 0);
    });
}

#[test]
fn a_fatal_error_rolls_back_only_its_part() {
    metered_storage(|s| {
        let ctx = block(&s);
        for error in [
            PrecompileError::Fatal("fatal".into()),
            PrecompileError::FatalWithCause(Box::new(PrecompileError::revert("cause"))),
            PrecompileError::SubCall(outbe_primitives::storage::SubCallError::NotAvailable),
            PrecompileError::Unsupported,
        ] {
            crate::step::isolated(&ctx, Some(100_000), "test", |ctx| {
                write_page(ctx)?;
                Err(error)
            })
            .unwrap();
            assert!(rolled_back(&ctx));
        }
    });
}

#[test]
fn a_failure_of_the_node_or_the_step_out_of_gas_ends_the_step() {
    metered_storage(|s| {
        let ctx = block(&s);
        for error in [
            PrecompileError::OutOfGas,
            PrecompileError::Storage("backend".into()),
            PrecompileError::BodyReadCorruption("body".into()),
            PrecompileError::EnclaveUnavailable("unavailable".into()),
        ] {
            let expected = std::mem::discriminant(&error);
            let actual = crate::step::isolated(&ctx, Some(100_000), "test", |ctx| {
                write_page(ctx)?;
                Err(error)
            })
            .unwrap_err();
            assert_eq!(std::mem::discriminant(&actual), expected);
            assert!(rolled_back(&ctx));
        }
    });
}
