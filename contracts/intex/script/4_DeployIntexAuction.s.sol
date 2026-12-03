// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {IntexAuction} from "@contracts/target/IntexAuction.sol";
import {IntexCreate3} from "./IntexCreate3.sol";
import {IntexScript} from "./IntexScript.sol";

/// @dev Deploys IntexAuction, owned by `owner`, driven by the target router over the escrow and
///      the collection. A proxy that already exists is kept. DeployAll runs it.
contract DeployIntexAuction is IntexScript {
    /// @dev Requires an active broadcast from the deployer of `s`; `owner` owns the proxy.
    function deployIntexAuction(address owner, IntexCreate3.Stack memory s) public {
        if (s.intexAuction.code.length != 0) return;
        _deployProxy(
            IntexCreate3.INTEX_AUCTION,
            s.intexAuction,
            address(new IntexAuction(s.intexAuctionTargetRouter, s.escrowAdapter, s.intexNFT1155)),
            abi.encodeCall(IntexAuction.initialize, (owner))
        );
    }
}
