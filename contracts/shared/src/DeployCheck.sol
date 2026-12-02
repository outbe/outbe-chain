// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

/// @dev The read-back at the end of a deploy: each link, setting and owner of a proxy must hold.
library DeployCheck {
    error LinkMismatch(address proxy, string link);

    function check(address proxy, bool holds, string memory link) internal pure {
        if (!holds) revert LinkMismatch(proxy, link);
    }
}
