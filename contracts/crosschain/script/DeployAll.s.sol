// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {console2} from "forge-std/console2.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {Create3Label} from "@shared/Create3Label.sol";
import {DeployScript} from "@shared/DeployScript.sol";
import {OutbeAdapter} from "src/adapters/OutbeAdapter.sol";
import {ERC7786Bridge} from "src/ERC7786Bridge.sol";
import {HyperlaneGatewayAdapter} from "src/adapters/HyperlaneGatewayAdapter.sol";
import {LayerZeroGatewayAdapter} from "src/adapters/LayerZeroGatewayAdapter.sol";
import {DeployAdapters} from "./1_DeployAdapters.s.sol";
import {DeployBridge} from "./2_DeployBridge.s.sol";
import {CrosschainCreate3} from "./CrosschainCreate3.sol";

interface IEndpointDelegates {
    function delegates(address oapp) external view returns (address);
}

/// @dev Deploys the hub on one chain, then reads every owner and remote back:
///   1. OutbeAdapter on Outbe and external adapters for configured endpoints,
///      with the adapters of the chains of `REMOTE_CHAIN_IDS`, this one included (Outbe is its own target)
///   2. Bridge, with the active gateway and the hubs of the same chains
/// The owner of each contract, and the LayerZero OApp delegate, is governance (see DeployScript), or the
/// deployer with `KEEP_DEPLOYER_AS_OWNER`. The remote addresses equal the local CREATE3 addresses,
/// so they are known before the other chains are deployed. A proxy that already exists is kept,
/// and a re-run only checks. This script does not deploy the CREATE3 factory.
///
/// Required env: `DEPLOYER_PK`, `CREATE3_FACTORY_ADDRESS`, `OUTBE_CHAIN_ID`, at least one of
///   `LZ_ENDPOINT` / `HYPERLANE_MAILBOX`, `REMOTE_CHAIN_IDS` (csv) on a chain other than Outbe, and
///   `OUTBE_RPC_URL` there unless `KEEP_DEPLOYER_AS_OWNER` is true.
/// Optional: `ACTIVE_GATEWAY` ("lz" | "hyperlane"), `REMOTE_EIDS` (csv, parallel) for LayerZero,
///   `KEEP_DEPLOYER_AS_OWNER`, `CONTRACT_SALT` (blank or unset: `SALT_VERSION`).
contract DeployAll is DeployScript, DeployAdapters, DeployBridge {
    struct Config {
        bool deployOutbe;
        address owner;
        address lzEndpoint;
        address mailbox;
        string active;
        uint256[] remoteChainIds;
        uint256[] remoteEids;
    }

    error NoGateway();
    error GatewayNotDeployed(string gateway);
    error UnknownGateway(string gateway);

    struct Hub {
        address bridge;
        address lz;
        address hl;
        address outbeAdapter;
        address gateway;
    }

    function run() public virtual {
        uint256 deployerPk = vm.envUint("DEPLOYER_PK");
        address deployer = vm.addr(deployerPk);
        // Read before the broadcast: off Outbe the governance account comes from the Outbe node.
        Config memory c = config(deployer);
        string memory salt = saltVersion();
        address factory = create3Factory();
        console2.log("Salt:", salt);

        vm.startBroadcast(deployerPk);
        Hub memory hub = deployHub(factory, salt, deployer, c);
        vm.stopBroadcast();

        checkHub(hub, c);
        logAddresses(hub);
        console2.log("=== DeployAll complete ===");
    }

    function config(address deployer) public returns (Config memory c) {
        c.remoteChainIds = vm.envOr("REMOTE_CHAIN_IDS", ",", new uint256[](0));
        _requireDeclaredChain(c.remoteChainIds);
        c.deployOutbe = onOutbe();
        c.owner = vm.envOr("KEEP_DEPLOYER_AS_OWNER", false) ? deployer : governanceOwner();
        c.lzEndpoint = vm.envOr("LZ_ENDPOINT", address(0));
        c.mailbox = vm.envOr("HYPERLANE_MAILBOX", address(0));
        if (c.lzEndpoint == address(0) && c.mailbox == address(0)) revert NoGateway();
        c.active = vm.envOr("ACTIVE_GATEWAY", string(""));
        if (c.lzEndpoint != address(0)) c.remoteEids = vm.envOr("REMOTE_EIDS", ",", new uint256[](0));
    }

    /// @dev Requires an active broadcast from `deployer`.
    function deployHub(address factory, string memory salt, address deployer, Config memory c)
        public
        returns (Hub memory hub)
    {
        if (c.lzEndpoint != address(0)) {
            hub.lz = deployLayerZeroAdapter(
                factory, salt, deployer, c.owner, c.lzEndpoint, c.remoteChainIds, c.remoteEids
            );
        }
        if (c.mailbox != address(0)) {
            hub.hl = deployHyperlaneAdapter(factory, salt, deployer, c.owner, c.mailbox, c.remoteChainIds);
        }
        if (c.deployOutbe) hub.outbeAdapter = deployOutbeAdapter(factory, salt, deployer, c.owner);
        hub.gateway = _pickGateway(c.active, hub.lz, hub.hl);
        hub.bridge = deployBridge(factory, salt, deployer, c.owner, hub.gateway, c.remoteChainIds, hub.outbeAdapter);
        console2.log("active gateway:", hub.gateway);
    }

    /// @dev Every proxy of the hub at its CREATE3 address, deployed or not; the gateway is unknown.
    function addresses(address factory, string memory salt, address deployer) public view returns (Hub memory hub) {
        hub.bridge = Create3Label.predict(factory, deployer, CrosschainCreate3.BRIDGE, salt);
        hub.outbeAdapter = Create3Label.predict(factory, deployer, CrosschainCreate3.OUTBE_ADAPTER, salt);
        hub.hl = Create3Label.predict(factory, deployer, CrosschainCreate3.HYPERLANE_ADAPTER, salt);
        hub.lz = Create3Label.predict(factory, deployer, CrosschainCreate3.LAYER_ZERO_ADAPTER, salt);
    }

    /// @dev Prints the bridge and each adapter that `hub` holds.
    function logAddresses(Hub memory hub) public pure {
        _logAddress("BRIDGE_ADDRESS", hub.bridge);
        if (hub.outbeAdapter != address(0)) _logAddress("OUTBE_ADAPTER_ADDRESS", hub.outbeAdapter);
        if (hub.hl != address(0)) _logAddress("HYPERLANE_GATEWAY_ADAPTER_ADDRESS", hub.hl);
        if (hub.lz != address(0)) _logAddress("LAYER_ZERO_GATEWAY_ADAPTER_ADDRESS", hub.lz);
    }

    /// @dev Reverts unless every contract of `hub` holds the owner, endpoint, gateway and remotes `c` asks for.
    function checkHub(Hub memory hub, Config memory c) public view {
        ERC7786Bridge bridge = ERC7786Bridge(hub.bridge);
        _check(hub.bridge, bridge.owner() == c.owner, "owner");
        _check(hub.bridge, bridge.getGateway() == hub.gateway, "gateway");
        if (c.deployOutbe) {
            _check(hub.bridge, bridge.getGateway(block.chainid) == hub.outbeAdapter, "outbeAdapter");
            _check(hub.outbeAdapter, OutbeAdapter(hub.outbeAdapter).HUB() == hub.bridge, "HUB");
            _check(hub.outbeAdapter, Ownable(hub.outbeAdapter).owner() == c.owner, "owner");
            bytes memory local = InteroperableAddress.formatEvmV1(block.chainid, hub.bridge);
            _check(hub.bridge, keccak256(bridge.remoteBridge(local)) == keccak256(local), "local hub");
        }
        if (hub.lz != address(0)) {
            _check(hub.lz, Ownable(hub.lz).owner() == c.owner, "owner");
            address endpoint = address(LayerZeroGatewayAdapter(hub.lz).endpoint());
            _check(hub.lz, endpoint == c.lzEndpoint, "endpoint");
            _check(hub.lz, IEndpointDelegates(endpoint).delegates(hub.lz) == c.owner, "delegate");
        }
        if (hub.hl != address(0)) {
            _check(hub.hl, Ownable(hub.hl).owner() == c.owner, "owner");
            _check(hub.hl, address(HyperlaneGatewayAdapter(hub.hl).MAILBOX()) == c.mailbox, "MAILBOX");
        }
        for (uint256 i = 0; i < c.remoteChainIds.length; i++) {
            uint256 chainId = c.remoteChainIds[i];
            bytes memory remote = bridge.remoteBridge(InteroperableAddress.formatEvmV1(chainId));
            bytes memory expected = InteroperableAddress.formatEvmV1(chainId, hub.bridge);
            _check(hub.bridge, keccak256(remote) == keccak256(expected), "remoteBridge");
            if (hub.hl != address(0)) {
                HyperlaneGatewayAdapter hl = HyperlaneGatewayAdapter(hub.hl);
                // forge-lint: disable-next-line(unsafe-typecast) -- the adapter took this domain at initialize
                _check(hub.hl, hl.routers(uint32(chainId)) == _bytes32(hub.hl), "router");
            }
            if (hub.lz != address(0)) {
                LayerZeroGatewayAdapter lz = LayerZeroGatewayAdapter(hub.lz);
                _check(hub.lz, lz.peers(lz.chainIdToEid(chainId)) == _bytes32(hub.lz), "peer");
            }
        }
    }

    function _pickGateway(string memory active, address lz, address hl) internal pure returns (address) {
        bytes32 a = keccak256(bytes(active));
        if (a == keccak256("hyperlane")) {
            if (hl == address(0)) revert GatewayNotDeployed(active);
            return hl;
        }
        if (a == keccak256("lz")) {
            if (lz == address(0)) revert GatewayNotDeployed(active);
            return lz;
        }
        if (a != keccak256("")) revert UnknownGateway(active);
        return lz != address(0) ? lz : hl; // default: prefer LayerZero, else Hyperlane
    }
}
