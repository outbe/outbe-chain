//! The vote that sets the mode of a target chain.

use super::*;
use outbe_hyperlanecontroller::HyperlaneControllerContract;
use outbe_intexfactory::targets::{self, TargetMode};
use outbe_primitives::block::{BlockContext, BlockRuntimeContext};
use outbe_primitives::error::PrecompileError;
use outbe_system_common::addresses::DESIS_ADDRESS;
use outbe_system_common::vote_target::{TargetExecutionOutcome, VoteTarget, VoteTargetContext};

use crate::vote_target::{set_target_chain, DesisVoteTarget};
use crate::DesisError;

const JOINING: u32 = 56;

fn known_to_hyperlane(s: &StorageHandle<'_>, chain: u32) {
    HyperlaneControllerContract::new(s.clone())
        .ism_by_domain
        .write(&chain, Address::repeat_byte(0x15))
        .unwrap();
}

fn refused(result: outbe_primitives::error::Result<()>, error: DesisError) {
    assert_eq!(
        result.unwrap_err().to_string(),
        PrecompileError::from(error).to_string()
    );
}

fn context() -> VoteTargetContext {
    VoteTargetContext {
        proposer: Address::ZERO,
        attached_value: U256::ZERO,
        block_number: 1,
        chain_id: CHAIN_ID,
    }
}

