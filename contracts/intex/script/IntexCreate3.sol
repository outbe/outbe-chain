// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {Create3Label} from "@shared/Create3Label.sol";

/// @dev CREATE3 labels of the Intex contracts (see Create3Label). Each proxy address depends only on
///      (factory, deployer, label, salt), so every chain gets the same address for each contract, and each
///      contract knows the others before any of them is deployed.
library IntexCreate3 {
    string internal constant INTEX_NFT1155 = "IntexNFT1155";
    string internal constant INTEX_NFT1155_ROUTER = "IntexNFT1155Router";
    string internal constant ESCROW_ADAPTER = "EscrowAdapter";
    string internal constant INTEX_AUCTION = "IntexAuction";
    string internal constant INTEX_AUCTION_TARGET_ROUTER = Create3Label.INTEX_AUCTION_TARGET_ROUTER;
}
