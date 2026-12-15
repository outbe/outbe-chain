// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Label} from "@shared/Create3Label.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {DeployScript, CROSSCHAIN_BRIDGE} from "@shared/DeployScript.sol";
import {IntexCreate3} from "./IntexCreate3.sol";

/// @dev What every Intex script reads besides the DeployScript base: the five predicted proxies and
///      the accounts of Outbe on this chain.
abstract contract IntexScript is DeployScript {
    error AddressMismatch(string label, address predicted, address deployed);
    error NoOutbeAccount(uint32 domain);

    /// @dev The five proxies of one deployer and salt.
    struct Stack {
        address intexNFT1155;
        address intexNFT1155Router;
        address escrowAdapter;
        address intexAuction;
        address intexAuctionTargetRouter;
    }

    /// @dev The five Intex proxies of `deployer` at their CREATE3 addresses, deployed or not.
    function addresses(address factory, string memory salt, address deployer) public view returns (Stack memory) {
        return Stack({
            intexNFT1155: Create3Label.predict(factory, deployer, IntexCreate3.INTEX_NFT1155, salt),
            intexNFT1155Router: Create3Label.predict(factory, deployer, IntexCreate3.INTEX_NFT1155_ROUTER, salt),
            escrowAdapter: Create3Label.predict(factory, deployer, IntexCreate3.ESCROW_ADAPTER, salt),
            intexAuction: Create3Label.predict(factory, deployer, IntexCreate3.INTEX_AUCTION, salt),
            intexAuctionTargetRouter: Create3Label.predict(
                factory, deployer, IntexCreate3.INTEX_AUCTION_TARGET_ROUTER, salt
            )
        });
    }

    function proxies(Stack memory s) public pure returns (address[5] memory) {
        return [s.intexNFT1155, s.intexNFT1155Router, s.escrowAdapter, s.intexAuction, s.intexAuctionTargetRouter];
    }

    /// @dev The local bridge calls the router directly. External targets trust its ICA.
    function outbeAccount() public returns (address account) {
        if (onOutbe()) return CROSSCHAIN_BRIDGE;
        uint32 domain = _domain(block.chainid);
        account = _governanceAccount(domain);
        if (account == address(0)) revert NoOutbeAccount(domain);
    }

    /// @dev Deploys `implementation` behind the proxy at `predicted`. Requires an active broadcast
    ///      from the deployer `predicted` was derived for.
    function _deployProxy(string memory label, address predicted, address implementation, bytes memory initData)
        internal
    {
        address proxy = Create3Proxy.deploy(
            Create3Factory(create3Factory()), Create3Label.salt(label, saltVersion()), implementation, initData
        );
        if (proxy != predicted) revert AddressMismatch(label, predicted, proxy);
    }
}
