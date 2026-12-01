//! The block step of Desis wakes at the times of its auctions, and a cancel runs in its call.

use super::*;
use crate::constants::{
    BIDS_FANIN_TIMEOUT_SECS, CANCELED_BELOW_ONE_UNIT, CANCELED_NO_LIMIT, COMMIT_WINDOW_SECONDS,
    RETRY_AFTER_REVERT_SECONDS, REVEAL_WINDOW_SECONDS,
};
use crate::precompile::IDesis;
use outbe_primitives::block::{BlockContext, BlockRuntimeContext};

const COMMIT_END: u64 = ANCHOR + COMMIT_WINDOW_SECONDS;
const REVEAL_END: u64 = COMMIT_END + REVEAL_WINDOW_SECONDS;

/// A block at `timestamp`; the genesis day is the day of the block, so no older day waits.
fn block_at<'s>(s: &StorageHandle<'s>, timestamp: u64) -> BlockRuntimeContext<'s> {
    BlockRuntimeContext::new(
        BlockContext {
            block_gas_limit: 0,
            user_gas_used: 0,
            block_number: 1,
            timestamp,
            chain_id: CHAIN_ID,
            genesis_hash: alloy_primitives::B256::ZERO,
            genesis_timestamp: timestamp,
            proposer: Address::ZERO,
            validators: Vec::new(),
        },
        s.clone(),
    )
}

/// One block step of Desis at `timestamp`, metered as in production.
fn step_at(provider: &mut HashMapStorageProvider, timestamp: u64) {
    provider.enable_production_storage_gas_metering();
    provider.set_gas_limit(1_000_000_000);
    provider.set_timestamp(U256::from(timestamp));
    StorageHandle::enter(provider, |s| {
        crate::step::run(&block_at(&s, timestamp)).unwrap()
    });
}

fn wake_at(provider: &mut HashMapStorageProvider) -> u64 {
    StorageHandle::enter(provider, |s| {
        s.contract::<DesisContract>().next_wake_at.read().unwrap()
    })
}

fn stage(provider: &mut HashMapStorageProvider) -> AuctionStage {
    StorageHandle::enter(provider, |s| stage_of(&s))
}

/// A started auction that holds a Desis limit of `units` whole units.
fn started_with_limit(units: u128) -> HashMapStorageProvider {
    let mut provider = started_without_brief();
    StorageHandle::enter(&mut provider, |s| {
        crate::api::set_desis_limit(s.clone(), live_brief(U256::from(units * LOAD_MINOR), true))
            .unwrap();
    });
    provider
}

fn completed(provider: &mut HashMapStorageProvider) -> bool {
    !outbox_of_type(
        provider,
        outbe_intexfactory::transport::wire::MSG_INTEX_AUCTION_RESULT,
    )
    .is_empty()
}

#[test]
fn the_first_step_finds_its_wake_and_an_idle_step_writes_nothing() {
    let mut provider = started_with_limit(10);
    step_at(&mut provider, NOW);
    assert_eq!(wake_at(&mut provider), COMMIT_END);
    let before = provider.storage.clone();
    step_at(&mut provider, NOW + 60);
    assert_eq!(provider.storage, before);
}

#[test]
fn the_step_moves_the_auction_at_its_times_and_clears_at_the_fan_in_limit() {
    let mut provider = started_with_limit(10);
    step_at(&mut provider, COMMIT_END);
    assert_eq!(stage(&mut provider), AuctionStage::RevealingBids);
    assert_eq!(wake_at(&mut provider), REVEAL_END);
    step_at(&mut provider, REVEAL_END);
    assert_eq!(stage(&mut provider), AuctionStage::CollectingBids);
    let deadline = REVEAL_END + BIDS_FANIN_TIMEOUT_SECS;
    assert_eq!(wake_at(&mut provider), deadline);
    step_at(&mut provider, deadline - 1);
    assert_eq!(stage(&mut provider), AuctionStage::CollectingBids);
    step_at(&mut provider, deadline);
    assert_eq!(stage(&mut provider), AuctionStage::Completed);
    let expired: Vec<_> = provider
        .get_events(outbe_system_common::addresses::DESIS_ADDRESS)
        .iter()
        .filter_map(|log| IDesis::IntexAuctionBidsExpired::decode_log_data(log).ok())
        .map(|event| event.srcChainId)
        .collect();
    assert_eq!(expired, vec![SRC_CHAIN]);
}

