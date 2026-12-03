// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {console2} from "forge-std/console2.sol";

import {Create3Factory} from "@shared/Create3Factory.sol";
import {SALT_VERSION} from "@shared/SaltVersion.sol";
import {VoteProposal} from "@shared/VoteProposal.sol";

/// @dev Prints the vote that switches the bridge's active gateway, i.e. the cross-chain protocol
///      (LayerZero <-> Hyperlane), on every listed chain: `bridge.setGateway` as an upgrade to the
///      bridge's current implementation. The
///      target adapter must already be deployed. Applications keep talking to the same bridge.
///      Messages in flight through the previous adapter are dropped on arrival and must be sent
///      again through the new gateway.
///
/// Env: `DEPLOYER_ADDRESS` (fixes the CREATE3 addresses), `CONTRACT_SALT` (default SALT_VERSION),
///   `CREATE3_FACTORY_ADDRESS`, `ACTIVE_GATEWAY` ("lz" | "hyperlane"), `EXECUTION_DELAY_BLOCKS`, and
///   `RPC_URLS` (comma-separated; unset means the `--rpc-url` chain only).
contract SwitchGateway is VoteProposal {
    function run() public {
        string[] memory rpcs = vm.envOr("RPC_URLS", ",", new string[](0));
        if (rpcs.length == 0) {
            switchGateway();
        } else {
            for (uint256 i = 0; i < rpcs.length; i++) {
                vm.createSelectFork(rpcs[i]);
                switchGateway();
            }
        }
        console2.log(string.concat("upgradeContracts payload: ", proposal()));
    }

    /// @dev Records the switch of the current chain.
    function switchGateway() public {
        address deployer = vm.envAddress("DEPLOYER_ADDRESS");
        bytes32 gateway = keccak256(bytes(vm.envString("ACTIVE_GATEWAY")));
        require(
            gateway == keccak256("lz") || gateway == keccak256("hyperlane"), "ACTIVE_GATEWAY must be lz or hyperlane"
        );
        string memory label = gateway == keccak256("hyperlane") ? "HyperlaneGatewayAdapter" : "LayerZeroGatewayAdapter";
        address adapter = _compute(deployer, label);
        require(adapter.code.length != 0, "the adapter is not deployed on this chain");
        address bridge = _compute(deployer, "ERC7786Bridge");
        require(bridge.code.length != 0, "the bridge is not deployed on this chain");
        bytes memory call = abi.encodeWithSelector(bytes4(keccak256("setGateway(address)")), adapter);
        _recordOwnerCall(deployer, bridge, call);
    }

    function _compute(address deployer, string memory label) internal view returns (address) {
        string memory salt = vm.envOr("CONTRACT_SALT", SALT_VERSION);
        return Create3Factory(vm.envAddress("CREATE3_FACTORY_ADDRESS"))
            .predict(deployer, keccak256(abi.encodePacked(label, salt)));
    }
}
