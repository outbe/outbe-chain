// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {Script} from "forge-std/Script.sol";
import {console2} from "forge-std/console2.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {ERC7786Bridge} from "src/ERC7786Bridge.sol";
import {SALT_VERSION} from "@shared/SaltVersion.sol";

/// @dev Deploys the {ERC7786Bridge} facade as a UUPS proxy via CREATE3, with one adapter as the active
///      gateway and the hub of each other chain of `REMOTE_CHAIN_IDS`, which shares the local CREATE3
///      address. The script derives the adapter address deterministically (CREATE3), so the bridge
///      does not depend on the adapter script's output. A proxy that already exists is kept. The
///      deployer owns what `run()` deploys.
///
/// Required env: `DEPLOYER_PK`, `CONTRACT_SALT` (default `SALT_VERSION`), `CREATE3_FACTORY_ADDRESS`.
/// Optional: `ACTIVE_GATEWAY` ("lz" | "hyperlane", default "lz"), `REMOTE_CHAIN_IDS` (csv).
contract DeployBridge is Script {
    function run() public virtual {
        uint256 deployerPk = vm.envUint("DEPLOYER_PK");
        string memory salt = vm.envOr("CONTRACT_SALT", SALT_VERSION);
        address factory = vm.envAddress("CREATE3_FACTORY_ADDRESS");
        string memory active = vm.envOr("ACTIVE_GATEWAY", string(""));
        if (bytes(active).length == 0) active = "lz";
        address deployer = vm.addr(deployerPk);
        address gateway = adapterAddress(factory, salt, deployer, active);
        uint256[] memory remoteChainIds = vm.envOr("REMOTE_CHAIN_IDS", ",", new uint256[](0));

        vm.startBroadcast(deployerPk);
        address bridge = deployBridge(factory, salt, deployer, deployer, gateway, remoteChainIds);
        vm.stopBroadcast();

        console2.log("active gateway:", gateway);
        console2.log("ERC7786Bridge:", bridge);
    }

    /// @dev `deployer` sends the factory call; `owner` owns the bridge.
    function deployBridge(
        address factory,
        string memory salt,
        address deployer,
        address owner,
        address gateway,
        uint256[] memory remoteChainIds
    ) public returns (address bridge) {
        bridge = Create3Factory(factory).predict(deployer, keccak256(abi.encodePacked("ERC7786Bridge", salt)));
        if (bridge.code.length != 0) return bridge;
        Create3Proxy.deploy(
            Create3Factory(factory),
            keccak256(abi.encodePacked("ERC7786Bridge", salt)),
            address(new ERC7786Bridge()),
            abi.encodeCall(ERC7786Bridge.initialize, (owner, gateway, remoteBridges(bridge, remoteChainIds)))
        );
    }

    /// @dev The hub of each chain of `remoteChainIds` but this one, at `bridge` on that chain.
    function remoteBridges(address bridge, uint256[] memory remoteChainIds)
        public
        view
        returns (bytes[] memory remotes)
    {
        uint256 count;
        for (uint256 i = 0; i < remoteChainIds.length; i++) {
            if (remoteChainIds[i] != block.chainid) count++;
        }
        remotes = new bytes[](count);
        count = 0;
        for (uint256 i = 0; i < remoteChainIds.length; i++) {
            if (remoteChainIds[i] == block.chainid) continue;
            remotes[count++] = InteroperableAddress.formatEvmV1(remoteChainIds[i], bridge);
        }
    }

    /// @dev Deterministic CREATE3 address of the adapter selected by `active` ("hyperlane" or "lz").
    function adapterAddress(address factory, string memory salt, address deployer, string memory active)
        public
        view
        returns (address)
    {
        bytes32 gateway = keccak256(bytes(active));
        require(
            gateway == keccak256("lz") || gateway == keccak256("hyperlane"), "ACTIVE_GATEWAY must be lz or hyperlane"
        );
        string memory label = gateway == keccak256("hyperlane") ? "HyperlaneGatewayAdapter" : "LayerZeroGatewayAdapter";
        return Create3Factory(factory).predict(deployer, keccak256(abi.encodePacked(label, salt)));
    }
}
