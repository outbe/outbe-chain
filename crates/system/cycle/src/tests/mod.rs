//! Cycle dispatcher tests.
//!
//! The `schedule_math_*` tests assert `next_fire_at`. Integration tests
//! exercise the dispatcher loop against the `HashMapStorageProvider`
//! so they cover the storage round-trip (`Cycle.last_executed_at`)
//! and the genesis-anchor interaction with Rewards.
//!
//! The dispatcher uses a lazy first-encounter anchor: on the very
//! first block it sees a task, it writes
//! `last_executed_at = block_ts` instead of firing. This anchors the
//! schedule at the chain's deployment instant. The first real fire then
//! happens at the *next* slot strictly after that anchor. Without
//! this, every chain would fire its daily task on block 1 because
//! `block_ts >> 86_400` is always true on a real chain.

use alloy_primitives::{Address, B256, U256};
use outbe_primitives::block::{BlockContext, BlockRuntimeContext};
use outbe_primitives::storage::hashmap::HashMapStorageProvider;
use outbe_primitives::storage::{MutationPurposeTag, StorageHandle};
use outbe_validatorset::contract::ValidatorSet;

use crate::schema::Cycle;
use crate::tasks::{
    last_fire_at, next_fire_at, TaskId, ACTIVE_TASKS, PROCESS_EMISSION_DAY_START_OFFSET_SECONDS,
};

pub(super) const CHAIN_ID: u64 = 1;
/// Genesis at midnight UTC of 2024-01-01.
pub(super) const GENESIS_TS: u64 = 1_704_067_200;
pub(super) use outbe_system_common::time::SECONDS_PER_DAY;
pub(super) const EMISSION_LIMIT_1_ID: u32 = TaskId::ProcessEmissionDay.as_u32();

pub(super) fn cycle_storage() -> HashMapStorageProvider {
    cycle_storage_for(CHAIN_ID)
}

pub(super) fn cycle_storage_for(chain_id: u64) -> HashMapStorageProvider {
    let genesis_hash = B256::repeat_byte(0x11);
    let mut storage = HashMapStorageProvider::new_with_chain_identity(chain_id, genesis_hash);
    storage.set_block_number(1);
    storage.enter(|handle| {
        let ctx = runtime_context(
            BlockContext {
                block_gas_limit: 0,
                user_gas_used: 0,
                block_number: 1,
                timestamp: GENESIS_TS,
                chain_id,
                genesis_hash: alloy_primitives::B256::ZERO,
                genesis_timestamp: GENESIS_TS.max(1),
                proposer: Address::ZERO,
                validators: Vec::new(),
            },
            handle,
        );
        let founder = Address::repeat_byte(0xB0);
        let consensus_key = [0x30; 48];
        let mut validators = ValidatorSet::new(ctx.storage.clone());
        validators.set_config_max_validators(1).unwrap();
        let minimum = U256::from(1_000u64);
        validators
            .test_seed_authoritative_min_stake(minimum)
            .unwrap();
        validators
            .register_validator(founder, &consensus_key)
            .unwrap();
        validators
            .test_seed_authoritative_bonded(founder, minimum)
            .unwrap();
        validators.mark_pending(founder).unwrap();
        validators.confirm_validator_ready(founder).unwrap();
        validators
            .activate_validator_via_boundary_for_test(founder)
            .unwrap();
        outbe_oracle::api::register_pair(ctx.storage.clone(), outbe_oracle::api::DAY_TYPE_PAIR)
            .unwrap();
        // One target chain in auctions, as the genesis gives it.
        outbe_intexfactory::IntexFactoryContract::new(ctx.storage.clone())
            .target_chains
            .push(outbe_intexfactory::targets::pack_target(
                97,
                outbe_intexfactory::targets::TargetMode::Auctions,
            ))
            .unwrap();
    });
    storage.enable_scoped_mutation_frames(MutationPurposeTag::CycleLifecycle, 4);
    storage.enable_production_storage_gas_metering();
    storage.set_gas_limit(10_000_000_000);
    storage
}

pub(super) fn block_ctx(block_number: u64, timestamp: u64) -> BlockContext {
    BlockContext {
        block_gas_limit: 0,
        user_gas_used: 0,
        block_number,
        timestamp,
        chain_id: CHAIN_ID,
        genesis_hash: alloy_primitives::B256::ZERO,
        genesis_timestamp: GENESIS_TS,
        proposer: Address::ZERO,
        validators: Vec::new(),
    }
}

/// Synchronizes provider time; callers set provider height before entering each block.
pub(super) fn runtime_context(
    block: BlockContext,
    storage: StorageHandle<'_>,
) -> BlockRuntimeContext<'_> {
    storage
        .set_block_timestamp(U256::from(block.timestamp))
        .unwrap();
    BlockRuntimeContext::new(block, storage)
}

