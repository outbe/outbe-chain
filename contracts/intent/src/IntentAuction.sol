// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {OwnableUpgradeable} from "@openzeppelin/contracts-upgradeable/access/OwnableUpgradeable.sol";
import {UUPSUpgradeable} from "@openzeppelin/contracts-upgradeable/proxy/utils/UUPSUpgradeable.sol";

import {IIntentAuction} from "./interfaces/IIntentAuction.sol";
import {OrderValidator} from "./libs/OrderValidator.sol";

/// @title IntentAuction
/// @notice Commit-reveal Vickrey auction for competitive solver selection
/// @dev Phases: commit (5 blocks) -> reveal (5 blocks) -> winner. The window of an order is fixed
///      when it starts. The phases count blocks of this chain, not seconds, so the block time of
///      the chain sets their length in time.
///      Winner = highest outputAmount, pays second-highest price.
///      UUPS upgradeable behind an ERC1967 proxy. The owner authorizes upgrades. The IntentRouter
///      is an implementation immutable, so every upgrade must pass the same address.
contract IntentAuction is IIntentAuction, OwnableUpgradeable, UUPSUpgradeable {
    // ============ Phase Constants ============

    uint8 internal constant PHASE_NONE = 0;
    uint8 internal constant PHASE_COMMIT = 1;
    uint8 internal constant PHASE_REVEAL = 2;
    uint8 internal constant PHASE_ENDED = 3;

    /// @notice Upper bound of maxQuotesPerOrder. winner scans every quote on the settlement path.
    uint256 public constant MAX_QUOTES_PER_ORDER = 50;

    /// @notice The IntentRouter, the only caller of restartAuction. The deploy fixes it.
    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    address public immutable intentRouter;

    // ============ Storage ============

    /// @custom:storage-location erc7201:outbe.intent.Auction
    struct IntentAuctionStorage {
        /// @notice Duration of the commit phase in blocks
        uint256 commitPeriod;
        /// @notice Duration of the reveal phase in blocks
        uint256 revealPeriod;
        /// @notice Maximum number of revealed quotes allowed per order
        uint256 maxQuotesPerOrder;
        /// @dev Unused. It was the IntentRouter before the deploy fixed it as an immutable. The slot
        ///      stays, so the fields after it keep their slots across an upgrade.
        address unusedRouter;
        /// @notice Revealed quotes per order
        mapping(bytes32 => Quote[]) quotes;
        /// @notice Auction window per order. commitQuote and restartAuction set it, so a later period change
        ///         applies only to auctions that start after it (startedAt 0 = no auction).
        ///         startedAt is a block number.
        mapping(bytes32 => Window) window;
        /// @notice Per-order auction epoch. Every restartAuction increments it, so prior-round commits
        ///         become unreachable without enumerating the (non-enumerable) commits mapping.
        mapping(bytes32 => uint256) auctionEpoch;
        /// @notice Commitment hashes: orderId => epoch => solver => commitHash
        mapping(bytes32 => mapping(uint256 => mapping(address => bytes32))) commits;
    }

    // keccak256(abi.encode(uint256(keccak256("outbe.intent.Auction")) - 1)) & ~bytes32(uint256(0xff))
    bytes32 private constant _STORAGE_SLOT = 0x7fb9b70b680c4a6b8dfa333f9971c02a4a4d7740ad9a40c522724bcd2f4d6c00;

    function _s() private pure returns (IntentAuctionStorage storage $) {
        assembly ("memory-safe") {
            $.slot := _STORAGE_SLOT
        }
    }

    // ============ Modifiers ============

    modifier onlyIntentRouter() {
        _onlyIntentRouter();
        _;
    }

    function _onlyIntentRouter() internal view {
        if (msg.sender != intentRouter) revert UnauthorizedIntentRouter();
    }

    // ============ Constructor ============

    /// @custom:oz-upgrades-unsafe-allow constructor
    constructor(address _intentRouter) {
        if (_intentRouter == address(0)) revert ZeroRouter();
        intentRouter = _intentRouter;
        _disableInitializers();
    }

    function initialize(address _owner, uint256 _commitPeriod, uint256 _revealPeriod, uint256 _maxQuotesPerOrder)
        external
        initializer
    {
        __Ownable_init(_owner);
        _setCommitPeriod(_commitPeriod);
        _setRevealPeriod(_revealPeriod);
        _setMaxQuotesPerOrder(_maxQuotesPerOrder);
    }

    function _authorizeUpgrade(address) internal override onlyOwner {}

    // ============ Commit-Reveal Functions ============

    /// @inheritdoc IIntentAuction
    function commitQuote(bytes32 orderId, bytes32 commitHash) external {
        // First commit starts the auction
        if (_s().window[orderId].startedAt == 0) _startWindow(orderId);

        if (_phase(orderId) != PHASE_COMMIT) revert CommitPhaseEnded();
        uint256 epoch = _s().auctionEpoch[orderId];
        if (_s().commits[orderId][epoch][msg.sender] != bytes32(0)) revert AlreadyCommitted();

        _s().commits[orderId][epoch][msg.sender] = commitHash;

        emit QuoteCommitted(orderId, msg.sender);
    }

    /// @inheritdoc IIntentAuction
    function revealQuote(bytes32 orderId, uint256 outputAmount, bytes32 salt, bytes calldata originData) external {
        if (_phase(orderId) != PHASE_REVEAL) revert RevealPhaseNotActive();
        if (outputAmount == 0) revert ZeroOutputAmount();

        OrderValidator.decodeAndCheck(originData, orderId, outputAmount);

        uint256 epoch = _s().auctionEpoch[orderId];
        bytes32 commitHash = _s().commits[orderId][epoch][msg.sender];
        if (commitHash == bytes32(0)) revert NotCommitted();

        // TODO fix note[asm-keccak256]: use of inefficient hashing mechanism; consider using inline assembly
        // The committer is part of the commitment. Without it, a commit hash is public calldata.
        // Anyone can store it under their own address and open it with the values that the
        // original solver reveals. The copy duplicates the top quote and can win the fill.
        bytes32 expected = keccak256(abi.encode(orderId, msg.sender, outputAmount, salt));
        if (commitHash != expected) revert InvalidReveal();

        // Clear commit (prevent double reveal + gas refund)
        _s().commits[orderId][epoch][msg.sender] = bytes32(0);

        // Bound against the uint128 quote storage: an unchecked downcast would silently truncate
        // outputAmount > type(uint128).max, letting a sub-floor value enter Vickrey ranking.
        if (outputAmount > type(uint128).max) revert OutputAmountTooLarge();
        Quote memory quote = Quote({solver: msg.sender, outputAmount: uint128(outputAmount)});

        // A full quote list keeps the highest bids: the new quote replaces the lowest one, so the
        // reveal order cannot exclude a higher bid.
        Quote[] storage list = _s().quotes[orderId];
        if (list.length < _s().maxQuotesPerOrder) {
            list.push(quote);
        } else {
            uint256 lowest;
            for (uint256 i = 1; i < list.length; i++) {
                if (list[i].outputAmount < list[lowest].outputAmount) lowest = i;
            }
            if (quote.outputAmount <= list[lowest].outputAmount) revert MaxQuotesPerOrderReached();
            list[lowest] = quote;
        }

        emit QuoteRevealed(orderId, msg.sender, outputAmount);
    }

    // ============ Router Functions ============

    /// @inheritdoc IIntentAuction
    function restartAuction(bytes32 orderId, address solver, uint8 reason) external onlyIntentRouter {
        delete _s().quotes[orderId];
        _s().auctionEpoch[orderId]++;
        _startWindow(orderId);

        emit AuctionRestarted(orderId, solver, reason);
    }

    // ============ Admin Functions ============

    /// @inheritdoc IIntentAuction
    function setCommitPeriod(uint256 newPeriod) external onlyOwner {
        _setCommitPeriod(newPeriod);
    }

    /// @inheritdoc IIntentAuction
    function setRevealPeriod(uint256 newPeriod) external onlyOwner {
        _setRevealPeriod(newPeriod);
    }

    /// @inheritdoc IIntentAuction
    function setMaxQuotesPerOrder(uint256 newMaxQuotesPerOrder) external onlyOwner {
        _setMaxQuotesPerOrder(newMaxQuotesPerOrder);
    }

    /// @notice Disabled: without an owner the periods can never change again
    function renounceOwnership() public view override onlyOwner {
        revert RenounceDisabled();
    }

    // ============ View Functions ============

    /// @notice Duration of the commit phase in blocks
    function commitPeriod() public view returns (uint256) {
        return _s().commitPeriod;
    }

    /// @notice Duration of the reveal phase in blocks
    function revealPeriod() public view returns (uint256) {
        return _s().revealPeriod;
    }

    /// @notice Maximum number of revealed quotes allowed per order
    function maxQuotesPerOrder() public view returns (uint256) {
        return _s().maxQuotesPerOrder;
    }

    /// @inheritdoc IIntentAuction
    function winner(bytes32 orderId) public view returns (address solver, uint256 amount) {
        Quote[] storage list = _s().quotes[orderId];
        if (list.length == 0) revert NoQuotes();
        if (_phase(orderId) < PHASE_ENDED) revert RevealNotEnded();

        uint128 bestAmount;
        uint128 secondAmount;
        address bestSolver;

        for (uint256 i = 0; i < list.length; i++) {
            if (list[i].outputAmount > bestAmount) {
                secondAmount = bestAmount;
                bestAmount = list[i].outputAmount;
                bestSolver = list[i].solver;
            } else if (list[i].outputAmount > secondAmount) {
                secondAmount = list[i].outputAmount;
            }
        }

        return (bestSolver, secondAmount > 0 ? secondAmount : bestAmount);
    }

    /// @inheritdoc IIntentAuction
    function isAuctionEnded(bytes32 orderId) external view returns (bool) {
        return _phase(orderId) == PHASE_ENDED;
    }

    /// @inheritdoc IIntentAuction
    function quotes(bytes32 orderId) external view returns (Quote[] memory) {
        return _s().quotes[orderId];
    }

    /// @inheritdoc IIntentAuction
    function quoteCount(bytes32 orderId) external view returns (uint256) {
        return _s().quotes[orderId].length;
    }

    /// @inheritdoc IIntentAuction
    function commitDeadline(bytes32 orderId) external view returns (uint256) {
        Window memory w = _s().window[orderId];
        if (w.startedAt == 0) return 0;
        return uint256(w.startedAt) + w.commitPeriod;
    }

    /// @inheritdoc IIntentAuction
    function revealDeadline(bytes32 orderId) external view returns (uint256) {
        Window memory w = _s().window[orderId];
        if (w.startedAt == 0) return 0;
        return uint256(w.startedAt) + w.commitPeriod + w.revealPeriod;
    }

    /// @inheritdoc IIntentAuction
    function hasSolverCommitted(bytes32 orderId, address solver) external view returns (bool) {
        return _s().commits[orderId][_s().auctionEpoch[orderId]][solver] != bytes32(0);
    }

    /// @inheritdoc IIntentAuction
    function auctionStartedAt(bytes32 orderId) external view returns (uint256) {
        return _s().window[orderId].startedAt;
    }

    // ============ Internal ============

    function _setCommitPeriod(uint256 newPeriod) internal {
        if (newPeriod == 0 || newPeriod > type(uint64).max) revert InvalidPeriod();
        _s().commitPeriod = newPeriod;
        // forge-lint: disable-next-line(unsafe-typecast) -- checked above to fit uint64
        emit CommitPeriodSet(uint64(newPeriod));
    }

    function _setRevealPeriod(uint256 newPeriod) internal {
        if (newPeriod == 0 || newPeriod > type(uint64).max) revert InvalidPeriod();
        _s().revealPeriod = newPeriod;
        // forge-lint: disable-next-line(unsafe-typecast) -- checked above to fit uint64
        emit RevealPeriodSet(uint64(newPeriod));
    }

    function _setMaxQuotesPerOrder(uint256 newMaxQuotesPerOrder) internal {
        if (newMaxQuotesPerOrder == 0 || newMaxQuotesPerOrder > MAX_QUOTES_PER_ORDER) {
            revert InvalidMaxQuotesPerOrder();
        }
        _s().maxQuotesPerOrder = newMaxQuotesPerOrder;
        // forge-lint: disable-next-line(unsafe-typecast) -- at most MAX_QUOTES_PER_ORDER
        emit MaxQuotesPerOrderSet(uint32(newMaxQuotesPerOrder));
    }

    /// @notice Starts the auction window of an order with the current periods
    function _startWindow(bytes32 orderId) internal {
        _s().window[orderId] = Window({
            startedAt: uint64(block.number),
            commitPeriod: uint64(_s().commitPeriod),
            revealPeriod: uint64(_s().revealPeriod)
        });
    }

    /// @notice Returns the current auction phase for an order
    function _phase(bytes32 orderId) internal view returns (uint8) {
        Window memory w = _s().window[orderId];
        if (w.startedAt == 0) return PHASE_NONE;
        uint256 commitEnd = uint256(w.startedAt) + w.commitPeriod;
        if (block.number < commitEnd) return PHASE_COMMIT;
        if (block.number < commitEnd + w.revealPeriod) return PHASE_REVEAL;
        return PHASE_ENDED;
    }
}