#[test]
fn the_last_bids_wake_the_step_and_the_auction_clears_in_it() {
    let mut provider = started_with_limit(10);
    step_at(&mut provider, REVEAL_END);
    assert_eq!(stage(&mut provider), AuctionStage::CollectingBids);
    let arrival = REVEAL_END + 600;
    provider.set_timestamp(U256::from(arrival));
    StorageHandle::enter(&mut provider, |s| relay_bids(&s, SRC_CHAIN, 3, 200));
    assert_eq!(wake_at(&mut provider), arrival);
    step_at(&mut provider, arrival + 1);
    assert_eq!(stage(&mut provider), AuctionStage::Completed);
    assert!(completed(&mut provider));
}

#[test]
fn bids_complete_before_the_reveal_end_clear_in_the_step_that_collects_them() {
    let mut provider = started_with_limit(10);
    step_at(&mut provider, COMMIT_END);
    StorageHandle::enter(&mut provider, |s| relay_bids(&s, SRC_CHAIN, 3, 200));
    assert_eq!(stage(&mut provider), AuctionStage::RevealingBids);
    step_at(&mut provider, REVEAL_END);
    assert_eq!(stage(&mut provider), AuctionStage::Completed);
}

#[test]
fn a_failed_clearing_is_tried_again_an_hour_later() {
    let mut provider = started_with_limit(10);
    step_at(&mut provider, REVEAL_END);
    let set_limit = |provider: &mut HashMapStorageProvider, minor: u128| {
        StorageHandle::enter(provider, |s| {
            s.contract::<DesisContract>()
                .pending_desis_limit_minor
                .write(&EMISSION_DAY, U256::from(minor))
                .unwrap();
        });
    };
    // A sale above the Desis limit makes the clearing revert.
    set_limit(&mut provider, 0);
    let arrival = REVEAL_END + 600;
    provider.set_timestamp(U256::from(arrival));
    StorageHandle::enter(&mut provider, |s| relay_bids(&s, SRC_CHAIN, 3, 200));
    step_at(&mut provider, arrival);
    let retry = arrival + RETRY_AFTER_REVERT_SECONDS;
    assert_eq!(stage(&mut provider), AuctionStage::CollectingBids);
    assert_eq!(wake_at(&mut provider), retry);
    set_limit(&mut provider, 10 * LOAD_MINOR);
    step_at(&mut provider, retry - 1);
    assert_eq!(stage(&mut provider), AuctionStage::CollectingBids);
    step_at(&mut provider, retry);
    assert_eq!(stage(&mut provider), AuctionStage::Completed);
}

#[test]
fn a_zero_or_too_small_limit_cancels_the_started_auction_in_the_call() {
    for (limit, has_limit, reason) in [
        (0, false, CANCELED_NO_LIMIT),
        (LOAD_MINOR - 1, true, CANCELED_BELOW_ONE_UNIT),
    ] {
        let mut provider = started_without_brief();
        StorageHandle::enter(&mut provider, |s| {
            crate::api::set_desis_limit(s.clone(), live_brief(U256::from(limit), has_limit))
                .unwrap();
            assert_eq!(stage_of(&s), AuctionStage::Canceled);
        });
        assert_eq!(sent_cancels(&mut provider), vec![reason]);
    }
}

#[test]
fn a_cancel_that_reverts_is_left_to_the_block_step() {
    let mut provider = started_without_brief();
    step_at(&mut provider, NOW);
    let asked = NOW + 60;
    provider.set_timestamp(U256::from(asked));
    StorageHandle::enter(&mut provider, |s| {
        // The record already holds an end of Desis, so the cancel in the call reverts.
        outbe_emission::api::record_desis_canceled(s.clone(), EMISSION_DAY.value()).unwrap();
        crate::api::cancel_desis(s.clone(), EMISSION_DAY).unwrap();
        let contract = s.contract::<DesisContract>();
        assert_eq!(stage_of(&s), AuctionStage::CommittingBids);
        assert_eq!(
            contract.cancel_reason.read(&EMISSION_DAY).unwrap(),
            CANCELED_NO_LIMIT
        );
        assert_eq!(contract.next_wake_at.read().unwrap(), asked);
    });
    assert!(sent_cancels(&mut provider).is_empty());
}

