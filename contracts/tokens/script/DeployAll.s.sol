// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {console2} from "forge-std/console2.sol";

import {Routes} from "./routes/Routes.sol";

/// @dev Full token-route deploy on one chain, in one command: every route in `script/routes/Routes.sol`.
/// The CREATE3 factory is not deployed here: it is built and deployed once from contracts/shared,
/// and passed in as `CREATE3_FACTORY_ADDRESS`.
///
/// Every step self-checks against on-chain state, so a re-run on a finished chain sends no transactions. That is
/// deliberately per-step rather than one top-level short-circuit: a partial state (token deployed, bridge not yet)
/// must still be completed on the next run.
///
/// Addresses come from CREATE3 and depend only on (factory, salt, deployer). Thus the same command
/// on every chain produces the same addresses. Each bridge gets its peers in the constructor, so no
/// wiring step follows.
///
/// Required env: `DEPLOYER_PK`, `CREATE3_FACTORY_ADDRESS`, `BRIDGE_ADDRESS`, `OUTBE_CHAIN_ID`, `REMOTE_CHAIN_IDS`
///   (this chain must be Outbe or one of them), and `OUTBE_RPC_URL` on a chain other than Outbe unless
///   `KEEP_DEPLOYER_AS_OWNER` is true.
/// Optional env: `CONTRACT_SALT` (blank or unset: `SALT_VERSION`), `KEEP_DEPLOYER_AS_OWNER`, each route's
///   `canonicalTokenEnv`, `INITIAL_MINT_AMOUNT`, `INITIAL_MINT_RECIPIENT`.
contract DeployAll is Routes {
    function run() public virtual {
        address deployer = _deployer();
        // Read before the broadcast: off Outbe the governance account comes from the Outbe node.
        Config memory c = config(deployer);
        string memory salt = saltVersion();
        address factory = create3Factory();
        console2.log("Salt:", salt);
        console2.log(onOutbe() ? "Role: Outbe" : "Role: external chain");

        vm.startBroadcast(_pk());
        deployAll(factory, salt, deployer, c);
        vm.stopBroadcast();

        logRoutes(factory, salt, deployer, c.tokens);
        console2.log("=== DeployAll complete ===");
    }
}
