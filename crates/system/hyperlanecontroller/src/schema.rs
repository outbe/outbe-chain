use alloy_primitives::{Address, B256, U256};
use outbe_macros::{contract, storage_schema};
use outbe_primitives::storage::keys::address_u32_key;
use outbe_system_common::addresses::HYPERLANE_CONTROLLER_ADDRESS;

/// EVM storage layout for the Hyperlane controller.
///
/// Storage slots:
///   0: ica_router - InterchainAccountRouter on Outbe (zero = not initialized)
///   1: ism_by_domain - mapping(domain => StorageMessageIdMultisigIsm on that
///      chain). The Outbe chain is included under its own domain (= chain id).
///      Zero = absent
///   2: domains - enumerable list of the configured domains
///   3: hook_by_domain - mapping(domain => MerkleTreeHook on that chain). The
///      hook address is part of the checkpoint digest that validators sign
///   4: signer_of - mapping(validator => Hyperlane signing key); zero means
///      the validator address itself
///   5: submitted_index - mapping(validator_domain_key => latest submitted
///      checkpoint index)
///   6: submitted_block - mapping(validator_domain_key => block of that
///      submission); zero = never submitted
///   7: miss_count - mapping(validator => consecutive liveness misses)
///   8: validator_announce_by_domain - mapping(domain => ValidatorAnnounce on
///      that chain), where validators publish the location of their signed
///      checkpoints for that domain. Zero = absent
///   9: deployer - the deployer key, the only caller allowed to `initialize`.
///      Genesis seeds it. Zero = nobody can initialize
///  10: approved_payload - mapping(proposal id => keccak256 of the approved
///      action payload). Zero = none or already applied
///  11: unlock_at - mapping(proposal id => first block where `applyApproved`
///      may run the action: the approval block plus its execution delay)
///  12: gas_markup_bps - markup on the Oracle gas price that the gas oracle
///      view gives to the IGP, in basis points (2000 = +20%)
///  13: queued_approved_actions - approved proposal ids that the Vote
///      begin-block step has not applied yet
///  14: target_index - mapping(domain => checkpoint index that every
///      validator must sign in the current liveness round). Zero = no target
///  15: vote_root - mapping(validator_domain_key => root that the validator
///      signed at `vote_index`)
///  16: vote_index - mapping(validator_domain_key => index of that vote). The
///      vote counts only while this index equals `target_index`
///  17: liveness_round - number of liveness verdicts so far. The current
///      round is this value plus 1
///  18: report_round - mapping(validator_domain_key => round of the last
///      report of the validator for the domain). Zero = none
///  19: complaint_round - mapping(complaint_key => round in which the
///      reporter made a complaint about the accused validator)
///  20: complaints - mapping(complaints_key => `round << 16 | count` of the
///      complaints about the accused validator). The count is valid only
///      while the round is the current round
///  21: delivery_index - mapping(domain => message index at which the
///      delivery check of the current round starts). Zero = no check
///  22: relay_by_domain - mapping(domain => HyperlaneRelay on that chain).
///      The relayers send every delivery to that chain through it. Zero =
///      no delivery to that chain
///  23: active_rounds - mapping(validator => `round << 8 | count`). `round`
///      is the last liveness round whose verdict saw the validator active.
///      `count` is the number of consecutive verdicts that saw it active
#[storage_schema]
#[contract(addr = HYPERLANE_CONTROLLER_ADDRESS)]
pub struct HyperlaneControllerContract {
    #[attribute(order = 0)]
    pub ica_router: outbe_primitives::storage::dsl::Value<Address>,

    #[attribute(order = 1)]
    pub ism_by_domain: outbe_primitives::storage::dsl::Map<u32, Address>,

    #[attribute(order = 2)]
    pub domains: outbe_primitives::storage::dsl::List<u32>,

    #[attribute(order = 3)]
    pub hook_by_domain: outbe_primitives::storage::dsl::Map<u32, Address>,

