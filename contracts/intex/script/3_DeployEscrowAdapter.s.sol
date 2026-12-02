// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {EscrowAdapter} from "@contracts/target/EscrowAdapter.sol";
import {IntexCreate3} from "./IntexCreate3.sol";
import {IntexScript} from "./IntexScript.sol";

/// @dev Deploys EscrowAdapter, owned by `owner`, for the auction and the target router, with
///      WCOEN in The Compact as its asset. A proxy that already exists is kept. DeployAll runs it.
contract DeployEscrowAdapter is IntexScript {
    /// @dev Requires an active broadcast from the deployer of `s`; `owner` owns the proxy.
    function deployEscrowAdapter(address owner, IntexCreate3.Stack memory s, address compact, address asset) public {
        if (s.escrowAdapter.code.length != 0) return;
        _deployProxy(
            IntexCreate3.ESCROW_ADAPTER,
            s.escrowAdapter,
            address(new EscrowAdapter(s.intexAuction, s.intexAuctionTargetRouter)),
            abi.encodeCall(EscrowAdapter.initialize, (owner, compact, asset))
        );
    }
}
