// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {console2} from "forge-std/console2.sol";
import {VoteProposal} from "@shared/VoteProposal.sol";

/// @dev Prints the vote that adds a new remote chain to the chains a project is already deployed on:
///      the owner calls that set the new chain's remote router or peer on each of them, each an
///      upgrade to the proxy's current implementation. The new
///      chain runs the same deploy, with the same deployer and salt, so its addresses are known.
///      Env: `NEW_CHAIN_ID`, `DEPLOYER_ADDRESS` (fixes the CREATE3 addresses), `RPC_URLS` (the
///      chains already deployed, RPC URLs or `rpc_endpoints` aliases, comma-separated) and
///      `EXECUTION_DELAY_BLOCKS`.
abstract contract AddRemoteChainProposal is VoteProposal {
    error NewChainListed(uint256 chainId);
    error ChainIdTooLarge(uint256 chainId);

    /// @dev The owner calls that set `newChainId` on the current chain, each with its proxy. A proxy
    ///      without code on this chain is skipped.
    function _addRemoteChainCalls(address deployer, uint256 newChainId)
        internal
        view
        virtual
        returns (address[] memory proxies, bytes[] memory calls);

    function run() external {
        uint256 newChainId = vm.envUint("NEW_CHAIN_ID");
        address deployer = vm.envAddress("DEPLOYER_ADDRESS");
        string[] memory rpcs = vm.envString("RPC_URLS", ",");
        for (uint256 i = 0; i < rpcs.length; i++) {
            vm.createSelectFork(rpcs[i]);
            addRemoteChain(deployer, newChainId);
        }
        console2.log(string.concat("upgradeContracts payload: ", proposal()));
    }

    /// @dev Records the calls of the current chain.
    function addRemoteChain(address deployer, uint256 newChainId) public {
        if (newChainId > type(uint32).max) revert ChainIdTooLarge(newChainId);
        if (block.chainid == newChainId) revert NewChainListed(newChainId);
        (address[] memory proxies, bytes[] memory calls) = _addRemoteChainCalls(deployer, newChainId);
        for (uint256 i = 0; i < proxies.length; i++) {
            if (proxies[i].code.length != 0) _recordOwnerCall(deployer, proxies[i], calls[i]);
        }
    }
}