    #[attribute(order = 4)]
    pub signer_of: outbe_primitives::storage::dsl::Map<Address, Address>,

    #[attribute(order = 5)]
    pub submitted_index: outbe_primitives::storage::dsl::Map<B256, u32>,

    #[attribute(order = 6)]
    pub submitted_block: outbe_primitives::storage::dsl::Map<B256, u64>,

    #[attribute(order = 7)]
    pub miss_count: outbe_primitives::storage::dsl::Map<Address, u32>,

    #[attribute(order = 8)]
    pub validator_announce_by_domain: outbe_primitives::storage::dsl::Map<u32, Address>,

    #[attribute(order = 9)]
    pub deployer: outbe_primitives::storage::dsl::Value<Address>,

    #[attribute(order = 10)]
    pub approved_payload: outbe_primitives::storage::dsl::Map<U256, B256>,

    #[attribute(order = 11)]
    pub unlock_at: outbe_primitives::storage::dsl::Map<U256, u64>,

    #[attribute(order = 12)]
    pub gas_markup_bps: outbe_primitives::storage::dsl::Value<u32>,

    /// Approved actions that the Vote begin-block step has not applied yet.
    #[attribute(order = 13)]
    pub queued_approved_actions: outbe_primitives::storage::dsl::List<U256>,

    #[attribute(order = 14)]
    pub target_index: outbe_primitives::storage::dsl::Map<u32, u32>,

    #[attribute(order = 15)]
    pub vote_root: outbe_primitives::storage::dsl::Map<B256, B256>,

    #[attribute(order = 16)]
    pub vote_index: outbe_primitives::storage::dsl::Map<B256, u32>,

    #[attribute(order = 17)]
    pub liveness_round: outbe_primitives::storage::dsl::Value<u64>,

    #[attribute(order = 18)]
    pub report_round: outbe_primitives::storage::dsl::Map<B256, u64>,

    #[attribute(order = 19)]
    pub complaint_round: outbe_primitives::storage::dsl::Map<B256, u64>,

    #[attribute(order = 20)]
    pub complaints: outbe_primitives::storage::dsl::Map<B256, u64>,

    #[attribute(order = 21)]
    pub delivery_index: outbe_primitives::storage::dsl::Map<u32, u32>,

    #[attribute(order = 22)]
    pub relay_by_domain: outbe_primitives::storage::dsl::Map<u32, Address>,

    #[attribute(order = 23)]
    pub active_rounds: outbe_primitives::storage::dsl::Map<Address, u64>,
}

/// Composite key for the per-(validator, domain) checkpoint maps.
pub fn validator_domain_key(validator: Address, domain: u32) -> B256 {
    address_u32_key(validator, domain)
}

/// What a report says about another validator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Fault {
    /// The validator does not serve its signed checkpoint at the target index.
    NotServing = 1,
    /// The validator did not deliver its message in its turn.
    NotDelivered = 2,
}

/// Key of the number of complaints about `accused` on `domain` for `fault`.
pub fn complaints_key(accused: Address, domain: u32, fault: Fault) -> B256 {
    let mut bytes = [0u8; 25];
    bytes[..20].copy_from_slice(accused.as_slice());
    bytes[20..24].copy_from_slice(&domain.to_be_bytes());
    bytes[24] = fault as u8;
    alloy_primitives::keccak256(bytes)
}

/// Key of the complaint of `reporter` about `accused` on `domain` for `fault`.
pub fn complaint_key(reporter: Address, accused: Address, domain: u32, fault: Fault) -> B256 {
    let mut bytes = [0u8; 45];
    bytes[..20].copy_from_slice(reporter.as_slice());
    bytes[20..40].copy_from_slice(accused.as_slice());
    bytes[40..44].copy_from_slice(&domain.to_be_bytes());
    bytes[44] = fault as u8;
    alloy_primitives::keccak256(bytes)
}
