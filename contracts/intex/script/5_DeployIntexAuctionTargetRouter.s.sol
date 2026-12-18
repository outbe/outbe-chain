// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {IntexAuctionTargetRouter} from "@contracts/target/IntexAuctionTargetRouter.sol";
import {Create3Label} from "@shared/Create3Label.sol";
import {IHyperlaneRouter} from "@hyperlane/interfaces/IHyperlaneCore.sol";
import {IntexCreate3} from "./IntexCreate3.sol";
import {IntexScript} from "./IntexScript.sol";

/// @dev Deploys IntexAuctionTargetRouter, owned by `owner`. It takes the messages of Outbe only
///      from the Interchain Account of Outbe on this chain, so Hyperlane must know this chain before
///      this runs. A proxy that already exists is kept. DeployAll runs it; `transport` reads
///      `BRIDGE_ADDRESS` (the ERC7786Bridge hub) and `WCOEN_BRIDGE_ADDRESS` (the ERC20Router of WCOEN, which
///      carries the proceeds).
contract DeployIntexAuctionTargetRouter is IntexScript {
    /// @dev What the router gets besides the other Intex contracts.
    struct Transport {
        address bridge;
        address icaRouter;
        uint32 outbeChainId;
        address wcoenBridge;
        address outbeIca;
    }

    /// @dev Read before a broadcast: off Outbe the account comes from the Outbe node.
    function transport(address deployer) public returns (Transport memory) {
        address ica = Create3Label.predict(create3Factory(), deployer, Create3Label.ICA_ROUTER, saltVersion());
        if (!onOutbe()) {
            _check(ica, IHyperlaneRouter(ica).routers(outbeChainId()) == bytes32(uint256(uint160(ica))), "Outbe ICA");
        }
        return Transport({
            icaRouter: ica,
            bridge: vm.envAddress("BRIDGE_ADDRESS"),
            outbeChainId: outbeChainId(),
            wcoenBridge: vm.envAddress("WCOEN_BRIDGE_ADDRESS"),
            outbeIca: governanceOwner()
        });
    }

    /// @dev Requires an active broadcast from the deployer of `s`; `owner` owns the proxy.
    function deployIntexAuctionTargetRouter(address owner, Stack memory s, Transport memory t) public {
        if (s.intexAuctionTargetRouter.code.length != 0) return;
        _deployProxy(
            IntexCreate3.INTEX_AUCTION_TARGET_ROUTER,
            s.intexAuctionTargetRouter,
            address(
                new IntexAuctionTargetRouter(
                    t.icaRouter,
                    t.outbeChainId,
                    t.wcoenBridge,
                    s.intexAuction,
                    s.intexNFT1155,
                    s.escrowAdapter,
                    t.outbeIca
                )
            ),
            abi.encodeCall(IntexAuctionTargetRouter.initialize, (owner))
        );
    }
}
