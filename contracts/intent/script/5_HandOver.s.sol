// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {console2} from "forge-std/console2.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {DeployScript} from "@shared/DeployScript.sol";
import {SALT_VERSION} from "@shared/SaltVersion.sol";
import {IntentCreate3} from "./IntentCreate3.sol";

/// @dev Gives every intent contract on this chain to governance: the IntentRouter, the
///      IntentAuction, the SolverEscrow and the two allocators. Governance is CrosschainBridge on
///      Outbe and its Interchain Account on any other chain. DeployAll gives them to governance
///      already; this script is for a stack deployed with `KEEP_DEPLOYER_AS_OWNER`. Each contract is
///      a plain Ownable, so `transferOwnership` moves the owner at once. The script reads every owner
///      back. After it, an upgrade or a configuration change is an `upgradeContracts` vote of Update.
///
/// Required env: `DEPLOYER_PK` (the current owner), `OUTBE_CHAIN_ID`, `CREATE3_FACTORY_ADDRESS`,
///   `CONTRACT_SALT` (default `SALT_VERSION`), and on another chain `OUTBE_RPC_URL`. The contract
///   addresses come from CREATE3.
contract HandOver is DeployScript {
    error NotHandedOver(address target, address owner);

    function run() public virtual {
        uint256 deployerPk = vm.envUint("DEPLOYER_PK");
        address[5] memory owned = stack(vm.addr(deployerPk));
        // Read before the broadcast: on a chain other than Outbe this asks the Outbe node.
        address governance = governanceOwner();

        vm.startBroadcast(deployerPk);
        handOver(governance, owned);
        vm.stopBroadcast();
        console2.log("handed over to governance:", governance);
    }

    /// @dev Requires an active broadcast from the current owner. A contract that governance
    ///      already owns is skipped.
    function handOver(address governance, address[5] memory owned) public {
        for (uint256 i = 0; i < owned.length; i++) {
            Ownable c = Ownable(owned[i]);
            if (c.owner() != governance) c.transferOwnership(governance);
            if (c.owner() != governance) revert NotHandedOver(owned[i], c.owner());
        }
    }

    /// @dev The five intent proxies of `deployer`, the Router last.
    function stack(address deployer) public view returns (address[5] memory) {
        address factory = vm.envAddress("CREATE3_FACTORY_ADDRESS");
        string memory salt = vm.envOr("CONTRACT_SALT", SALT_VERSION);
        return [
            IntentCreate3.predict(factory, deployer, IntentCreate3.AUCTION, salt),
            IntentCreate3.predict(factory, deployer, IntentCreate3.SOLVER_ESCROW, salt),
            IntentCreate3.predict(factory, deployer, IntentCreate3.ROUTER_ALLOCATOR, salt),
            IntentCreate3.predict(factory, deployer, IntentCreate3.SOLVER_ALLOCATOR, salt),
            IntentCreate3.predict(factory, deployer, IntentCreate3.ROUTER, salt)
        ];
    }
}
