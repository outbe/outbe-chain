use alloy_primitives::{address, Address, B256, U256};
use alloy_sol_types::SolCall;
use outbe_intex::SeriesId;
use outbe_oracle::api::AddressPair;
use outbe_oracle::schema::OracleContract;
use outbe_primitives::block::{BlockContext, BlockRuntimeContext};
use outbe_primitives::storage::hashmap::HashMapStorageProvider;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::addresses::{CROSSCHAIN_BRIDGE_ADDRESS, INTEX_FACTORY_ADDRESS};
use outbe_system_common::math::constants::REAL_ID_SHIFT;
use outbe_system_common::time::EmissionDate;
use outbe_system_common::time::SECONDS_PER_DAY_U32;
use outbe_system_common::time::{
    date_key_to_utc_timestamp, previous_date_key, timestamp_to_date_key,
};

mod call {
    use super::*;
    pub(crate) use crate::call::{call_series_if_breached, GroupCall};

    pub(super) fn scan_and_call(ctx: &BlockRuntimeContext) -> outbe_primitives::error::Result<u32> {
        crate::call::scan_and_call(ctx)
    }

    pub(super) fn run_call_pass(ctx: &BlockRuntimeContext) -> outbe_primitives::error::Result<u32> {
        crate::call::run_call_pass(ctx)
    }

    pub(super) fn schedule_call_pass(
        ctx: &BlockRuntimeContext,
    ) -> outbe_primitives::error::Result<()> {
        crate::call::schedule_call_pass(ctx)
    }

    /// Finalizes the Oracle through the UTC day before `ctx`.
    pub(super) fn prepare_daily_pass(
        ctx: &BlockRuntimeContext,
    ) -> outbe_primitives::error::Result<()> {
        let closed = previous_date_key(timestamp_to_date_key(ctx.block.timestamp))
            .map_err(|error| outbe_primitives::error::PrecompileError::Fatal(error.to_string()))?;
        let oracle = OracleContract::new(ctx.storage.clone());
        if oracle.utc_day_vwap_last_finalized.read()? < closed {
            oracle.utc_day_vwap_last_finalized.write(closed)?;
        }
        Ok(())
    }

    /// The daily pass through the UTC day before `ctx`, as the Cycle runs it: one block at the
    /// next height, and one more block for each closed day it still has to catch up. Returns
    /// the context of the last block.
    pub(super) fn daily_pass<'s>(
        ctx: &BlockRuntimeContext<'s>,
    ) -> outbe_primitives::error::Result<BlockRuntimeContext<'s>> {
        prepare_daily_pass(ctx)?;
        let intex = IntexContract::new(ctx.storage.clone());
        loop {
            let mut height = ctx.block.block_number;
            for packed in [intex.daily_budget.read()?, intex.forfeit_budget.read()?] {
                if let Some(previous) =
                    outbe_system_common::pass_budget::BlockAllowance::unpack(packed)?
                {
                    height = height.max(previous.height + 1);
                }
            }
            let block = BlockRuntimeContext::new(
                BlockContext {
                    block_number: height,
                    ..ctx.block.clone()
                },
                ctx.storage.clone(),
            );
            crate::call::run_call_pass(&block)?;
            let selected = outbe_system_common::pass_budget::BlockAllowance::unpack(
                intex.daily_budget.read()?,
            )?
            .map_or(0, |allowance| allowance.day);
            let next = intex.call_sweep_day.read()?;
            if next == 0 || next == selected {
                assert!(
                    next == 0 || selected == intex.call_latest_day.read()?,
                    "the pass stopped on day {selected} before the last closed day"
                );
                return Ok(block);
            }
        }
    }
}
use crate::constants::MAX_SERIES_PER_MESSAGE;
use crate::precompile::{self, IIntexFactory};
use crate::runtime;
use crate::schema::{IntexFactoryContract, IssuanceParams};
use outbe_intex::constants::{CALL_RATE_PCT, CALL_THRESHOLD, CALL_WINDOW};
use outbe_intex::{IntexContract, IntexState};

/// ISO code every fixture prices in.
const REFERENCE_ISO: u16 = 840;
use outbe_system_common::time::SECONDS_PER_DAY as DAY;

fn owner() -> Address {
    address!("0xAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")
}

/// A cap above every quoted cost that [`fund_payer`] covers.
fn amount_cap() -> U256 {
    U256::from(u128::MAX)
}

/// Stub the payer's allowance and balance of `asset` at [`amount_cap`].
fn fund_payer(storage: &mut HashMapStorageProvider, asset: Address) {
    use crate::sol_ext::IERC20;
    let cap = alloy_primitives::Bytes::from(amount_cap().to_be_bytes::<32>().to_vec());
    storage.stub_sub_call_at_selector(asset, IERC20::balanceOfCall::SELECTOR, cap.clone());
    storage.stub_sub_call_at_selector(asset, IERC20::allowanceCall::SELECTOR, cap);
}

