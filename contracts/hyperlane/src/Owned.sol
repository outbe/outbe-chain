// SPDX-License-Identifier: MIT

pragma solidity ^0.8.30;

import {StorageGasOracle} from "@hyperlane-xyz/core/contracts/hooks/igp/StorageGasOracle.sol";
import {ProxyAdmin} from "@hyperlane-xyz/core/contracts/upgrade/ProxyAdmin.sol";

// The ProxyAdmin and the StorageGasOracle of Hyperlane give the ownership to the account that
// creates them. With CREATE3 that account is a proxy of the factory, and it cannot make a call.
// These contracts take the owner as an argument.

contract OwnedProxyAdmin is ProxyAdmin {
    constructor(address owner_) {
        _transferOwnership(owner_);
    }
}

contract OwnedGasOracle is StorageGasOracle {
    constructor(address owner_) {
        _transferOwnership(owner_);
    }
}
