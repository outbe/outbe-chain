// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Script} from "forge-std/Script.sol";
import {console2} from "forge-std/console2.sol";
import {ResetPeriod} from "the-compact/src/types/ResetPeriod.sol";
import {Scope} from "the-compact/src/types/Scope.sol";

import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {SALT_VERSION} from "@shared/SaltVersion.sol";
import {SolverAllocator} from "../src/allocators/SolverAllocator.sol";
import {SolverEscrow} from "../src/SolverEscrow.sol";
import {IntentCreate3} from "./IntentCreate3.sol";

/// @dev Deployment script for solver collateral system. The allocator and the escrow are UUPS
///      proxies at CREATE3 addresses. The allocator takes the escrow as its arbiter from the escrow's
///      CREATE3 address. A proxy that already exists is kept.
///
/// Required env vars:
///   DEPLOYER_PK           - deployer private key
///   CREATE3_FACTORY_ADDRESS - deployed Create3Factory (from contracts/shared)
///   CONTRACT_SALT         - salt string for deterministic deployment (default SALT_VERSION)
///   COMPACT_ADDRESS       - The Compact address
///   COLLATERAL_BPS        - collateral requirement in basis points (e.g. 1000 = 10%)
///   WCOEN_ADDRESS         - WCOEN, on Outbe Chain only: slashed COEN and WCOEN go to address 0
contract DeploySolverEscrow is Script {
    function run() public virtual {
        uint256 deployerPrivateKey = vm.envUint("DEPLOYER_PK");
        address factory = vm.envAddress("CREATE3_FACTORY_ADDRESS");
        string memory salt = vm.envOr("CONTRACT_SALT", SALT_VERSION);
        address compact = vm.envAddress("COMPACT_ADDRESS");
        uint256 collateralBps = vm.envOr("COLLATERAL_BPS", uint256(1000));

        address deployer = vm.addr(deployerPrivateKey);

        vm.startBroadcast(deployerPrivateKey);
        address escrow = deployEscrow(factory, salt, compact, collateralBps, deployer, deployer);
        vm.stopBroadcast();

        console2.log("SolverEscrow deployed at:", escrow);
    }

    /// @dev `deployer` sends the factory calls; `owner` owns both proxies.
    function deployEscrow(
        address factory,
        string memory salt,
        address compact,
        uint256 collateralBps,
        address deployer,
        address owner
    ) public returns (address escrow) {
        address allocator = IntentCreate3.predict(factory, deployer, IntentCreate3.SOLVER_ALLOCATOR, salt);
        escrow = IntentCreate3.predict(factory, deployer, IntentCreate3.SOLVER_ESCROW, salt);
        if (allocator.code.length == 0) {
            Create3Proxy.deploy(
                Create3Factory(factory),
                IntentCreate3.salt(IntentCreate3.SOLVER_ALLOCATOR, salt),
                address(new SolverAllocator(compact, escrow)),
                abi.encodeCall(SolverAllocator.initialize, (owner))
            );
        }
        bytes12 lockTag = SolverAllocator(allocator).buildLockTag(Scope.ChainSpecific, ResetPeriod.ThirtyDays);

        if (escrow.code.length == 0) {
            Create3Proxy.deploy(
                Create3Factory(factory),
                IntentCreate3.salt(IntentCreate3.SOLVER_ESCROW, salt),
                // The IntentRouter comes later at its CREATE3 address. The escrow takes it now.
                address(
                    new SolverEscrow(
                        compact,
                        lockTag,
                        vm.envOr("WCOEN_ADDRESS", address(0)),
                        IntentCreate3.predict(factory, deployer, IntentCreate3.ROUTER, salt)
                    )
                ),
                abi.encodeCall(SolverEscrow.initialize, (owner, collateralBps))
            );
        }
        console2.log("SolverAllocator:", allocator);
    }
}
