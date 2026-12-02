// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {console2} from "forge-std/console2.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {DeployCheck} from "@shared/DeployCheck.sol";
import {SALT_VERSION} from "@shared/SaltVersion.sol";
import {IntentAuction} from "../src/IntentAuction.sol";
import {SolverEscrow} from "../src/SolverEscrow.sol";
import {RouterAllocator} from "../src/allocators/RouterAllocator.sol";
import {SolverAllocator} from "../src/allocators/SolverAllocator.sol";
import {IntentRouter} from "../src/router/IntentRouter.sol";
import {DeploySolverEscrow} from "./1_DeploySolverEscrow.s.sol";
import {DeployAuction} from "./2_DeployAuction.s.sol";
import {DeployRouter} from "./3_DeployRouter.s.sol";
import {HandOver} from "./5_HandOver.s.sol";

/// @dev Deploys the intent contracts on one chain, each a UUPS proxy at its CREATE3 address, then
///      reads every link, setting and owner back. Every link, remote router and setting comes with
///      the deploy, so nothing is wired after it. A proxy that already exists is kept, and a re-run
///      only checks.
///   1. SolverAllocator + SolverEscrow
///   2. IntentAuction
///   3. RouterAllocator + IntentRouter, paired with the other chains of `REMOTE_CHAIN_IDS`
///
/// The owner is governance (see HandOver), or the deployer with `KEEP_DEPLOYER_AS_OWNER`.
///
/// Env: `DEPLOYER_PK`, `CONTRACT_SALT` (default SALT_VERSION), `CREATE3_FACTORY_ADDRESS`, `BRIDGE_ADDRESS`,
///   `COMPACT_ADDRESS`, `REMOTE_CHAIN_IDS`, `OUTBE_CHAIN_ID`, `OUTBE_RPC_URL` on a chain other than
///   Outbe; optional `COLLATERAL_BPS` (default 1000), `WCOEN_ADDRESS`, the auction settings of
///   DeployAuction and `KEEP_DEPLOYER_AS_OWNER`.
contract DeployAll is DeployRouter, DeploySolverEscrow, DeployAuction, HandOver {
    struct Config {
        address owner;
        address compact;
        address bridge;
        uint256 collateralBps;
        uint256[] remoteChainIds;
        AuctionSettings auction;
    }

    function run() public override(DeployRouter, DeploySolverEscrow, DeployAuction, HandOver) {
        uint256 deployerPk = vm.envUint("DEPLOYER_PK");
        address deployer = vm.addr(deployerPk);
        string memory salt = vm.envOr("CONTRACT_SALT", SALT_VERSION);
        address factory = vm.envAddress("CREATE3_FACTORY_ADDRESS");
        // Read before the broadcast: off Outbe the governance account comes from the Outbe node.
        Config memory c = config(deployer);
        console2.log("Salt:", salt);

        vm.startBroadcast(deployerPk);
        deployAll(factory, salt, deployer, c);
        vm.stopBroadcast();

        checkStack(stack(deployer), c);
        console2.log("=== DeployAll complete ===");
    }

    function config(address deployer) public returns (Config memory) {
        return Config({
            owner: vm.envOr("KEEP_DEPLOYER_AS_OWNER", false) ? deployer : governanceOwner(),
            compact: vm.envAddress("COMPACT_ADDRESS"),
            bridge: vm.envAddress("BRIDGE_ADDRESS"),
            collateralBps: vm.envOr("COLLATERAL_BPS", uint256(1000)),
            remoteChainIds: vm.envUint("REMOTE_CHAIN_IDS", ","),
            auction: auctionSettings()
        });
    }

    /// @dev Requires an active broadcast from `deployer`.
    function deployAll(address factory, string memory salt, address deployer, Config memory c) public {
        address escrow = deployEscrow(factory, salt, c.compact, c.collateralBps, deployer, c.owner);
        console2.log("SolverEscrow:", escrow);
        address auction = deployAuction(factory, salt, deployer, c.owner, c.auction);
        console2.log("IntentAuction:", auction);
        (address router, address allocator) = deployRouter(
            factory,
            salt,
            RouterLinks({bridge: c.bridge, compact: c.compact, escrow: escrow, auction: auction}),
            deployer,
            c.owner,
            c.remoteChainIds
        );
        console2.log("RouterAllocator:", allocator);
        console2.log("IntentRouter:", router);
    }

    /// @dev Reverts unless every proxy of `s` (see HandOver.stack) holds the links, settings and
    ///      owner that `c` asks for.
    function checkStack(address[5] memory s, Config memory c) public view {
        (address auction, address escrow, address routerAllocator, address solverAllocator, address router) =
            (s[0], s[1], s[2], s[3], s[4]);
        for (uint256 i = 0; i < s.length; i++) {
            DeployCheck.check(s[i], s[i].code.length != 0, "code");
            DeployCheck.check(s[i], Ownable(s[i]).owner() == c.owner, "owner");
        }
        IntentAuction a = IntentAuction(auction);
        DeployCheck.check(auction, a.intentRouter() == router, "intentRouter");
        DeployCheck.check(auction, a.commitPeriod() == c.auction.commitPeriod, "commitPeriod");
        DeployCheck.check(auction, a.revealPeriod() == c.auction.revealPeriod, "revealPeriod");
        DeployCheck.check(auction, a.maxQuotesPerOrder() == c.auction.maxQuotesPerOrder, "maxQuotesPerOrder");
        SolverEscrow e = SolverEscrow(payable(escrow));
        DeployCheck.check(escrow, e.intentRouter() == router, "intentRouter");
        DeployCheck.check(escrow, address(e.COMPACT()) == c.compact, "COMPACT");
        DeployCheck.check(escrow, e.collateralBps() == c.collateralBps, "collateralBps");
        DeployCheck.check(solverAllocator, SolverAllocator(solverAllocator).arbiter() == escrow, "arbiter");
        DeployCheck.check(routerAllocator, RouterAllocator(routerAllocator).authorizedOperators(router), "operator");
        IntentRouter r = IntentRouter(router);
        DeployCheck.check(router, address(r.bridge()) == c.bridge, "bridge");
        DeployCheck.check(router, address(r.SOLVER_ESCROW()) == escrow, "SOLVER_ESCROW");
        DeployCheck.check(router, address(r.intentAuction()) == auction, "intentAuction");
        for (uint256 i = 0; i < c.remoteChainIds.length; i++) {
            uint256 chainId = c.remoteChainIds[i];
            if (chainId == block.chainid) continue;
            bytes memory expected = InteroperableAddress.formatEvmV1(chainId, router);
            // forge-lint: disable-next-line(unsafe-typecast) -- the router took this chain id at initialize
            DeployCheck.check(router, keccak256(r.remoteRouter(uint32(chainId))) == keccak256(expected), "remoteRouter");
        }
    }
}
