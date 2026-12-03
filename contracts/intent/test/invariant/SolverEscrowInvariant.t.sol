// SPDX-License-Identifier: MIT
pragma solidity ^0.8.25;

import {Test} from "forge-std/Test.sol";
import {ERC20} from "@openzeppelin/contracts/token/ERC20/ERC20.sol";
import {ResetPeriod} from "the-compact/src/types/ResetPeriod.sol";
import {Scope} from "the-compact/src/types/Scope.sol";

import {MockERC20} from "../mocks/MockERC20.sol";
import {MockTheCompact} from "../mocks/MockTheCompact.sol";
import {SolverAllocator} from "../../src/allocators/SolverAllocator.sol";
import {SolverEscrow} from "../../src/SolverEscrow.sol";
import {SolverEscrowHandler} from "./handlers/SolverEscrowHandler.sol";
import {Proxies} from "../utils/Proxies.sol";

/// @title SolverEscrowInvariant
/// @notice Custody accounting: the escrow's ERC6909 balance is exactly the collateral it holds --
///         the live locks attributed to solvers plus the slashed pool.
contract SolverEscrowInvariant is Test {
    MockTheCompact internal compact;
    ERC20 internal token;
    SolverEscrow internal escrow;
    SolverEscrowHandler internal handler;

    function setUp() public {
        token = new MockERC20("Test Token", "TT");
        compact = new MockTheCompact();
        SolverAllocator allocator = Proxies.solverAllocatorForNextEscrow(address(compact), address(this));
        bytes12 lockTag = allocator.buildLockTag(Scope.ChainSpecific, ResetPeriod.TenMinutes);
        // The handler is the IntentRouter of the escrow. It comes after the escrow (2 creations).
        address handlerAddress = vm.computeCreateAddress(address(this), vm.getNonce(address(this)) + 2);
        escrow = Proxies.solverEscrow(address(compact), lockTag, 1000, address(this), handlerAddress);
        handler = new SolverEscrowHandler(escrow, compact, token);
        assertEq(address(handler), handlerAddress);
        assertEq(allocator.arbiter(), address(escrow));

        targetContract(address(handler));
    }

    /// @dev balanceOf(escrow, id) == sum_solver totalLocked(solver, id) + slashedPool(id).
    function invariant_escrowBalanceEqualsLockedPlusPool() public view {
        uint256 id = handler.tokenId();

        uint256 lockedSum;
        uint256 count = handler.solverCount();
        for (uint256 i = 0; i < count; i++) {
            lockedSum += escrow.totalLocked(handler.solvers(i), id);
        }

        assertEq(
            compact.balanceOf(address(escrow), id),
            lockedSum + escrow.slashedPool(id),
            "escrow balance must equal live locks plus slashed pool"
        );
    }
}
