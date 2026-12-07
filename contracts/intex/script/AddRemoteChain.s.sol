// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {AddRemoteChainProposal} from "@shared/AddRemoteChainProposal.sol";
import {IntexNFT1155Router} from "@contracts/shared/IntexNFT1155Router.sol";
import {IntexScript} from "./IntexScript.sol";

/// @dev Adds a new remote chain to the IntexNFT1155Router on the chains already deployed (see
///      AddRemoteChainProposal). The intex target registry changes by its own vote.
///
/// Env: the AddRemoteChainProposal ones, `CREATE3_FACTORY_ADDRESS` and `CONTRACT_SALT`.
contract AddRemoteChain is IntexScript, AddRemoteChainProposal {
    function _addRemoteChainCalls(address deployer, uint256 newChainId)
        internal
        view
        override
        returns (address[] memory proxies, bytes[] memory calls)
    {
        address router = addresses(create3Factory(), saltVersion(), deployer).intexNFT1155Router;
        proxies = new address[](1);
        calls = new bytes[](1);
        proxies[0] = router;
        calls[0] = abi.encodeCall(
            IntexNFT1155Router.setRemoteRouter,
            // forge-lint: disable-next-line(unsafe-typecast) -- setRemoteRouter checks the chain id
            (uint32(newChainId), InteroperableAddress.formatEvmV1(newChainId, router))
        );
    }
}
