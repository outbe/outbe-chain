// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {console2} from "forge-std/console2.sol";
import {HYPERLANE_CONTROLLER, IHyperlaneController} from "@precompiles/IHyperlaneController.sol";
import {DeployAll} from "./DeployAll.s.sol";
import {Config, Core} from "./HyperlaneCreate3.sol";

/// @dev Prints the call that initializes the HyperlaneController with the Hyperlane contracts of
///      every chain. Send the call on Outbe only, one time, after TransferOwnership on every chain.
///
/// The HyperlaneController accepts the ownership of the ISM of each chain: on the other chains
/// through the Interchain Account. Those messages pay no fee: see ZeroFeeIcaHook.
///
/// The script does not send the call. forge runs a script on its own EVM first, and that EVM
/// cannot run a precompile: the call fails there, and forge sends nothing. `cast send` sends the
/// printed call data to the node: see the task `initialize-controller`.
///
/// Env: the env of DeployAll.
contract InitializeControllerCall is DeployAll {
    error NotOutbe(uint256 chainId);

    function run() public view override {
        address deployer = vm.addr(vm.envUint("DEPLOYER_PK"));
        Config memory c = config(deployer);
        Core memory a = addresses(create3Factory(), saltVersion(), deployer);

        _logAddress("HYPERLANE_CONTROLLER_ADDRESS", HYPERLANE_CONTROLLER);
        console2.log("HYPERLANE_CONTROLLER_INITIALIZE_CALL=%s", vm.toString(initializeCall(a, c)));
    }

    /// @dev The call data of `initialize`. Each chain has the same contracts at the same addresses.
    function initializeCall(Core memory a, Config memory c) public view returns (bytes memory) {
        if (!c.outbe) revert NotOutbe(block.chainid);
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
