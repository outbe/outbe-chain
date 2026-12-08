//! Shared test harness for the credisfactory crate.
//!
//! The collateral of a Credis is native COEN in the Credis module. The harness sends it
//! as the value of the issue, as the payable route does. `HashMapStorageProvider` does not run
//! a real EVM. So `enable_sub_call_stub` stubs the runtime's Rust -> Solidity sub-calls
//! into `IVaultRouter` / `IERC20` (returns `default_success()`).

mod call;
mod credis_records;
mod credis_reservation;
mod e2e;
mod settlement;

use alloy_primitives::{address, Address, Bytes, B256, U256};
use outbe_system_common::addresses::{CREDIS_ADDRESS, CREDIS_FACTORY_ADDRESS};

use crate::{CredisFactoryContract, CredisReservation};
use alloy_sol_types::SolCall;
use outbe_credis::CredisContract;
use outbe_oracle::schema::OracleContract;
use outbe_primitives::block::{BlockContext, BlockRuntimeContext};
use outbe_primitives::storage::hashmap::HashMapStorageProvider;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::addresses::VAULT_ROUTER_ADDRESS;
use outbe_system_common::time::{previous_date_key, timestamp_to_date_key};
use outbe_system_common::units::{checked_protocol_to_native, SCALE_1E6_U256};

use crate::runtime;

pub const CHAIN_ID: u64 = 1;
pub const CREATED_AT: u64 = 1_700_000_000;
pub const BLOCK_NUMBER: u64 = 42;

/// Issuance currency (ISO 4217) reported by [`asset`]'s stubbed `isoCode()`.
/// Denominates the loan and keys the policy rate.
pub const ISSUANCE_ISO: u16 = 840;

/// Reference currency every Credis here elects. Deliberately distinct from
/// [`ISSUANCE_ISO`] so a test that passes on the wrong series cannot pass by
/// coincidence. The fixture seeds both pairs at the same rate, so the default call
/// anchor is 2.0 and the call price is 3.28.
pub const REFERENCE_ISO: u16 = 978;

pub use outbe_system_common::time::SECONDS_PER_DAY as DAY;

/// Adding this delay to any deadline advances time past the end of its UTC day.
pub const CLOSED_DAY_DELAY: u64 = DAY;

/// The settlement window a Credis seals at opening. Derived from the constant
/// rather than written out as a literal: a hard-coded `14 * DAY` is what these
/// tests used to carry, and it went stale the day the window was retuned.
pub const NOTICE: u64 = outbe_credis::constants::CALL_NOTICE_PERIOD as u64;

pub fn alice() -> Address {
    address!("0xAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")
}

pub fn bob() -> Address {
    address!("0xBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB")
}

pub fn settlement_asset() -> Address {
    address!("0x0000000000000000000000000000000000000888")
}

pub fn cca() -> Address {
    address!("0xCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC")
}

/// Policy rate seeded for USD in these tests (4.30 %, scale 1e6).
pub fn policy_rate() -> U256 {
    U256::from(43_000u64)
}

/// COEN rate these tests seed on BOTH pairs: 2.0 at scale 1e6. Yesterday's VWAP
/// and the current price both start here, so the call anchor is 2.0 and the
/// call price is 3.28. The default pledge's entry price is also 2.0.
pub fn oracle_rate() -> U256 {
    U256::from(2u64) * SCALE_1E6_U256
}

/// A price below every Credis's call price (3.28), so such a day is not a breach.
pub fn below_call() -> U256 {
    U256::from(2_200_000u64)
}

/// Exactly every Credis's call price (3.28). The breach test is strictly `>`,
/// so a day at this value does not count.
pub fn at_call() -> U256 {
    U256::from(3_280_000u64)
}

/// One minor unit above every Credis's call price (3.28), the tightest price
/// that counts as a breach day.
pub fn above_call() -> U256 {
    at_call() + U256::from(1u64)
}

