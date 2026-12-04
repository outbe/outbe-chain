// SPDX-License-Identifier: UNLICENSED
pragma solidity ^0.8.30;

/// @dev The HyperlaneController precompile. Matches `HYPERLANE_CONTROLLER_ADDRESS` in
///      crates/blockchain/primitives/src/addresses.rs.
address constant HYPERLANE_CONTROLLER = 0x000000000000000000000000000000000000EE14;

/// HyperlaneController precompile at `HYPERLANE_CONTROLLER`.
///
/// The Hyperlane infrastructure of the owner: the local InterchainAccountRouter
/// address, a `domain -> StorageMessageIdMultisigIsm` table (the Outbe chain
/// included under its own domain), and the liveness of the validator agents.
/// Validator sets live in the ISMs themselves. It owns no contract: the owner
/// is `CROSSCHAIN_BRIDGE`. This precompile makes every ISM and router call through
/// `CROSSCHAIN_BRIDGE.callLocal` and `CROSSCHAIN_BRIDGE.callRemote`. Its vote target adds and
/// removes the Hyperlane chains (`addHyperlaneChain`, `removeHyperlaneChain`).
interface IHyperlaneController {
    /// Caller-facing domain revert.
    error AlreadyInitialized();
    error NotInitialized();
    error LocalDomainMissing(uint32 domain);
    error NotDeployer(address caller, address deployer);
    error NotIsmOwner(address caller, address owner);
    error IsmNotPendingToOwner(address pending);
    error NotOwnedByOwner(address target, address owner);
    error InvalidAddress();
    error InvalidDomain();
    error IsmLengthMismatch();
    error HookLengthMismatch();
    error ValidatorAnnounceLengthMismatch();
    error RelayLengthMismatch();
    error UnknownHook(uint32 domain);
    error NotActiveValidator(address caller);
    error NotSystemTransaction(address caller);
    error SignerTaken(address signer, address validator);
    error StaleIndex(uint32 index, uint32 submitted);
    error ReportTooLong(uint64 length);
    error UnknownDomain(uint32 domain);
    error NoGasPrice(uint32 domain);
    error GasPriceOverflow(uint32 domain);
    error LocalDomainNotAllowed(uint32 domain);
    error InvalidValidatorCount(uint64 count);
    error InvalidThreshold(uint8 threshold, uint64 validators);
    error InvalidValidator(address validator);
    error UndecodableReturn(string value);
    error RemoteRouterMismatch(uint32 domain, bytes32 enrolled);
    error UnknownApprovedAction(uint256 proposalId);
    error ApprovedPayloadMismatch(uint256 proposalId);
    error ApprovedActionLocked(uint256 proposalId, uint64 unlockHeight);

