use super::*;
use crate::constants::{ADVANCE_DAY_BASE_GAS, ADVANCE_FAIL_GAS};
use crate::precompile::IDesis;
use outbe_promislimit::PromisLimitContract;

#[test]
fn deadline_retirement_fits_budget_for_1088_and_64_accepted_bids() {
    let mut retirement_cost = None;
    for total_batches in [17u16, 1] {
        let mut provider = HashMapStorageProvider::new(CHAIN_ID);
        provider.set_timestamp(U256::from(NOW));
        seed_targets(&mut provider, &[SRC_CHAIN]);
        let before = StorageHandle::enter(&mut provider, |s| {
            seed_rate(&s, NOW, ENTRY_PRICE);
            open_revealing(&s);
            let config = s
                .contract::<DesisContract>()
                .read_auction_config(EMISSION_DAY)
                .unwrap();
            for batch in 0..total_batches {
                let rows = (0..64u32)
                    .map(|offset| {
                        let index = u32::from(batch) * 64 + offset;
                        let mut address = [0u8; 20];
                        address[16..].copy_from_slice(&(index + 1).to_be_bytes());
                        IntexAuctionBidData {
                            bidder_address: Address::from(address),
                            intex_bid_rate: config.min_bid_rate.max(200),
                            timestamp: index,
                            intex_quantity: config.min_bid_quantity.max(1),
                            issuance_currency: REFERENCE_ISO,
                            reference_currency: REFERENCE_ISO,
                        }
                    })
                    .collect();
                runtime::collect_intex_auction_bids(
                    s.clone(),
                    origin(SRC_CHAIN),
                    batch,
                    total_batches,
                    rows,
                )
                .unwrap();
            }
            mark_done(&s, SRC_CHAIN, total_batches, u32::from(total_batches) * 64);
            arm_clearing(&s);
            let contract = s.contract::<DesisContract>();
            assert_eq!(
                contract
                    .bids_completed
                    .read(&DesisContract::chain_key(EMISSION_DAY, SRC_CHAIN))
                    .unwrap(),
                1
            );
            (0..u32::from(total_batches) * 64)
                .map(|index| {
                    contract
                        .read_bid_at(EMISSION_DAY, SRC_CHAIN, index)
                        .unwrap()
                })
                .collect::<Vec<_>>()
        });
        let calls_before = provider.sub_call_inputs().len();
        provider.enable_production_storage_gas_metering();
        provider.set_gas_limit(32_000_000);
        StorageHandle::enter(&mut provider, |s| {
            let gas_before = s.gas_used().unwrap();
            let deadline = last_clearing_for(&s);
            s.with_trigger_budget(ADVANCE_BUDGET, || runtime::advance_desis_at(&s, deadline))
                .unwrap();
            let cost = s.gas_used().unwrap() - gas_before;
            assert!(
                cost <= ADVANCE_DAY_BASE_GAS + ADVANCE_FAIL_GAS,
                "retirement cost {cost}"
            );
            if let Some(previous) = retirement_cost.replace(cost) {
                assert_eq!(
                    cost, previous,
                    "retirement cost is independent of bid count"
                );
            }
            let contract = s.contract::<DesisContract>();
            assert_eq!(
                contract.read_stage(EMISSION_DAY).unwrap(),
                AuctionStage::Failed
            );
            assert_eq!(contract.cleanup_pending.read(&EMISSION_DAY).unwrap(), 1);
            assert_eq!(contract.cleanup_head.read().unwrap(), EMISSION_DAY.value());
            assert_eq!(contract.day_bid_count.read(&EMISSION_DAY).unwrap(), 0);
            assert_eq!(
                contract
                    .pending_desis_limit_minor
                    .read(&EMISSION_DAY)
                    .unwrap(),
                U256::ZERO
            );
            assert_eq!(
                contract
                    .pending_desis_limit_units
                    .read(&EMISSION_DAY)
                    .unwrap(),
                0
            );
            assert_eq!(contract.clearing_initiated.read(&EMISSION_DAY).unwrap(), 0);
            assert_eq!(contract.sched_active_count.read().unwrap(), 0);
            for (index, bid) in before.iter().enumerate() {
                assert_eq!(
                    contract
                        .read_bid_at(EMISSION_DAY, SRC_CHAIN, u32::try_from(index).unwrap())
                        .unwrap(),
                    *bid
                );
            }
            s.with_trigger_budget(ADVANCE_BUDGET, || {
                runtime::advance_desis_at(&s, deadline + 1)
            })
            .unwrap();
            assert_eq!(
                PromisLimitContract::new(s.clone()).promis_limit().unwrap(),
                U256::from(10 * LOAD_MINOR)
            );
        });
        assert_eq!(
            provider.sub_call_inputs().len(),
            calls_before,
            "retirement never queries or calls the router"
        );
        let logs = provider.get_events(outbe_system_common::addresses::DESIS_ADDRESS);
        assert_eq!(
            logs.iter()
                .filter(|log| IDesis::DesisFailed::decode_log_data(log).is_ok())
                .count(),
            1
        );
        assert_eq!(
            super::desis_limit_returns(&provider),
            vec![U256::from(10 * LOAD_MINOR)]
        );
    }
}

