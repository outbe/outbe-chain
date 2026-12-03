// SPDX-License-Identifier: MIT
pragma solidity ^0.8.25;

import {Test} from "forge-std/Test.sol";
import {ERC20} from "@openzeppelin/contracts/token/ERC20/ERC20.sol";
import {MockERC20} from "./mocks/MockERC20.sol";
import {ResetPeriod} from "the-compact/src/types/ResetPeriod.sol";
import {Scope} from "the-compact/src/types/Scope.sol";

import {SolverAllocator} from "../src/allocators/SolverAllocator.sol";
import {ISolverEscrow} from "../src/interfaces/ISolverEscrow.sol";
import {SolverEscrow} from "../src/SolverEscrow.sol";

import {MockTheCompact} from "./mocks/MockTheCompact.sol";
import {Proxies} from "./utils/Proxies.sol";
import {WCOEN} from "@tokens/canonical/WCOEN.sol";

contract SolverEscrowTest is Test {
    ERC20 internal token;
    MockTheCompact internal compact;
    SolverAllocator internal allocator;
    SolverEscrow internal escrow;

    address internal solver;
    address internal intentRouter;
    bytes12 internal lockTag;
    uint256 internal constant COLLATERAL_BPS = 1000; // 10%

    /// @dev The order of the rewards that the tests transfer.
    bytes32 internal constant REWARD_ORDER = keccak256("rewardOrder");

    function setUp() public {
        solver = makeAddr("solver");
        intentRouter = makeAddr("intentRouter");
        token = new MockERC20("Test Token", "TT");

        // Deploy stack: Compact -> Allocator (arbiter: the next escrow) -> Escrow
        compact = new MockTheCompact();
        allocator = Proxies.solverAllocatorForNextEscrow(address(compact), address(this));
        lockTag = allocator.buildLockTag(Scope.ChainSpecific, ResetPeriod.TenMinutes);
        escrow = Proxies.solverEscrow(address(compact), lockTag, COLLATERAL_BPS, address(this), intentRouter);
        assertEq(allocator.arbiter(), address(escrow));

        // Solver approves escrow as ERC6909 operator (required for transferFrom)
        vm.prank(solver);
        compact.setOperator(address(escrow), true);

        // Fund solver
        deal(address(token), solver, 1_000_000);
        deal(solver, 1_000_000);
    }

    // ============ deposit ERC20 ============

    function test_deposit_ERC20_works() public {
        uint256 amount = 500;

        vm.startPrank(solver);
        token.approve(address(escrow), amount);

        vm.expectEmit(true, true, false, true);
        emit ISolverEscrow.CollateralDeposited(solver, address(token), amount);

        escrow.depositCollateral(address(token), amount);
        vm.stopPrank();

        uint256 id = escrow.lockId(address(token));
        assertEq(compact.balanceOf(solver, id), amount, "ERC6909 balance should match deposit");
    }

    function test_deposit_ERC20_multipleDeposits() public {
        vm.startPrank(solver);
        token.approve(address(escrow), 1000);

        vm.expectEmit(true, true, false, true);
        emit ISolverEscrow.CollateralDeposited(solver, address(token), 300);
        escrow.depositCollateral(address(token), 300);

        vm.expectEmit(true, true, false, true);
        emit ISolverEscrow.CollateralDeposited(solver, address(token), 200);
        escrow.depositCollateral(address(token), 200);

        vm.stopPrank();

        uint256 id = escrow.lockId(address(token));
        assertEq(compact.balanceOf(solver, id), 500, "cumulative ERC6909 balance");
    }

    function test_deposit_ERC20_zeroAmount_reverts() public {
        vm.prank(solver);
        vm.expectRevert(ISolverEscrow.InvalidAmount.selector);
        escrow.depositCollateral(address(token), 0);
    }

    function test_deposit_withoutOperator_reverts() public {
        address noOperatorSolver = makeAddr("noOperatorSolver");
        deal(address(token), noOperatorSolver, 1000);

        vm.prank(noOperatorSolver);
        vm.expectRevert(ISolverEscrow.OperatorNotApproved.selector);
        escrow.depositCollateral(address(token), 100);
    }

    // ============ deposit native ============

    function test_deposit_native_works() public {
        uint256 amount = 1000;

        vm.startPrank(solver);

        vm.expectEmit(true, true, false, true);
        emit ISolverEscrow.CollateralDeposited(solver, address(0), amount);

        escrow.depositCollateral{value: amount}(address(0), 0);
        vm.stopPrank();

        uint256 id = escrow.lockId(address(0));
        assertEq(compact.balanceOf(solver, id), amount, "ERC6909 native balance");
    }

    function test_deposit_native_zeroValue_reverts() public {
        vm.prank(solver);
        vm.expectRevert(ISolverEscrow.InvalidAmount.selector);
        escrow.depositCollateral{value: 0}(address(0), 0);
    }

    // ============ depositCollateralFor ============

    function test_depositFor_creditsSolverAndChargesPayer() public {
        address payer = makeAddr("payer");
        deal(address(token), payer, 1000);
        uint256 amount = 500;

        vm.startPrank(payer);
        token.approve(address(escrow), amount);

        vm.expectEmit(true, true, false, true);
        emit ISolverEscrow.CollateralDeposited(solver, address(token), amount);

        escrow.depositCollateralFor(solver, address(token), amount);
        vm.stopPrank();

        uint256 id = escrow.lockId(address(token));
        assertEq(compact.balanceOf(solver, id), amount, "collateral must be credited to the solver");
        assertEq(compact.balanceOf(payer, id), 0, "payer must not receive collateral");
        assertEq(token.balanceOf(payer), 500, "payer funds the deposit");
    }

    /// @dev Operator approval must come from the recipient, not the payer. The escrow moves the
    ///      solver's ERC6909 on lock/withdraw, so crediting a solver without it would strand it.
    function test_depositFor_recipientWithoutOperator_reverts() public {
        address payer = solver; // payer has operator set, recipient does not
        address newSolver = makeAddr("newSolver");

        vm.startPrank(payer);
        token.approve(address(escrow), 100);
        vm.expectRevert(ISolverEscrow.OperatorNotApproved.selector);
        escrow.depositCollateralFor(newSolver, address(token), 100);
        vm.stopPrank();
    }

    function test_depositFor_zeroSolver_reverts() public {
        vm.prank(solver);
        vm.expectRevert(ISolverEscrow.ZeroAddress.selector);
        escrow.depositCollateralFor(address(0), address(token), 100);
    }

    // ============ withdraw ERC20 ============

    function test_withdraw_ERC20_works() public {
        uint256 amount = 500;

        vm.startPrank(solver);
        token.approve(address(escrow), amount);
        escrow.depositCollateral(address(token), amount);

        uint256 balanceBefore = token.balanceOf(solver);

        vm.expectEmit(true, true, false, true);
        emit ISolverEscrow.CollateralWithdrawn(solver, address(token), amount);

        escrow.withdrawCollateral(address(token), amount);
        vm.stopPrank();

        assertEq(token.balanceOf(solver) - balanceBefore, amount, "tokens returned to solver");
        assertEq(compact.balanceOf(solver, escrow.lockId(address(token))), 0, "ERC6909 burned");
    }

    function test_withdraw_ERC20_zeroMeansAll() public {
        uint256 amount = 500;

        vm.startPrank(solver);
        token.approve(address(escrow), amount);
        escrow.depositCollateral(address(token), amount);

        escrow.withdrawCollateral(address(token), 0);
        vm.stopPrank();

        assertEq(compact.balanceOf(solver, escrow.lockId(address(token))), 0, "all withdrawn");
    }

    // ============ withdraw native ============

    function test_withdraw_native_works() public {
        uint256 amount = 1000;

        vm.startPrank(solver);
        escrow.depositCollateral{value: amount}(address(0), 0);

        uint256 balanceBefore = solver.balance;

        vm.expectEmit(true, true, false, true);
        emit ISolverEscrow.CollateralWithdrawn(solver, address(0), amount);

        escrow.withdrawCollateral(address(0), amount);
        vm.stopPrank();

        assertEq(solver.balance - balanceBefore, amount, "ETH returned to solver");
        assertEq(compact.balanceOf(solver, escrow.lockId(address(0))), 0, "ERC6909 burned");
    }

    // ============ withdraw insufficient ============

    function test_withdraw_insufficientBalance_reverts() public {
        vm.startPrank(solver);
        token.approve(address(escrow), 100);
        escrow.depositCollateral(address(token), 100);

        vm.expectRevert(ISolverEscrow.InsufficientAvailableBalance.selector);
        escrow.withdrawCollateral(address(token), 200);
        vm.stopPrank();
    }

    // ============ lockCollateral ============

    function test_lockCollateral_works() public {
        uint256 amount = 500;
        bytes32 orderId = keccak256("order1");

        // Deposit first
        vm.startPrank(solver);
        token.approve(address(escrow), amount);
        escrow.depositCollateral(address(token), amount);
        vm.stopPrank();

        // Lock
        vm.prank(intentRouter);
        escrow.lockCollateral(orderId, solver, address(token), 100);

        // Check state
        (address lockSolver, address lockToken, uint256 lockAmount) = escrow.getCollateralLock(orderId);
        assertEq(lockSolver, solver);
        assertEq(lockToken, address(token));
        assertEq(lockAmount, 100);

        uint256 id = escrow.lockId(address(token));
        assertEq(escrow.totalLocked(solver, id), 100);
    }

    function test_lockCollateral_onlyIntentRouter_reverts() public {
        vm.prank(solver);
        vm.expectRevert(ISolverEscrow.UnauthorizedIntentRouter.selector);
        escrow.lockCollateral(keccak256("order1"), solver, address(token), 100);
    }

    function test_lockCollateral_insufficientBalance_reverts() public {
        vm.prank(intentRouter);
        vm.expectRevert(ISolverEscrow.InsufficientAvailableBalance.selector);
        escrow.lockCollateral(keccak256("order1"), solver, address(token), 100);
    }

    function test_lockCollateral_duplicateOrder_reverts() public {
        bytes32 orderId = keccak256("order1");

        vm.startPrank(solver);
        token.approve(address(escrow), 500);
        escrow.depositCollateral(address(token), 500);
        vm.stopPrank();

        vm.startPrank(intentRouter);
        escrow.lockCollateral(orderId, solver, address(token), 100);

        vm.expectRevert(ISolverEscrow.LockAlreadyExists.selector);
        escrow.lockCollateral(orderId, solver, address(token), 100);
        vm.stopPrank();
    }

    // ============ unlockCollateral ============

    function test_unlockCollateral_works() public {
        bytes32 orderId = keccak256("order1");

        vm.startPrank(solver);
        token.approve(address(escrow), 500);
        escrow.depositCollateral(address(token), 500);
        vm.stopPrank();

        vm.startPrank(intentRouter);
        escrow.lockCollateral(orderId, solver, address(token), 100);

        escrow.unlockCollateral(orderId);
        vm.stopPrank();

        // Lock removed, totalLocked decremented
        (,, uint256 lockAmount) = escrow.getCollateralLock(orderId);
        assertEq(lockAmount, 0);
        assertEq(escrow.totalLocked(solver, escrow.lockId(address(token))), 0);
    }

    function test_unlockCollateral_notFound_reverts() public {
        vm.prank(intentRouter);
        vm.expectRevert(ISolverEscrow.LockNotFound.selector);
        escrow.unlockCollateral(keccak256("nonexistent"));
    }

    // ============ slashCollateral ============

    function test_slashCollateral_works() public {
        bytes32 orderId = keccak256("order1");
        uint256 depositAmount = 500;
        uint256 lockAmount = 100;

        vm.startPrank(solver);
        token.approve(address(escrow), depositAmount);
        escrow.depositCollateral(address(token), depositAmount);
        vm.stopPrank();

        vm.startPrank(intentRouter);
        escrow.lockCollateral(orderId, solver, address(token), lockAmount);

        vm.expectEmit(true, true, false, true);
        emit ISolverEscrow.CollateralSlashed(orderId);
        escrow.slashCollateral(orderId);
        vm.stopPrank();

        // Lock removed, totalLocked decremented
        (,, uint256 amt) = escrow.getCollateralLock(orderId);
        assertEq(amt, 0);
        assertEq(escrow.totalLocked(solver, escrow.lockId(address(token))), 0);

        // ERC6909 moved from solver to escrow
        uint256 id = escrow.lockId(address(token));
        assertEq(compact.balanceOf(solver, id), depositAmount - lockAmount, "solver balance reduced");
        assertEq(compact.balanceOf(address(escrow), id), lockAmount, "escrow received slashed ERC6909");
    }

    /// @dev Without a WCOEN address (every chain but Outbe), native collateral follows the rule
    ///      of the other tokens: the slash credits the slashed pool.
    function test_slashCollateral_native_withoutWcoen_creditsPool() public {
        bytes32 orderId = keccak256("order1");
        uint256 id = escrow.lockId(address(0));

        vm.prank(solver);
        escrow.depositCollateral{value: 500}(address(0), 0);

        vm.startPrank(intentRouter);
        escrow.lockCollateral(orderId, solver, address(0), 100);
        escrow.slashCollateral(orderId);
        vm.stopPrank();

        assertEq(escrow.slashedPool(id), 100, "slashed pool credited");
        assertEq(address(0).balance, 0, "nothing sent to address 0");
    }

    // ============ slashCollateral on Outbe Chain (WCOEN set) ============

    /// @dev An escrow of Outbe Chain: it knows WCOEN. The arbiter of an allocator is fixed, so the
    ///      escrow gets its own allocator.
    function _outbeEscrow(address wcoen) internal returns (SolverEscrow outbe) {
        SolverAllocator outbeAllocator = Proxies.solverAllocatorForNextEscrow(address(compact), address(this));
        bytes12 tag = outbeAllocator.buildLockTag(Scope.ChainSpecific, ResetPeriod.TenMinutes);
        outbe = Proxies.solverEscrow(address(compact), tag, wcoen, COLLATERAL_BPS, address(this), intentRouter);
        assertEq(outbeAllocator.arbiter(), address(outbe));
        vm.prank(solver);
        compact.setOperator(address(outbe), true);
    }

    function test_slashCollateral_nativeCoen_goesToAddressZero() public {
        SolverEscrow outbe = _outbeEscrow(address(new WCOEN()));
        bytes32 orderId = keccak256("order1");
        uint256 id = outbe.lockId(address(0));

        vm.prank(solver);
        outbe.depositCollateral{value: 5000}(address(0), 0);

        vm.startPrank(intentRouter);
        outbe.lockCollateral(orderId, solver, address(0), 1000);
        vm.expectEmit(true, true, false, true);
        emit ISolverEscrow.CollateralSlashed(orderId);
        outbe.slashCollateral(orderId);

        assertEq(address(0).balance, 1000, "slashed COEN sits on address 0");
        assertEq(outbe.slashedPool(id), 0, "slashed pool stays empty");
        assertEq(compact.balanceOf(address(outbe), id), 0, "escrow holds no slashed ERC6909");
        assertEq(outbe.totalLocked(solver, id), 0, "lock consumed");

        // An order with the input token COEN earns no reward and reports no skip.
        vm.recordLogs();
        assertEq(
            outbe.transferSolverReward(REWARD_ORDER, address(0), 10_000, makeAddr("receiver")), 0, "no COEN reward"
        );
        assertEq(vm.getRecordedLogs().length, 0, "no SolverRewardFailed");
        vm.stopPrank();
    }

    function test_slashCollateral_wcoen_burnsToAddressZero() public {
        WCOEN wcoen = new WCOEN();
        SolverEscrow outbe = _outbeEscrow(address(wcoen));
        bytes32 orderId = keccak256("order1");
        uint256 id = outbe.lockId(address(wcoen));

        vm.startPrank(solver);
        wcoen.deposit{value: 5000}();
        wcoen.approve(address(outbe), 5000);
        outbe.depositCollateral(address(wcoen), 5000);
        vm.stopPrank();

        vm.startPrank(intentRouter);
        outbe.lockCollateral(orderId, solver, address(wcoen), 1000);
        outbe.slashCollateral(orderId);

        assertEq(wcoen.totalSupply(), 4000, "WCOEN burned");
        assertEq(wcoen.balanceOf(address(0)), 0, "no WCOEN left on address 0");
        assertEq(address(0).balance, 1000, "its native COEN sits on address 0");
        assertEq(outbe.slashedPool(id), 0, "slashed pool stays empty");

        vm.recordLogs();
        assertEq(
            outbe.transferSolverReward(REWARD_ORDER, address(wcoen), 10_000, makeAddr("receiver")), 0, "no WCOEN reward"
        );
        assertEq(vm.getRecordedLogs().length, 0, "no SolverRewardFailed");
        vm.stopPrank();
    }

    /// @dev Other tokens keep the pool on Outbe Chain too.
    function test_slashCollateral_otherTokenOnOutbe_creditsPool() public {
        SolverEscrow outbe = _outbeEscrow(address(new WCOEN()));
        bytes32 orderId = keccak256("order1");

        vm.startPrank(solver);
        token.approve(address(outbe), 500);
        outbe.depositCollateral(address(token), 500);
        vm.stopPrank();

        vm.startPrank(intentRouter);
        outbe.lockCollateral(orderId, solver, address(token), 100);
        outbe.slashCollateral(orderId);
        vm.stopPrank();

        assertEq(outbe.slashedPool(outbe.lockId(address(token))), 100, "slashed pool credited");
    }

    /// @dev A failed transfer to address 0 reverts the whole slash, so the lock stays. The OZ
    ///      token stands in for a WCOEN that rejects address 0.
    function test_slashCollateral_burnTransferFails_reverts() public {
        SolverEscrow outbe = _outbeEscrow(address(token));
        bytes32 orderId = keccak256("order1");

        vm.startPrank(solver);
        token.approve(address(outbe), 500);
        outbe.depositCollateral(address(token), 500);
        vm.stopPrank();

        vm.startPrank(intentRouter);
        outbe.lockCollateral(orderId, solver, address(token), 100);
        vm.expectRevert();
        outbe.slashCollateral(orderId);
        vm.stopPrank();

        (,, uint256 amount) = outbe.getCollateralLock(orderId);
        assertEq(amount, 100, "lock survives the failed slash");
    }

    // ============ withdraw with locked funds ============

    function test_withdraw_lockedFunds_partialAvailable() public {
        vm.startPrank(solver);
        token.approve(address(escrow), 500);
        escrow.depositCollateral(address(token), 500);
        vm.stopPrank();

        // Lock 200 of 500
        vm.prank(intentRouter);
        escrow.lockCollateral(keccak256("order1"), solver, address(token), 200);

        // Can withdraw up to 300
        vm.startPrank(solver);
        escrow.withdrawCollateral(address(token), 300);

        // Can't withdraw more
        vm.expectRevert(ISolverEscrow.InsufficientAvailableBalance.selector);
        escrow.withdrawCollateral(address(token), 1);
        vm.stopPrank();
    }

    // ============ hasMinCollateral with locks ============

    function test_hasMinCollateral_accountsForLocked() public {
        // Deposit 100, lock 50 -> available = 50
        vm.startPrank(solver);
        token.approve(address(escrow), 100);
        escrow.depositCollateral(address(token), 100);
        vm.stopPrank();

        vm.prank(intentRouter);
        escrow.lockCollateral(keccak256("order1"), solver, address(token), 50);

        // 10% of 500 = 50 -> available 50 >= 50 -> true
        assertTrue(escrow.hasMinCollateral(solver, address(token), 500));
        // 10% of 501 = 50.1 -> rounds to 50 -> true (integer division)
        assertTrue(escrow.hasMinCollateral(solver, address(token), 501));
        // 10% of 510 = 51 -> available 50 < 51 -> false
        assertFalse(escrow.hasMinCollateral(solver, address(token), 510));
    }

    function test_hasMinCollateral_sufficient() public {
        vm.startPrank(solver);
        token.approve(address(escrow), 100);
        escrow.depositCollateral(address(token), 100);
        vm.stopPrank();

        assertTrue(escrow.hasMinCollateral(solver, address(token), 1000), "100 >= 10% of 1000");
    }

    function test_hasMinCollateral_insufficient() public {
        vm.startPrank(solver);
        token.approve(address(escrow), 99);
        escrow.depositCollateral(address(token), 99);
        vm.stopPrank();

        assertFalse(escrow.hasMinCollateral(solver, address(token), 1000), "99 < 10% of 1000");
    }

    function test_hasMinCollateral_noDeposit() public view {
        assertFalse(escrow.hasMinCollateral(solver, address(token), 1000), "no deposit = 0 balance");
    }

    // ============ balance / balances ============

    function test_balance_works() public {
        vm.startPrank(solver);
        token.approve(address(escrow), 500);
        escrow.depositCollateral(address(token), 500);
        vm.stopPrank();

        vm.prank(intentRouter);
        escrow.lockCollateral(keccak256("order1"), solver, address(token), 200);

        (uint256 total, uint256 locked, uint256 available) = escrow.balance(solver, address(token));
        assertEq(total, 500);
        assertEq(locked, 200);
        assertEq(available, 300);
    }

    function test_balances_works() public {
        vm.startPrank(solver);
        token.approve(address(escrow), 500);
        escrow.depositCollateral(address(token), 500);
        vm.stopPrank();

        address[] memory tokens = new address[](2);
        tokens[0] = address(token);
        tokens[1] = address(0);

        ISolverEscrow.BalanceInfo[] memory infos = escrow.balances(solver, tokens);
        assertEq(infos.length, 2);
        assertEq(infos[0].total, 500);
        assertEq(infos[0].available, 500);
        assertEq(infos[1].total, 0);
    }

    // ============ setCollateralBps ============

    function test_setCollateralBps_works() public {
        vm.expectEmit(false, false, false, true);
        emit ISolverEscrow.CollateralBpsSet(2000);
        escrow.setCollateralBps(2000);

        assertEq(escrow.collateralBps(), 2000);
    }

    function test_setCollateralBps_onlyOwner_reverts() public {
        vm.prank(solver);
        vm.expectRevert();
        escrow.setCollateralBps(2000);
    }

    function test_setCollateralBps_invalidBps_reverts() public {
        vm.expectRevert(ISolverEscrow.InvalidBps.selector);
        escrow.setCollateralBps(10_001);
    }

    // ============ transferSolverReward ============

    function _slashSolver(uint256 depositAmount, uint256 lockAmount) internal returns (bytes32 orderId) {
        orderId = keccak256("slashOrder");

        vm.startPrank(solver);
        token.approve(address(escrow), depositAmount);
        escrow.depositCollateral(address(token), depositAmount);
        vm.stopPrank();

        vm.startPrank(intentRouter);
        escrow.lockCollateral(orderId, solver, address(token), lockAmount);
        escrow.slashCollateral(orderId);
        vm.stopPrank();
    }

    function test_transferSolverReward_works() public {
        // Slash 1000 tokens -> escrow holds 1000 ERC6909
        _slashSolver(5000, 1000);

        address receiver = makeAddr("receiver");
        uint256 orderAmountIn = 10_000;
        uint256 expectedReward = (orderAmountIn * 200) / 10_000; // 2% = 200

        // Fund compact so allocatedTransfer can pay out underlying
        deal(address(token), address(compact), 10_000);

        vm.prank(intentRouter);
        vm.expectEmit(true, true, false, true);
        emit ISolverEscrow.SolverRewardTransferred(REWARD_ORDER, expectedReward);
        uint256 reward = escrow.transferSolverReward(REWARD_ORDER, address(token), orderAmountIn, receiver);

        assertEq(reward, expectedReward, "reward amount");
        assertEq(token.balanceOf(receiver), expectedReward, "receiver got underlying tokens");

        // Escrow ERC6909 decreased
        uint256 id = escrow.lockId(address(token));
        assertEq(compact.balanceOf(address(escrow), id), 1000 - expectedReward, "escrow ERC6909 decreased");
    }

    function test_transferSolverReward_exactSlashedBalance() public {
        // Slash exactly 200 tokens -> 2% of 10_000 = 200 -> exact match
        _slashSolver(5000, 200);
        deal(address(token), address(compact), 10_000);

        address receiver = makeAddr("receiver");
        uint256 id = escrow.lockId(address(token));

        vm.prank(intentRouter);
        uint256 reward = escrow.transferSolverReward(REWARD_ORDER, address(token), 10_000, receiver);

        assertEq(reward, 200, "exact match reward");
        assertEq(compact.balanceOf(address(escrow), id), 0, "escrow fully drained");
        assertEq(token.balanceOf(receiver), 200, "receiver got reward");
    }

    function test_transferSolverReward_zeroRewardSkipsCompact() public {
        // 49 * 200 / 10_000 = 0: a dust order rounds the reward to zero. The Compact rejects a
        // zero-amount allocatedTransfer, which used to revert the whole settle on mainnet.
        _slashSolver(5000, 1000);
        deal(address(token), address(compact), 10_000);

        address receiver = makeAddr("receiver");
        uint256 id = escrow.lockId(address(token));
        uint256 poolBefore = escrow.slashedPool(id);

        vm.expectCall(
            address(compact),
            abi.encodeWithSelector(
                bytes4(keccak256("allocatedTransfer((bytes,uint256,uint256,uint256,(uint256,uint256)[]))"))
            ),
            0
        );
        vm.prank(intentRouter);
        uint256 reward = escrow.transferSolverReward(REWARD_ORDER, address(token), 49, receiver);

        assertEq(reward, 0, "dust order earns no reward");
        assertEq(escrow.slashedPool(id), poolBefore, "slashed pool untouched");
        assertEq(token.balanceOf(receiver), 0, "nothing paid out");
    }

    function test_transferSolverReward_smallestRewardedOrder() public {
        // 50 * 200 / 10_000 = 1.
        _slashSolver(5000, 1000);
        deal(address(token), address(compact), 10_000);

        vm.prank(intentRouter);
        assertEq(escrow.transferSolverReward(REWARD_ORDER, address(token), 50, makeAddr("receiver")), 1);
    }

    // ============ custody ============

    function test_lockCollateral_movesCustodyToEscrow() public {
        uint256 id = escrow.lockId(address(token));

        vm.startPrank(solver);
        token.approve(address(escrow), 500);
        escrow.depositCollateral(address(token), 500);
        vm.stopPrank();

        vm.prank(intentRouter);
        escrow.lockCollateral(keccak256("order1"), solver, address(token), 100);

        // Collateral has left the solver's balance: nothing left there to revoke or force-withdraw.
        assertEq(compact.balanceOf(solver, id), 400, "solver keeps only the unlocked remainder");
        assertEq(compact.balanceOf(address(escrow), id), 100, "escrow custodies the locked collateral");
    }

    function test_unlockCollateral_returnsCustodyToSolver() public {
        uint256 id = escrow.lockId(address(token));
        bytes32 orderId = keccak256("order1");

        vm.startPrank(solver);
        token.approve(address(escrow), 500);
        escrow.depositCollateral(address(token), 500);
        vm.stopPrank();

        vm.startPrank(intentRouter);
        escrow.lockCollateral(orderId, solver, address(token), 100);
        escrow.unlockCollateral(orderId);
        vm.stopPrank();

        assertEq(compact.balanceOf(solver, id), 500, "solver balance restored in full");
        assertEq(compact.balanceOf(address(escrow), id), 0, "escrow holds nothing after unlock");
        assertEq(escrow.slashedPool(id), 0, "unlock does not credit the slashed pool");
    }

    /// @dev A slash must not depend on a grant the solver can revoke. The collateral is already
    ///      in escrow custody, so revoking the operator after the claim changes nothing.
    function test_slashCollateral_afterOperatorRevoked_succeeds() public {
        uint256 id = escrow.lockId(address(token));
        bytes32 orderId = keccak256("order1");

        vm.startPrank(solver);
        token.approve(address(escrow), 500);
        escrow.depositCollateral(address(token), 500);
        vm.stopPrank();

        vm.prank(intentRouter);
        escrow.lockCollateral(orderId, solver, address(token), 100);

        vm.prank(solver);
        compact.setOperator(address(escrow), false);

        vm.prank(intentRouter);
        vm.expectEmit(true, true, false, true);
        emit ISolverEscrow.CollateralSlashed(orderId);
        escrow.slashCollateral(orderId);

        assertEq(escrow.slashedPool(id), 100, "slashed pool credited despite the revoked grant");
        assertEq(escrow.totalLocked(solver, id), 0, "lock consumed");
    }

    /// @dev The escrow's balance holds live locks and slashed funds on the same id. A reward must
    ///      only ever spend the slashed part, or the escrow could not honor a later unlock.
    function test_transferSolverReward_doesNotConsumeLiveLock() public {
        uint256 id = escrow.lockId(address(token));
        bytes32 liveOrder = keccak256("liveOrder");

        // 200 slashed (exactly the reward for a 10_000 order) + 1000 still locked for a live order.
        _slashSolver(5000, 200);

        vm.prank(intentRouter);
        escrow.lockCollateral(liveOrder, solver, address(token), 1000);

        assertEq(compact.balanceOf(address(escrow), id), 1200, "escrow holds slashed + live lock");

        deal(address(token), address(compact), 10_000);
        address receiver = makeAddr("receiver");

        vm.prank(intentRouter);
        uint256 reward = escrow.transferSolverReward(REWARD_ORDER, address(token), 10_000, receiver);

        assertEq(reward, 200, "reward paid from the slashed pool");
        assertEq(escrow.slashedPool(id), 0, "slashed pool drained");

        // The live lock survived and can still be returned in full.
        vm.prank(intentRouter);
        escrow.unlockCollateral(liveOrder);
        assertEq(compact.balanceOf(solver, id), 5000 - 200, "solver got the live lock back untouched");
        assertEq(compact.balanceOf(address(escrow), id), 0, "escrow drained");
    }

    /// @dev A second reward exceeding the slashed pool must pay nothing rather than take funds
    ///      from a lock.
    function test_transferSolverReward_insufficientPool_paysNothing() public {
        uint256 id = escrow.lockId(address(token));

        _slashSolver(5000, 150);

        vm.prank(intentRouter);
        escrow.lockCollateral(keccak256("liveOrder"), solver, address(token), 1000);

        deal(address(token), address(compact), 10_000);

        vm.expectEmit(true, false, false, true);
        emit ISolverEscrow.SolverRewardFailed(REWARD_ORDER, 200);
        vm.prank(intentRouter);
        uint256 reward = escrow.transferSolverReward(REWARD_ORDER, address(token), 10_000, makeAddr("receiver"));

        assertEq(reward, 0, "reward of 200 exceeds the 150 slashed pool");
        assertEq(escrow.slashedPool(id), 150, "slashed pool untouched");
        assertEq(compact.balanceOf(address(escrow), id), 1150, "escrow balance untouched");
    }

    /// @dev Forced withdrawal is allocator-independent, but it can only burn the solver's own free
    ///      balance. Locked collateral already sits in escrow custody, so the slash still seizes
    ///      it.
    function test_slashCollateral_afterForcedWithdrawal_succeeds() public {
        uint256 id = escrow.lockId(address(token));
        bytes32 orderId = keccak256("order1");

        vm.startPrank(solver);
        token.approve(address(escrow), 500);
        escrow.depositCollateral(address(token), 500);
        vm.stopPrank();

        vm.prank(intentRouter);
        escrow.lockCollateral(orderId, solver, address(token), 100);

        // Solver drains everything reachable via the forced-withdrawal escape (only the free 400).
        deal(address(token), address(compact), 500);
        vm.startPrank(solver);
        compact.enableForcedWithdrawal(id);
        compact.forcedWithdrawal(id, solver, 400);
        vm.stopPrank();

        assertEq(compact.balanceOf(solver, id), 0, "solver's free balance force-withdrawn");
        assertEq(compact.balanceOf(address(escrow), id), 100, "locked collateral untouched by the escape");

        vm.prank(intentRouter);
        escrow.slashCollateral(orderId);

        assertEq(escrow.slashedPool(id), 100, "slash still seizes the custodied collateral");
    }

    function test_lockCollateral_zeroAmount_reverts() public {
        vm.prank(intentRouter);
        vm.expectRevert(ISolverEscrow.InvalidAmount.selector);
        escrow.lockCollateral(keccak256("order1"), solver, address(token), 0);
    }

    function test_lockCollateral_zeroSolver_reverts() public {
        vm.prank(intentRouter);
        vm.expectRevert(ISolverEscrow.ZeroAddress.selector);
        escrow.lockCollateral(keccak256("order1"), address(0), address(token), 100);
    }

    function test_constructor_zeroCompact_reverts() public {
        vm.expectRevert(ISolverEscrow.ZeroAddress.selector);
        new SolverEscrow(address(0), lockTag, address(0), intentRouter);
    }

    function test_initialize_invalidBps_reverts() public {
        vm.expectRevert(ISolverEscrow.InvalidBps.selector);
        Proxies.solverEscrow(address(compact), lockTag, 0, address(this), intentRouter);
        vm.expectRevert(ISolverEscrow.InvalidBps.selector);
        Proxies.solverEscrow(address(compact), lockTag, 10_001, address(this), intentRouter);
    }

    function test_initialize_emitsCollateralBpsSet() public {
        vm.expectEmit(false, false, false, true);
        emit ISolverEscrow.CollateralBpsSet(COLLATERAL_BPS);
        Proxies.solverEscrow(address(compact), lockTag, COLLATERAL_BPS, address(this), intentRouter);
    }

    function test_lockAndUnlockCollateral_emit() public {
        bytes32 orderId = keccak256("order1");
        vm.startPrank(solver);
        token.approve(address(escrow), 500);
        escrow.depositCollateral(address(token), 500);
        vm.stopPrank();

        vm.startPrank(intentRouter);
        vm.expectEmit(true, true, false, true);
        emit ISolverEscrow.CollateralLocked(orderId, solver, address(token), 100);
        escrow.lockCollateral(orderId, solver, address(token), 100);

        vm.expectEmit(true, false, false, false);
        emit ISolverEscrow.CollateralUnlocked(orderId);
        escrow.unlockCollateral(orderId);
        vm.stopPrank();
    }

    /// The native release calls the solver. A re-entry into withdraw from that call reverts.
    function test_withdraw_native_reentryReverts() public {
        ReentrantSolver attacker = new ReentrantSolver(escrow);
        vm.prank(address(attacker));
        compact.setOperator(address(escrow), true);
        deal(address(attacker), 1000);

        vm.startPrank(address(attacker));
        escrow.depositCollateral{value: 1000}(address(0), 0);
        escrow.withdrawCollateral(address(0), 400);
        vm.stopPrank();

        assertEq(bytes4(attacker.reentryError()), bytes4(keccak256("ReentrancyGuardReentrantCall()")));
        assertEq(address(attacker).balance, 400);
    }

    // ============ lockId ============

    function test_lockId_encoding() public view {
        uint256 expected = (uint256(uint96(lockTag)) << 160) | uint160(address(token));
        assertEq(escrow.lockId(address(token)), expected, "lockId encoding");
    }
}

contract ReentrantSolver {
    SolverEscrow internal immutable ESCROW;
    bytes public reentryError;

    constructor(SolverEscrow escrow) {
        ESCROW = escrow;
    }

    receive() external payable {
        try ESCROW.withdrawCollateral(address(0), 1) {}
        catch (bytes memory err) {
            reentryError = err;
        }
    }
}