#[test]
fn a_cancel_on_the_most_target_chains_fits_the_room_of_the_offering_end_step() {
    let chains: Vec<u32> = (1..=crate::constants::MAX_TARGET_CHAINS as u32).collect();
    let mut provider = fixture_provider(&chains);
    StorageHandle::enter(&mut provider, |s| {
        seed_rate(&s, ANCHOR, ENTRY_PRICE);
        schedule(&s);
        runtime::advance_intex_auctions_at(&s, NOW).unwrap();
    });
    provider.enable_production_storage_gas_metering();
    provider.set_gas_limit(1_000_000_000);
    let gas = StorageHandle::enter(&mut provider, |s| {
        let before = s.gas_used().unwrap();
        crate::api::cancel_desis(s.clone(), EMISSION_DAY).unwrap();
        assert_eq!(stage_of(&s), AuctionStage::Canceled);
        s.gas_used().unwrap() - before
    });
    assert_eq!(sent_cancels(&mut provider).len(), chains.len());
    // The 12:00 step of the Cycle has a budget of 2,880,000 and a measured maximum of 720,000.
    assert!(gas <= 2_880_000 - 720_000, "measured {gas}");
}

#[test]
fn two_ready_auctions_clear_one_in_each_block() {
    let mut provider = fixture_provider(&[SRC_CHAIN]);
    StorageHandle::enter(&mut provider, |s| {
        open_clearing(&s, 3);
        relay_bids(&s, SRC_CHAIN, 3, 200);
        crate::tests::record_started_day(&s, NEXT_EMISSION_DAY);
        let mut contract = s.contract::<DesisContract>();
        let config = contract.read_auction_config(EMISSION_DAY).unwrap();
        contract
            .write_auction_config(NEXT_EMISSION_DAY, &config)
            .unwrap();
        contract
            .config_promis_load_minor
            .write(&NEXT_EMISSION_DAY, U256::from(LOAD_MINOR))
            .unwrap();
        contract
            .write_stage(NEXT_EMISSION_DAY, AuctionStage::CollectingBids)
            .unwrap();
        contract
            .clearing_initiated
            .write(&NEXT_EMISSION_DAY, 1)
            .unwrap();
        contract
            .clearing_deadline
            .write(&NEXT_EMISSION_DAY, REVEAL_END + BIDS_FANIN_TIMEOUT_SECS)
            .unwrap();
        contract
            .bids_completed
            .write(&DesisContract::chain_key(NEXT_EMISSION_DAY, SRC_CHAIN), 1)
            .unwrap();
        contract.push_sched_active(NEXT_EMISSION_DAY).unwrap();
    });
    let completed_days = |provider: &mut HashMapStorageProvider| {
        StorageHandle::enter(provider, |s| {
            let contract = s.contract::<DesisContract>();
            [EMISSION_DAY, NEXT_EMISSION_DAY]
                .into_iter()
                .filter(|day| contract.read_stage(*day).unwrap() == AuctionStage::Completed)
                .count()
        })
    };
    step_at(&mut provider, REVEAL_END + 60);
    assert_eq!(completed_days(&mut provider), 1);
    assert!(wake_at(&mut provider) <= REVEAL_END + 60);
    step_at(&mut provider, REVEAL_END + 61);
    assert_eq!(completed_days(&mut provider), 2);
}

#[test]
fn a_step_that_reverts_is_tried_again_an_hour_later() {
    let mut provider = started_with_limit(10);
    step_at(&mut provider, COMMIT_END);
    let set_load = |provider: &mut HashMapStorageProvider, minor: u128| {
        StorageHandle::enter(provider, |s| {
            s.contract::<DesisContract>()
                .config_promis_load_minor
                .write(&EMISSION_DAY, U256::from(minor))
                .unwrap();
        });
    };
    let load = StorageHandle::enter(&mut provider, |s| {
        s.contract::<DesisContract>()
            .config_promis_load_minor
            .read(&EMISSION_DAY)
            .unwrap()
    });
    // With no PROMIS load the clearing cannot arm, and the reveal end reverts.
    set_load(&mut provider, 0);
    step_at(&mut provider, REVEAL_END);
    let retry = REVEAL_END + RETRY_AFTER_REVERT_SECONDS;
    assert_eq!(stage(&mut provider), AuctionStage::RevealingBids);
    assert_eq!(wake_at(&mut provider), retry);
    set_load(&mut provider, u128::try_from(load).unwrap());
    let before = provider.storage.clone();
    step_at(&mut provider, retry - 1);
    assert_eq!(provider.storage, before);
    step_at(&mut provider, retry);
    assert_eq!(stage(&mut provider), AuctionStage::CollectingBids);
}
