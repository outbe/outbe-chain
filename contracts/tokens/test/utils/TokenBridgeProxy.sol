// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {ERC1967Proxy} from "@openzeppelin/contracts/proxy/ERC1967/ERC1967Proxy.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {ERC20Router} from "../../src/ERC20Router.sol";

/// @dev Deploys a token bridge behind an ERC1967 proxy, as the route script does. It takes two
///      creations from the caller: the implementation, then the proxy.
library TokenBridgeProxy {
    function deploy(
        address token,
        address hub,
        ERC20Router.TokenBridgeMode mode,
        address owner,
        ERC20Router.RemoteRouter[] memory remoteRouters
    ) internal returns (ERC20Router) {
        address implementation = address(new ERC20Router(token, hub, mode));
        bytes memory init = abi.encodeCall(ERC20Router.initialize, (owner, remoteRouters));
        return ERC20Router(address(new ERC1967Proxy(implementation, init)));
    }

    /// @dev The remote router `router` on `chainId`, as `initialize` takes it.
    function remote(uint32 chainId, address router) internal pure returns (ERC20Router.RemoteRouter memory) {
        return ERC20Router.RemoteRouter(chainId, InteroperableAddress.formatEvmV1(chainId, router));
    }
}
