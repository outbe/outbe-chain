// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {INTEX_FACTORY} from "@precompiles/IIntexFactory.sol";
import {GEM_FACTORY} from "@precompiles/IGemFactory.sol";
import {IntexNFT1155} from "@contracts/shared/IntexNFT1155.sol";
import {IntexCreate3} from "./IntexCreate3.sol";
import {IntexScript} from "./IntexScript.sol";

/// @dev Deploys IntexNFT1155, owned by `owner`. The target router, the NFT router and the auction
///      are its links on every chain; on Outbe the IntexFactory and GemFactory precompiles also burn
///      its units. A proxy that already exists is kept. DeployAll runs it.
contract DeployIntexNFT1155 is IntexScript {
    /// @dev Requires an active broadcast from the deployer of `s`; `owner` owns the proxy.
    function deployIntexNFT1155(address owner, IntexCreate3.Stack memory s, bool outbe) public {
        if (s.intexNFT1155.code.length != 0) return;
        _deployProxy(
            IntexCreate3.INTEX_NFT1155,
            s.intexNFT1155,
            address(
                new IntexNFT1155(
                    s.intexAuctionTargetRouter,
                    s.intexNFT1155Router,
                    s.intexAuction,
                    outbe ? INTEX_FACTORY : address(0),
                    outbe ? GEM_FACTORY : address(0)
                )
            ),
            abi.encodeCall(IntexNFT1155.initialize, (owner))
        );
    }
}