pub(super) fn seed_fresh_reward_oracle(ctx: &BlockRuntimeContext) {
    outbe_oracle::api::set_exchange_rate(
        ctx.storage.clone(),
        Address::ZERO,
        outbe_oracle::api::DAY_TYPE_PAIR,
        outbe_oracle::api::RateObservation {
            rate: U256::from(2_000_000u64),
            block_number: ctx.block.block_number,
            timestamp: ctx.block.timestamp,
        },
    )
    .unwrap();
    let oracle = ctx
        .storage
        .contract::<outbe_oracle::schema::OracleContract<'_>>();
    oracle
        .utc_day_vwap_last_finalized
        .write(29_991_231)
        .unwrap();
    let (_, index) = outbe_oracle::api::require_coen_pair(ctx.storage.clone(), 840).unwrap();
    let day = outbe_system_common::time::previous_date_key(
        outbe_system_common::time::timestamp_to_date_key(ctx.block.timestamp),
    )
    .expect("date step");
    oracle
        .record_utc_day_vwap(day, index, U256::from(2_000_000u64))
        .unwrap();
}

pub(super) fn seed_daily_voters(ctx: &BlockRuntimeContext, day: u32, voters: &[(Address, u64)]) {
    let rewards = ctx.storage.contract::<outbe_rewards::schema::Rewards<'_>>();
    let participation = rewards.day_votes.get_nested(&day);
    for (voter, count) in voters {
        participation.write(voter, *count).unwrap();
    }
    rewards
        .day_voter_count
        .write(&day, voters.len() as u32)
        .unwrap();
    rewards
        .day_total_votes
        .write(
            &day,
            voters.iter().map(|(_, count)| U256::from(*count)).sum(),
        )
        .unwrap();
}

/// Writes the parent height into the accounting slot for tests that fire a
/// task at `block_number >= 2`. This is fixture setup. It does not call
/// the progress recorder.
pub(super) fn account_parent(ctx: &BlockRuntimeContext, block_number: u64) {
    if block_number >= 2 {
        ctx.storage
            .contract::<crate::schema::Accounting<'_>>()
            .last_accounted_block_number
            .write(block_number - 1)
            .unwrap();
    }
}

pub(super) fn run_due_tasks(ctx: &BlockRuntimeContext) -> outbe_primitives::error::Result<()> {
    crate::runtime::run_due_tasks(ctx)
}

pub(super) fn run_cycle_tick(ctx: &BlockRuntimeContext) -> outbe_primitives::error::Result<()> {
    <crate::CycleModule as outbe_primitives::block::ProtocolModule>::begin_block(ctx)
}

pub(super) fn run_cycle_tick_at_activation(
    ctx: &BlockRuntimeContext,
    metadosis_genesis_activation_height: u64,
) -> outbe_primitives::error::Result<()> {
    crate::runtime::handle_cycle_tick(ctx, metadosis_genesis_activation_height)
}

/// Starts the day before the block and runs its Metadosis, as the steps at 00:00 and 12:00 after
/// the day do. A day with no record gets one with no WWD.
pub(super) fn run_emission_limit_daily(
    ctx: &BlockRuntimeContext,
) -> outbe_primitives::error::Result<()> {
    let day = outbe_system_common::time::previous_date_key(
        outbe_system_common::time::timestamp_to_date_key(ctx.block.timestamp),
    )
    .expect("date step");
    let record = match outbe_emission::api::get_emission_day(ctx.storage.clone(), day)? {
        Some(record) => record,
        None => outbe_emission::api::create_emission_day(
            ctx,
            day,
            outbe_system_common::time::WorldwideDay::new(0),
        )?,
    };
    if record.state == outbe_emission::schema::emission_day_state::PENDING {
        crate::handler::start_day_emission_limit(ctx, day)?;
        for pool in [
            outbe_agentreward::api::RewardPool::Waa,
            outbe_agentreward::api::RewardPool::Sra,
        ] {
            outbe_agentreward::api::set_agent_reward_rate(ctx, day, pool)?;
        }
    }
    outbe_metadosis::commands::start_metadosis(ctx, day)
}

/// The reward of `account` in `pool` and emission day `day`, at the rate of the day.
pub(super) fn day_reward(
    ctx: &BlockRuntimeContext,
    pool: outbe_agentreward::api::RewardPool,
    day: u32,
    account: Address,
) -> U256 {
    outbe_agentreward::AgentRewardContract::new(ctx.storage.clone())
        .agent_reward(pool, day, account)
        .unwrap()
        .1
}

mod budgets;
mod calendar;
mod dispatch;
mod emission_day;
mod genesis_nod;
mod hourly;
mod schedule;

