// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";
import {IntexNFT1155Router} from "@contracts/shared/IntexNFT1155Router.sol";
import {RemoteRouter} from "@contracts/shared/interfaces/IIntexNFT1155Router.sol";
import {IntexCreate3} from "./IntexCreate3.sol";
import {IntexScript} from "./IntexScript.sol";

/// @dev Deploys IntexNFT1155Router, owned by `owner`, paired with the router at the same
///      CREATE3 address on every other chain of `REMOTE_CHAIN_IDS`. A proxy that already exists is
///      kept. DeployAll runs it.
contract DeployIntexNFT1155Router is IntexScript {
    /// @dev Requires an active broadcast from the deployer of `s`; `owner` owns the proxy.
    function deployIntexNFT1155Router(
        address owner,
        IntexCreate3.Stack memory s,
        address bridge,
        uint256[] memory remoteChainIds
    ) public {
        if (s.intexNFT1155Router.code.length != 0) return;
        _deployProxy(
            IntexCreate3.INTEX_NFT1155_ROUTER,
            s.intexNFT1155Router,
            address(new IntexNFT1155Router(s.intexNFT1155, bridge)),
            abi.encodeCall(IntexNFT1155Router.initialize, (owner, remoteRouters(s, remoteChainIds)))
        );
    }

    /// @dev The router at the same address on each other chain.
    function remoteRouters(IntexCreate3.Stack memory s, uint256[] memory remoteChainIds)
        public
        view
        returns (RemoteRouter[] memory routers)
    {
        uint256 n;
        for (uint256 i = 0; i < remoteChainIds.length; i++) {
            if (remoteChainIds[i] != block.chainid) n++;
        }
        routers = new RemoteRouter[](n);
        n = 0;
        for (uint256 i = 0; i < remoteChainIds.length; i++) {
            if (remoteChainIds[i] == block.chainid) continue;
            routers[n++] = RemoteRouter({
                chainId: _domain(remoteChainIds[i]),
                interop: InteroperableAddress.formatEvmV1(remoteChainIds[i], s.intexNFT1155Router)
            });
        }
    }
}
