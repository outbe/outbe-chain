// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {console2} from "forge-std/console2.sol";

import {Create3Label} from "@shared/Create3Label.sol";
import {DeployRoutes} from "./1_DeployRoutes.s.sol";
import {Route, RouteSpec} from "./routes/Routes.sol";
import {TokensCreate3} from "./TokensCreate3.sol";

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
contract DeployAll is DeployRoutes {
    function run() public virtual {
        address deployer = _deployer();
        // Read before the broadcast: off Outbe the governance account comes from the Outbe node.
        Config memory c = config(deployer);
        string memory salt = saltVersion();
        address factory = create3Factory();
        console2.log("Salt:", salt);
        console2.log(onOutbe() ? "Role: Outbe" : "Role: external chain");

        vm.startBroadcast(_pk());
        deployRoutes(factory, salt, deployer, c);
        vm.stopBroadcast();

        (address[] memory tokens, address[] memory bridges) = addresses(factory, salt, deployer, c.tokens);
        logAddresses(tokens, bridges);
        console2.log("=== DeployAll complete ===");
    }

    /// @dev The owner is the deployer with `KEEP_DEPLOYER_AS_OWNER`, otherwise governance (see
    ///      DeployScript). Each route adopts the token its env names on the side where it is canonical.
    function config(address deployer) public returns (Config memory c) {
        c.remoteChainIds = vm.envUint("REMOTE_CHAIN_IDS", ",");
        _requireDeclaredChain(c.remoteChainIds);
        c.owner = vm.envOr("KEEP_DEPLOYER_AS_OWNER", false) ? deployer : governanceOwner();
        c.hub = vm.envAddress("BRIDGE_ADDRESS");
        c.tokens = adoptedTokens();
        c.mintRecipient = vm.envOr("INITIAL_MINT_RECIPIENT", address(0));
        if (c.mintRecipient == address(0)) c.mintRecipient = deployer;
        c.mintAmount = vm.envOr("INITIAL_MINT_AMOUNT", uint256(1_000_000_000e6));
    }

    /// @dev Per route, the token its env names on the side where it is canonical (or synthetic), or 0.
    function adoptedTokens() public view returns (address[] memory tokens) {
        Route[] memory list = routes();
        tokens = new address[](list.length);
        for (uint256 i = 0; i < list.length; i++) {
            RouteSpec memory spec = list[i].spec;
            tokens[i] = vm.envOr(_isCanonicalHere(spec) ? spec.canonicalTokenEnv : spec.syntheticTokenEnv, address(0));
        }
    }

    /// @dev The token and the bridge of every route at their CREATE3 addresses; a route that adopts a
    ///      token (`adopted`, as in `adoptedTokens`) has that token.
    function addresses(address factory, string memory salt, address deployer, address[] memory adopted)
        public
        view
        returns (address[] memory tokens, address[] memory bridges)
    {
        Route[] memory list = routes();
        tokens = new address[](list.length);
        bridges = new address[](list.length);
        for (uint256 i = 0; i < list.length; i++) {
            string memory label = list[i].spec.tokenLabel;
            tokens[i] = adopted[i] != address(0) ? adopted[i] : Create3Label.predict(factory, deployer, label, salt);
            bridges[i] = Create3Label.predict(factory, deployer, TokensCreate3.bridgeLabel(label), salt);
        }
    }

    /// @dev Prints `<LABEL>_ADDRESS` and `<LABEL>_BRIDGE_ADDRESS` of every route.
    function logAddresses(address[] memory tokens, address[] memory bridges) public view {
        Route[] memory list = routes();
        for (uint256 i = 0; i < list.length; i++) {
            _logAddress(string.concat(list[i].spec.tokenLabel, "_ADDRESS"), tokens[i]);
            _logAddress(string.concat(list[i].spec.tokenLabel, "_BRIDGE_ADDRESS"), bridges[i]);
        }
    }
}
