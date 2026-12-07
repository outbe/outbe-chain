//! Real Desis target: a passed vote sets the mode of an Intex target chain at the tally.

use super::*;
use outbe_hyperlanecontroller::HyperlaneControllerContract;
use outbe_intexfactory::targets::{self, TargetMode};
use outbe_system_common::addresses::DESIS_ADDRESS;

fn set_target_chain(chain: u32, mode: &str) -> String {
    serde_json::json!({"operation": "setTargetChain", "chainId": chain, "mode": mode}).to_string()
}

fn status(vote: &Vote<'_>, id: U256) -> ProposalStatus {
    vote.proposals
        .get(id)
        .unwrap()
        .unwrap()
        .proposal_status()
        .unwrap()
}

#[test]
fn a_passed_vote_sets_the_mode_of_a_target_chain_and_a_refused_one_errors() {
    let mut provider = HashMapStorageProvider::new(1);
    let storage = StorageHandle::new(&mut provider);
    setup_active_validators(storage.clone());
    HyperlaneControllerContract::new(storage.clone())
        .ism_by_domain
        .write(&97, Address::repeat_byte(0x15))
        .unwrap();
    let mut vote = Vote::new(storage.clone());
    let joins = vote
        .create_proposal(
            VALIDATOR_A,
            DESIS_ADDRESS,
            &set_target_chain(97, "series"),
            7,
            registry(),
        )
        .unwrap();
    let unknown = vote
        .create_proposal(
            VALIDATOR_B,
            DESIS_ADDRESS,
            &set_target_chain(98, "series"),
            7,
            registry(),
        )
        .unwrap();
    for id in [joins, unknown] {
        for validator in [VALIDATOR_A, VALIDATOR_B] {
            vote.cast_vote_approve(id, validator, true, 8).unwrap();
        }
    }
    vote.process_begin_block(
        &finalize_context(storage.clone(), 7 + VOTING_WINDOW_BLOCKS + 1, VALIDATOR_A),
        registry(),
    )
    .unwrap();

    assert_eq!(status(&vote, joins), ProposalStatus::Approved);
    assert_eq!(status(&vote, unknown), ProposalStatus::Error);
    assert_eq!(
        targets::target_mode(&storage, 97).unwrap(),
        Some(TargetMode::Series)
    );
    assert_eq!(targets::target_mode(&storage, 98).unwrap(), None);
}
