// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

/// @dev CREATE3 labels of the token routes (see Create3Label): each route's token takes its label, its
///      bridge the label with `Bridge`. Changing one moves every deployment of that route.
library TokensCreate3 {
    string internal constant USDT = "USDT";
    string internal constant USDC = "USDC";
    string internal constant EURC = "EURC";
    string internal constant WCOEN = "WCOEN";

    function bridgeLabel(string memory tokenLabel) internal pure returns (string memory) {
        return string.concat(tokenLabel, "Bridge");
    }
}
