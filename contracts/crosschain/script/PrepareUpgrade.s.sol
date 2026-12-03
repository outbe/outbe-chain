// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";

import {Create3Label} from "@shared/Create3Label.sol";
import {SALT_VERSION} from "@shared/SaltVersion.sol";
import {UpgradeProposal} from "@shared/UpgradeProposal.sol";
import {ERC7786Bridge} from "src/ERC7786Bridge.sol";
import {HyperlaneGatewayAdapter} from "src/adapters/HyperlaneGatewayAdapter.sol";
import {LayerZeroGatewayAdapter} from "src/adapters/LayerZeroGatewayAdapter.sol";
import {CrosschainCreate3} from "./CrosschainCreate3.sol";

/// @dev Prepares an upgrade of the hub and of every adapter deployed on the chains of the stack
///      (see UpgradeProposal). Each implementation gets the immutables of the live proxy: the
///      mailbox or the LayerZero endpoint.
///
/// Env: the UpgradeProposal ones, `CREATE3_FACTORY_ADDRESS` and `CONTRACT_SALT` (default `SALT_VERSION`).
contract PrepareUpgrade is UpgradeProposal {
    function _proxies(address deployer) internal view override returns (address[] memory proxies) {
        string[3] memory labels =
            [CrosschainCreate3.BRIDGE, CrosschainCreate3.HYPERLANE_ADAPTER, CrosschainCreate3.LAYER_ZERO_ADAPTER];
        address factory = vm.envAddress("CREATE3_FACTORY_ADDRESS");
        string memory salt = vm.envOr("CONTRACT_SALT", SALT_VERSION);
        proxies = new address[](labels.length);
        for (uint256 i = 0; i < labels.length; i++) {
            proxies[i] = Create3Label.predict(factory, deployer, labels[i], salt);
        }
    }

    function _newImplementation(uint256 index, address proxy) internal override returns (address) {
        if (index == 0) return address(new ERC7786Bridge());
        if (index == 1) return address(new HyperlaneGatewayAdapter(address(HyperlaneGatewayAdapter(proxy).MAILBOX())));
        return address(new LayerZeroGatewayAdapter(address(LayerZeroGatewayAdapter(proxy).endpoint())));
    }

    function _deployerOwns(address proxy, address deployer) internal view override returns (bool) {
        return Ownable(proxy).owner() == deployer;
    }
}
