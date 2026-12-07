// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Test} from "forge-std/Test.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";
import {ERC1967Utils} from "@openzeppelin/contracts/proxy/ERC1967/ERC1967Utils.sol";
import {Initializable} from "@openzeppelin/contracts-upgradeable/proxy/utils/Initializable.sol";
import {OwnableUpgradeable} from "@openzeppelin/contracts-upgradeable/access/OwnableUpgradeable.sol";
import {UUPSUpgradeable} from "@openzeppelin/contracts-upgradeable/proxy/utils/UUPSUpgradeable.sol";
import {ResetPeriod} from "the-compact/src/types/ResetPeriod.sol";
import {Scope} from "the-compact/src/types/Scope.sol";

import {IntentAuction} from "../src/IntentAuction.sol";
import {SolverEscrow} from "../src/SolverEscrow.sol";
import {RouterAllocator} from "../src/allocators/RouterAllocator.sol";
import {SolverAllocator} from "../src/allocators/SolverAllocator.sol";
import {IntentRouter} from "../src/router/IntentRouter.sol";
import {MockERC7786Bridge} from "./mocks/MockERC7786Bridge.sol";
import {MockTheCompact} from "./mocks/MockTheCompact.sol";
import {Proxies} from "./utils/Proxies.sol";

/// @dev Each contract keeps its owner and state across an upgrade, and only the owner can upgrade.
contract UpgradeTest is Test {
    uint32 internal constant REMOTE_DOMAIN = 97;

    address internal owner = address(this);
    address internal stranger = makeAddr("stranger");
    address internal operator = makeAddr("operator");

    MockTheCompact internal compact;

    function setUp() public {
        compact = new MockTheCompact();
    }

    function test_Auction_KeepsStateAcrossUpgrade() public {
        IntentAuction auction = Proxies.auction(owner, operator);
        assertEq(auction.commitPeriod(), 5, "default commit period");
        auction.setCommitPeriod(30);

        _upgrade(address(auction), address(new IntentAuction(operator)));

        assertEq(auction.owner(), owner, "owner");
        assertEq(auction.intentRouter(), operator, "router");
        assertEq(auction.commitPeriod(), 30, "commit period");
        assertEq(auction.revealPeriod(), 5, "reveal period");
        assertEq(auction.maxQuotesPerOrder(), 10, "max quotes");
    }

    function test_SolverEscrow_KeepsStateAcrossUpgrade() public {
        SolverAllocator allocator = Proxies.solverAllocator(address(compact), owner, operator);
        bytes12 lockTag = allocator.buildLockTag(Scope.ChainSpecific, ResetPeriod.TenMinutes);
        SolverEscrow escrow = Proxies.solverEscrow(address(compact), lockTag, 1000, owner, operator);

        _upgrade(address(escrow), address(new SolverEscrow(address(compact), lockTag, address(0), operator)));

        assertEq(escrow.owner(), owner, "owner");
        assertEq(escrow.intentRouter(), operator, "intent router");
        assertEq(escrow.collateralBps(), 1000, "collateral bps");
        assertEq(escrow.LOCK_TAG(), lockTag, "lock tag");
    }

    function test_SolverAllocator_KeepsStateAcrossUpgrade() public {
        SolverAllocator allocator = Proxies.solverAllocator(address(compact), owner, operator);
        uint96 allocatorId = allocator.ALLOCATOR_ID();

        _upgrade(address(allocator), address(new SolverAllocator(address(compact), operator)));

        assertGt(uint256(allocatorId), 0, "registered");
        assertEq(allocator.ALLOCATOR_ID(), allocatorId, "allocator id");
        assertEq(allocator.arbiter(), operator, "arbiter");
        assertEq(allocator.owner(), owner, "owner");
    }

    function test_RouterAllocator_KeepsStateAcrossUpgrade() public {
        RouterAllocator allocator = _routerAllocator();
        uint96 allocatorId = allocator.ALLOCATOR_ID();
        allocator.addOperator(operator);

        _upgrade(address(allocator), address(new RouterAllocator(address(compact))));

        assertGt(uint256(allocatorId), 0, "registered");
        assertEq(allocator.ALLOCATOR_ID(), allocatorId, "allocator id");
        assertTrue(allocator.authorizedOperators(operator), "operator");
        assertEq(allocator.owner(), owner, "owner");
    }

    function test_Router_KeepsStateAcrossUpgrade() public {
        (IntentRouter router,) = _router();
        bytes memory remote = InteroperableAddress.formatEvmV1(REMOTE_DOMAIN, address(0xBEEF));
        router.setRemoteRouter(REMOTE_DOMAIN, remote);
        address implementation = address(
            new IntentRouter(
                address(router.bridge()),
                address(compact),
                router.LOCK_TAG(),
                address(0),
                address(router.intentAuction())
            )
        );

        _upgrade(address(router), implementation);

        assertEq(router.owner(), owner, "owner");
        assertEq(router.remoteRouter(REMOTE_DOMAIN), remote, "remote router");
    }

    function test_RevertWhen_NotOwnerUpgrades() public {
        address[5] memory proxies = _deployAll();
        address implementation = address(new IntentAuction(operator));
        for (uint256 i = 0; i < proxies.length; i++) {
            vm.prank(stranger);
            vm.expectRevert(abi.encodeWithSelector(OwnableUpgradeable.OwnableUnauthorizedAccount.selector, stranger));
            UUPSUpgradeable(proxies[i]).upgradeToAndCall(implementation, "");
        }
    }

    function test_RevertWhen_InitializedAgain() public {
        address[5] memory proxies = _deployAll();
        vm.expectRevert(Initializable.InvalidInitialization.selector);
        SolverEscrow(proxies[1]).initialize(stranger, 1000);
        vm.expectRevert(Initializable.InvalidInitialization.selector);
        IntentAuction(proxies[0]).initialize(stranger, 5, 5, 10);
        vm.expectRevert(Initializable.InvalidInitialization.selector);
        SolverAllocator(proxies[2]).initialize(stranger);
        vm.expectRevert(Initializable.InvalidInitialization.selector);
        RouterAllocator(proxies[3]).initialize(stranger, new address[](0));
        vm.expectRevert(Initializable.InvalidInitialization.selector);
        IntentRouter(proxies[4]).initialize(stranger, new IntentRouter.RemoteRouter[](0));
    }

    function test_RevertWhen_ImplementationInitialized() public {
        IntentAuction implementation = new IntentAuction(operator);
        vm.expectRevert(Initializable.InvalidInitialization.selector);
        implementation.initialize(stranger, 5, 5, 10);
    }

    function _deployAll() internal returns (address[5] memory) {
        SolverAllocator solverAllocator = Proxies.solverAllocator(address(compact), owner, operator);
        bytes12 lockTag = solverAllocator.buildLockTag(Scope.ChainSpecific, ResetPeriod.TenMinutes);
        (IntentRouter router,) = _router();
        return [
            address(Proxies.auction(owner, operator)),
            address(Proxies.solverEscrow(address(compact), lockTag, 1000, owner, operator)),
            address(solverAllocator),
            address(_routerAllocator()),
            address(router)
        ];
    }

    function _routerAllocator() internal returns (RouterAllocator) {
        return RouterAllocator(
            Proxies.proxy(
                address(new RouterAllocator(address(compact))),
                abi.encodeCall(RouterAllocator.initialize, (owner, new address[](0)))
            )
        );
    }

    function _router() internal returns (IntentRouter router, address implementation) {
        address bridge = address(new MockERC7786Bridge(block.chainid));
        address auction = address(Proxies.auction(owner, operator));
        implementation = address(new IntentRouter(bridge, address(compact), bytes12(uint96(1)), address(0), auction));
        router = IntentRouter(
            Proxies.proxy(
                implementation, abi.encodeCall(IntentRouter.initialize, (owner, new IntentRouter.RemoteRouter[](0)))
            )
        );
    }

    function _upgrade(address proxy, address implementation) internal {
        UUPSUpgradeable(proxy).upgradeToAndCall(implementation, "");
        assertEq(address(uint160(uint256(vm.load(proxy, ERC1967Utils.IMPLEMENTATION_SLOT)))), implementation, "impl");
    }
}