    /// `initialize` sets the InterchainAccountRouter of Outbe.
    event IcaRouterSet(address indexed icaRouter);
    /// `initialize` or the vote action AddHyperlaneChain writes the contracts of a chain.
    /// `icaRouter` is the ICA router of that chain, zero for Outbe. A new event for the same
    /// chain replaces the contracts.
    event HyperlaneChainAdded(
        uint32 indexed chainId, address indexed ism, address hook, address validatorAnnounce, address icaRouter
    );
    event HyperlaneChainRemoved(uint32 indexed chainId);
    /// The HyperlaneRelay of a chain. The relayers send every delivery to that chain through it.
    /// Zero: the chain has no relay, and the relayers do not deliver to it.
    event HyperlaneRelaySet(uint32 indexed chainId, address indexed relay);
    event HyperlaneSignerSet(address indexed validator, address indexed signer);
    event CheckpointSubmitted(address indexed validator, uint32 indexed chainId, uint32 index);
    event TargetCheckpointSubmitted(address indexed validator, uint32 indexed chainId, uint32 index, bytes32 root);
    event TargetIndexSet(uint32 indexed chainId, uint32 index);
    event DeliveryIndexSet(uint32 indexed chainId, uint32 index);
    /// Each change of the miss count of `validator`. A miss adds 1, a window without a miss sets
    /// it to 0. At 3 misses the validator is jailed, and a second event sets the count to 0.
    /// `reasons` is the sum of: 1 = no vote at the target index or a root
    /// that is not the quorum root, 2 = a quorum named the validator in
    /// `notServing`, 4 = a quorum named it in `notDelivered`, 8 = its report
    /// did not name a validator that a quorum named in `notServing`. It is 0 when the count goes
    /// to 0.
    event LivenessMissCountSet(address indexed validator, uint32 misses, uint8 reasons);
    /// The vote approved a Hyperlane action. `kind`: 0 AddHyperlaneChain, 1 RemoveHyperlaneChain,
    /// 2 SetGasConfig, 3 SetOutbeGasData, 4 SetGasMarkup.
    event HyperlaneActionCreated(uint256 indexed proposalId, uint8 indexed kind);
    event HyperlaneActionApplied(uint256 indexed proposalId);
    event HyperlaneActionExpired(uint256 indexed proposalId);
    /// The markup on the gas price of the gas oracle view, in basis points.
    event GasMarkupSet(uint32 markupBps);
    /// The sync of the validator set in begin-block failed. `errorData` is the raw error.
    event ValidatorsAndThresholdApplyFailed(bytes errorData);
    /// The liveness check of a window failed. Its misses are not counted. `errorData` is the raw
    /// error.
    event LivenessCheckFailed(bytes errorData);

    /// One-shot bootstrap. `domains[i] -> (isms[i], hooks[i], validatorAnnounces[i], relays[i])`
    /// must include the Outbe domain (= chain id). `hooks` are the MerkleTreeHook
    /// addresses whose checkpoints the validators sign. `validatorAnnounces` are
    /// the ValidatorAnnounce contracts where validators publish the location of
    /// their signed checkpoints for that domain. `relays` are the HyperlaneRelay
    /// contracts that take the deliveries to that domain.
    /// Caller must be the deployer (seeded in genesis) and the current owner of the Outbe
    /// ISM (the deployer that staged `transferOwnership` to `CROSSCHAIN_BRIDGE`).
    /// `CROSSCHAIN_BRIDGE` accepts that pending ownership, and must already own
    /// `icaRouter`.
    function initialize(
        address icaRouter,
        uint32[] calldata domains,
        address[] calldata isms,
        address[] calldata hooks,
        address[] calldata validatorAnnounces,
        address[] calldata relays
    ) external;

    /// Registers the key this validator signs Hyperlane checkpoints with, when
    /// it differs from the validator address. Caller: the validator or its
    /// Hyperlane delegate.
    function setHyperlaneSigner(address signer) external;

    /// Runs a Hyperlane chain action that a governance vote approved. Permissionless: the vote
    /// decided, and `payload` must be the approved JSON (its keccak256 is stored). Before the
    /// approval height plus the `executionDelayBlocks` of the payload, it reverts with
    /// `ApprovedActionLocked`. An action that waited longer than the governance voting window
    /// after that delay is dropped with `HyperlaneActionExpired`, so a stale approval cannot undo
    /// a newer one. A remote action pays the Hyperlane fee from the
    /// `CROSSCHAIN_BRIDGE` balance.
    function applyApproved(uint256 proposalId, bytes calldata payload) external;

