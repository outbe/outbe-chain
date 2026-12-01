//! The registry of the target chains and the events of the outbox of IntexFactory.

use super::*;

use crate::transport::outbox::{Label, Message};
use crate::transport::wire::{MSG_INTEX_SERIES, MSG_INTEX_SERIES_CALL_NOTICE};
use alloy_primitives::{Bytes, FixedBytes, B256};
use alloy_sol_types::SolEvent;
use outbe_system_common::addresses::CROSSCHAIN_BRIDGE_ADDRESS;

use crate::targets::{self, pack_target, TargetMode};

fn register(s: &StorageHandle<'_>, chains: &[(u32, TargetMode)]) {
    let factory = IntexFactoryContract::new(s.clone());
    for &(chain, mode) in chains {
        factory
            .target_chains
            .push(pack_target(chain, mode))
            .unwrap();
    }
}

#[test]
fn the_registry_tells_the_series_chains_from_the_auction_chains() {
    with_factory(|s| {
        register(
            &s,
            &[
                (97, TargetMode::Auctions),
                (98, TargetMode::Series),
                (99, TargetMode::Off),
            ],
        );
        assert_eq!(
            targets::target_chains(&s).unwrap(),
            vec![(97, TargetMode::Auctions), (98, TargetMode::Series)]
        );
        assert_eq!(targets::series_target_chains(&s).unwrap(), vec![97, 98]);
        assert_eq!(targets::auction_target_chains(&s).unwrap(), vec![97]);
    });
}

#[test]
fn a_start_freezes_the_auction_chains_as_the_chains_of_the_day() {
    with_factory(|s| {
        register(&s, &[(97, TargetMode::Auctions), (98, TargetMode::Series)]);
        let day = EmissionDate::new(7);
        assert!(targets::day_targets(&s, day).unwrap().is_empty());
        assert_eq!(targets::freeze_day_targets(&s, day).unwrap(), vec![97]);
        IntexFactoryContract::new(s.clone())
            .target_chains
            .push(pack_target(96, TargetMode::Auctions))
            .unwrap();
        assert_eq!(targets::day_targets(&s, day).unwrap(), vec![97]);
    });
}

#[test]
fn the_views_show_the_registry_and_the_chains_of_a_day() {
    use alloy_sol_types::SolCall;
    with_factory(|s| {
        register(&s, &[(97, TargetMode::Auctions), (98, TargetMode::Series)]);
        targets::freeze_day_targets(&s, EmissionDate::new(7)).unwrap();
        let returned = precompile::dispatch(
            s.clone(),
            &IIntexFactory::targetChainsCall {}.abi_encode(),
            owner(),
            U256::ZERO,
        )
        .unwrap();
        let chains = IIntexFactory::targetChainsCall::abi_decode_returns(&returned).unwrap();
        assert_eq!(chains.chainIds, vec![97, 98]);
        assert_eq!(chains.modes, vec![2, 1]);
        let returned = precompile::dispatch(
            s.clone(),
            &IIntexFactory::targetsOfCall { emissionDay: 7 }.abi_encode(),
            owner(),
            U256::ZERO,
        )
        .unwrap();
        assert_eq!(
            IIntexFactory::targetsOfCall::abi_decode_returns(&returned).unwrap(),
            vec![97]
        );
    });
}

fn call_notice(ids: &[SeriesId]) -> Message {
    let ids: Vec<FixedBytes<14>> = ids.iter().map(|id| (*id).into()).collect();
    Message {
        chain_id: 97,
        label: Label::new(MSG_INTEX_SERIES_CALL_NOTICE, 7, [ids.len() as u32, 0, 0]),
        message_gas: 1,
        payload: crate::transport::wire::encode_intex_series_call_notice(7, 5, &ids).unwrap(),
    }
}

#[test]
fn a_sent_call_notice_emits_one_event_for_each_series() {
    let mut storage = factory_provider();
    storage.stub_sub_call_at(
        CROSSCHAIN_BRIDGE_ADDRESS,
        Bytes::from(B256::repeat_byte(0xEE).to_vec()),
    );
    StorageHandle::enter(&mut storage, |s| {
        register(&s, &[(97, TargetMode::Series)]);
        IntexFactoryContract::new(s.clone())
            .outbox()
            .push(call_notice(&[sid(7), sid(8)]))
            .unwrap();
        crate::outbox::flush(&s).unwrap();
    });
    let sent: Vec<_> = storage
        .get_events(INTEX_FACTORY_ADDRESS)
        .iter()
        .filter_map(|log| IIntexFactory::IntexSeriesCallNoticeSent::decode_log_data(log).ok())
        .map(|event| {
            (
                event.sendId,
                SeriesId::from(event.seriesId),
                event.dstChainId,
            )
        })
        .collect();
    assert_eq!(
        sent,
        vec![
            (B256::repeat_byte(0xEE), sid(7), 97),
            (B256::repeat_byte(0xEE), sid(8), 97)
        ]
    );
}

