// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {DeployAll} from "./DeployAll.s.sol";

/// @dev Prints the CREATE3 address of the hub and of both adapters, deployed or not, in the format of
///      DeployAll, which prints only the adapters it deploys. Env: `DEPLOYER_ADDRESS` (the deployer namespaces the salt), `CREATE3_FACTORY_ADDRESS`,
///      `CONTRACT_SALT`.
contract PredictAddresses is DeployAll {
    function run() public view override {
        logAddresses(addresses(create3Factory(), saltVersion(), vm.envAddress("DEPLOYER_ADDRESS")));
    }
}
