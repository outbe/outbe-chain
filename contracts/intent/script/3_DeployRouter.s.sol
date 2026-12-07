// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Script} from "forge-std/Script.sol";
import {Scope} from "the-compact/src/types/Scope.sol";
import {ResetPeriod} from "the-compact/src/types/ResetPeriod.sol";

import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Label} from "@shared/Create3Label.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";
import {IntentRouter} from "../src/router/IntentRouter.sol";
import {RouterAllocator} from "../src/allocators/RouterAllocator.sol";
import {IntentCreate3} from "./IntentCreate3.sol";

/// @dev Deploys RouterAllocator + the composition {Router}, both UUPS proxies via Create3Factory. The
///      Router talks to the `crosschain` hub's `ERC7786Bridge` and is paired with the chains of
///      `REMOTE_CHAIN_IDS`, this one included. A proxy that already exists is kept. DeployAll runs it.
contract DeployRouter is Script {
    struct RouterLinks {
        address bridge;
        address compact;
        address escrow;
        address auction;
    }

    function getRouterSalt(string memory salt) public pure returns (bytes32) {
        return Create3Label.salt(IntentCreate3.ROUTER, salt);
    }

    /// @dev `deployer` sends the factory calls; `owner` owns both proxies. The router is the
    ///      allocator's operator and is paired with the routers of `remoteChainIds`.
    function deployRouter(
        address factory,
        string memory salt,
        RouterLinks memory links,
        address deployer,
        address owner,
        uint256[] memory remoteChainIds
    ) public returns (address router, address allocatorAddr) {
        router = Create3Label.predict(factory, deployer, IntentCreate3.ROUTER, salt);
        allocatorAddr = Create3Label.predict(factory, deployer, IntentCreate3.ROUTER_ALLOCATOR, salt);
        if (allocatorAddr.code.length == 0) {
            address[] memory operators = new address[](1);
            operators[0] = router;
            Create3Proxy.deploy(
                Create3Factory(factory),
                Create3Label.salt(IntentCreate3.ROUTER_ALLOCATOR, salt),
                address(new RouterAllocator(links.compact)),
                abi.encodeCall(RouterAllocator.initialize, (owner, operators))
            );
        }
        bytes12 lockTag = RouterAllocator(allocatorAddr).buildLockTag(Scope.ChainSpecific, ResetPeriod.ThirtyDays);

        if (router.code.length == 0) {
            address impl = address(new IntentRouter(links.bridge, links.compact, lockTag, links.escrow, links.auction));
            Create3Proxy.deploy(
                Create3Factory(factory),
                getRouterSalt(salt),
                impl,
                abi.encodeCall(IntentRouter.initialize, (owner, remoteRouters(router, remoteChainIds)))
            );
        }
    }

    /// @dev The router of each chain in `remoteChainIds`, this one included; CREATE3 puts it at `router`.
    function remoteRouters(address router, uint256[] memory remoteChainIds)
        public
        pure
        returns (IntentRouter.RemoteRouter[] memory routers)
    {
        routers = new IntentRouter.RemoteRouter[](remoteChainIds.length);
        for (uint256 i = 0; i < remoteChainIds.length; i++) {
            uint256 chainId = remoteChainIds[i];
            bytes memory interop = InteroperableAddress.formatEvmV1(chainId, router);
            // forge-lint: disable-next-line(unsafe-typecast) -- the router refuses a chain id it cannot embed
            routers[i] = IntentRouter.RemoteRouter({chainId: uint32(chainId), interop: interop});
        }
    }
}
