// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";

import {Create3Label} from "@shared/Create3Label.sol";
import {UpgradeProposal} from "@shared/UpgradeProposal.sol";
import {ERC7786Bridge} from "src/ERC7786Bridge.sol";
import {OutbeLoopbackAdapter} from "src/adapters/OutbeLoopbackAdapter.sol";
import {HyperlaneGatewayAdapter} from "src/adapters/HyperlaneGatewayAdapter.sol";
import {LayerZeroGatewayAdapter} from "src/adapters/LayerZeroGatewayAdapter.sol";
import {CrosschainCreate3} from "./CrosschainCreate3.sol";

/// @dev Prepares an upgrade of the hub and of every adapter deployed on the chains of the stack
///      (see UpgradeProposal). Each implementation gets the immutables of the live proxy: the
///      mailbox, LayerZero endpoint or local hub.
///
/// Env: the UpgradeProposal and DeployScript ones.
contract PrepareUpgrade is UpgradeProposal {
    function _proxies(address deployer) internal view override returns (address[] memory proxies) {
        string[4] memory labels = [
            CrosschainCreate3.BRIDGE,
            CrosschainCreate3.HYPERLANE_ADAPTER,
            CrosschainCreate3.LAYER_ZERO_ADAPTER,
            CrosschainCreate3.LOOPBACK_ADAPTER
        ];
        address factory = create3Factory();
        string memory salt = saltVersion();
        proxies = new address[](labels.length);
        for (uint256 i = 0; i < labels.length; i++) {
            proxies[i] = Create3Label.predict(factory, deployer, labels[i], salt);
        }
    }

    function _newImplementation(uint256 index, address proxy) internal override returns (address) {
        if (index == 0) return address(new ERC7786Bridge());
        if (index == 1) return address(new HyperlaneGatewayAdapter(address(HyperlaneGatewayAdapter(proxy).MAILBOX())));
        if (index == 3) return address(new OutbeLoopbackAdapter(OutbeLoopbackAdapter(proxy).HUB()));
        return address(new LayerZeroGatewayAdapter(address(LayerZeroGatewayAdapter(proxy).endpoint())));
    }

    function _deployerOwns(address proxy, address deployer) internal view override returns (bool) {
        return Ownable(proxy).owner() == deployer;
    }
}
