// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Script} from "forge-std/Script.sol";
import {console2} from "forge-std/console2.sol";
import {ResetPeriod} from "the-compact/src/types/ResetPeriod.sol";
import {Scope} from "the-compact/src/types/Scope.sol";

import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Label} from "@shared/Create3Label.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {SolverAllocator} from "../src/allocators/SolverAllocator.sol";
import {SolverEscrow} from "../src/SolverEscrow.sol";
import {IntentCreate3} from "./IntentCreate3.sol";

/// @dev Deploys the solver collateral system. The allocator and the escrow are UUPS proxies at
///      CREATE3 addresses. The allocator takes the escrow as its arbiter from the escrow's CREATE3
///      address, and the escrow reads `WCOEN_ADDRESS` (Outbe only: slashed COEN and WCOEN go to
///      address 0). A proxy that already exists is kept. DeployAll runs it.
contract DeploySolverEscrow is Script {
    /// @dev `deployer` sends the factory calls; `owner` owns both proxies.
    function deployEscrow(
        address factory,
        string memory salt,
        address compact,
        uint256 collateralBps,
        address deployer,
        address owner
    ) public returns (address escrow) {
        address allocator = Create3Label.predict(factory, deployer, IntentCreate3.SOLVER_ALLOCATOR, salt);
        escrow = Create3Label.predict(factory, deployer, IntentCreate3.SOLVER_ESCROW, salt);
        if (allocator.code.length == 0) {
            Create3Proxy.deploy(
                Create3Factory(factory),
                Create3Label.salt(IntentCreate3.SOLVER_ALLOCATOR, salt),
                address(new SolverAllocator(compact, escrow)),
                abi.encodeCall(SolverAllocator.initialize, (owner))
            );
        }
        bytes12 lockTag = SolverAllocator(allocator).buildLockTag(Scope.ChainSpecific, ResetPeriod.ThirtyDays);

        if (escrow.code.length == 0) {
            Create3Proxy.deploy(
                Create3Factory(factory),
                Create3Label.salt(IntentCreate3.SOLVER_ESCROW, salt),
                // The IntentRouter comes later at its CREATE3 address. The escrow takes it now.
                address(
                    new SolverEscrow(
                        compact,
                        lockTag,
                        vm.envOr("WCOEN_ADDRESS", address(0)),
                        Create3Label.predict(factory, deployer, IntentCreate3.ROUTER, salt)
                    )
                ),
                abi.encodeCall(SolverEscrow.initialize, (owner, collateralBps))
            );
        }
        console2.log("SolverAllocator:", allocator);
    }
}
