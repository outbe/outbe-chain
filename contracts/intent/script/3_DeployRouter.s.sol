// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Script} from "forge-std/Script.sol";
import {console2} from "forge-std/console2.sol";
import {Scope} from "the-compact/src/types/Scope.sol";
import {ResetPeriod} from "the-compact/src/types/ResetPeriod.sol";

import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";
import {IntentRouter} from "../src/router/IntentRouter.sol";
import {RouterAllocator} from "../src/allocators/RouterAllocator.sol";
import {SALT_VERSION} from "@shared/SaltVersion.sol";
import {IntentCreate3} from "./IntentCreate3.sol";

/// @dev Deploys RouterAllocator + the composition {Router}, both UUPS proxies via Create3Factory. A proxy that
///      already exists is kept. The Router talks to
///      the `crosschain` hub's `ERC7786Bridge`. This script has no LayerZero endpoint or eids. The
///      protocol lives on the bridge.
///
/// Required env vars:
///   DEPLOYER_PK      - deployer private key
///   CREATE3_FACTORY_ADDRESS - deployed Create3Factory (from contracts/shared)
///   CONTRACT_SALT    - salt string for deterministic deployment (default SALT_VERSION)
///   COMPACT_ADDRESS  - The Compact address
///   AUCTION_ADDRESS  - deployed Auction (immutable on the router)
///   BRIDGE_ADDRESS   - deployed ERC7786Bridge (the cross-chain hub facade)
///   REMOTE_CHAIN_IDS - chains whose IntentRouter this one is paired with, csv; this chain is skipped
/// Optional: ESCROW_ADDRESS (address(0) disables collateral).
contract DeployRouter is Script {
    struct RouterLinks {
        address bridge;
        address compact;
        address escrow;
        address auction;
    }

    function run() public virtual {
        uint256 deployerPrivateKey = vm.envUint("DEPLOYER_PK");
        address factory = vm.envAddress("CREATE3_FACTORY_ADDRESS");
        string memory salt = vm.envOr("CONTRACT_SALT", SALT_VERSION);
        address compact = vm.envAddress("COMPACT_ADDRESS");
        address auction = vm.envAddress("AUCTION_ADDRESS");
        address bridge = vm.envAddress("BRIDGE_ADDRESS");
        address escrow = vm.envOr("ESCROW_ADDRESS", address(0));
        address deployer = vm.addr(deployerPrivateKey);
        RouterLinks memory links = RouterLinks({bridge: bridge, compact: compact, escrow: escrow, auction: auction});

        vm.startBroadcast(deployerPrivateKey);
        (address router, address allocator) =
            deployRouter(factory, salt, links, deployer, deployer, vm.envUint("REMOTE_CHAIN_IDS", ","));
        vm.stopBroadcast();

        console2.log("RouterAllocator:", allocator);
        console2.log("Router:", router);
    }

    function getRouterSalt(string memory salt) public pure returns (bytes32) {
        return IntentCreate3.salt(IntentCreate3.ROUTER, salt);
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
        router = IntentCreate3.predict(factory, deployer, IntentCreate3.ROUTER, salt);
        allocatorAddr = IntentCreate3.predict(factory, deployer, IntentCreate3.ROUTER_ALLOCATOR, salt);
        if (allocatorAddr.code.length == 0) {
            address[] memory operators = new address[](1);
            operators[0] = router;
            Create3Proxy.deploy(
                Create3Factory(factory),
                IntentCreate3.salt(IntentCreate3.ROUTER_ALLOCATOR, salt),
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

    /// @dev The router of each chain in `remoteChainIds` but this one; CREATE3 puts it at `router`.
    function remoteRouters(address router, uint256[] memory remoteChainIds)
        public
        view
        returns (IntentRouter.RemoteRouter[] memory routers)
    {
        uint256 count;
        for (uint256 i = 0; i < remoteChainIds.length; i++) {
            if (remoteChainIds[i] != block.chainid) count++;
        }
        routers = new IntentRouter.RemoteRouter[](count);
        count = 0;
        for (uint256 i = 0; i < remoteChainIds.length; i++) {
            uint256 chainId = remoteChainIds[i];
            if (chainId == block.chainid) continue;
            bytes memory interop = InteroperableAddress.formatEvmV1(chainId, router);
            // forge-lint: disable-next-line(unsafe-typecast) -- the router refuses a chain id it cannot embed
            routers[count++] = IntentRouter.RemoteRouter({chainId: uint32(chainId), interop: interop});
        }
    }
}
