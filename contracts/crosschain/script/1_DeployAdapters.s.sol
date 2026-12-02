// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {Script} from "forge-std/Script.sol";
import {console2} from "forge-std/console2.sol";

import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {LayerZeroGatewayAdapter} from "src/adapters/LayerZeroGatewayAdapter.sol";
import {HyperlaneGatewayAdapter} from "src/adapters/HyperlaneGatewayAdapter.sol";
import {SALT_VERSION} from "@shared/SaltVersion.sol";

/// @dev Deploys the gateway adapters as UUPS proxies via CREATE3 (same address on every chain), each
///      with its owner and the adapters of the other chains of `REMOTE_CHAIN_IDS`: an adapter of
///      another chain shares the local CREATE3 address, and a Hyperlane domain is the chain id.
///      `run()` deploys each adapter only if its endpoint env is set:
///      - LayerZero when `LZ_ENDPOINT` is present, with `REMOTE_EIDS` parallel to `REMOTE_CHAIN_IDS`.
///      - Hyperlane when `HYPERLANE_MAILBOX` is present.
///      A proxy that already exists is kept. The deployer owns what `run()` deploys.
///
/// Required env: `DEPLOYER_PK`, `CONTRACT_SALT` (default `SALT_VERSION`), `CREATE3_FACTORY_ADDRESS`, and at least one of
/// `LZ_ENDPOINT` / `HYPERLANE_MAILBOX`. Optional: `REMOTE_CHAIN_IDS`, `REMOTE_EIDS` (csv).
contract DeployAdapters is Script {
    function run() public virtual {
        uint256 deployerPk = vm.envUint("DEPLOYER_PK");
        string memory salt = vm.envOr("CONTRACT_SALT", SALT_VERSION);
        address factory = vm.envAddress("CREATE3_FACTORY_ADDRESS");
        address deployer = vm.addr(deployerPk);
        address lzEndpoint = vm.envOr("LZ_ENDPOINT", address(0));
        address mailbox = vm.envOr("HYPERLANE_MAILBOX", address(0));
        require(lzEndpoint != address(0) || mailbox != address(0), "set LZ_ENDPOINT and/or HYPERLANE_MAILBOX");
        uint256[] memory remoteChainIds = vm.envOr("REMOTE_CHAIN_IDS", ",", new uint256[](0));

        vm.startBroadcast(deployerPk);
        if (lzEndpoint != address(0)) {
            uint256[] memory eids = vm.envOr("REMOTE_EIDS", ",", new uint256[](0));
            address lz = deployLayerZeroAdapter(factory, salt, deployer, deployer, lzEndpoint, remoteChainIds, eids);
            console2.log("LayerZeroGatewayAdapter:", lz);
        }
        if (mailbox != address(0)) {
            address hl = deployHyperlaneAdapter(factory, salt, deployer, deployer, mailbox, remoteChainIds);
            console2.log("HyperlaneGatewayAdapter:", hl);
        }
        vm.stopBroadcast();
    }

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
        adapter = _adapter(factory, salt, deployer, "LayerZeroGatewayAdapter");
        if (adapter.code.length != 0) return adapter;
        LayerZeroGatewayAdapter.RemotePeer[] memory peers = layerZeroPeers(adapter, remoteChainIds, remoteEids);
        Create3Proxy.deploy(
            Create3Factory(factory),
            keccak256(abi.encodePacked("LayerZeroGatewayAdapter", salt)),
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
        adapter = _adapter(factory, salt, deployer, "HyperlaneGatewayAdapter");
        if (adapter.code.length != 0) return adapter;
        HyperlaneGatewayAdapter.RemoteRouter[] memory routers = hyperlaneRouters(adapter, remoteChainIds);
        Create3Proxy.deploy(
            Create3Factory(factory),
            keccak256(abi.encodePacked("HyperlaneGatewayAdapter", salt)),
            address(new HyperlaneGatewayAdapter(mailbox)),
            abi.encodeCall(HyperlaneGatewayAdapter.initialize, (owner, routers))
        );
    }

    /// @dev The LayerZero peer of each chain of `remoteChainIds` but this one, with the eid at the
    ///      same index of `remoteEids`.
    function layerZeroPeers(address adapter, uint256[] memory remoteChainIds, uint256[] memory remoteEids)
        public
        view
        returns (LayerZeroGatewayAdapter.RemotePeer[] memory peers)
    {
        require(remoteEids.length == remoteChainIds.length, "REMOTE_EIDS/REMOTE_CHAIN_IDS length mismatch");
        peers = new LayerZeroGatewayAdapter.RemotePeer[](_others(remoteChainIds));
        uint256 n;
        for (uint256 i = 0; i < remoteChainIds.length; i++) {
            if (remoteChainIds[i] == block.chainid) continue;
            // forge-lint: disable-next-line(unsafe-typecast) -- a LayerZero eid is a uint32
            peers[n++] = LayerZeroGatewayAdapter.RemotePeer(uint32(remoteEids[i]), _bytes32(adapter), remoteChainIds[i]);
        }
    }

    /// @dev The Hyperlane router of each chain of `remoteChainIds` but this one; its domain is its chain id.
    function hyperlaneRouters(address adapter, uint256[] memory remoteChainIds)
        public
        view
        returns (HyperlaneGatewayAdapter.RemoteRouter[] memory routers)
    {
        routers = new HyperlaneGatewayAdapter.RemoteRouter[](_others(remoteChainIds));
        uint256 n;
        for (uint256 i = 0; i < remoteChainIds.length; i++) {
            uint256 chainId = remoteChainIds[i];
            if (chainId == block.chainid) continue;
            require(chainId <= type(uint32).max, "a Hyperlane domain is a uint32 chain id");
            // forge-lint: disable-next-line(unsafe-typecast) -- checked above to fit uint32
            routers[n++] = HyperlaneGatewayAdapter.RemoteRouter(uint32(chainId), _bytes32(adapter), chainId);
        }
    }

    function _adapter(address factory, string memory salt, address deployer, string memory label)
        internal
        view
        returns (address)
    {
        return Create3Factory(factory).predict(deployer, keccak256(abi.encodePacked(label, salt)));
    }

    function _others(uint256[] memory chainIds) internal view returns (uint256 count) {
        for (uint256 i = 0; i < chainIds.length; i++) {
            if (chainIds[i] != block.chainid) count++;
        }
    }

    function _bytes32(address account) internal pure returns (bytes32) {
        return bytes32(uint256(uint160(account)));
    }
}