/// Credit a pledge asks for: $2.00 in 6-decimal minor units. At [`oracle_rate`] that
/// costs exactly [`pledge_cost`] gratis.
pub fn pledge_stables() -> U256 {
    U256::from(2_000_000u64)
}

/// Collateral [`pledge_stables`] costs: one COEN, `2e6 * 1e6 / 2e6 = 1e6` at scale 1e6, in
/// native units.
pub fn pledge_cost() -> U256 {
    checked_protocol_to_native(SCALE_1E6_U256).expect("one COEN fits")
}

/// The account of the card issuer that the reservations name.
pub fn omnibus() -> Address {
    address!("0x0000000000000000000000000000000000000b0b")
}

/// Where an owner spends the COEN of the CCA that an issue gave it.
pub fn spent_cca_coen() -> Address {
    address!("0x0000000000000000000000000000000000000c0e")
}

/// Moves the entry price of a seeded reservation, with the call price that a quote takes
/// from it.
pub fn reprice(storage: &StorageHandle<'_>, reservation: &mut CredisReservation, entry: U256) {
    let call_rate = outbe_credis::config::read(storage).unwrap().call_rate;
    reservation.entry_price_minor = entry;
    reservation.call_price_minor = crate::rules::compute_call_price(entry, call_rate).unwrap();
}

pub fn open(storage: &StorageHandle<'_>) -> U256 {
    open_for(storage, alice())
}
pub fn open_for(storage: &StorageHandle<'_>, who: Address) -> U256 {
    let reservation_id = seed_reservation(storage, who, pledge_stables());
    issue(storage, reservation_id, who).unwrap().0
}

/// Sends `issueCredis` as `caller` with `value` from `account`, as the payable route does:
/// the value is in the factory at the dispatch, and a command that fails returns it.
pub fn issue_with_value(
    storage: &StorageHandle<'_>,
    caller: Address,
    reservation_id: U256,
    account: Address,
    value: U256,
) -> outbe_primitives::error::Result<(U256, U256)> {
    storage.transfer_balance(account, CREDIS_FACTORY_ADDRESS, value)?;
    let issued = runtime::issue_credis(storage.clone(), caller, reservation_id, value);
    if issued.is_err() {
        storage
            .transfer_balance(CREDIS_FACTORY_ADDRESS, account, value)
            .unwrap();
    }
    issued
}

/// The owner of the reservation issues its Credis. The value of the command, the
/// collateral, comes from the native COEN of `main_account`.
pub fn issue(
    storage: &StorageHandle<'_>,
    reservation_id: U256,
    main_account: Address,
) -> outbe_primitives::error::Result<(U256, U256)> {
    let reservation =
        crate::credis_reservation::credis_reservation_of(storage, reservation_id).unwrap();
    let (owner, cca_coen) = (reservation.owner, reservation.collateral_minor);
    // The escrow holds the COEN of the CCA.
    storage
        .set_balance(CREDIS_FACTORY_ADDRESS, cca_coen)
        .unwrap();
    let issued = issue_with_value(storage, owner, reservation_id, main_account, cca_coen)?;
    // The issue sent the COEN of the CCA to the owner. These tests follow the collateral
    // only, so the owner spends that COEN at once.
    storage.transfer_balance(owner, spent_cca_coen(), cca_coen)?;
    Ok(issued)
}