pub(super) fn seed_reward_cca(storage: &outbe_primitives::storage::StorageHandle<'_>) {
    let cca = Address::repeat_byte(0xc1);
    storage
        .increase_balance(
            outbe_system_common::addresses::CCA_REGISTRY_ADDRESS,
            outbe_ccaregistry::constants::BOND_REQUIREMENT,
        )
        .unwrap();
    outbe_ccaregistry::runtime::bond(
        storage.clone(),
        cca,
        outbe_ccaregistry::constants::BOND_REQUIREMENT,
        "Test CCA".into(),
    )
    .unwrap();
    outbe_ccaregistry::api::credis_issued(storage, cca, 20240101, U256::ONE).unwrap();
}

/// Runs the first dispatcher block (block 1 at `timestamp`) after the genesis
/// anchor. Every task anchors at `timestamp` without firing.
pub(super) fn anchor_at(handle: StorageHandle<'_>, timestamp: u64) -> BlockRuntimeContext<'_> {
    anchor_with(handle, timestamp, |_| {})
}

/// [`anchor_at`] with `seed` run on the anchor block after the genesis anchor
/// and before the dispatcher.
pub(super) fn anchor_with<'s>(
    handle: StorageHandle<'s>,
    timestamp: u64,
    seed: impl FnOnce(&BlockRuntimeContext<'s>),
) -> BlockRuntimeContext<'s> {
    let ctx = genesis_block(handle, timestamp);
    seed(&ctx);
    run_due_tasks(&ctx).unwrap();
    ctx
}

/// Runs the dispatcher at `block_number` and `timestamp` after Phase 1
/// accounts the parent block.
pub(super) fn dispatch_at(
    handle: StorageHandle<'_>,
    block_number: u64,
    timestamp: u64,
) -> BlockRuntimeContext<'_> {
    let ctx = runtime_context(block_ctx(block_number, timestamp), handle);
    account_parent(&ctx, block_number);
    run_due_tasks(&ctx).unwrap();
    ctx
}

/// The auction work of the block step of Desis, which runs after the Cycle in each block.
pub(super) fn run_desis(ctx: &BlockRuntimeContext<'_>) {
    outbe_desis::advance_intex_auctions(ctx).unwrap();
    outbe_desis::complete_intex_auctions(ctx).unwrap();
}

/// The limits of the parts of the genesis day.
pub(super) fn day_zero_shares() -> outbe_emission::api::EmissionShares {
    outbe_emission::api::compute_emission_shares(
        outbe_emission::day_emission::emission_limit_of_day(0),
    )
    .unwrap()
}

/// Block time of the dispatcher anchor in [`with_anchored_cycle`].
pub(super) const ANCHOR_TS: u64 = GENESIS_TS + 60;

/// Runs `f` on fresh Cycle storage after the dispatcher anchored at
/// [`ANCHOR_TS`].
pub(super) fn with_anchored_cycle(f: impl FnOnce(StorageHandle<'_>)) {
    let mut storage = cycle_storage();
    storage.enter(|handle| {
        anchor_at(handle.clone(), ANCHOR_TS);
    });
    storage.set_block_number(2);
    storage.enter(f);
}

/// `last_executed_at` of the ProcessEmissionDay task.
pub(super) fn last_executed_at(ctx: &BlockRuntimeContext<'_>) -> u64 {
    ctx.storage
        .contract::<Cycle<'_>>()
        .last_executed_at
        .read(&EMISSION_LIMIT_1_ID)
        .unwrap()
}

pub(super) fn active_utc_day(ctx: &BlockRuntimeContext<'_>) -> u32 {
    crate::handler::derive_active_utc_day(
        ctx.storage.clone(),
        ctx.block.genesis_timestamp,
        ctx.block.timestamp,
    )
    .unwrap()
}

pub(super) fn is_day_allocated(ctx: &BlockRuntimeContext<'_>, day: u32) -> bool {
    outbe_emission::api::get_emission_day(ctx.storage.clone(), day)
        .unwrap()
        .is_some_and(|rec| {
            rec.state == outbe_emission::schema::emission_day_state::PROCESSING
                || rec.state == outbe_emission::schema::emission_day_state::COMPLETED
        })
}

/// Block 1 at `timestamp`.
pub(super) fn genesis_block(handle: StorageHandle<'_>, timestamp: u64) -> BlockRuntimeContext<'_> {
    runtime_context(block_ctx(1, timestamp), handle)
}

/// Runs `run` on `storage` and asserts that it writes no storage slot and
/// emits no event.
pub(super) fn assert_storage_unchanged(
    storage: &mut HashMapStorageProvider,
    run: impl FnOnce(StorageHandle<'_>),
) {
    let storage_before = storage.storage.clone();
    let events_before = storage.events.clone();
    storage.enter(run);
    assert_eq!(storage.storage, storage_before);
    assert_eq!(storage.events, events_before);
}
