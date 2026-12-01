// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

/// @dev `reason` of AuctionRestarted: the winner has too little free collateral
uint8 constant RESTART_LOW_COLLATERAL = 1;
/// @dev `reason` of AuctionRestarted: the lock of the collateral of the winner failed
uint8 constant RESTART_LOCK_FAILED = 2;

/// @title IIntentAuction
/// @notice Interface for commit-reveal auction-based solver selection
interface IIntentAuction {
    struct Quote {
        address solver;
        uint128 outputAmount;
    }

    /// @notice Auction window of one order, fixed when the auction starts. startedAt is a block
    ///         number, and the periods are in blocks
    struct Window {
        uint64 startedAt;
        uint64 commitPeriod;
        uint64 revealPeriod;
    }

    // ============ Events ============

    event QuoteCommitted(bytes32 indexed orderId, address indexed solver);
    event QuoteRevealed(bytes32 indexed orderId, address indexed solver, uint256 outputAmountMinor);
    /// @notice The winner `solver` lost its place, and a new round starts at this block.
    ///         `reason`: RESTART_LOW_COLLATERAL or RESTART_LOCK_FAILED.
    event AuctionRestarted(bytes32 indexed orderId, address indexed solver, uint8 reason);
    /// @notice initialize and setCommitPeriod emit the new commit period, in blocks
    event CommitPeriodSet(uint64 commitPeriod);
    /// @notice initialize and setRevealPeriod emit the new reveal period, in blocks
    event RevealPeriodSet(uint64 revealPeriod);
    /// @notice initialize and setMaxQuotesPerOrder emit the new maximum
    event MaxQuotesPerOrderSet(uint32 maxQuotesPerOrder);

    // ============ Errors ============

    /// @notice Thrown when the quote list is full and the revealed amount is not above its lowest quote
    error MaxQuotesPerOrderReached();
    /// @notice Thrown when the commit phase has ended
    error CommitPhaseEnded();
    /// @notice Thrown when the reveal phase is not active
    error RevealPhaseNotActive();
    /// @notice Thrown when a solver has already committed for this order
    error AlreadyCommitted();
    /// @notice Thrown when a solver tries to reveal without committing
    error NotCommitted();
    /// @notice Thrown when the revealed values don't match the commit hash
    error InvalidReveal();
    /// @notice Thrown when the revealed outputAmount exceeds the uint128 range of the stored quote
    error OutputAmountTooLarge();
    /// @notice Thrown when no quotes have been revealed
    error NoQuotes();
    /// @notice Thrown when the reveal period has not ended yet
    error RevealNotEnded();
    /// @notice Thrown when the IntentRouter is the zero address
    error ZeroRouter();
    /// @notice Thrown when a revealed outputAmount is zero
    error ZeroOutputAmount();
    /// @notice Thrown when caller is not the IntentRouter
    error UnauthorizedIntentRouter();
    /// @notice Thrown when a period is zero or does not fit in uint64
    error InvalidPeriod();
    /// @notice Thrown when max quotes is zero or above MAX_QUOTES_PER_ORDER
    error InvalidMaxQuotesPerOrder();
    /// @notice Thrown by renounceOwnership, which is disabled
    error RenounceDisabled();
    // ============ Solver Functions ============

    /// @notice Submit a commitment hash for an order (called directly by solver)
    /// @param orderId The unique identifier of the order
    /// @param commitHash keccak256(abi.encode(orderId, solver, outputAmount, salt)), where solver is the
    ///        committing address. revealQuote rejects the hash when a different address opens it
    function commitQuote(bytes32 orderId, bytes32 commitHash) external;

    /// @notice Reveal a previously committed quote (called directly by solver)
    /// @param orderId The unique identifier of the order
    /// @param outputAmount The amount the solver is willing to provide
    /// @param salt Random bytes32 used in commitment hash
    /// @param originData ABI-encoded OrderData. revealQuote validates it against orderId, fillDeadline
    ///        and the amountOut floor
    function revealQuote(bytes32 orderId, uint256 outputAmount, bytes32 salt, bytes calldata originData) external;

    // ============ Router Functions ============

    /// @notice Restarts the auction when the winner cannot take the order (IntentRouter only)
    /// @param orderId The order to restart
    /// @param solver The winner that loses its place
    /// @param reason RESTART_LOW_COLLATERAL or RESTART_LOCK_FAILED
    function restartAuction(bytes32 orderId, address solver, uint8 reason) external;

    // ============ Admin Functions ============

    /// @notice Update commit period (owner only)
    /// @param newPeriod New commit period in blocks
    function setCommitPeriod(uint256 newPeriod) external;

    /// @notice Update reveal period (owner only)
    /// @param newPeriod New reveal period in blocks
    function setRevealPeriod(uint256 newPeriod) external;

    /// @notice Update max quotes per order (owner only)
    /// @param newMaxQuotesPerOrder New maximum number of quotes
    function setMaxQuotesPerOrder(uint256 newMaxQuotesPerOrder) external;

    // ============ View Functions ============

    /// @notice The winning solver and amount after reveal ends
    function winner(bytes32 orderId) external view returns (address solver, uint256 amount);

    /// @notice Check if the auction has fully ended (commit + reveal periods elapsed)
    function isAuctionEnded(bytes32 orderId) external view returns (bool);

    /// @notice All revealed quotes for an order
    function quotes(bytes32 orderId) external view returns (Quote[] memory);

    /// @notice The number of revealed quotes for an order
    function quoteCount(bytes32 orderId) external view returns (uint256);

    /// @notice The first block after the commit phase (0 if no commits yet)
    function commitDeadline(bytes32 orderId) external view returns (uint256);

    /// @notice The first block after the reveal phase (0 if no commits yet)
    function revealDeadline(bytes32 orderId) external view returns (uint256);

    /// @notice Check if a solver has committed for an order
    function hasSolverCommitted(bytes32 orderId, address solver) external view returns (bool);

    /// @notice Get the block number at which the auction of an order started
    function auctionStartedAt(bytes32 orderId) external view returns (uint256);

    /// @notice Get the commit period in blocks
    function commitPeriod() external view returns (uint256);

    /// @notice Get the reveal period in blocks
    function revealPeriod() external view returns (uint256);

    /// @notice Get the maximum number of quotes per order
    function maxQuotesPerOrder() external view returns (uint256);

    /// @notice The IntentRouter, fixed at deploy
    function intentRouter() external view returns (address);
}