/// Parks a live reservation for `credis_owner` so the issue can consume it. This helper writes
/// the record through the storage of the factory, not the ABI: these tests need no vault and
/// no oracle price for it. [`issue`] puts the COEN of the CCA into the escrow.
///
/// Each reservation's entry price sits a minor unit below the last one's, so every
/// Credis opens a group of its own unless a test shares one.
pub fn seed_reservation(storage: &StorageHandle<'_>, credis_owner: Address, amount: U256) -> U256 {
    let now = storage.now_secs().unwrap();
    let expires_at = now + 15 * 60;
    let contract = CredisFactoryContract::new(storage.clone());
    let nonce = contract
        .reservation_nonce
        .read()
        .unwrap()
        .saturating_add(U256::from(1));
    contract.reservation_nonce.write(nonce).unwrap();
    let id = nonce;
    let entry_price_minor = oracle_rate() - (nonce - U256::from(1));
    let mut day = last_closed_day(now);
    for _ in 1..nonce.to::<u64>() {
        day = previous_date_key(day).expect("date step");
    }
    let series_id =
        outbe_core_common::series_id::SeriesId::for_pair(day, ISSUANCE_ISO, REFERENCE_ISO)
            .expect("series id");
    let call_start_day = outbe_system_common::time::first_full_day(now).expect("date step");
    let call_terms = outbe_credis::config::read(storage).expect("call terms");
    contract
        .reservations
        .create(&CredisReservation {
            id,
            asset: settlement_asset(),
            amount_minor: amount,
            owner: credis_owner,
            cca: cca(),
            expires_at,
            collateral_minor: checked_protocol_to_native(amount / U256::from(2))
                .expect("reservation COEN fits"),
            snapshot_id: U256::from(17),
            entry_price_minor,
            call_price_minor: crate::rules::compute_call_price(
                entry_price_minor,
                call_terms.call_rate,
            )
            .unwrap(),
            policy_rate: policy_rate(),
            issuance_currency: ISSUANCE_ISO,
            asset_decimals: 6,
            reference_currency: REFERENCE_ISO,
            series_id,
            sub_series: CredisContract::sub_series_of(now),
            call_start_day,
            call_window_seconds: call_terms.call_window_seconds,
            call_threshold_seconds: call_terms.call_threshold_seconds,
            call_notice_period_seconds: call_terms.call_notice_period_seconds,
            cca_receiver: cca(),
            omnibus: omnibus(),
            ..Default::default()
        })
        .unwrap();
    id
}

/// The series day, issuance currency, hour and entry price a reservation is placed at.
#[derive(Debug, Clone, Copy)]
pub struct Placement {
    pub day: u32,
    pub issuance_currency: u16,
    pub asset: Address,
    pub hour: u8,
    pub entry_price_minor: U256,
}

impl Placement {
    pub fn hour(storage: &StorageHandle<'_>, hour: u8, entry_price_minor: U256) -> Self {
        Self {
            day: last_closed_day(storage.now_secs().unwrap()),
            issuance_currency: ISSUANCE_ISO,
            asset: settlement_asset(),
            hour,
            entry_price_minor,
        }
    }
}

pub fn seed_reservation_at(
    storage: &StorageHandle<'_>,
    credis_owner: Address,
    at: Placement,
) -> U256 {
    let id = seed_reservation(storage, credis_owner, pledge_stables());
    let router = CredisFactoryContract::new(storage.clone());
    let mut reservation = router.reservations.get(id).unwrap().unwrap();
    reservation.series_id = outbe_core_common::series_id::SeriesId::for_pair(
        at.day,
        at.issuance_currency,
        REFERENCE_ISO,
    )
    .expect("series id");
    reservation.issuance_currency = at.issuance_currency;
    reservation.asset = at.asset;
    reservation.sub_series = at.hour;
    reprice(storage, &mut reservation, at.entry_price_minor);
    router.reservations.update(&reservation).unwrap();
    id
}

pub fn open_at(storage: &StorageHandle<'_>, who: Address, at: Placement) -> U256 {
    let reservation_id = seed_reservation_at(storage, who, at);
    issue(storage, reservation_id, who).unwrap().0
}

pub fn stub_asset(provider: &mut HashMapStorageProvider, asset: Address, iso: u16) {
    // The factory reads its own balance around the payment it takes.
    provider.track_erc20(asset);
    provider.stub_sub_call_at(asset, iso_word(iso));
    provider.stub_sub_call_at_selector(
        asset,
        crate::sol_ext::IERC20::decimalsCall::SELECTOR,
        iso_word(6),
    );
    // The transfers of the issue succeed.
    for selector in [
        crate::sol_ext::IERC20::transferCall::SELECTOR,
        crate::sol_ext::IERC20::transferFromCall::SELECTOR,
        crate::sol_ext::IERC20::approveCall::SELECTOR,
    ] {
        provider.stub_sub_call_at_selector(asset, selector, iso_word(1));
    }
}

