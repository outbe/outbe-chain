// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {Create3Factory} from "@shared/Create3Factory.sol";
import {DeployScript} from "@shared/DeployScript.sol";
import {Create3Label} from "@shared/Create3Label.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {LayerZeroGatewayAdapter} from "src/adapters/LayerZeroGatewayAdapter.sol";
import {OutbeLoopbackAdapter} from "src/adapters/OutbeLoopbackAdapter.sol";
import {HyperlaneGatewayAdapter} from "src/adapters/HyperlaneGatewayAdapter.sol";
import {CrosschainCreate3} from "./CrosschainCreate3.sol";

/// @dev Deploys the gateway adapters as UUPS proxies via CREATE3, each with its owner and the adapters
///      of the chains of `REMOTE_CHAIN_IDS`, this one included. A proxy that already exists is kept.
///      DeployAll runs it.
contract DeployAdapters is DeployScript {
    error RemoteEidsMismatch(uint256 remoteEids, uint256 remoteChainIds);

    /// @dev `deployer` sends the factory call; `owner` owns the adapter and is its OApp delegate.
    function deployLayerZeroAdapter(
        address factory,
        string memory salt,
        address deployer,
        address owner,
        address lzEndpoint,
        uint256[] memory remoteChainIds,
        uint256[] memory remoteEids
    ) public returns (address adapter) {
        adapter = Create3Label.predict(factory, deployer, CrosschainCreate3.LAYER_ZERO_ADAPTER, salt);
        if (adapter.code.length != 0) return adapter;
        LayerZeroGatewayAdapter.RemotePeer[] memory peers = layerZeroPeers(adapter, remoteChainIds, remoteEids);
        Create3Proxy.deploy(
            Create3Factory(factory),
            Create3Label.salt(CrosschainCreate3.LAYER_ZERO_ADAPTER, salt),
            address(new LayerZeroGatewayAdapter(lzEndpoint)),
            abi.encodeCall(LayerZeroGatewayAdapter.initialize, (owner, peers))
        );
    }

    /// @dev `deployer` sends the factory call; `owner` owns the adapter.
    function deployHyperlaneAdapter(
        address factory,
        string memory salt,
        address deployer,
        address owner,
        address mailbox,
        uint256[] memory remoteChainIds
    ) public returns (address adapter) {
        adapter = Create3Label.predict(factory, deployer, CrosschainCreate3.HYPERLANE_ADAPTER, salt);
        if (adapter.code.length != 0) return adapter;
        HyperlaneGatewayAdapter.RemoteRouter[] memory routers = hyperlaneRouters(adapter, remoteChainIds);
        Create3Proxy.deploy(
            Create3Factory(factory),
            Create3Label.salt(CrosschainCreate3.HYPERLANE_ADAPTER, salt),
            address(new HyperlaneGatewayAdapter(mailbox)),
            abi.encodeCall(HyperlaneGatewayAdapter.initialize, (owner, routers))
        );
    }

    /// @dev Bind the adapter to the predicted hub before deploying the hub proxy.
    function deployLoopbackAdapter(address factory, string memory salt, address deployer, address owner)
        public
        returns (address adapter)
    {
        adapter = Create3Label.predict(factory, deployer, CrosschainCreate3.LOOPBACK_ADAPTER, salt);
        if (adapter.code.length != 0) return adapter;
        address hub = Create3Label.predict(factory, deployer, CrosschainCreate3.BRIDGE, salt);
        Create3Proxy.deploy(
            Create3Factory(factory),
            Create3Label.salt(CrosschainCreate3.LOOPBACK_ADAPTER, salt),
            address(new OutbeLoopbackAdapter(hub)),
            abi.encodeCall(OutbeLoopbackAdapter.initialize, (owner))
        );
    }

    /// @dev The LayerZero peer of each chain of `remoteChainIds`, with the eid at the same index of
    ///      `remoteEids`.
    function layerZeroPeers(address adapter, uint256[] memory remoteChainIds, uint256[] memory remoteEids)
        public
        pure
        returns (LayerZeroGatewayAdapter.RemotePeer[] memory peers)
    {
        if (remoteEids.length != remoteChainIds.length) {
            revert RemoteEidsMismatch(remoteEids.length, remoteChainIds.length);
        }
        peers = new LayerZeroGatewayAdapter.RemotePeer[](remoteChainIds.length);
        for (uint256 i = 0; i < remoteChainIds.length; i++) {
            // forge-lint: disable-next-line(unsafe-typecast) -- a LayerZero eid is a uint32
            peers[i] = LayerZeroGatewayAdapter.RemotePeer(uint32(remoteEids[i]), _bytes32(adapter), remoteChainIds[i]);
        }
    }

    /// @dev The Hyperlane router of each chain of `remoteChainIds`, this one included; its domain is
    ///      its chain id.
    function hyperlaneRouters(address adapter, uint256[] memory remoteChainIds)
        public
        pure
        returns (HyperlaneGatewayAdapter.RemoteRouter[] memory routers)
    {
        routers = new HyperlaneGatewayAdapter.RemoteRouter[](remoteChainIds.length);
        for (uint256 i = 0; i < remoteChainIds.length; i++) {
            uint256 chainId = remoteChainIds[i];
            routers[i] = HyperlaneGatewayAdapter.RemoteRouter(_domain(chainId), _bytes32(adapter), chainId);
        }
    }

    function _bytes32(address account) internal pure returns (bytes32) {
        return bytes32(uint256(uint160(account)));
    }
}
