// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {ERC1967Proxy} from "@openzeppelin/contracts/proxy/ERC1967/ERC1967Proxy.sol";

import {IntentAuction} from "../../src/IntentAuction.sol";
import {SolverEscrow} from "../../src/SolverEscrow.sol";
import {SolverAllocator} from "../../src/allocators/SolverAllocator.sol";

/// @dev Deploys each contract behind an ERC1967 proxy, as the deploy scripts do.
library Proxies {
    function proxy(address implementation, bytes memory initData) internal returns (address) {
        return address(new ERC1967Proxy(implementation, initData));
    }

    function auction(address owner, address intentRouter) internal returns (IntentAuction) {
        return IntentAuction(
            proxy(address(new IntentAuction(intentRouter)), abi.encodeCall(IntentAuction.initialize, (owner)))
        );
    }

    function solverAllocator(address compact, address owner) internal returns (SolverAllocator) {
        return SolverAllocator(
            proxy(address(new SolverAllocator(compact)), abi.encodeCall(SolverAllocator.initialize, (owner)))
        );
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
