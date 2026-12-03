// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Test} from "forge-std/Test.sol";
import {ERC1967Utils} from "@openzeppelin/contracts/proxy/ERC1967/ERC1967Utils.sol";
import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Label} from "@shared/Create3Label.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {UpgradeProposal} from "@shared/UpgradeProposal.sol";
import {IntentCreate3} from "../../script/IntentCreate3.sol";
import {PrepareUpgrade} from "../../script/PrepareUpgrade.s.sol";
import {IntentAuction} from "../../src/IntentAuction.sol";
import {SolverEscrow} from "../../src/SolverEscrow.sol";
import {IntentRouter} from "../../src/router/IntentRouter.sol";
import {MockERC7786Bridge} from "../mocks/MockERC7786Bridge.sol";
import {MockTheCompact} from "../mocks/MockTheCompact.sol";

/// @dev The test sets the factory, the salt and the source commit itself, so parallel tests share no env value.
contract PrepareUpgradeHarness is PrepareUpgrade {
    address internal create3;
    string internal salt;

    function setCreate3(address create3_, string memory salt_) external {
        create3 = create3_;
        salt = salt_;
    }

    function create3Factory() public view override returns (address) {
        return create3;
    }

    function saltVersion() public view override returns (string memory) {
        return salt;
    }

    string internal commit;

    function setSourceCommit(string memory commit_) external {
        commit = commit_;
    }

    function _sourceCommit() internal view override returns (string memory) {
        return commit;
    }

    function _executionDelayBlocks() internal pure override returns (uint256) {
        return 50;
    }
}

contract PrepareUpgradeTest is Test {
    string internal constant SALT = "v-test";
    uint256 internal constant PK = 0xA11CE;
    bytes12 internal constant LOCK_TAG = bytes12(uint96(7));
    address internal constant GOVERNANCE = address(0x60F);

    PrepareUpgradeHarness internal script;
    address internal factory;
    address internal deployer;
    address internal compact;
    address internal bridge;
    IntentAuction internal auction;
    SolverEscrow internal escrow;
    IntentRouter internal router;

    function setUp() public {
        script = new PrepareUpgradeHarness();
        factory = address(new Create3Factory());
        deployer = vm.addr(PK);
        compact = address(new MockTheCompact());
        bridge = address(new MockERC7786Bridge(block.chainid));
        script.setCreate3(factory, SALT);

        // No allocators here: the script skips a proxy that is not deployed.
        address routerAddress = Create3Label.predict(factory, deployer, IntentCreate3.ROUTER, SALT);
        vm.startPrank(deployer);
        auction = IntentAuction(
            _deploy(
                IntentCreate3.AUCTION,
                address(new IntentAuction(routerAddress)),
                abi.encodeCall(IntentAuction.initialize, (deployer, 5, 5, 10))
            )
        );
        escrow = SolverEscrow(
            _deploy(
                IntentCreate3.SOLVER_ESCROW,
                address(new SolverEscrow(compact, LOCK_TAG, address(0), routerAddress)),
                abi.encodeCall(SolverEscrow.initialize, (deployer, 1000))
            )
        );
        router = IntentRouter(
            _deploy(
                IntentCreate3.ROUTER,
                address(new IntentRouter(bridge, compact, LOCK_TAG, address(escrow), address(auction))),
                abi.encodeCall(IntentRouter.initialize, (deployer, new IntentRouter.RemoteRouter[](0)))
            )
        );
        vm.stopPrank();
    }

    function test_DeployerOwned_UpgradesWithTheKey() public {
        address oldImpl = _implementation(address(router));

        script.prepareChain(PK);

        address newImpl = _implementation(address(router));
        assertTrue(newImpl != oldImpl, "router upgraded");
        _assertRouterImmutables(newImpl);
        assertEq(bytes(script.proposal()).length, 0, "no payload");
    }

    function test_GovernanceOwned_PrintsOnePayloadWithTheLiveImmutables() public {
        _handOver();
        script.setSourceCommit("abc123");

        script.prepareChain(PK);

        string memory payload = script.proposal();
        assertTrue(vm.keyExistsJson(payload, ".upgrades[2]"), "three upgrades");
        assertFalse(vm.keyExistsJson(payload, ".upgrades[3]"), "only the deployed proxies");
        assertEq(vm.parseJsonAddress(payload, ".upgrades[0].proxy"), address(auction));
        assertEq(vm.parseJsonAddress(payload, ".upgrades[1].proxy"), address(escrow));
        assertEq(vm.parseJsonAddress(payload, ".upgrades[2].proxy"), address(router));
        SolverEscrow escrowImpl = SolverEscrow(vm.parseJsonAddress(payload, ".upgrades[1].implementation"));
        assertEq(address(escrowImpl.COMPACT()), compact, "escrow compact kept");
        assertEq(escrowImpl.LOCK_TAG(), LOCK_TAG, "escrow lock tag kept");
        assertEq(escrowImpl.intentRouter(), address(router), "escrow router kept");
        IntentAuction auctionImpl = IntentAuction(vm.parseJsonAddress(payload, ".upgrades[0].implementation"));
        assertEq(auctionImpl.intentRouter(), address(router), "auction router kept");
        _assertRouterImmutables(vm.parseJsonAddress(payload, ".upgrades[2].implementation"));
    }

    function test_RevertWhen_PayloadHasNoSourceCommit() public {
        _handOver();
        vm.expectRevert(UpgradeProposal.MissingSourceCommit.selector);
        script.prepareChain(PK);
    }

    function test_RevertWhen_OwnershipIsMixed() public {
        vm.prank(deployer);
        router.transferOwnership(GOVERNANCE);

        vm.expectRevert(abi.encodeWithSelector(UpgradeProposal.MixedOwnership.selector, address(router)));
        script.prepareChain(PK);
    }

    function _deploy(string memory label, address impl, bytes memory initData) internal returns (address) {
        return Create3Proxy.deploy(Create3Factory(factory), Create3Label.salt(label, SALT), impl, initData);
    }

    function _handOver() internal {
        vm.startPrank(deployer);
        auction.transferOwnership(GOVERNANCE);
        escrow.transferOwnership(GOVERNANCE);
        router.transferOwnership(GOVERNANCE);
        vm.stopPrank();
    }

    function _assertRouterImmutables(address impl) internal view {
        IntentRouter implementation = IntentRouter(impl);
        assertEq(address(implementation.bridge()), bridge, "hub kept");
        assertEq(address(implementation.COMPACT()), compact, "compact kept");
        assertEq(implementation.LOCK_TAG(), LOCK_TAG, "lock tag kept");
        assertEq(address(implementation.SOLVER_ESCROW()), address(escrow), "escrow kept");
        assertEq(address(implementation.intentAuction()), address(auction), "auction kept");
    }

    function _implementation(address proxy) internal view returns (address) {
        return address(uint160(uint256(vm.load(proxy, ERC1967Utils.IMPLEMENTATION_SLOT))));
    }
}
