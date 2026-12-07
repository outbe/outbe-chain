// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {OwnableUpgradeable} from "@openzeppelin/contracts-upgradeable/access/OwnableUpgradeable.sol";
import {UUPSUpgradeable} from "@openzeppelin/contracts-upgradeable/proxy/utils/UUPSUpgradeable.sol";
import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
import {ReentrancyGuardTransient} from "@openzeppelin/contracts/utils/ReentrancyGuardTransient.sol";

import {ITheCompact} from "the-compact/src/interfaces/ITheCompact.sol";
import {IERC6909} from "the-compact/lib/forge-std/src/interfaces/IERC6909.sol";
import {AllocatedTransfer} from "the-compact/src/types/Claims.sol";
import {Component} from "the-compact/src/types/Components.sol";

import {ISolverEscrow} from "./interfaces/ISolverEscrow.sol";

/// @title SolverEscrow
/// @notice Deposit, withdraw, lock, and slash solver collateral managed via The Compact.
/// @dev Solver holds ERC6909 tokens directly while unlocked. The escrow custodies them while
///      locked.
///      Escrow acts as an ERC6909 operator (solver must call COMPACT.setOperator(escrow, true) once).
///      The SolverAllocator.attest() allows transfers where operator == arbiter (escrow).
///
/// Flow:
///   deposit:   Solver -> Escrow -> Compact.depositERC20(recipient=solver) -> ERC6909 on solver
///   withdraw:  Solver -> Escrow -> transferFrom(solver->escrow) -> allocatedTransfer(escrow->solver)
///   lock:      DestinationSettler -> Escrow.lockCollateral -> transferFrom(solver->escrow)
///   unlock:    DestinationSettler -> Escrow.unlockCollateral -> transfer(escrow->solver)
///   slash:     DestinationSettler -> Escrow.slashCollateral -> credits slashedPool
///              (COEN and WCOEN on Outbe Chain go to address 0 instead, see WCOEN)
///
/// Invariant: balanceOf(escrow, id) == sum(live locks on id) + slashedPool[id]
///
/// Setup:
///   1. Deploy SolverAllocator(_compact, escrow) with the escrow's CREATE3 address as its arbiter
///   2. lockTag = allocator.buildLockTag(Scope.ChainSpecific, ResetPeriod.ThirtyDays)
///   3. Deploy SolverEscrow(_compact, lockTag, wcoen) behind a proxy, initialize(owner, collateralBps)
///   4. Deploy IntentRouter at the address that the escrow got in its constructor
///   5. Each solver: COMPACT.setOperator(address(escrow), true)
///
/// UUPS upgradeable behind an ERC1967 proxy. The Compact, the lock tag, WCOEN and the IntentRouter
/// are implementation immutables, so every upgrade must pass the same values.
contract SolverEscrow is ISolverEscrow, OwnableUpgradeable, UUPSUpgradeable, ReentrancyGuardTransient {
    using SafeERC20 for IERC20;

    // ============ Constants ============

    uint256 public constant BPS_DENOMINATOR = 10_000;
    uint256 public constant SOLVER_REWARD_BPS = 200; // 2%

    // ============ Immutables ============

    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    ITheCompact public immutable COMPACT;
    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    bytes12 public immutable LOCK_TAG;
    /// @notice WCOEN on Outbe Chain, address 0 on every other chain. When it is set, slashed
    ///         native COEN and WCOEN go to address 0 (a burn address), not into slashedPool.
    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    address public immutable WCOEN;
    /// @notice The IntentRouter, the only caller of lock, unlock, slash and the reward. The deploy fixes it.
    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    address public immutable intentRouter;

    // ============ State ============

    struct Lock {
        address solver;
        address asset;
        uint256 amount; // in units of `asset`
    }

    /// @custom:storage-location erc7201:outbe.intent.SolverEscrow
    struct SolverEscrowStorage {
        /// @dev Unused. It was the IntentRouter before the deploy fixed it as an immutable. The slot
        ///      stays, so the fields after it keep their slots across an upgrade.
        address unusedAuthorizedCaller;
        uint256 nextNonce;
        uint256 collateralBps;
        mapping(bytes32 orderId => Lock) locks;
        /// @notice ERC6909 held by the escrow on a solver's behalf while locked, in units of the id's token.
        mapping(address solver => mapping(uint256 id => uint256)) totalLocked;
        /// @notice Per-id pool of slashed collateral, the only source transferSolverReward pays from.
        mapping(uint256 id => uint256) slashedPool;
    }

    // keccak256(abi.encode(uint256(keccak256("outbe.intent.SolverEscrow")) - 1)) & ~bytes32(uint256(0xff))
    bytes32 private constant _STORAGE_SLOT = 0xfcd14a4d6c2b4f4f93f4697811365a2d5d21a21de0443df4fad65d0c2efb3b00;

    function _s() private pure returns (SolverEscrowStorage storage $) {
        assembly ("memory-safe") {
            $.slot := _STORAGE_SLOT
        }
    }

    function collateralBps() public view returns (uint256) {
        return _s().collateralBps;
    }

    /// @inheritdoc ISolverEscrow
    function getCollateralLock(bytes32 orderId) public view returns (address solver, address asset, uint256 amount) {
        Lock storage lock = _s().locks[orderId];
        return (lock.solver, lock.asset, lock.amount);
    }

    /// @notice ERC6909 held by the escrow on a solver's behalf while locked, in units of the id's token.
    function totalLocked(address solver, uint256 id) public view returns (uint256) {
        return _s().totalLocked[solver][id];
    }

    /// @notice Per-id pool of slashed collateral, the only source transferSolverReward pays from.
    function slashedPool(uint256 id) public view returns (uint256) {
        return _s().slashedPool[id];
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
    constructor(address _compact, bytes12 _lockTag, address _wcoen, address _intentRouter) {
        if (_compact == address(0) || _intentRouter == address(0)) revert ZeroAddress();
        COMPACT = ITheCompact(_compact);
        LOCK_TAG = _lockTag;
        WCOEN = _wcoen;
        intentRouter = _intentRouter;
        _disableInitializers();
    }

    function initialize(address _owner, uint256 _collateralBps) external initializer {
        __Ownable_init(_owner);
        _setCollateralBps(_collateralBps);
    }

    function _authorizeUpgrade(address) internal override onlyOwner {}

    // ============ Admin ============

    /// @notice Update collateral requirement in basis points (e.g. 1000 = 10%)
    function setCollateralBps(uint256 _collateralBps) external onlyOwner {
        _setCollateralBps(_collateralBps);
    }

    function _setCollateralBps(uint256 _collateralBps) private {
        if (_collateralBps == 0 || _collateralBps > BPS_DENOMINATOR) revert InvalidBps();
        _s().collateralBps = _collateralBps;
        emit CollateralBpsSet(_collateralBps);
    }

    // ============ Deposit ============

    /// @notice Deposit tokens as solver collateral.
    /// @dev Solver must have called COMPACT.setOperator(address(this), true) beforehand.
    /// @param asset  ERC20 token address, or address(0) for native ETH
    /// @param amount Amount to deposit (ERC20 only. Ignored for native: use msg.value)
    function depositCollateral(address asset, uint256 amount) external payable nonReentrant {
        _depositCollateral(msg.sender, asset, amount);
    }

    /// @notice Deposit tokens as collateral credited to another solver.
    /// @dev Funds come from msg.sender, but the collateral belongs to `solver`. The payer cannot
    ///      reclaim it. `solver` must have called COMPACT.setOperator(address(this), true).
    /// @param solver Address credited with the collateral
    /// @param asset  ERC20 token address, or address(0) for native ETH
    /// @param amount Amount to deposit (ERC20 only. Ignored for native: use msg.value)
    function depositCollateralFor(address solver, address asset, uint256 amount) external payable nonReentrant {
        if (solver == address(0)) revert ZeroAddress();
        _depositCollateral(solver, asset, amount);
    }

    function _depositCollateral(address solver, address asset, uint256 amount) private {
        if (!IERC6909(address(COMPACT)).isOperator(solver, address(this))) revert OperatorNotApproved();

        if (asset == address(0)) {
            _depositNativeCollateral(solver);
        } else {
            _depositERC20Collateral(solver, asset, amount);
        }
    }

    // ============ Withdraw ============

    /// @notice Withdraw available (unlocked) collateral.
    /// @dev Takes ERC6909 from solver via transferFrom, then releases underlying via allocatedTransfer.
    /// @param asset  Token address (address(0) for ETH)
    /// @param amount Amount to withdraw, or 0 for max available
    function withdrawCollateral(address asset, uint256 amount) external nonReentrant {
        uint256 id = _lockId(asset);
        uint256 available = IERC6909(address(COMPACT)).balanceOf(msg.sender, id);

        uint256 withdrawAmount = amount == 0 ? available : amount;
        if (withdrawAmount == 0 || withdrawAmount > available) revert InsufficientAvailableBalance();

        // Step 1: Take ERC6909 from solver to escrow
        IERC6909(address(COMPACT)).transferFrom(msg.sender, address(this), id, withdrawAmount);

        // Step 2: Release underlying tokens to solver via allocatedTransfer
        _release(id, msg.sender, withdrawAmount);

        uint256 solverBalAfter = IERC6909(address(COMPACT)).balanceOf(msg.sender, id);
        if (solverBalAfter != available - withdrawAmount) revert WithdrawalFailed();

        emit CollateralWithdrawn(msg.sender, asset, withdrawAmount);
    }

    // ============ Lock / Unlock / Slash ============

    /// @inheritdoc ISolverEscrow
    /// @dev Takes custody: the collateral moves from the solver's ERC6909 balance to the escrow.
    function lockCollateral(bytes32 orderId, address solver, address asset, uint256 amount)
        external
        onlyIntentRouter
        nonReentrant
    {
        if (amount == 0) revert InvalidAmount();
        if (solver == address(0)) revert ZeroAddress();
        if (_s().locks[orderId].amount != 0) revert LockAlreadyExists();

        uint256 id = _lockId(asset);
        if (IERC6909(address(COMPACT)).balanceOf(solver, id) < amount) revert InsufficientAvailableBalance();

        _s().locks[orderId] = Lock({solver: solver, asset: asset, amount: amount});
        _s().totalLocked[solver][id] += amount;

        IERC6909(address(COMPACT)).transferFrom(solver, address(this), id, amount);

        emit CollateralLocked(orderId, solver, asset, amount);
    }

    /// @inheritdoc ISolverEscrow
    /// @dev Returns custody of the collateral to the solver.
    function unlockCollateral(bytes32 orderId) external onlyIntentRouter nonReentrant {
        Lock memory lock = _consumeLock(orderId);

        IERC6909(address(COMPACT)).transfer(lock.solver, _lockId(lock.asset), lock.amount);

        emit CollateralUnlocked(orderId);
    }

    /// @inheritdoc ISolverEscrow
    /// @dev The escrow already holds the collateral. On Outbe Chain, native COEN and WCOEN leave
    ///      The Compact and go to address 0, where the node burns them into the Promis Limit.
    ///      Every other token is reclassified into slashedPool with no external call.
    function slashCollateral(bytes32 orderId) external onlyIntentRouter nonReentrant {
        Lock memory lock = _consumeLock(orderId);
        uint256 id = _lockId(lock.asset);

        if (_isBurned(lock.asset)) {
            // The Compact falls back to an ERC6909 transfer when the withdrawal fails. That
            // would leave the collateral in The Compact, so the slash reverts instead.
            uint256 unreleased = IERC6909(address(COMPACT)).balanceOf(address(0), id);
            _release(id, address(0), lock.amount);
            if (IERC6909(address(COMPACT)).balanceOf(address(0), id) != unreleased) revert WithdrawalFailed();
        } else {
            _s().slashedPool[id] += lock.amount;
        }

        emit CollateralSlashed(orderId);
    }

    /// @inheritdoc ISolverEscrow
    /// @dev Transfers SOLVER_REWARD_BPS (2%) of orderAmountIn from slashed pool as underlying tokens.
    ///      Returns 0 if the reward rounds to zero or the slashed balance is insufficient
    ///      (all-or-nothing). An insufficient slashed balance emits SolverRewardFailed.
    ///      Tokens that a slash burns have no pool, so they pay nothing and emit no event.
    function transferSolverReward(bytes32 orderId, address asset, uint256 orderAmountIn, address receiver)
        external
        onlyIntentRouter
        nonReentrant
        returns (uint256 reward)
    {
        // Rounds down, in favor of the slashed pool.
        reward = (orderAmountIn * SOLVER_REWARD_BPS) / BPS_DENOMINATOR;
        // A dust order rounds the reward to zero, and The Compact rejects a zero-amount
        // allocatedTransfer. That would revert the whole settle instead of skipping the reward.
        if (reward == 0 || _isBurned(asset)) return 0;
        uint256 id = _lockId(asset);

        // Only slashed collateral is payable. The escrow's balance also holds live locks.
        if (_s().slashedPool[id] < reward) {
            emit SolverRewardFailed(orderId, reward);
            return 0;
        }
        _s().slashedPool[id] -= reward;

        _release(id, receiver, reward);

        emit SolverRewardTransferred(orderId, reward);
    }

    // ============ View ============

    /// @inheritdoc ISolverEscrow
    function collateralAmount(uint256 outputAmount) public view returns (uint256) {
        // Rounds down, in favor of the solver.
        return (outputAmount * _s().collateralBps) / BPS_DENOMINATOR;
    }

    /// @inheritdoc ISolverEscrow
    function hasMinCollateral(address solver, address asset, uint256 outputAmount) external view returns (bool) {
        uint256 required = collateralAmount(outputAmount);
        uint256 available = IERC6909(address(COMPACT)).balanceOf(solver, _lockId(asset));
        return available >= required;
    }

    /// @inheritdoc ISolverEscrow
    function balance(address owner, address asset)
        external
        view
        returns (uint256 total, uint256 locked, uint256 available)
    {
        uint256 id = _lockId(asset);
        available = IERC6909(address(COMPACT)).balanceOf(owner, id);
        locked = _s().totalLocked[owner][id];
        total = available + locked;
    }

    /// @inheritdoc ISolverEscrow
    function balances(address owner, address[] calldata assets) external view returns (BalanceInfo[] memory) {
        BalanceInfo[] memory infos = new BalanceInfo[](assets.length);
        for (uint256 i = 0; i < assets.length; i++) {
            uint256 id = _lockId(assets[i]);
            uint256 available = IERC6909(address(COMPACT)).balanceOf(owner, id);
            uint256 locked = _s().totalLocked[owner][id];
            infos[i] = BalanceInfo({asset: assets[i], total: available + locked, locked: locked, available: available});
        }
        return infos;
    }

    /// @notice Returns the ERC6909 token ID for a given underlying asset.
    function lockId(address asset) external view returns (uint256) {
        return _lockId(asset);
    }

    // ============ Internal ============

    /// @dev Validates the lock exists, decrements totalLocked, deletes the lock, and returns it.
    function _consumeLock(bytes32 orderId) private returns (Lock memory lock) {
        lock = _s().locks[orderId];
        if (lock.amount == 0) revert LockNotFound();

        _s().totalLocked[lock.solver][_lockId(lock.asset)] -= lock.amount;
        delete _s().locks[orderId];
    }

    /// @dev Withdraws underlying tokens of the escrow's ERC6909 balance to `to`.
    ///      claimant = uint160(to) -> zero upper bits -> zero lockTag -> withdrawal of underlying
    function _release(uint256 id, address to, uint256 amount) private {
        Component[] memory recipients = new Component[](1);
        recipients[0] = Component({claimant: uint160(to), amount: amount});

        COMPACT.allocatedTransfer(
            AllocatedTransfer({
                allocatorData: "", nonce: _s().nextNonce++, expires: type(uint256).max, id: id, recipients: recipients
            })
        );
    }

    /// @dev True for native COEN and WCOEN on Outbe Chain: a slash sends them to address 0.
    function _isBurned(address asset) private view returns (bool) {
        return WCOEN != address(0) && (asset == address(0) || asset == WCOEN);
    }

    function _depositNativeCollateral(address solver) private {
        if (msg.value == 0) revert InvalidAmount();

        COMPACT.depositNative{value: msg.value}(LOCK_TAG, solver);

        emit CollateralDeposited(solver, address(0), msg.value);
    }

    function _depositERC20Collateral(address solver, address asset, uint256 amount) private {
        if (amount == 0) revert InvalidAmount();
        if (msg.value != 0) revert InvalidAmount();

        IERC20(asset).safeTransferFrom(msg.sender, address(this), amount);
        IERC20(asset).forceApprove(address(COMPACT), amount);

        COMPACT.depositERC20(asset, LOCK_TAG, amount, solver);

        emit CollateralDeposited(solver, asset, amount);
    }

    function _lockId(address asset) internal view returns (uint256) {
        return (uint256(uint96(LOCK_TAG)) << 160) | uint160(asset);
    }
}
