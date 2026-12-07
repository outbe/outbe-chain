// SPDX-License-Identifier: MIT
pragma solidity ^0.8.25;

import {Test} from "forge-std/Test.sol";
import {IAllocator} from "the-compact/src/interfaces/IAllocator.sol";

import {SolverAllocator} from "../src/allocators/SolverAllocator.sol";

import {MockTheCompact} from "./mocks/MockTheCompact.sol";
import {Proxies} from "./utils/Proxies.sol";

contract SolverAllocatorTest is Test {
    MockTheCompact internal compact;
    SolverAllocator internal allocator;

    address internal owner;
    address internal arbiterAddr;
    address internal solver;

    function setUp() public {
        owner = address(this); // deployer = test contract
        arbiterAddr = makeAddr("arbiter");
        solver = makeAddr("solver");

        compact = new MockTheCompact();
        allocator = Proxies.solverAllocator(address(compact), owner, arbiterAddr);
    }

    // ============ constructor ============

    function test_constructor_setsState() public view {
        assertEq(address(allocator.COMPACT()), address(compact));
        assertGt(uint256(allocator.ALLOCATOR_ID()), 0, "allocatorId > 0");
        assertEq(allocator.owner(), owner);
        assertEq(allocator.arbiter(), arbiterAddr, "arbiter fixed at deploy");
    }

    function test_constructor_zeroArbiter_reverts() public {
        vm.expectRevert(SolverAllocator.ZeroArbiter.selector);
        new SolverAllocator(address(compact), address(0));
    }

    // ============ attest ============

    function test_attest_blocked() public {
        vm.expectRevert(SolverAllocator.DirectTransferBlocked.selector);
        allocator.attest(solver, solver, address(1), 0, 100);
    }

    function test_attest_thirdParty_blocked() public {
        address operator = makeAddr("operator");
        vm.expectRevert(SolverAllocator.DirectTransferBlocked.selector);
        allocator.attest(operator, solver, address(1), 0, 100);
    }

    // ============ authorizeClaim ============

    function test_authorizeClaim_arbiter_works() public {
        uint256[2][] memory idsAndAmounts = new uint256[2][](0);

        bytes4 result =
            allocator.authorizeClaim(bytes32(0), arbiterAddr, solver, 0, type(uint256).max, idsAndAmounts, "");
        assertEq(result, IAllocator.authorizeClaim.selector);
    }

    function test_authorizeClaim_selfWithdraw_blocked() public {
        uint256[2][] memory idsAndAmounts = new uint256[2][](0);

        // claimArbiter == sponsor (self-withdrawal) - now blocked
        vm.expectRevert(SolverAllocator.UnauthorizedArbiter.selector);
        allocator.authorizeClaim(bytes32(0), solver, solver, 0, type(uint256).max, idsAndAmounts, "");
    }

    function test_authorizeClaim_unauthorized_reverts() public {
        address randomArbiter = makeAddr("random");
        uint256[2][] memory idsAndAmounts = new uint256[2][](0);

        vm.expectRevert(SolverAllocator.UnauthorizedArbiter.selector);
        allocator.authorizeClaim(bytes32(0), randomArbiter, solver, 0, type(uint256).max, idsAndAmounts, "");
    }
}
