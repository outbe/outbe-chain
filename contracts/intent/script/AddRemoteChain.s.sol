// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {AddRemoteChainProposal} from "@shared/AddRemoteChainProposal.sol";
import {Create3Label} from "@shared/Create3Label.sol";
import {IntentRouter} from "../src/router/IntentRouter.sol";
import {IntentCreate3} from "./IntentCreate3.sol";

/// @dev Adds a new remote chain to the IntentRouter on the chains already deployed (see AddRemoteChainProposal).
///
/// Env: the AddRemoteChainProposal and DeployScript ones.
contract AddRemoteChain is AddRemoteChainProposal {
    function _addRemoteChainCalls(address deployer, uint256 newChainId)
        internal
        view
        override
        returns (address[] memory proxies, bytes[] memory calls)
    {
        address router = Create3Label.predict(create3Factory(), deployer, IntentCreate3.ROUTER, saltVersion());
        proxies = new address[](1);
        calls = new bytes[](1);
        proxies[0] = router;
        calls[0] = abi.encodeCall(
            IntentRouter.setRemoteRouter,
            // forge-lint: disable-next-line(unsafe-typecast) -- setRemoteRouter checks the chain id
            (uint32(newChainId), InteroperableAddress.formatEvmV1(newChainId, router))
        );
    }
}