fn settlement_asset() -> Address {
    address!("0xCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC")
}

const CHAIN_ID: u64 = 1;
const ISSUED_AT: u64 = 1_700_000_000;
const PROMIS_LOAD_MINOR: u128 = 1_000_000; // 1 PROMIS in PROMIS-unit
const CALL_NOTICE_PERIOD: u32 = 7 * SECONDS_PER_DAY_U32;
const TRANSIT_MARGIN: u32 = 3_600;

fn at_height<'s>(ctx: &BlockRuntimeContext<'s>, height: u64) -> BlockRuntimeContext<'s> {
    BlockRuntimeContext::new(
        BlockContext {
            block_number: height,
            ..ctx.block.clone()
        },
        ctx.storage.clone(),
    )
}

// COEN clearing price and the trigger derived from it at issuance.
const ENTRY_PRICE: u64 = 1_000_000;
const EXPECTED_TRIGGER: u64 = 2_280_000; // ENTRY_PRICE * 228/100

fn with_factory<R>(f: impl FnOnce(StorageHandle) -> R) -> R {
    in_factory(&mut factory_provider(), f)
}

/// Runs `f` on `storage` with the PROD terms.
fn in_factory<R>(storage: &mut HashMapStorageProvider, f: impl FnOnce(StorageHandle) -> R) -> R {
    StorageHandle::enter(storage, |handle| {
        select_prod_profile(&handle);
        f(handle)
    })
}

/// The messages sent to `chain` through CrosschainBridge, in order: the payload and the
/// destination gas of each.
fn sent_messages(
    storage: &HashMapStorageProvider,
    chain: u32,
) -> Vec<(alloy_primitives::Bytes, u64)> {
    use alloy_sol_types::SolCall;
    use outbe_system_common::crosschain_bridge::callRemoteCall;
    storage
        .sub_call_inputs()
        .iter()
        .filter(|input| input.target == CROSSCHAIN_BRIDGE_ADDRESS)
        .filter_map(|input| callRemoteCall::abi_decode(&input.calldata).ok())
        .filter(|call| call.domain == chain)
        .map(|call| {
            let message =
                crate::transport::send::receiveFromOutbeCall::abi_decode(&call.calls[0].data)
                    .unwrap()
                    .message;
            (message, call.gasLimit.to::<u64>())
        })
        .collect()
}

/// Registers `chains` in Series, as the genesis does.
fn seed_series_targets(s: &StorageHandle<'_>, chains: &[u32]) {
    use crate::targets::{pack_target, TargetMode};
    let factory = IntexFactoryContract::new(s.clone());
    for &chain in chains {
        factory
            .target_chains
            .push(pack_target(chain, TargetMode::Series))
            .unwrap();
    }
}

fn factory_provider() -> HashMapStorageProvider {
    let mut storage = HashMapStorageProvider::new(CHAIN_ID);
    storage.set_timestamp(U256::from(ISSUED_AT));
    // Stub IntexNFT1155: void calls succeed, and balanceOf returns 0 (32 bytes).
    storage.stub_sub_call_at(
        crate::constants::INTEX_NFT1155_ADDRESS,
        alloy_primitives::Bytes::from(vec![0u8; 32]),
    );
    // Stub CrosschainBridge: a remote owner call returns a bytes32 message id.
    storage.stub_sub_call_at(
        outbe_system_common::addresses::CROSSCHAIN_BRIDGE_ADDRESS,
        alloy_primitives::Bytes::from(vec![0u8; 32]),
    );
    fund_payer(&mut storage, settlement_asset());
    storage
}

/// These cases assert the PROD terms. An unset profile resolves by chain id, and
/// the test chain is not mainnet.
fn select_prod_profile(storage: &StorageHandle<'_>) {
    outbe_intex::IntexContract::new(storage.clone())
        .config_profile
        .write(outbe_intex::config::PROFILE_MAINNET)
        .unwrap();
}

/// Test ids carry a fixed USD/U pair. Only the day varies.
fn sid(emission_day: u32) -> SeriesId {
    SeriesId::pack(emission_day, *b"USD", b'U').unwrap()
}

/// The series' state as of this block.
fn series_state(s: &StorageHandle<'_>, id: SeriesId) -> IntexState {
    let record = outbe_intex::api::get_series(s, id).unwrap();
    outbe_intex::api::state(s, &record).unwrap()
}

/// The call group the series belongs to.
fn group_of(s: &StorageHandle<'_>, id: SeriesId) -> B256 {
    outbe_intex::api::get_series(s, id)
        .unwrap()
        .group_key()
        .expect("date step")
}

