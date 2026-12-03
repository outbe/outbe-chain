// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

/// @dev CREATE3 labels of a token route (see Create3Label): the token takes the route's `tokenLabel`,
///      its bridge the label below. Changing one moves every deployment of that route.
library TokensCreate3 {
    function bridgeLabel(string memory tokenLabel) internal pure returns (string memory) {
        return string.concat(tokenLabel, "Bridge");
    }
}