#[test]
fn a_failed_series_page_emits_its_send_failed_event() {
    let mut storage = HashMapStorageProvider::new(CHAIN_ID);
    storage.set_timestamp(U256::from(ISSUED_AT));
    StorageHandle::enter(&mut storage, |s| {
        register(&s, &[(97, TargetMode::Series)]);
        IntexFactoryContract::new(s.clone())
            .outbox()
            .push(Message {
                chain_id: 97,
                label: Label::new(MSG_INTEX_SERIES, 7, [1, 2, 3]),
                message_gas: 1,
                payload: Bytes::from(vec![1, MSG_INTEX_SERIES]),
            })
            .unwrap();
        crate::outbox::flush(&s).unwrap();
    });
    let failed: Vec<_> = storage
        .get_events(INTEX_FACTORY_ADDRESS)
        .iter()
        .filter_map(|log| IIntexFactory::IntexSeriesSendFailed::decode_log_data(log).ok())
        .map(|event| {
            (
                event.emissionDay,
                event.dstChainId,
                event.pageIndex,
                event.failures,
            )
        })
        .collect();
    assert_eq!(failed, vec![(7, 97, 1, 1)]);
}

#[test]
fn a_series_page_is_reported_sent_only_when_it_leaves() {
    let sent = |storage: &HashMapStorageProvider| {
        storage
            .get_events(INTEX_FACTORY_ADDRESS)
            .iter()
            .filter(|log| IIntexFactory::IntexSeriesSent::decode_log_data(log).is_ok())
            .count()
    };
    let mut storage = HashMapStorageProvider::new(CHAIN_ID);
    storage.set_timestamp(U256::from(ISSUED_AT));
    StorageHandle::enter(&mut storage, |s| {
        register(&s, &[(97, TargetMode::Series)]);
        IntexFactoryContract::new(s.clone())
            .outbox()
            .push(Message {
                chain_id: 97,
                label: Label::new(MSG_INTEX_SERIES, 7, [1, 2, 3]),
                message_gas: 1,
                payload: Bytes::from(vec![1, MSG_INTEX_SERIES]),
            })
            .unwrap();
        crate::outbox::flush(&s).unwrap();
    });
    assert_eq!(sent(&storage), 0, "a refused send is no Sent");

    storage.stub_sub_call_at(
        CROSSCHAIN_BRIDGE_ADDRESS,
        Bytes::from(B256::repeat_byte(0xAB).to_vec()),
    );
    storage.set_timestamp(U256::from(
        ISSUED_AT + crate::transport::outbox::RETRY_SECONDS,
    ));
    StorageHandle::enter(&mut storage, |s| {
        crate::outbox::flush(&s).unwrap();
        crate::outbox::flush(&s).unwrap();
    });
    assert_eq!(sent(&storage), 1, "the retry that leaves is one Sent");
}

#[test]
fn an_issued_day_puts_one_series_page_into_the_outbox_for_each_chain() {
    with_factory(|s| {
        let mut params = sample(7);
        params.target_chains = vec![97, 98];
        let legs = runtime::open_intex_series(&s, params).unwrap();
        runtime::send_issuance(&s, legs).unwrap();
        let outbox = IntexFactoryContract::new(s.clone()).outbox();
        for chain in [97, 98] {
            let messages = outbox.messages(chain).unwrap();
            assert_eq!(messages.len(), 1);
            assert_eq!(
                messages[0].label,
                Label::new(MSG_INTEX_SERIES, 7, [0, 1, 1])
            );
            assert_eq!(
                messages[0].message_gas,
                crate::transport::gas::intex_series(1)
            );
        }
    });
}

fn block<'s>(s: &StorageHandle<'s>) -> BlockRuntimeContext<'s> {
    BlockRuntimeContext::new(
        BlockContext {
            block_gas_limit: 0,
            user_gas_used: 0,
            block_number: 2,
            timestamp: ISSUED_AT,
            chain_id: CHAIN_ID,
            genesis_hash: B256::ZERO,
            genesis_timestamp: ISSUED_AT,
            proposer: Address::ZERO,
            validators: Vec::new(),
        },
        s.clone(),
    )
}

