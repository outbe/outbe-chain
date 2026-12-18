// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Create3Factory} from "@shared/Create3Factory.sol";

/// @title Create3Label
/// @notice The CREATE3 salt of the crosschain, intent, tokens and intex deploys: a contract label and
///         the salt version. Each label is unique across them, so one deployer and factory hold them all.
library Create3Label {
    string internal constant ICA_ROUTER = "HyperlaneIcaRouter";
    // Hyperlane authorizes the proxy before Intex is deployed.
    string internal constant INTEX_AUCTION_TARGET_ROUTER = "IntexAuctionTargetRouter";

    /// @dev The factory namespaces this with the caller, so the salt omits the deployer.
    function salt(string memory label, string memory version) internal pure returns (bytes32) {
        return keccak256(abi.encodePacked(label, version));
    }

    function predict(address factory, address deployer, string memory label, string memory version)
        internal
        view
        returns (address)
    {
        return Create3Factory(factory).predict(deployer, salt(label, version));
    }
}