pub fn factory_events<E: alloy_sol_types::SolEvent>(provider: &HashMapStorageProvider) -> Vec<E> {
    provider
        .get_events(CREDIS_FACTORY_ADDRESS)
        .iter()
        .filter_map(|log| E::decode_log_data(log).ok())
        .collect()
}

pub fn credis_view<C: SolCall>(storage: &StorageHandle<'_>, call: C) -> C::Return {
    let out = outbe_credis::precompile::dispatch(
        storage.clone(),
        &call.abi_encode(),
        Address::ZERO,
        U256::ZERO,
    )
    .unwrap();
    C::abi_decode_returns(&out).unwrap()
}

/// Registers the `COEN/840` and `COEN/978` pairs and seeds:
///
/// - both current prices
/// - the previous closed UTC-day VWAP
/// - the USD policy rate
/// - the reference-currency registry that `issue_credis` validates the elected
///   anchor against
///
/// Idempotent: `bootstrap_for` calls it once per owner.
pub fn seed_oracle(storage: StorageHandle<'_>, coen_iso_rate: U256) {
    if outbe_oracle::api::coen_pair_index_opt(storage.clone(), ISSUANCE_ISO)
        .unwrap()
        .is_none()
    {
        outbe_oracle::api::register_pair(storage.clone(), outbe_oracle::api::DAY_TYPE_PAIR)
            .unwrap();
    }
    register_reference_pair(&storage, REFERENCE_ISO);
    set_coen_rate(&storage, coen_iso_rate);
    set_coen_rate_for(&storage, REFERENCE_ISO, coen_iso_rate);
    seed_previous_closed_day(&storage, ISSUANCE_ISO, coen_iso_rate);
    seed_previous_closed_day(&storage, REFERENCE_ISO, coen_iso_rate);
    let oracle = OracleContract::new(storage);
    oracle
        .policy_rate
        .write(&ISSUANCE_ISO, policy_rate())
        .unwrap();
    // A publication time marks the rate as closed.
    oracle
        .policy_rate_published_at
        .write(&ISSUANCE_ISO, 1)
        .unwrap();
}

/// Registers `COEN/<iso>` and admits `iso` to the reference-currency registry, so
/// a Credis may elect it. Idempotent in both halves.
pub fn register_reference_pair(storage: &StorageHandle<'_>, iso: u16) {
    if outbe_oracle::api::coen_pair_index_opt(storage.clone(), iso)
        .unwrap()
        .is_none()
    {
        outbe_oracle::api::register_pair(
            storage.clone(),
            outbe_oracle::api::AddressPair::new_coen_to(iso),
        )
        .unwrap();
    }
}

/// Re-publishes the COEN/840 current price. Distinct from the finalized daily
/// series ([`set_vwap`]), which is what the daily scan reads.
pub fn set_coen_rate(storage: &StorageHandle<'_>, coen_iso_rate: U256) {
    set_coen_rate_for(storage, ISSUANCE_ISO, coen_iso_rate);
}

/// [`set_coen_rate`] on an arbitrary pair. The COEN/`REFERENCE_ISO` leg is the
/// spot price, which must not affect the issuance-time daily VWAP anchor.
pub fn set_coen_rate_for(storage: &StorageHandle<'_>, iso: u16, coen_iso_rate: U256) {
    let timestamp = storage.now_secs().unwrap();
    outbe_oracle::api::set_exchange_rate(
        storage.clone(),
        Address::ZERO,
        outbe_oracle::api::AddressPair::new_coen_to(iso),
        outbe_oracle::api::RateObservation {
            rate: coen_iso_rate,
            block_number: 1,
            timestamp,
        },
    )
    .unwrap();
}