/// Opens one series of `day` that no chain gets at its issuance.
fn open_series(s: &StorageHandle<'_>, day: u32, call_price: u64) -> SeriesId {
    let mut params = sample(day);
    params.call_price_minor = U256::from(call_price);
    params.target_chains = Vec::new();
    runtime::open_intex_series(s, params).unwrap();
    sid(day)
}

/// The series and call stamps of the sync messages waiting for `chain`.
fn synced(s: &StorageHandle<'_>, chain: u32) -> Vec<(Vec<SeriesId>, Vec<u64>)> {
    use crate::transport::wire::{IntexSeriesPayload, MSG_INTEX_SERIES_SYNC};
    use alloy_sol_types::SolValue;
    IntexFactoryContract::new(s.clone())
        .outbox()
        .messages(chain)
        .unwrap()
        .into_iter()
        .filter(|message| message.label.msg_type == MSG_INTEX_SERIES_SYNC)
        .map(|message| {
            let (series, called_at) =
                <(Vec<IntexSeriesPayload>, Vec<u64>)>::abi_decode_params(&message.payload[2..])
                    .unwrap();
            assert_eq!(message.label.fields[0] as usize, series.len());
            assert_eq!(
                message.message_gas,
                crate::transport::gas::intex_series(series.len())
            );
            (
                series.iter().map(|p| SeriesId::from(p.seriesId)).collect(),
                called_at,
            )
        })
        .collect()
}

#[test]
fn a_vote_sets_a_mode_in_place_and_appends_a_new_chain() {
    let mut storage = factory_provider();
    StorageHandle::enter(&mut storage, |s| {
        register(&s, &[(97, TargetMode::Series)]);
        targets::set_target_chain(&s, 97, TargetMode::Off).unwrap();
        targets::set_target_chain(&s, 98, TargetMode::Auctions).unwrap();
        assert_eq!(targets::target_mode(&s, 97).unwrap(), Some(TargetMode::Off));
        assert_eq!(targets::target_mode(&s, 99).unwrap(), None);
        assert_eq!(
            IntexFactoryContract::new(s.clone())
                .target_chains
                .read_all()
                .unwrap(),
            vec![
                pack_target(97, TargetMode::Off),
                pack_target(98, TargetMode::Auctions)
            ]
        );
        assert_eq!(targets::off_target_chains(&s).unwrap(), vec![97]);
        assert_eq!(targets::series_target_chains(&s).unwrap(), vec![98]);
    });
    let set: Vec<_> = storage
        .get_events(INTEX_FACTORY_ADDRESS)
        .iter()
        .filter_map(|log| IIntexFactory::IntexTargetChainModeSet::decode_log_data(log).ok())
        .map(|event| (event.chainId, event.mode))
        .collect();
    assert_eq!(set, vec![(97, 0), (98, 2)]);
}

#[test]
fn the_registry_takes_no_zero_chain_and_no_seventeenth_entry() {
    with_factory(|s| {
        assert!(targets::set_target_chain(&s, 0, TargetMode::Series).is_err());
        open_series(&s, 7, EXPECTED_TRIGGER);
        for chain in 1..=16 {
            targets::set_target_chain(&s, chain, TargetMode::Off).unwrap();
        }
        assert_eq!(
            IntexFactoryContract::new(s.clone())
                .sync_cursor
                .read(&1)
                .unwrap(),
            0,
            "a chain written as Off gets no sync"
        );
        let refused = targets::set_target_chain(&s, 17, TargetMode::Series).unwrap_err();
        assert_eq!(
            refused.to_string(),
            outbe_primitives::error::PrecompileError::from(
                crate::errors::IntexFactoryError::TooManyTargetChains
            )
            .to_string()
        );
        targets::set_target_chain(&s, 16, TargetMode::Series).unwrap();
    });
}

#[test]
fn only_a_chain_in_off_leaves_the_registry() {
    with_factory(|s| {
        register(
            &s,
            &[
                (97, TargetMode::Off),
                (98, TargetMode::Series),
                (99, TargetMode::Auctions),
            ],
        );
        assert!(targets::remove_off_target_chain(&s, 98).is_err());
        targets::remove_off_target_chain(&s, 97).unwrap();
        assert_eq!(
            IntexFactoryContract::new(s.clone())
                .target_chains
                .read_all()
                .unwrap(),
            vec![
                pack_target(99, TargetMode::Auctions),
                pack_target(98, TargetMode::Series)
            ]
        );
    });
}

