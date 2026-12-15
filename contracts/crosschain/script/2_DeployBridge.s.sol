// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Label} from "@shared/Create3Label.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {DeployScript} from "@shared/DeployScript.sol";
import {ERC7786Bridge} from "src/ERC7786Bridge.sol";
import {CrosschainCreate3} from "./CrosschainCreate3.sol";

/// @dev Deploys the {ERC7786Bridge} facade as a UUPS proxy via CREATE3, with one adapter as the active
///      gateway and the hub of each chain of `REMOTE_CHAIN_IDS`, this one included, at the local
///      CREATE3 address. A proxy that already exists is kept. DeployAll runs it.
contract DeployBridge is DeployScript {
    /// @dev `deployer` sends the factory call; `owner` owns the bridge.
    function deployBridge(
        address factory,
        string memory salt,
        address deployer,
        address owner,
        address gateway,
        uint256[] memory remoteChainIds,
        address localGateway
    ) public returns (address bridge) {
        bridge = Create3Label.predict(factory, deployer, CrosschainCreate3.BRIDGE, salt);
        if (bridge.code.length != 0) return bridge;
        bytes[] memory remotes = remoteBridges(bridge, remoteChainIds, localGateway != address(0));
        Create3Proxy.deploy(
            Create3Factory(factory),
            Create3Label.salt(CrosschainCreate3.BRIDGE, salt),
            address(new ERC7786Bridge()),
            abi.encodeCall(ERC7786Bridge.initialize, (owner, gateway, remotes, localGateway))
        );
    }

    /// @dev The hub of each chain of `remoteChainIds`, this one included, at `bridge` on that chain.
    function remoteBridges(address bridge, uint256[] memory remoteChainIds, bool includeLocal)
        public
        view
        returns (bytes[] memory remotes)
    {
        // Outbe can be omitted from REMOTE_CHAIN_IDS. The local gateway still needs its own hub.
        if (includeLocal) {
            for (uint256 i = 0; i < remoteChainIds.length; i++) {
                if (remoteChainIds[i] == block.chainid) includeLocal = false;
            }
        }
        remotes = new bytes[](remoteChainIds.length + (includeLocal ? 1 : 0));
        if (includeLocal) remotes[remoteChainIds.length] = InteroperableAddress.formatEvmV1(block.chainid, bridge);
        for (uint256 i = 0; i < remoteChainIds.length; i++) {
            remotes[i] = InteroperableAddress.formatEvmV1(remoteChainIds[i], bridge);
        }
    }
}
