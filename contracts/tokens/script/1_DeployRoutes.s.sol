// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {USDT} from "../src/canonical/USDT.sol";
import {Route, Routes} from "./routes/Routes.sol";

/// @dev Deploys every route of `script/routes/Routes.sol` on the connected chain: its token and its
///      bridge at their CREATE3 addresses, the bridge paired with the same bridge on every remote chain.
///      A contract that already exists is kept. DeployAll runs it.
contract DeployRoutes is Routes {
    /// @dev Requires an active broadcast from `deployer`. `c.tokens` holds the token each route adopts.
    function deployRoutes(address factory, string memory salt, address deployer, Config memory c) public {
        Route[] memory list = routes();
        for (uint256 i = 0; i < list.length; i++) {
            deployRoute(factory, salt, deployer, list[i], c.tokens[i], c);
        }
    }

    /// @dev `configured` is a token to adopt instead of deploying one, or 0.
    function deployRoute(
        address factory,
        string memory salt,
        address deployer,
        Route memory route,
        address configured,
        Config memory c
    ) public returns (address token, address tokenBridge) {
        (token, tokenBridge) = _deployRoute(factory, salt, deployer, route.spec, configured, c);

        // Bootstrap the mock on first deploy. Keyed on `totalSupply` rather than on "was just deployed", so a re-run
        // does not mint twice. USDT, USDC and EURC share the mock surface, so one cast covers all three.
        if (route.mintsCanonicalMock && _isCanonicalHere(route.spec) && USDT(token).totalSupply() == 0) {
            USDT(token).mint(c.mintRecipient, c.mintAmount);
        }
    }
}
