// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {RouteSpec, BaseRoute, SyntheticSource} from "./BaseRoute.sol";
import {EURC} from "../../src/canonical/EURC.sol";
import {USDC} from "../../src/canonical/USDC.sol";
import {USDT} from "../../src/canonical/USDT.sol";
import {WCOEN} from "../../src/canonical/WCOEN.sol";
import {BridgeableERC20Stable} from "../../src/synthetic/BridgeableERC20Stable.sol";
import {SyntheticWCOEN} from "../../src/synthetic/SyntheticWCOEN.sol";
import {TokensCreate3} from "../TokensCreate3.sol";

/// @dev One route, ready to deploy on the connected chain. `_tokenInitCode` supplies its token.
struct Route {
    RouteSpec spec;
    /// @dev The canonical side is a mintable stand-in for a token this repo does not issue, and gets bootstrapped.
    bool mintsCanonicalMock;
}

/// @dev Every route, as data. Adding a token is one entry in `routes()` plus one branch in `_tokenInitCode`.
///      `BaseRoute` stays route-agnostic, and no caller names a route to deploy it.
///
///      `_tokenInitCode` cannot be `view`: with `dynamic_test_linking` on, `type(T).creationCode` compiles to a
///      state-modifying `vm.getCode()` cheatcode call.
abstract contract Routes is BaseRoute {
    error UnknownRoute(string label);

    /// @dev Labels are part of the CREATE3 address. Changing one relocates every deployment of that route.
    function routes() public view returns (Route[] memory list) {
        list = new Route[](4);

        // Canonical USDT on the external chain, ERC-7802 synthetic on Outbe. Point
        // `CANONICAL_USDT_TOKEN` at the issuer's USDT on a real network. Leave it unset on a
        // testnet, where the script deploys the mock below instead.
        RouteSpec memory usdt = RouteSpec({
            tokenLabel: TokensCreate3.USDT,
            canonicalOnOutbe: false,
            canonicalTokenEnv: "CANONICAL_USDT_TOKEN",
            syntheticTokenEnv: "",
            syntheticSource: SyntheticSource.Erc7802
        });
        list[0] = Route(usdt, true);

        // The same shape as USDT: canonical USDC on the external chain, ERC-7802 synthetic on Outbe.
        RouteSpec memory usdc = RouteSpec({
            tokenLabel: TokensCreate3.USDC,
            canonicalOnOutbe: false,
            canonicalTokenEnv: "CANONICAL_USDC_TOKEN",
            syntheticTokenEnv: "",
            syntheticSource: SyntheticSource.Erc7802
        });
        list[1] = Route(usdc, true);

        // The mirror image of USDT: canonical WCOEN on Outbe, ERC-7802 synthetic on the external chain. Its canonical
        // side is the real wrapper over COEN, not a mock, so nothing is minted.
        RouteSpec memory wcoen = RouteSpec({
            tokenLabel: TokensCreate3.WCOEN,
            canonicalOnOutbe: true,
            canonicalTokenEnv: "CANONICAL_WCOEN_TOKEN",
            syntheticTokenEnv: "",
            syntheticSource: SyntheticSource.Erc7802
        });
        list[2] = Route(wcoen, false);

        // The same shape as USDC, in euros: canonical EURC on the external chain, ERC-7802 synthetic on Outbe.
        RouteSpec memory eurc = RouteSpec({
            tokenLabel: TokensCreate3.EURC,
            canonicalOnOutbe: false,
            canonicalTokenEnv: "CANONICAL_EURC_TOKEN",
            syntheticTokenEnv: "",
            syntheticSource: SyntheticSource.Erc7802
        });
        list[3] = Route(eurc, true);
    }

    function routeByLabel(string memory label) public view returns (Route memory) {
        Route[] memory list = routes();
        for (uint256 i = 0; i < list.length; i++) {
            if (keccak256(bytes(list[i].spec.tokenLabel)) == keccak256(bytes(label))) return list[i];
        }
        revert UnknownRoute(label);
    }

    // ================================================== Init code ==================================================

    function _tokenInitCode(RouteSpec memory spec, bool canonical, address tokenBridge)
        internal
        override
        returns (bytes memory)
    {
        bytes32 label = keccak256(bytes(spec.tokenLabel));
        if (label == keccak256(bytes(TokensCreate3.USDT))) {
            return canonical ? type(USDT).creationCode : _stableInitCode("USDT", 840, tokenBridge);
        }
        if (label == keccak256(bytes(TokensCreate3.USDC))) {
            return canonical ? type(USDC).creationCode : _stableInitCode("USDC", 840, tokenBridge);
        }
        if (label == keccak256(bytes(TokensCreate3.EURC))) {
            return canonical ? type(EURC).creationCode : _stableInitCode("EURC", 978, tokenBridge);
        }
        if (label == keccak256(bytes(TokensCreate3.WCOEN))) {
            return canonical
                ? type(WCOEN).creationCode
                : abi.encodePacked(type(SyntheticWCOEN).creationCode, abi.encode(tokenBridge, outbeChainId()));
        }
        revert UnknownRoute(spec.tokenLabel);
    }

    function _stableInitCode(string memory symbol, uint16 isoCode, address tokenBridge)
        internal
        returns (bytes memory)
    {
        return abi.encodePacked(
            type(BridgeableERC20Stable).creationCode, abi.encode(symbol, symbol, uint8(6), isoCode, tokenBridge)
        );
    }
}