    /// The report of a validator for `domain` in the current liveness round.
    /// The sender is an active validator or its Hyperlane delegate. The
    /// controller does not verify the values. It uses a value only when a
    /// quorum of the active validators gives it.
    /// The call does one or both of these:
    /// - `index` equals `targetIndex(domain)`: `root` becomes the vote of the
    ///   validator for this liveness round. A new vote replaces the old one.
    /// - `index` or `latestIndex` is higher than
    ///   `submittedIndex(validator, domain)`: the higher value becomes the
    ///   latest index of the validator. The next target comes from these
    ///   indexes.
    /// When neither applies, it reverts with `StaleIndex`.
    /// The first accepted call of the validator for `domain` in a round also
    /// gives its two lists: each name is one complaint about that validator.
    /// The lists of a later call in the same round have no effect. The two
    /// lists can hold 32 addresses together: more reverts with
    /// `ReportTooLong`.
    /// @param root The root of the validator at `index`.
    /// @param latestIndex The latest checkpoint index that the validator
    /// signed. Zero when the validator gives none.
    /// @param notServing Validators that do not serve their signed checkpoint
    /// at `targetIndex(domain)`.
    /// @param notDelivered Validators that did not deliver their message of
    /// this domain in their turn.
    function submitReport(
        uint32 domain,
        uint32 index,
        bytes32 root,
        uint32 latestIndex,
        address[] calldata notServing,
        address[] calldata notDelivered
    ) external;

    /// Mirrors the active Outbe validator set into every ISM: validators =
    /// active validators, threshold = ceil(2/3 * n). No-op when the local ISM
    /// already matches. Only the epoch boundary system transaction can call
    /// it, so at most one rotation per epoch is in flight. Other callers get
    /// `NotSystemTransaction`. `CROSSCHAIN_BRIDGE` runs the ISM calls.
    /// Returns whether a rotation was dispatched.
    function sync() external returns (bool changed);

    /// InterchainAccountRouter on Outbe.
    function icaRouter() external view returns (address);

    /// ISM for `domain`, or zero when not configured.
    function ismByDomain(uint32 domain) external view returns (address);

    /// MerkleTreeHook for `domain`, or zero when not configured.
    function hookByDomain(uint32 domain) external view returns (address);

    /// HyperlaneRelay on the chain of `domain`, or zero when the chain has none.
    function relayByDomain(uint32 domain) external view returns (address);

    /// ValidatorAnnounce on the chain of `domain`, or zero when not configured.
    function validatorAnnounceByDomain(uint32 domain) external view returns (address);

    function domains() external view returns (uint32[] memory);

    /// Registered Hyperlane signer, or zero when the validator address is used.
    function hyperlaneSigner(address validator) external view returns (address);

    /// Latest submitted checkpoint index of `validator` for `domain`.
    function submittedIndex(address validator, uint32 domain) external view returns (uint32);

    /// Checkpoint index that every validator must sign for `domain` in the
    /// current liveness round. Zero when there is no target.
    function targetIndex(uint32 domain) external view returns (uint32);

    /// The message index of `domain` at which the delivery check of the
    /// current liveness round starts. The controller selects it at the
    /// liveness verdict from the indexes that the target moved over. Zero
    /// when the target did not move: there is no delivery check.
    function deliveryIndex(uint32 domain) external view returns (uint32);

    /// Last vote of `validator` for `domain`: the root it signed at `index`.
    /// The vote counts only while `index` equals `targetIndex(domain)`.
    function targetVote(address validator, uint32 domain) external view returns (uint32 index, bytes32 root);

    /// The current liveness round. It starts at 1. The liveness verdict runs
    /// in the first block of each epoch and adds 1.
    function livenessRound() external view returns (uint64);

    /// The liveness round of the last report of `validator` for `domain`.
    /// Zero when there is none.
    function reportedRound(address validator, uint32 domain) external view returns (uint64);

    /// Consecutive liveness misses of `validator`.
    function missCount(address validator) external view returns (uint32);

    /// The `IGasOracle` view of the Outbe IGP. The Oracle gas price is in
    /// COEN-wei, so `tokenExchangeRate` is 1e10 (1:1). `gasPrice` is that
    /// price plus the markup of `gasMarkupBps`. Reverts with `NoGasPrice` when
    /// the Oracle has no gas price for the domain.
    function getExchangeRateAndGasPrice(uint32 destinationDomain)
        external
        view
        returns (uint128 tokenExchangeRate, uint128 gasPrice);

    /// Markup on the Oracle gas price in basis points (2000 = +20%).
    function gasMarkupBps() external view returns (uint32);
}
