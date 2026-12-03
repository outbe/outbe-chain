// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {AddRemoteChainProposal} from "@shared/AddRemoteChainProposal.sol";
import {Create3Label} from "@shared/Create3Label.sol";
import {SALT_VERSION} from "@shared/SaltVersion.sol";
import {ERC20Router} from "../src/ERC20Router.sol";
import {Route, Routes} from "./routes/Routes.sol";
import {TokensCreate3} from "./TokensCreate3.sol";

/// @dev Adds a new remote chain to the token bridge of every route on the chains already deployed (see
///      AddRemoteChainProposal).
///
/// Env: the AddRemoteChainProposal ones, `CREATE3_FACTORY_ADDRESS` and `CONTRACT_SALT` (default `SALT_VERSION`).
contract AddRemoteChain is Routes, AddRemoteChainProposal {
    function _addRemoteChainCalls(address deployer, uint256 newChainId)
        internal
        view
        override
        returns (address[] memory proxies, bytes[] memory calls)
    {
        address factory = vm.envAddress("CREATE3_FACTORY_ADDRESS");
        string memory salt = vm.envOr("CONTRACT_SALT", SALT_VERSION);
        Route[] memory list = routes();
        proxies = new address[](list.length);
        calls = new bytes[](list.length);
        for (uint256 i = 0; i < list.length; i++) {
            address router =
                Create3Label.predict(factory, deployer, TokensCreate3.bridgeLabel(list[i].spec.tokenLabel), salt);
            proxies[i] = router;
            calls[i] = abi.encodeCall(
                ERC20Router.setRemoteRouter, (_domain(newChainId), InteroperableAddress.formatEvmV1(newChainId, router))
            );
        }
    }
}
