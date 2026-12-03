// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {AddRemoteChainProposal} from "@shared/AddRemoteChainProposal.sol";
import {Create3Label} from "@shared/Create3Label.sol";
import {SALT_VERSION} from "@shared/SaltVersion.sol";
import {ERC7786Bridge} from "src/ERC7786Bridge.sol";
import {HyperlaneGatewayAdapter} from "src/adapters/HyperlaneGatewayAdapter.sol";
import {LayerZeroGatewayAdapter} from "src/adapters/LayerZeroGatewayAdapter.sol";
import {CrosschainCreate3} from "./CrosschainCreate3.sol";

/// @dev Adds a new remote chain to the hub and its adapters on the chains already deployed (see
///      AddRemoteChainProposal). The Hyperlane domain of a chain is its chain id.
///
/// Env: the AddRemoteChainProposal ones, `CREATE3_FACTORY_ADDRESS`, `CONTRACT_SALT` (default
///   `SALT_VERSION`), and `NEW_CHAIN_EID` where the LayerZero adapter is deployed.
contract AddRemoteChain is AddRemoteChainProposal {
    function _addRemoteChainCalls(address deployer, uint256 newChainId)
        internal
        view
        override
        returns (address[] memory proxies, bytes[] memory calls)
    {
        address bridge = _predict(deployer, CrosschainCreate3.BRIDGE);
        address hyperlane = _predict(deployer, CrosschainCreate3.HYPERLANE_ADAPTER);
        address layerZero = _predict(deployer, CrosschainCreate3.LAYER_ZERO_ADAPTER);
        proxies = new address[](3);
        calls = new bytes[](3);
        proxies[0] = bridge;
        calls[0] = abi.encodeCall(ERC7786Bridge.setRemoteBridge, (InteroperableAddress.formatEvmV1(newChainId, bridge)));
        proxies[1] = hyperlane;
        calls[1] = abi.encodeCall(
            HyperlaneGatewayAdapter.setRouterWithChain,
            // forge-lint: disable-next-line(unsafe-typecast) -- a Hyperlane domain is a uint32 chain id
            (uint32(newChainId), bytes32(uint256(uint160(hyperlane))), newChainId)
        );
        proxies[2] = layerZero;
        if (layerZero.code.length != 0) {
            calls[2] = abi.encodeCall(
                LayerZeroGatewayAdapter.setPeerWithChain,
                // forge-lint: disable-next-line(unsafe-typecast) -- a LayerZero eid is a uint32
                (uint32(_newChainEid()), bytes32(uint256(uint160(layerZero))), newChainId)
            );
        }
    }

    function _factory() internal view virtual returns (address) {
        return vm.envAddress("CREATE3_FACTORY_ADDRESS");
    }

    function _saltVersion() internal view virtual returns (string memory) {
        return vm.envOr("CONTRACT_SALT", SALT_VERSION);
    }

    function _newChainEid() internal view virtual returns (uint256) {
        return vm.envUint("NEW_CHAIN_EID");
    }

    function _predict(address deployer, string memory label) internal view returns (address) {
        return Create3Label.predict(_factory(), deployer, label, _saltVersion());
    }
}