#[test]
fn a_chain_that_leaves_off_gets_each_live_series_once_with_its_call() {
    with_factory(|s| {
        let issued = open_series(&s, 7, EXPECTED_TRIGGER);
        let called = open_series(&s, 8, EXPECTED_TRIGGER + 1);
        outbe_intex::api::call_group_of(&s, called, ISSUED_AT).unwrap();
        targets::set_target_chain(&s, 97, TargetMode::Series).unwrap();
        let newer = open_series(&s, 9, EXPECTED_TRIGGER);

        crate::sync::send_series_sync(&block(&s)).unwrap();

        assert_eq!(
            synced(&s, 97),
            vec![(vec![called, issued], vec![ISSUED_AT, 0])],
            "the sync covers the series held at the vote, from the end down"
        );
        assert!(!synced(&s, 97)[0].0.contains(&newer));
        assert_eq!(
            IntexFactoryContract::new(s.clone())
                .sync_cursor
                .read(&97)
                .unwrap(),
            0
        );
        crate::sync::send_series_sync(&block(&s)).unwrap();
        assert_eq!(
            synced(&s, 97).len(),
            1,
            "a finished sync sends nothing more"
        );
    });
}

#[test]
fn a_new_chain_gets_no_forfeited_series_and_the_sync_clamps_to_the_series_left() {
    with_factory(|s| {
        let live = open_series(&s, 7, EXPECTED_TRIGGER);
        let gone = open_series(&s, 8, EXPECTED_TRIGGER + 1);
        outbe_intex::api::call_group_of(&s, gone, ISSUED_AT - 30 * DAY).unwrap();
        assert_eq!(series_state(&s, gone), IntexState::Forfeited);
        targets::set_target_chain(&s, 97, TargetMode::Series).unwrap();
        IntexFactoryContract::new(s.clone())
            .sync_cursor
            .write(&97, 5)
            .unwrap();

        crate::sync::send_series_sync(&block(&s)).unwrap();

        assert_eq!(synced(&s, 97), vec![(vec![live], vec![0])]);
    });
}

#[test]
fn a_chain_back_from_off_gets_the_forfeited_series_issued_before_it_went_off() {
    let off_at = ISSUED_AT + DAY;
    let mut storage = factory_provider();
    let held = StorageHandle::enter(&mut storage, |s| {
        select_prod_profile(&s);
        register(&s, &[(97, TargetMode::Series)]);
        open_series(&s, 7, EXPECTED_TRIGGER)
    });
    storage.set_timestamp(U256::from(off_at));
    let born_in_off = StorageHandle::enter(&mut storage, |s| {
        targets::set_target_chain(&s, 97, TargetMode::Off).unwrap();
        let born_in_off = open_series(&s, 8, EXPECTED_TRIGGER + 1);
        outbe_intex::api::call_group_of(&s, held, off_at).unwrap();
        outbe_intex::api::call_group_of(&s, born_in_off, off_at).unwrap();
        born_in_off
    });
    storage.set_timestamp(U256::from(ISSUED_AT + 30 * DAY));
    StorageHandle::enter(&mut storage, |s| {
        let live = open_series(&s, 9, EXPECTED_TRIGGER);
        assert_eq!(series_state(&s, held), IntexState::Forfeited);
        assert_eq!(series_state(&s, born_in_off), IntexState::Forfeited);
        targets::set_target_chain(&s, 97, TargetMode::Series).unwrap();
        targets::set_target_chain(&s, 98, TargetMode::Series).unwrap();

        crate::sync::send_series_sync(&block(&s)).unwrap();

        assert_eq!(
            synced(&s, 97),
            vec![(vec![live, held], vec![0, off_at])],
            "the returning chain gets what it held, dead or alive"
        );
        assert_eq!(
            synced(&s, 98),
            vec![(vec![live], vec![0])],
            "a new chain gets no dead series"
        );
    });
}

#[test]
fn a_sync_splits_into_messages_of_the_series_cap() {
    with_factory(|s| {
        let count = MAX_SERIES_PER_MESSAGE as u32 + 2;
        for day in 1..=count {
            open_series(&s, 20_260_100 + day, EXPECTED_TRIGGER);
        }
        targets::set_target_chain(&s, 97, TargetMode::Auctions).unwrap();
        crate::sync::send_series_sync(&block(&s)).unwrap();
        let sizes: Vec<_> = synced(&s, 97).iter().map(|(ids, _)| ids.len()).collect();
        assert_eq!(sizes, vec![MAX_SERIES_PER_MESSAGE, 2]);
    });
}

