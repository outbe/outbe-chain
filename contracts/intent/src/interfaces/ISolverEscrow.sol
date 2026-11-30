// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

/// @notice Interface for solver collateral: check, lock, unlock, slash, view
interface ISolverEscrow {
    struct BalanceInfo {
        address asset;
        uint256 total;
        uint256 locked;
        uint256 available;
    }

    // ============ Events ============

    event CollateralDeposited(address indexed solver, address indexed asset, uint256 amountMinor);
    event CollateralWithdrawn(address indexed solver, address indexed asset, uint256 amountMinor);
    event CollateralLocked(bytes32 indexed orderId, address indexed solver, address asset, uint256 amountMinor);
    event CollateralUnlocked(bytes32 indexed orderId);
    /// @notice CollateralLocked of the order gives the solver, the asset and the amount
    event CollateralSlashed(bytes32 indexed orderId);
    /// @notice initialize and setCollateralBps emit the new value
    event CollateralBpsSet(uint256 collateralBps);
    /// @notice The reward of a settled order went to the receiver of the filler
    event SolverRewardTransferred(bytes32 indexed orderId, uint256 amountMinor);
    /// @notice The slashed pool of the asset holds less than the reward `amountMinor`, so no reward was paid
    event SolverRewardFailed(bytes32 indexed orderId, uint256 amountMinor);

    // ============ Errors ============

    /// @notice Thrown when deposit or withdrawal amount is zero
    error InvalidAmount();
    /// @notice Thrown when caller is not the IntentRouter
    error UnauthorizedIntentRouter();
    /// @notice Thrown when collateral bps is zero or exceeds 10000
    error InvalidBps();
    /// @notice Thrown when solver has not approved escrow as ERC6909 operator
    error OperatorNotApproved();
    /// @notice Thrown when the solver balance after a withdrawal is not the expected one
    error WithdrawalFailed();
    /// @notice Thrown when a zero address is supplied where one is not allowed
    error ZeroAddress();
    /// @notice Thrown when available balance is insufficient
    error InsufficientAvailableBalance();
    /// @notice Thrown when a collateral lock already exists for the order
    error LockAlreadyExists();
    /// @notice Thrown when no collateral lock exists for the order
    error LockNotFound();

    // ============ Functions ============

    /// @notice Transfers the solver reward of `orderId` from the slashed pool to receiver
    ///         (SOLVER_REWARD_BPS of orderAmountIn)
    /// @param orderId The settled order
    /// @param asset The underlying token
    /// @param orderAmountIn The order's input amount (reward calculated as percentage)
    /// @param receiver The address to receive underlying tokens
    /// @return reward The amount transferred (0 if insufficient slashed balance)
    function transferSolverReward(bytes32 orderId, address asset, uint256 orderAmountIn, address receiver)
        external
        returns (uint256 reward);

    /// @notice Returns true if solver has sufficient available (unlocked) collateral
    function hasMinCollateral(address solver, address asset, uint256 outputAmount) external view returns (bool);

    /// @notice Lock solver collateral for a claimed order, moving it into escrow custody
    function lockCollateral(bytes32 orderId, address solver, address asset, uint256 amount) external;

    /// @notice Unlock solver collateral after successful fill, returning custody to the solver
    function unlockCollateral(bytes32 orderId) external;

    /// @notice Slash locked collateral into the escrow's slashed pool. On Outbe Chain, native
    ///         COEN and WCOEN go to address 0 instead
    function slashCollateral(bytes32 orderId) external;

    /// @notice The collateral lock of `orderId`. A zero amount means no lock
    function getCollateralLock(bytes32 orderId) external view returns (address solver, address asset, uint256 amount);

    /// @notice Collateral basis points (e.g. 1000 = 10%)
    function collateralBps() external view returns (uint256);

    /// @notice Calculate collateral amount for a given output amount
    function collateralAmount(uint256 outputAmount) external view returns (uint256);

    /// @notice ERC6909 balance for an owner and asset (total, locked, available)
    function balance(address owner, address asset)
        external
        view
        returns (uint256 total, uint256 locked, uint256 available);

    /// @notice ERC6909 balances for an owner across multiple assets
    function balances(address owner, address[] calldata assets) external view returns (BalanceInfo[] memory);
}
