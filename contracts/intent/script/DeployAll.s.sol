// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {console2} from "forge-std/console2.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";

import {Create3Label} from "@shared/Create3Label.sol";
import {DeployScript} from "@shared/DeployScript.sol";
import {IntentAuction} from "../src/IntentAuction.sol";
import {SolverEscrow} from "../src/SolverEscrow.sol";
import {RouterAllocator} from "../src/allocators/RouterAllocator.sol";
import {SolverAllocator} from "../src/allocators/SolverAllocator.sol";
import {IntentRouter} from "../src/router/IntentRouter.sol";
import {DeploySolverEscrow} from "./1_DeploySolverEscrow.s.sol";
import {DeployAuction} from "./2_DeployAuction.s.sol";
import {DeployRouter} from "./3_DeployRouter.s.sol";
import {IntentCreate3} from "./IntentCreate3.sol";

/// @dev Deploys the intent contracts on one chain, each a UUPS proxy at its CREATE3 address, then
///      reads every link, setting and owner back. Every link, remote router and setting comes with
///      the deploy, so nothing is wired after it. A proxy that already exists is kept, and a re-run
///      only checks.
///   1. SolverAllocator + SolverEscrow
///   2. IntentAuction
///   3. RouterAllocator + IntentRouter, paired with the chains of `REMOTE_CHAIN_IDS`, this one included
///
/// The owner is governance (see DeployScript), or the deployer with `KEEP_DEPLOYER_AS_OWNER`.
///
/// Env: `DEPLOYER_PK`, `CREATE3_FACTORY_ADDRESS`, `BRIDGE_ADDRESS`, `COMPACT_ADDRESS`, `REMOTE_CHAIN_IDS`,
///   `OUTBE_CHAIN_ID`, `OUTBE_RPC_URL` on a chain other than Outbe; optional `CONTRACT_SALT` (blank or
///   unset: `SALT_VERSION`), `COLLATERAL_BPS` (default 1000), `WCOEN_ADDRESS` (Outbe only), the
///   auction settings of DeployAuction and `KEEP_DEPLOYER_AS_OWNER`.
contract DeployAll is DeployScript, DeployRouter, DeploySolverEscrow, DeployAuction {
    struct Config {
        address owner;
        address compact;
        address bridge;
        uint256 collateralBps;
        address wcoen;
        uint256[] remoteChainIds;
        AuctionSettings auction;
    }

    function run() public virtual {
        uint256 deployerPk = vm.envUint("DEPLOYER_PK");
        address deployer = vm.addr(deployerPk);
        // Read before the broadcast: off Outbe the governance account comes from the Outbe node.
        Config memory c = config(deployer);
        string memory salt = saltVersion();
        address factory = create3Factory();
        console2.log("Salt:", salt);

        vm.startBroadcast(deployerPk);
        deployAll(factory, salt, deployer, c);
        vm.stopBroadcast();

        address[5] memory s = addresses(factory, salt, deployer);
        checkStack(s, c);
        logAddresses(s);
        console2.log("=== DeployAll complete ===");
    }

    /// @dev `WCOEN_ADDRESS` is read on Outbe only: elsewhere the escrow would burn slashed collateral.
    function config(address deployer) public returns (Config memory) {
        uint256[] memory remoteChainIds = vm.envUint("REMOTE_CHAIN_IDS", ",");
        _requireDeclaredChain(remoteChainIds);
        return Config({
            owner: vm.envOr("KEEP_DEPLOYER_AS_OWNER", false) ? deployer : governanceOwner(),
            compact: vm.envAddress("COMPACT_ADDRESS"),
            bridge: vm.envAddress("BRIDGE_ADDRESS"),
            collateralBps: vm.envOr("COLLATERAL_BPS", uint256(1000)),
            wcoen: onOutbe() ? vm.envOr("WCOEN_ADDRESS", address(0)) : address(0),
            remoteChainIds: remoteChainIds,
            auction: auctionSettings()
        });
    }

    /// @dev Requires an active broadcast from `deployer`.
    function deployAll(address factory, string memory salt, address deployer, Config memory c) public {
        address escrow = deployEscrow(factory, salt, c.compact, c.collateralBps, c.wcoen, deployer, c.owner);
        address auction = deployAuction(factory, salt, deployer, c.owner, c.auction);
        deployRouter(
            factory,
            salt,
            RouterLinks({bridge: c.bridge, compact: c.compact, escrow: escrow, auction: auction}),
            deployer,
            c.owner,
            c.remoteChainIds
        );
    }

    /// @dev The five intent proxies of `deployer`, the Router last.
    function addresses(address factory, string memory salt, address deployer) public view returns (address[5] memory) {
        return [
            Create3Label.predict(factory, deployer, IntentCreate3.AUCTION, salt),
            Create3Label.predict(factory, deployer, IntentCreate3.SOLVER_ESCROW, salt),
            Create3Label.predict(factory, deployer, IntentCreate3.ROUTER_ALLOCATOR, salt),
            Create3Label.predict(factory, deployer, IntentCreate3.SOLVER_ALLOCATOR, salt),
            Create3Label.predict(factory, deployer, IntentCreate3.ROUTER, salt)
        ];
    }

    /// @dev Prints every proxy of `s` (see addresses).
    function logAddresses(address[5] memory s) public pure {
        _logAddress("INTENT_AUCTION_ADDRESS", s[0]);
        _logAddress("SOLVER_ESCROW_ADDRESS", s[1]);
        _logAddress("ROUTER_ALLOCATOR_ADDRESS", s[2]);
        _logAddress("SOLVER_ALLOCATOR_ADDRESS", s[3]);
        _logAddress("INTENT_ROUTER_ADDRESS", s[4]);
    }

    /// @dev Reverts unless every proxy of `s` (see addresses) holds the links, settings and
    ///      owner that `c` asks for.
    function checkStack(address[5] memory s, Config memory c) public view {
        (address auction, address escrow, address routerAllocator, address solverAllocator, address router) =
            (s[0], s[1], s[2], s[3], s[4]);
        for (uint256 i = 0; i < s.length; i++) {
            _check(s[i], s[i].code.length != 0, "code");
            _check(s[i], Ownable(s[i]).owner() == c.owner, "owner");
        }
        IntentAuction a = IntentAuction(auction);
        _check(auction, a.intentRouter() == router, "intentRouter");
        _check(auction, a.commitPeriod() == c.auction.commitPeriod, "commitPeriod");
        _check(auction, a.revealPeriod() == c.auction.revealPeriod, "revealPeriod");
        _check(auction, a.maxQuotesPerOrder() == c.auction.maxQuotesPerOrder, "maxQuotesPerOrder");
        SolverEscrow e = SolverEscrow(payable(escrow));
        _check(escrow, e.intentRouter() == router, "intentRouter");
        _check(escrow, address(e.COMPACT()) == c.compact, "COMPACT");
        _check(escrow, e.collateralBps() == c.collateralBps, "collateralBps");
        _check(escrow, e.WCOEN() == c.wcoen, "WCOEN");
        _check(solverAllocator, SolverAllocator(solverAllocator).arbiter() == escrow, "arbiter");
        _check(routerAllocator, RouterAllocator(routerAllocator).authorizedOperators(router), "operator");
        IntentRouter r = IntentRouter(router);
        _check(router, address(r.bridge()) == c.bridge, "bridge");
        _check(router, address(r.SOLVER_ESCROW()) == escrow, "SOLVER_ESCROW");
        _check(router, address(r.intentAuction()) == auction, "intentAuction");
        for (uint256 i = 0; i < c.remoteChainIds.length; i++) {
            uint256 chainId = c.remoteChainIds[i];
            bytes memory expected = InteroperableAddress.formatEvmV1(chainId, router);
            // forge-lint: disable-next-line(unsafe-typecast) -- the router took this chain id at initialize
            _check(router, keccak256(r.remoteRouter(uint32(chainId))) == keccak256(expected), "remoteRouter");
        }
    }
}