#[test]
fn a_chain_that_goes_off_stops_its_sync() {
    with_factory(|s| {
        open_series(&s, 7, EXPECTED_TRIGGER);
        targets::set_target_chain(&s, 97, TargetMode::Series).unwrap();
        targets::set_target_chain(&s, 97, TargetMode::Off).unwrap();
        crate::sync::send_series_sync(&block(&s)).unwrap();
        assert!(synced(&s, 97).is_empty());
        assert_eq!(
            IntexFactoryContract::new(s.clone())
                .sync_cursor
                .read(&97)
                .unwrap(),
            0
        );
    });
}

#[test]
fn the_flush_drops_the_messages_of_a_chain_in_off_with_an_event_each() {
    let mut storage = factory_provider();
    StorageHandle::enter(&mut storage, |s| {
        register(&s, &[(97, TargetMode::Off), (98, TargetMode::Series)]);
        let outbox = IntexFactoryContract::new(s.clone()).outbox();
        outbox.push(call_notice(&[sid(7)])).unwrap();
        outbox
            .push(Message {
                chain_id: 97,
                label: Label::new(MSG_INTEX_SERIES, 8, [0, 1, 1]),
                message_gas: 1,
                payload: Bytes::from(vec![1, MSG_INTEX_SERIES]),
            })
            .unwrap();
        crate::outbox::flush(&s).unwrap();
        assert_eq!(outbox.len(97).unwrap(), 0);
    });
    let events = storage.get_events(INTEX_FACTORY_ADDRESS);
    let dropped: Vec<_> = events
        .iter()
        .filter_map(|log| IIntexFactory::IntexSeriesMessageDropped::decode_log_data(log).ok())
        .map(|event| (event.dstChainId, event.msgType, event.emissionDay))
        .collect();
    assert_eq!(
        dropped,
        vec![
            (97, MSG_INTEX_SERIES_CALL_NOTICE, 7),
            (97, MSG_INTEX_SERIES, 8)
        ]
    );
    assert!(!events
        .iter()
        .any(|log| IIntexFactory::IntexSeriesCallNoticeSent::decode_log_data(log).is_ok()));
}

#[test]
fn a_long_sync_resumes_next_block_and_two_chains_share_the_budget() {
    with_factory(|s| {
        use outbe_system_common::pass_budget::SWEEP_VISITS_PER_BLOCK;
        let count = SWEEP_VISITS_PER_BLOCK + 20;
        for day in 1..=count {
            open_series(&s, 20_260_000 + day, EXPECTED_TRIGGER);
        }
        targets::set_target_chain(&s, 97, TargetMode::Series).unwrap();
        targets::set_target_chain(&s, 98, TargetMode::Series).unwrap();
        let factory = IntexFactoryContract::new(s.clone());

        crate::sync::send_series_sync(&block(&s)).unwrap();
        let first: usize = synced(&s, 97).iter().map(|(ids, _)| ids.len()).sum();
        assert_eq!(first, SWEEP_VISITS_PER_BLOCK as usize, "one block's visits");
        assert!(
            synced(&s, 98).is_empty(),
            "the budget is spent on the first chain"
        );
        assert_eq!(factory.sync_cursor.read(&97).unwrap(), 20);

        crate::sync::send_series_sync(&block(&s)).unwrap();
        crate::sync::send_series_sync(&block(&s)).unwrap();
        let mut ids: Vec<_> = synced(&s, 97)
            .into_iter()
            .flat_map(|(ids, _)| ids)
            .collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), count as usize, "each series reaches the chain");
        assert_eq!(factory.sync_cursor.read(&97).unwrap(), 0);
        assert!(!synced(&s, 98).is_empty());
    });
}

#[test]
fn a_series_cleared_after_the_vote_reaches_the_joining_chain_by_its_issuance() {
    with_factory(|s| {
        targets::set_target_chain(&s, 97, TargetMode::Series).unwrap();
        let mut params = sample(7);
        params.target_chains = targets::series_target_chains(&s).unwrap();
        let legs = runtime::open_intex_series(&s, params).unwrap();
        runtime::send_issuance(&s, legs).unwrap();
        crate::sync::send_series_sync(&block(&s)).unwrap();
        let outbox = IntexFactoryContract::new(s.clone()).outbox();
        let types: Vec<_> = outbox
            .messages(97)
            .unwrap()
            .iter()
            .map(|message| message.label.msg_type)
            .collect();
        assert_eq!(types, vec![MSG_INTEX_SERIES]);
    });
}
