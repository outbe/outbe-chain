// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {CROSSCHAIN_BRIDGE} from "@shared/DeployScript.sol";

import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {UpgradeProposal} from "@shared/UpgradeProposal.sol";
import {IntexNFT1155} from "@contracts/shared/IntexNFT1155.sol";
import {IntexNFT1155Router} from "@contracts/shared/IntexNFT1155Router.sol";
import {EscrowAdapter} from "@contracts/target/EscrowAdapter.sol";
import {IntexAuction} from "@contracts/target/IntexAuction.sol";
import {IntexAuctionTargetRouter} from "@contracts/target/IntexAuctionTargetRouter.sol";
import {IntexScript} from "./IntexScript.sol";

/// @dev Prepares an upgrade of the five Intex proxies on every chain of the stack (see
///      UpgradeProposal). Each implementation gets every immutable of the live proxy, read through
///      its readers, so an upgrade cannot change a link.
///
/// Env: the UpgradeProposal ones, `CREATE3_FACTORY_ADDRESS` and `CONTRACT_SALT`.
contract PrepareUpgrade is IntexScript, UpgradeProposal {
    function _proxies(address deployer) internal view override returns (address[] memory list) {
        address[5] memory stackProxies = proxies(addresses(create3Factory(), saltVersion(), deployer));
        list = new address[](stackProxies.length);
        for (uint256 i = 0; i < stackProxies.length; i++) {
            list[i] = stackProxies[i];
        }
    }

    function _newImplementation(uint256 index, address proxy) internal override returns (address) {
        if (index == 0) {
            IntexNFT1155 nft = IntexNFT1155(proxy);
            return address(
                new IntexNFT1155(
                    nft.intexAuctionTargetRouter(),
                    nft.intexNFT1155Router(),
                    nft.intexAuction(),
                    nft.intexFactory(),
                    nft.gemFactory()
                )
            );
        }
        if (index == 1) {
            IntexNFT1155Router nftRouter = IntexNFT1155Router(payable(proxy));
            return address(new IntexNFT1155Router(address(nftRouter.token()), address(nftRouter.BRIDGE())));
        }
        if (index == 2) {
            EscrowAdapter escrow = EscrowAdapter(payable(proxy));
            return address(new EscrowAdapter(escrow.intexAuction(), escrow.intexAuctionTargetRouter()));
        }
        if (index == 3) {
            IntexAuction auction = IntexAuction(proxy);
            return address(
                new IntexAuction(
                    auction.intexAuctionTargetRouter(),
                    address(auction.escrowAdapter()),
                    address(auction.intexNFT1155())
                )
            );
        }
        IntexAuctionTargetRouter router = IntexAuctionTargetRouter(payable(proxy));
        return address(
            new IntexAuctionTargetRouter(
                address(router.ICA_ROUTER()),
                router.OUTBE_CHAIN_ID(),
                address(router.erc20Router()),
                address(router.intexAuction()),
                address(router.intexNFT1155()),
                address(router.escrowAdapter()),
                router.OUTBE_CHAIN_ID() == block.chainid ? CROSSCHAIN_BRIDGE : router.outbeIca()
            )
        );
    }

    function _deployerOwns(address proxy, address deployer) internal view override returns (bool) {
        return Ownable(proxy).owner() == deployer;
    }
}
