// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {DeployAll} from "./DeployAll.s.sol";

/// @dev Prints the token and the bridge of every route on the connected chain, in the lines DeployAll
///      prints, without deploying. A token its env names is printed as named. Env: `DEPLOYER_ADDRESS`
///      (the deployer namespaces the salt), `CREATE3_FACTORY_ADDRESS`, `CONTRACT_SALT`, `OUTBE_CHAIN_ID`,
///      each route's `canonicalTokenEnv`.
contract PredictAddresses is DeployAll {
    function run() public view override {
        (address[] memory tokens, address[] memory bridges) =
            addresses(create3Factory(), saltVersion(), vm.envAddress("DEPLOYER_ADDRESS"), adoptedTokens());
        logAddresses(tokens, bridges);
    }
}