/// Force-call one group against the protocol call window. Returns how many series moved.
fn call_group<'s>(
    s: &StorageHandle<'s>,
    f: &mut IntexContract<'s>,
    group: B256,
    last_closed_day: u32,
    now_ts: u64,
) -> u32 {
    let secs_per_day = SECONDS_PER_DAY_U32;
    let window = outbe_oracle::call_window::CallWindow::load(
        s,
        f.group_currency(group).unwrap(),
        last_closed_day,
        outbe_system_common::call_breach::ScanTerms {
            window_days: CALL_WINDOW / secs_per_day,
            threshold_days: CALL_THRESHOLD / secs_per_day,
        },
    )
    .unwrap();
    if window.ceiling().is_none() {
        return 0;
    }
    let factory = IntexFactoryContract::new(s.clone());
    let call = call::GroupCall {
        storage: s,
        intex: f,
        factory: &factory,
    };
    call::call_series_if_breached(call, group, &window, now_ts).unwrap()
}

/// The PROD call trigger: what the auction start fixes while the PROD profile is live.
fn prod_trigger() -> outbe_intex::IntexCallTrigger {
    outbe_intex::IntexCallTrigger {
        call_window_seconds: CALL_WINDOW,
        call_threshold_seconds: CALL_THRESHOLD,
        call_notice_period_seconds: CALL_NOTICE_PERIOD,
        transit_margin_seconds: TRANSIT_MARGIN,
    }
}

fn sample(emission_day: u32) -> IssuanceParams {
    IssuanceParams {
        series_id: sid(emission_day),
        emission_day: emission_day.into(),
        total_units: 100,
        promis_load_minor: PROMIS_LOAD_MINOR,
        entry_price_minor: U256::from(ENTRY_PRICE),
        call_price_minor: U256::from(EXPECTED_TRIGGER),
        call_trigger: prod_trigger(),
        issuance_currency: 840,
        reference_currency: 840,
        // One target chain exercises the per-chain ISSUANCE loop.
        target_chains: vec![1],
    }
}

/// Seeds the group of `member` the way a call leaves it: called, and queued on `deadline`.
trait SeedCalledGroup {
    fn seed_called_group(
        &mut self,
        member: SeriesId,
        deadline: u64,
    ) -> outbe_primitives::error::Result<()>;
}

impl SeedCalledGroup for IntexContract<'_> {
    fn seed_called_group(
        &mut self,
        member: SeriesId,
        deadline: u64,
    ) -> outbe_primitives::error::Result<()> {
        let record = outbe_intex::api::get_series(&self.storage, member)?;
        let called_at = deadline.saturating_sub(u64::from(record.call_notice_period_seconds));
        self.record_group_called(
            record.group_key().expect("date step"),
            called_at,
            deadline + u64::from(record.transit_margin_seconds),
        )
    }
}

mod bridge_fault;
mod capacity_conservation;
mod direct_fx_admission;
mod entrypoints;
mod groups;
mod issuance;
mod lifecycle;
mod mining_after_deadline;
mod mining_sequence;
mod proceeds;
mod scans;
mod settlement;
mod targets_and_outbox;

// --- // --- Shared across the test modules ---
const PAIR_ID: u32 = 1;
const EUR_ISO: u16 = 978;
const EUR_PAIR_ID: u32 = 2;

fn word(value: u64) -> alloy_primitives::Bytes {
    alloy_primitives::Bytes::from(U256::from(value).to_be_bytes::<32>().to_vec())
}

/// Publish `rate` as the finalized COEN/`iso_code` VWAP of the UTC day before
/// `ISSUED_AT` and as the price of the covered trailing window settlement
/// converts at.
fn write_day_rate(oracle: &OracleContract, iso_code: u16, pair_id: u32, rate: U256) {
    let pair = outbe_oracle::api::AddressPair::new_coen_to(iso_code);
    oracle.pair_to_index.write(&pair, pair_id).unwrap();
    let day = previous_date_key(timestamp_to_date_key(ISSUED_AT)).expect("date step");
    oracle.record_utc_day_vwap(day, pair_id, rate).unwrap();
    // Unit volume keeps the window sums of an extreme rate in range.
    outbe_oracle::test_support::seed_covered_trailing_window(
        &oracle.storage,
        pair,
        rate,
        U256::ONE,
    )
    .unwrap();
}

fn write_rate(oracle: &OracleContract, iso_code: u16, pair_id: u32, rate: U256) {
    let pair = outbe_oracle::api::AddressPair::new_coen_to(iso_code);
    oracle.pair_to_index.write(&pair, pair_id).unwrap();
    oracle.exchange_rate.write(&pair_id, rate).unwrap();
    oracle
        .exchange_rate_timestamp
        .write(&pair_id, ISSUED_AT)
        .unwrap();
}