fn payload(chain: u32, mode: &str) -> Vec<u8> {
    format!(r#"{{"operation":"setTargetChain","chainId":{chain},"mode":"{mode}"}}"#).into_bytes()
}

#[test]
fn the_vote_takes_only_a_strict_set_target_chain_payload() {
    let target = DesisVoteTarget;
    assert_eq!(target.target_module(), DESIS_ADDRESS);
    for mode in ["off", "series", "auctions"] {
        target.validate(&payload(JOINING, mode), context()).unwrap();
    }
    for bad in [
        payload(0, "series"),
        payload(JOINING, "on"),
        br#"{"operation":"setTargetChain","chainId":56}"#.to_vec(),
        br#"{"operation":"setTargetChain","chainId":56,"mode":"off","extra":1}"#.to_vec(),
        br#"{"operation":"addTargetChain","chainId":56,"mode":"off"}"#.to_vec(),
        br#"{"operation":"setTargetChain","chainId":4294967296,"mode":"off"}"#.to_vec(),
    ] {
        assert!(target.validate(&bad, context()).is_err());
    }
}

#[test]
fn outbe_needs_no_hyperlane_ism_as_a_target() {
    with_targets(&[], |s| {
        let local = u32::try_from(CHAIN_ID).unwrap();
        set_target_chain(&s, local, TargetMode::Auctions).unwrap();
        assert_eq!(
            targets::target_mode(&s, local).unwrap(),
            Some(TargetMode::Auctions)
        );
    });
}

#[test]
fn a_remote_chain_leaves_off_only_when_hyperlane_knows_it() {
    with_targets(&[SRC_CHAIN], |s| {
        refused(
            set_target_chain(&s, JOINING, TargetMode::Series),
            DesisError::TargetChainUnknownToHyperlane(JOINING),
        );
        known_to_hyperlane(&s, JOINING);
        targets::set_target_chain(&s, JOINING, TargetMode::Series).unwrap();
        targets::set_target_chain(&s, JOINING, TargetMode::Off).unwrap();
        set_target_chain(&s, JOINING, TargetMode::Auctions).unwrap();
        assert_eq!(
            targets::target_mode(&s, JOINING).unwrap(),
            Some(TargetMode::Auctions)
        );
    });
}

#[test]
fn a_new_chain_takes_the_entry_of_the_first_off_chain() {
    const FIRST_OFF: u32 = 2;
    const SECOND_OFF: u32 = 3;
    with_targets(&[SRC_CHAIN], |s| {
        targets::set_target_chain(&s, FIRST_OFF, TargetMode::Off).unwrap();
        targets::set_target_chain(&s, SECOND_OFF, TargetMode::Off).unwrap();
        for chain in 4..=16 {
            targets::set_target_chain(&s, chain, TargetMode::Series).unwrap();
        }
        for chain in JOINING..JOINING + 3 {
            known_to_hyperlane(&s, chain);
        }

        set_target_chain(&s, JOINING, TargetMode::Series).unwrap();

        assert_eq!(targets::target_mode(&s, FIRST_OFF).unwrap(), None);
        assert_eq!(
            targets::target_mode(&s, 16).unwrap(),
            Some(TargetMode::Series),
            "the last entry moves into the freed one"
        );
        assert_eq!(
            targets::target_mode(&s, SECOND_OFF).unwrap(),
            Some(TargetMode::Off)
        );
        assert_eq!(
            targets::target_mode(&s, JOINING).unwrap(),
            Some(TargetMode::Series)
        );
        assert!(targets::is_full(&s).unwrap());

        set_target_chain(&s, JOINING + 1, TargetMode::Series).unwrap();
        assert_eq!(targets::target_mode(&s, SECOND_OFF).unwrap(), None);
        assert_eq!(
            set_target_chain(&s, JOINING + 2, TargetMode::Series)
                .unwrap_err()
                .to_string(),
            PrecompileError::from(
                outbe_intexfactory::errors::IntexFactoryError::TooManyTargetChains
            )
            .to_string(),
            "with no chain in Off the registry stays full"
        );
    });
}

#[test]
fn a_chain_goes_to_off_only_from_series_and_with_no_open_day() {
    with_targets(&[SRC_CHAIN], |s| {
        refused(
            set_target_chain(&s, SRC_CHAIN, TargetMode::Off),
            DesisError::TargetChainNotInSeries(SRC_CHAIN),
        );
        set_target_chain(&s, SRC_CHAIN, TargetMode::Series).unwrap();
        let mut contract = s.contract::<DesisContract>();
        contract.push_sched_active(EMISSION_DAY).unwrap();
        refused(
            set_target_chain(&s, SRC_CHAIN, TargetMode::Off),
            DesisError::TargetChainInOpenDay(SRC_CHAIN, EMISSION_DAY),
        );
        contract.remove_sched_active(EMISSION_DAY).unwrap();
        set_target_chain(&s, SRC_CHAIN, TargetMode::Off).unwrap();
        assert_eq!(
            targets::target_mode(&s, SRC_CHAIN).unwrap(),
            Some(TargetMode::Off)
        );
    });
}

#[test]
fn a_change_to_series_reaches_the_next_start_and_keeps_the_open_day() {
    with_targets(&[SRC_CHAIN], |s| {
        s.contract::<DesisContract>()
            .push_sched_active(EMISSION_DAY)
            .unwrap();
        set_target_chain(&s, SRC_CHAIN, TargetMode::Series).unwrap();
        assert!(targets::freeze_day_targets(&s, NEXT_EMISSION_DAY)
            .unwrap()
            .is_empty());
        assert_eq!(
            targets::day_targets(&s, EMISSION_DAY).unwrap(),
            vec![SRC_CHAIN]
        );
        refused(
            set_target_chain(&s, SRC_CHAIN, TargetMode::Off),
            DesisError::TargetChainInOpenDay(SRC_CHAIN, EMISSION_DAY),
        );
    });
}

#[test]
fn the_same_mode_is_no_change() {
    with_targets(&[SRC_CHAIN], |s| {
        refused(
            set_target_chain(&s, SRC_CHAIN, TargetMode::Auctions),
            DesisError::TargetChainModeUnchanged(SRC_CHAIN, TargetMode::Auctions as u8),
        );
        refused(
            set_target_chain(&s, JOINING, TargetMode::Off),
            DesisError::TargetChainModeUnchanged(JOINING, TargetMode::Off as u8),
        );
    });
}

#[test]
fn a_refused_vote_is_a_proposal_error_and_changes_nothing() {
    with_targets(&[SRC_CHAIN], |s| {
        let ctx = BlockRuntimeContext::new(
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
        );
        let outcome = DesisVoteTarget
            .handle_approved(&ctx, U256::from(1), &payload(JOINING, "series"), context())
            .unwrap();
        assert!(matches!(outcome, TargetExecutionOutcome::Error { .. }));
        assert_eq!(targets::target_mode(&s, JOINING).unwrap(), None);

        known_to_hyperlane(&s, JOINING);
        let outcome = DesisVoteTarget
            .handle_approved(&ctx, U256::from(2), &payload(JOINING, "series"), context())
            .unwrap();
        assert_eq!(outcome, TargetExecutionOutcome::Applied);
        assert_eq!(
            targets::target_mode(&s, JOINING).unwrap(),
            Some(TargetMode::Series)
        );
    });
}
