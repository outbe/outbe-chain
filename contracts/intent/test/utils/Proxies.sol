// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Vm} from "forge-std/Vm.sol";
import {ERC1967Proxy} from "@openzeppelin/contracts/proxy/ERC1967/ERC1967Proxy.sol";

import {IntentAuction} from "../../src/IntentAuction.sol";
import {SolverEscrow} from "../../src/SolverEscrow.sol";
import {SolverAllocator} from "../../src/allocators/SolverAllocator.sol";

/// @dev Deploys each contract behind an ERC1967 proxy, as the deploy scripts do.
library Proxies {
    Vm private constant VM = Vm(address(uint160(uint256(keccak256("hevm cheat code")))));

    function proxy(address implementation, bytes memory initData) internal returns (address) {
        return address(new ERC1967Proxy(implementation, initData));
    }

    function auction(address owner, address intentRouter) internal returns (IntentAuction) {
        return IntentAuction(
            proxy(address(new IntentAuction(intentRouter)), abi.encodeCall(IntentAuction.initialize, (owner, 5, 5, 10)))
        );
    }

    function solverAllocator(address compact, address owner, address arbiter) internal returns (SolverAllocator) {
        return SolverAllocator(
            proxy(address(new SolverAllocator(compact, arbiter)), abi.encodeCall(SolverAllocator.initialize, (owner)))
        );
    }

    /// @dev An allocator whose arbiter is the escrow proxy the caller creates next with `solverEscrow`:
    ///      two creations here, then the escrow implementation and its proxy.
    function solverAllocatorForNextEscrow(address compact, address owner) internal returns (SolverAllocator) {
        address escrow = VM.computeCreateAddress(address(this), VM.getNonce(address(this)) + 3);
        return solverAllocator(compact, owner, escrow);
    }

    function solverEscrow(address compact, bytes12 lockTag, uint256 collateralBps, address owner, address intentRouter)
        internal
        returns (SolverEscrow)
    {
        return solverEscrow(compact, lockTag, address(0), collateralBps, owner, intentRouter);
    }

    function solverEscrow(
        address compact,
        bytes12 lockTag,
        address wcoen,
        uint256 collateralBps,
        address owner,
        address intentRouter
    ) internal returns (SolverEscrow) {
        return SolverEscrow(
            proxy(
                address(new SolverEscrow(compact, lockTag, wcoen, intentRouter)),
                abi.encodeCall(SolverEscrow.initialize, (owner, collateralBps))
            )
        );
    }
}
