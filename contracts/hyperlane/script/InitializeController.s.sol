// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {console2} from "forge-std/console2.sol";
import {HYPERLANE_CONTROLLER, IHyperlaneController} from "@precompiles/IHyperlaneController.sol";
import {DeployAll} from "./DeployAll.s.sol";
import {Config, Core} from "./HyperlaneCreate3.sol";

/// @dev Initializes the HyperlaneController with the Hyperlane contracts of every chain. Run it on
///      Outbe only, one time, after TransferOwnership on every chain.
///
/// The HyperlaneController accepts the ownership of the ISM of each chain: on the other chains
/// through the Interchain Account. Those messages pay no fee: see ZeroFeeIcaHook.
///
/// A script cannot run a precompile: the call is a raw call, and the node runs it.
///
/// Env: the env of DeployAll.
contract InitializeController is DeployAll {
    error NotOutbe(uint256 chainId);

    function run() public override {
        uint256 deployerPk = vm.envUint("DEPLOYER_PK");
        address deployer = vm.addr(deployerPk);
        Config memory c = config(deployer);
        Core memory a = addresses(create3Factory(), saltVersion(), deployer);

        vm.startBroadcast(deployerPk);
        initializeController(a, c);
        vm.stopBroadcast();
        console2.log("=== InitializeController complete ===");
    }

    /// @dev Requires an active broadcast from the deployer of the HyperlaneController.
    function initializeController(Core memory a, Config memory c) public {
        if (!c.outbe) revert NotOutbe(block.chainid);
        (bool sent,) = HYPERLANE_CONTROLLER.call(initializeCall(a, c));
        _check(HYPERLANE_CONTROLLER, sent, "initialize");
    }

    /// @dev Each chain has the same contracts at the same addresses.
    function initializeCall(Core memory a, Config memory c) public pure returns (bytes memory) {
        uint256 count = c.domains.length;
        address[] memory isms = new address[](count);
        address[] memory hooks = new address[](count);
        address[] memory validatorAnnounces = new address[](count);
        address[] memory relays = new address[](count);
        for (uint256 i = 0; i < count; i++) {
            (isms[i], hooks[i], validatorAnnounces[i], relays[i]) =
            (a.ism, a.merkleTreeHook, a.validatorAnnounce, a.relay);
        }
        return abi.encodeCall(
            IHyperlaneController.initialize, (a.icaRouter, c.domains, isms, hooks, validatorAnnounces, relays)
        );
    }
}