#[test]
fn schedule_retires_every_backlogged_day_in_one_tick_and_keeps_a_not_ready_day() {
    with_storage(|s| {
        let later = EmissionDate::new(20231115);
        let mut contract = s.contract::<DesisContract>();
        for day in [later, EMISSION_DAY, EmissionDate::new(20231112)] {
            crate::tests::record_started_day(&s, day);
            contract
                .write_stage(day, AuctionStage::CommittingBids)
                .unwrap();
            contract
                .pending_desis_limit_minor
                .write(&day, U256::from(5))
                .unwrap();
            contract.push_sched_active(day).unwrap();
        }
        runtime::advance_desis_at(&s, LAST_CLEARING).unwrap();
        assert_eq!(
            contract.read_stage(EMISSION_DAY).unwrap(),
            AuctionStage::Failed
        );
        // The swapped-in tail must not be skipped after removing slot one.
        assert_eq!(
            contract.read_stage(EmissionDate::new(20231112)).unwrap(),
            AuctionStage::Failed
        );
        assert_eq!(contract.sched_active_count.read().unwrap(), 1);
        assert_eq!(
            contract.read_stage(later).unwrap(),
            AuctionStage::CommittingBids
        );
        assert_eq!(
            PromisLimitContract::new(s.clone()).promis_limit().unwrap(),
            U256::from(10)
        );
    });
}

#[test]
fn schedule_terminal_stages_are_idempotent_even_if_still_scheduled() {
    with_storage(|s| {
        let mut contract = s.contract::<DesisContract>();
        for stage in [
            AuctionStage::Completed,
            AuctionStage::Failed,
            AuctionStage::Canceled,
        ] {
            contract.write_stage(EMISSION_DAY, stage).unwrap();
            contract.push_sched_active(EMISSION_DAY).unwrap();
            runtime::advance_desis_at(&s, LAST_CLEARING).unwrap();
            assert_eq!(contract.read_stage(EMISSION_DAY).unwrap(), stage);
            assert_eq!(contract.sched_active_count.read().unwrap(), 0);
            assert_eq!(
                PromisLimitContract::new(s.clone()).promis_limit().unwrap(),
                U256::ZERO
            );
        }
    });
}
#[test]
fn the_force_clear_tick_clears_at_the_fanin_end_after_a_late_reveal_tick() {
    let (chain_a, chain_b) = (10u32, 20u32);
    with_targets(&[chain_a, chain_b], |s| {
        brief_at(&s, EMISSION_DAY, 2 * LOAD_MINOR, true);
        runtime::advance_desis_at(&s, NOW).unwrap();
        schedule_after(&s, crate::constants::COMMIT_WINDOW_SECONDS);
        // The reveal-end tick lands 30 seconds after the reveal end.
        schedule_after(
            &s,
            crate::constants::COMMIT_WINDOW_SECONDS + crate::constants::REVEAL_WINDOW_SECONDS + 30,
        );
        submit_one_batch(&s, chain_a, one_bid(bidder(1), 300));
        mark_done(&s, chain_a, 1, 1);

        force_clear_tick(&s, fanin_end() - 1).unwrap();
        assert_eq!(stage_of(&s), AuctionStage::CollectingBids);
        force_clear_tick(&s, fanin_end()).unwrap();
        assert_eq!(stage_of(&s), AuctionStage::Completed);
    });
}

#[test]
fn a_clearing_that_reverts_at_the_force_clear_tick_fails_the_day() {
    with_storage(|s| {
        open_clearing(&s, 2);
        relay_bids(&s, SRC_CHAIN, 1, 200);
        // Without its clearing data the clearing reverts.
        s.contract::<DesisContract>()
            .clearing_initiated
            .write(&EMISSION_DAY, 0)
            .unwrap();
        force_clear_tick(&s, fanin_end()).unwrap();
        assert_eq!(stage_of(&s), AuctionStage::Failed);
        assert_eq!(
            PromisLimitContract::new(s.clone()).promis_limit().unwrap(),
            U256::from(2 * LOAD_MINOR)
        );
    });
}

#[test]
fn the_force_clear_tick_clears_one_day_per_run() {
    with_storage(|s| {
        open_clearing(&s, 2);
        let next_day = EmissionDate::new(
            outbe_system_common::time::next_date_key(EMISSION_DAY.value()).unwrap(),
        );
        brief_at(&s, next_day, 2 * LOAD_MINOR, true);
        let mut contract = s.contract::<DesisContract>();
        contract.push_sched_active(next_day).unwrap();
        contract
            .write_stage(next_day, AuctionStage::CollectingBids)
            .unwrap();
        // Without their clearing data both clearings revert.
        contract.clearing_initiated.write(&EMISSION_DAY, 0).unwrap();
        let failed = |s: &StorageHandle| {
            [EMISSION_DAY, next_day]
                .into_iter()
                .filter(|&day| {
                    s.contract::<DesisContract>().read_stage(day).unwrap() == AuctionStage::Failed
                })
                .count()
        };

        assert!(!force_clear_tick(&s, fanin_end()).unwrap());
        assert_eq!(failed(&s), 1);
        assert!(force_clear_tick(&s, fanin_end() + 2).unwrap());
        assert_eq!(failed(&s), 2);
    });
}

#[test]
fn a_clearing_armed_after_the_halt_of_the_chain_waits_for_the_chains() {
    with_storage(|s| {
        brief_at(&s, EMISSION_DAY, 2 * LOAD_MINOR, true);
        runtime::advance_desis_at(&s, NOW).unwrap();
        schedule_after(&s, crate::constants::COMMIT_WINDOW_SECONDS);
        // The chain stood still over 08:00: the reveal-end tick lands at 09:30.
        let late = fanin_end() + 3_600 + 1_800;
        runtime::advance_desis_at(&s, late).unwrap();
        force_clear_tick(&s, late).unwrap();
        assert_eq!(stage_of(&s), AuctionStage::CollectingBids);
        relay_bids(&s, SRC_CHAIN, 1, 200);
        force_clear_tick(&s, late + 1_800).unwrap();
        assert_eq!(stage_of(&s), AuctionStage::Completed);
    });
}