// -------------------------------------------------------------------------
// Finalized daily reference series - the only price source the daily scan reads
// -------------------------------------------------------------------------

/// The most recent fully-closed UTC day at `timestamp`, i.e. the day the scan
/// treats as the newest data point.
pub fn last_closed_day(timestamp: u64) -> u32 {
    previous_date_key(timestamp_to_date_key(timestamp)).expect("date step")
}

/// Advances the finalization watermark to cover the day closed at `timestamp`
/// without publishing a price for any day. The scan then runs but finds no
/// reference series, so only price-independent transitions (the forfeit) apply.
pub fn finalize_through(storage: &StorageHandle<'_>, timestamp: u64) {
    bump_watermark(storage, last_closed_day(timestamp));
}

/// Publishes a finalized daily reference price for one UTC day on `COEN/<iso>`.
pub fn set_vwap_for(storage: &StorageHandle<'_>, iso: u16, utc_day: u32, value: U256) {
    let index = outbe_oracle::api::coen_pair_index_opt(storage.clone(), iso)
        .unwrap()
        .expect("the pair must be registered before its series is seeded");
    let oracle = OracleContract::new(storage.clone());
    oracle.record_utc_day_vwap(utc_day, index, value).unwrap();
    bump_watermark(storage, utc_day);
}

/// [`set_vwap_for`] on [`REFERENCE_ISO`] - the series the scan actually reads,
/// since the call threshold is anchored to the Credis's reference currency.
pub fn set_vwap(storage: &StorageHandle<'_>, utc_day: u32, value: U256) {
    set_vwap_for(storage, REFERENCE_ISO, utc_day, value);
}

/// Sets `days` consecutive closed UTC days ending at `latest` to `value` on the
/// reference series.
pub fn fill_days(storage: &StorageHandle<'_>, latest: u32, days: u32, value: U256) {
    fill_days_for(storage, REFERENCE_ISO, latest, days, value)
}

/// [`fill_days`] on an arbitrary `COEN/<iso>` series.
pub fn fill_days_for(storage: &StorageHandle<'_>, iso: u16, latest: u32, days: u32, value: U256) {
    let mut day = latest;
    for _ in 0..days {
        set_vwap_for(storage, iso, day, value);
        day = previous_date_key(day).expect("date step");
    }
}

/// Publishes `price` as the finalized VWAP of the UTC day closed at the
/// storage clock, which is the day issuance reads.
fn seed_previous_closed_day(storage: &StorageHandle<'_>, iso: u16, price: U256) {
    let day = last_closed_day(storage.now_secs().unwrap());
    set_vwap_for(storage, iso, day, price);
}

/// Mirrors the oracle begin-block hook: the watermark covers every seeded day.
fn bump_watermark(storage: &StorageHandle<'_>, utc_day: u32) {
    let oracle = OracleContract::new(storage.clone());
    if oracle.utc_day_vwap_last_finalized.read().unwrap() < utc_day {
        oracle.utc_day_vwap_last_finalized.write(utc_day).unwrap();
    }
}

/// Runs the daily price-path scan at `timestamp`, returning how many Credis
/// it moved.
fn block_at<'storage>(
    storage: &StorageHandle<'storage>,
    timestamp: u64,
) -> BlockRuntimeContext<'storage> {
    let credis = CredisContract::new(storage.clone());
    let height = outbe_system_common::pass_budget::BlockAllowance::unpack(
        credis.daily_budget.read().unwrap(),
    )
    .unwrap()
    .map_or(BLOCK_NUMBER, |previous| previous.height + 1);
    BlockRuntimeContext::new(
        BlockContext {
            block_gas_limit: 0,
            user_gas_used: 0,
            block_number: height,
            timestamp,
            chain_id: CHAIN_ID,
            genesis_hash: alloy_primitives::B256::ZERO,
            genesis_timestamp: CREATED_AT - DAY,
            proposer: alloy_primitives::Address::ZERO,
            validators: Vec::new(),
        },
        storage.clone(),
    )
}

