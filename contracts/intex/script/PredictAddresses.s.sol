// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {DeployAll} from "./DeployAll.s.sol";

/// @dev Prints the CREATE3 address of every Intex proxy, in the lines DeployAll prints, without
///      deploying. The node pins two of them as constants, so they have to be known before the deploy.
///      Env: `DEPLOYER_ADDRESS` (the deployer namespaces the salt), `CREATE3_FACTORY_ADDRESS`, `CONTRACT_SALT`.
contract PredictAddresses is DeployAll {
    function run() public view override {
        logAddresses(addresses(create3Factory(), saltVersion(), vm.envAddress("DEPLOYER_ADDRESS")));
    }
}