/// The daily trigger alone: it schedules the closed day and walks nothing.
pub fn schedule(storage: &StorageHandle<'_>, timestamp: u64) {
    crate::call::schedule_call_pass(&block_at(storage, timestamp)).unwrap()
}

pub fn scan(storage: &StorageHandle<'_>, timestamp: u64) -> u32 {
    let credis = CredisContract::new(storage.clone());
    let mut called = 0;
    loop {
        called += crate::call::scan_and_call(&block_at(storage, timestamp)).unwrap();
        let selected = outbe_system_common::pass_budget::BlockAllowance::unpack(
            credis.daily_budget.read().unwrap(),
        )
        .unwrap()
        .unwrap()
        .day;
        let next = credis.call_sweep_day.read().unwrap();
        if next == 0 || next == selected {
            return called;
        }
    }
}

/// One later block's slice of the call sweep in flight.
pub fn slice(storage: &StorageHandle<'_>, timestamp: u64) -> u32 {
    crate::call::run_call_pass(&block_at(storage, timestamp)).unwrap()
}

/// Called groups still in the close queue up to the deadline day of `timestamp`.
pub fn queued_for_close(
    storage: &StorageHandle<'_>,
    timestamp: u64,
) -> outbe_primitives::error::Result<u32> {
    let credis = CredisContract::new(storage.clone());
    let Some(mut day) =
        outbe_core_common::deadline_queue::first_day(&outbe_credis::CloseQueue(&credis))?
    else {
        return Ok(0);
    };
    let last = outbe_core_common::deadline_queue::deadline_day(timestamp)?;
    let mut live = 0;
    while day <= last {
        live += credis.close_day_live.read(&day)?;
        day += 1;
    }
    Ok(live)
}

/// Finalizes the UTC day before `timestamp`.
pub fn prepare_daily_pass(
    storage: &StorageHandle<'_>,
    timestamp: u64,
) -> outbe_primitives::error::Result<()> {
    let closed = last_closed_day(timestamp);
    let oracle = OracleContract::new(storage.clone());
    if oracle.utc_day_vwap_last_finalized.read()? < closed {
        oracle.utc_day_vwap_last_finalized.write(closed)?;
    }
    Ok(())
}

/// The daily pass through the UTC day before `timestamp`, as the Cycle runs it: its calls,
/// and closes, one block for each closed day it still has to catch up.
pub fn daily_pass(
    storage: &StorageHandle<'_>,
    timestamp: u64,
) -> outbe_primitives::error::Result<()> {
    prepare_daily_pass(storage, timestamp)?;
    let credis = CredisContract::new(storage.clone());
    loop {
        crate::call::run_call_pass(&block_at(storage, timestamp))?;
        let selected =
            outbe_system_common::pass_budget::BlockAllowance::unpack(credis.daily_budget.read()?)?
                .map_or(0, |allowance| allowance.day);
        let next = credis.call_sweep_day.read()?;
        if next == 0 || next == selected {
            assert!(
                next == 0 || selected == credis.call_latest_day.read()?,
                "the pass stopped on day {selected} before the last closed day"
            );
            return Ok(());
        }
    }
}

fn due_close_groups(
    credis: &CredisContract<'_>,
    timestamp: u64,
) -> outbe_primitives::error::Result<Vec<B256>> {
    let queue = outbe_credis::CloseQueue(credis);
    let mut due = Vec::new();
    let Some(first) = outbe_core_common::deadline_queue::first_day(&queue)? else {
        return Ok(due);
    };
    for day in first..=outbe_core_common::deadline_queue::deadline_day(timestamp)? {
        for slot in 0..credis.close_day_len.read(&day)? {
            let Some(group) = outbe_core_common::deadline_queue::entry_at(&queue, day, slot)?
            else {
                continue;
            };
            if credis.group_member_count(group)? != 0 {
                due.push(group);
            }
        }
    }
    Ok(due)
}

/// Runs `pass` and returns the groups with Credis, due by `timestamp`, that it closed.
pub fn closed_by(
    storage: &StorageHandle<'_>,
    timestamp: u64,
    pass: impl FnOnce() -> outbe_primitives::error::Result<()>,
) -> outbe_primitives::error::Result<u32> {
    let credis = CredisContract::new(storage.clone());
    let due = due_close_groups(&credis, timestamp)?;
    pass()?;
    let mut forfeited = 0;
    for group in due {
        if credis.group_closed_at.read(&group)? != 0 {
            forfeited += 1;
        }
    }
    Ok(forfeited)
}

/// The daily pass at `timestamp`. Returns the called groups it closed.
pub fn expire(storage: &StorageHandle<'_>, timestamp: u64) -> u32 {
    closed_by(storage, timestamp, || daily_pass(storage, timestamp)).unwrap()
}

/// Calls the Credis's group at `now`, as the call scan does. Returns whether it moved.
pub fn call_credis(storage: &StorageHandle<'_>, id: U256, now: u64) -> bool {
    let mut credis = CredisContract::new(storage.clone());
    let group = credis.group_of(&credis.get_credis(id).unwrap()).unwrap();
    if credis.group_called_at.read(&group).unwrap() != 0 {
        return false;
    }
    credis.record_group_called(group, now).unwrap();
    true
}

/// This function moves the clock past the day that contains the called Credis's deadline.
/// It runs the close of that block. The return value counts closed groups.
pub fn lapse(storage: &StorageHandle<'_>, id: U256) -> u32 {
    let record = CredisContract::new(storage.clone()).get_credis(id).unwrap();
    let past = outbe_credis::settlement_deadline(&record) + CLOSED_DAY_DELAY;
    advance_to(storage, past);
    finalize_through(storage, past);
    expire(storage, past)
}

pub fn now_of(storage: &StorageHandle<'_>) -> u64 {
    storage.now_secs().unwrap()
}

pub fn advance_to(storage: &StorageHandle<'_>, timestamp: u64) {
    storage.set_block_timestamp(U256::from(timestamp)).unwrap();
}

/// Runs `pay`, a payment of up to `amount` towards `credis_id`. The router stub answers
/// the payment. A payment that reaches the router asks it for exactly what the Credis
/// owes, capped at `amount`.
pub fn paying<R>(
    provider: &mut HashMapStorageProvider,
    credis_id: U256,
    amount: U256,
    pay: impl FnOnce(StorageHandle<'_>) -> R,
) -> R {
    let owed = StorageHandle::enter(provider, |storage| {
        runtime::quote_settlement(&storage, credis_id)
            .unwrap()
            .payoff_minor
    });
    // A full settlement is not allowed in the issue block, so a payment comes a block later.
    let block = StorageHandle::enter(provider, |storage| storage.block_number().unwrap());
    if block == BLOCK_NUMBER {
        provider.set_block_number(BLOCK_NUMBER + 1);
    }
    let calls = provider.sub_call_inputs().len();
    let out = StorageHandle::enter(provider, pay);
    let pull = provider.sub_call_inputs()[calls..]
        .iter()
        .filter(|input| input.target == VAULT_ROUTER_ADDRESS)
        .find_map(|input| {
            outbe_vaultrouter::precompile::IVaultRouter::depositFromCall::abi_decode(
                &input.calldata,
            )
            .ok()
        });
    if let Some(pull) = pull {
        assert_eq!(pull.asset, settlement_asset());
        assert_eq!(pull.assetsMinor, amount.min(owed));
    }
    out
}

/// The accrued interest plus `principal` of the outstanding balance.
pub fn fee_plus(storage: &StorageHandle<'_>, credis_id: U256, principal: U256) -> U256 {
    let record = CredisContract::new(storage.clone())
        .get_credis(credis_id)
        .unwrap();
    CredisContract::accrued_fee(&record, now_of(storage)).unwrap() + principal
}

/// Settles exactly the accrued interest plus `principal` of the outstanding
/// balance, and returns the `(principal, interest)` the settlement reported.
pub fn settle_principal(
    provider: &mut HashMapStorageProvider,
    payer: Address,
    credis_id: U256,
    principal: U256,
) -> (U256, U256) {
    let amount = StorageHandle::enter(provider, |storage| fee_plus(&storage, credis_id, principal));
    paying(provider, credis_id, amount, |storage| {
        runtime::settle_credis(storage, payer, credis_id, Address::ZERO, amount).unwrap()
    })
}

/// ABI-encoded `uint16` return for the asset's `isoCode()` static sub-call.
pub fn iso_word(iso: u16) -> Bytes {
    let mut b = vec![0u8; 32];
    b[30..32].copy_from_slice(&iso.to_be_bytes());
    Bytes::from(b)
}

/// 32-byte zero word - the stubbed `uint256` return for the vault sub-calls.
pub fn zero_word() -> Bytes {
    Bytes::from(vec![0u8; 32])
}

/// The outstanding collateral of the Credis that `a` owns, as a reader sees it now.
pub fn view_pledged(s: &StorageHandle<'_>, a: Address) -> U256 {
    let credis = CredisContract::new(s.clone());
    let now = s.now_secs().unwrap();
    let ids = credis.tokens_by_owner(a).unwrap();
    ids.into_iter()
        .map(|id| {
            outbe_credis::outcome(&credis.get_credis(id).unwrap(), now)
                .unwrap()
                .outstanding_collateral_minor
        })
        .sum()
}

/// The native COEN of `a`.
pub fn view_balance(s: &StorageHandle<'_>, a: Address) -> U256 {
    s.balance(a).unwrap()
}

/// What a burn of `native` COEN units adds to the Promis Limit, which counts minors at
/// scale 1e6.
pub fn limit_minors(native: U256) -> U256 {
    native / U256::from(outbe_system_common::units::UNITS_PER_PROTOCOL_MINOR)
}

/// The native COEN that the Credis module holds as collateral.
pub fn collateral_held(s: &StorageHandle<'_>) -> U256 {
    s.balance(CREDIS_ADDRESS).unwrap()
}

/// Storage set up with the block time and the sub-call stubs.
pub fn env() -> HashMapStorageProvider {
    let mut storage = HashMapStorageProvider::new(CHAIN_ID);
    storage.set_timestamp(U256::from(CREATED_AT));
    storage.set_block_number(BLOCK_NUMBER);
    storage.enable_sub_call_stub();
    storage.stub_sub_call_at(VAULT_ROUTER_ADDRESS, zero_word());
    stub_asset(&mut storage, settlement_asset(), ISSUANCE_ISO);
    StorageHandle::enter(&mut storage, |handle| {
        // These tests exercise the production call terms.
        CredisContract::new(handle.clone())
            .config_profile
            .write(outbe_credis::config::PROFILE_MAINNET)
            .unwrap();
        handle
            .increase_balance(
                outbe_system_common::addresses::CCA_REGISTRY_ADDRESS,
                outbe_ccaregistry::constants::BOND_REQUIREMENT,
            )
            .unwrap();
        outbe_ccaregistry::runtime::bond(
            handle,
            cca(),
            outbe_ccaregistry::constants::BOND_REQUIREMENT,
            "Test CCA".into(),
        )
        .unwrap();
    });
    storage
}

/// Gives alice `amount` of native COEN and seeds the oracle state a pledge needs.
pub fn bootstrap(storage: &StorageHandle<'_>, amount: U256) {
    bootstrap_for(storage, alice(), amount);
}

/// [`bootstrap`] for an arbitrary owner, so a test can open Credis for
/// several distinct accounts.
pub fn bootstrap_for(storage: &StorageHandle<'_>, who: Address, amount: U256) {
    storage.increase_balance(who, amount).unwrap();
    seed_oracle(storage.clone(), oracle_rate());
}
