// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {Test} from "forge-std/Test.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {ERC1967Utils} from "@openzeppelin/contracts/proxy/ERC1967/ERC1967Utils.sol";
import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {UpgradeProposal} from "@shared/UpgradeProposal.sol";
import {ERC7786Bridge} from "src/ERC7786Bridge.sol";
import {OutbeLoopbackAdapter} from "src/adapters/OutbeLoopbackAdapter.sol";
import {HyperlaneGatewayAdapter} from "src/adapters/HyperlaneGatewayAdapter.sol";
import {PrepareUpgrade} from "../../script/PrepareUpgrade.s.sol";
import {MockHyperlaneMailbox} from "../mocks/MockHyperlaneMailbox.sol";

/// @dev The test sets the factory, the salt, the source commit and the deployer itself, so parallel
///      tests share no env value.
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
    address internal deployer;

    function setSourceCommit(string memory commit_) external {
        commit = commit_;
    }

    function setDeployer(address deployer_) external {
        deployer = deployer_;
    }

    function _deployerAddress(uint256 pk) internal view override returns (address) {
        return deployer == address(0) ? super._deployerAddress(pk) : deployer;
    }

    function _sourceCommit() internal view override returns (string memory) {
        return commit;
    }

    function _executionDelayBlocks() internal pure override returns (uint256) {
        return 50;
    }
}

contract PrepareUpgradeTest is Test {
    string internal constant SALT = "v-prepare-upgrade";
    uint256 internal constant PK = 0xA11CE;
    uint256 internal constant OTHER_PK = 0xB0B0;
    address internal constant GOVERNANCE = address(0x60F);

    PrepareUpgradeHarness internal script;
    Create3Factory internal factory;
    address internal deployer;
    address internal mailbox;
    ERC7786Bridge internal hub;
    HyperlaneGatewayAdapter internal adapter;

    function setUp() public {
        script = new PrepareUpgradeHarness();
        factory = new Create3Factory();
        deployer = vm.addr(PK);
        mailbox = address(new MockHyperlaneMailbox(1));
        script.setCreate3(address(factory), SALT);

        // A Hyperlane-only stack: no LayerZero adapter here.
        vm.startPrank(deployer);
        adapter = HyperlaneGatewayAdapter(
            _deploy(
                "HyperlaneGatewayAdapter",
                address(new HyperlaneGatewayAdapter(mailbox)),
                abi.encodeCall(
                    HyperlaneGatewayAdapter.initialize, (deployer, new HyperlaneGatewayAdapter.RemoteRouter[](0))
                )
            )
        );
        hub = ERC7786Bridge(
            _deploy(
                "ERC7786Bridge",
                address(new ERC7786Bridge()),
                abi.encodeCall(ERC7786Bridge.initialize, (deployer, address(adapter), new bytes[](0), address(0)))
            )
        );
        vm.stopPrank();
    }

    function test_LoopbackUpgradePreservesHubAndOwner() public {
        vm.startPrank(deployer);
        address local = _deploy(
            "OutbeLoopbackAdapter",
            address(new OutbeLoopbackAdapter(address(hub))),
            abi.encodeCall(OutbeLoopbackAdapter.initialize, (deployer))
        );
        hub.setGateway(block.chainid, local);
        vm.stopPrank();
        address beforeUpgrade = _implementation(local);
        script.prepareChain(PK);
        assertNotEq(_implementation(local), beforeUpgrade);
        assertEq(OutbeLoopbackAdapter(local).HUB(), address(hub));
        assertEq(OutbeLoopbackAdapter(local).owner(), deployer);
        assertEq(hub.getGateway(block.chainid), local);
    }

    function test_DeployerOwned_UpgradesWithTheKey() public {
        address oldImpl = _implementation(address(adapter));

        script.prepareChain(PK);

        address newImpl = _implementation(address(adapter));
        assertTrue(newImpl != oldImpl, "adapter upgraded");
        assertEq(address(HyperlaneGatewayAdapter(newImpl).MAILBOX()), mailbox, "mailbox kept");
        assertEq(adapter.owner(), deployer, "owner kept");
        assertEq(bytes(script.proposal()).length, 0, "no payload");
    }

    function test_GovernanceOwned_PrintsOnePayloadWithTheLiveImmutables() public {
        _handOver();
        script.setSourceCommit("abc123");

        script.prepareChain(PK);

        string memory payload = script.proposal();
        assertEq(vm.parseJsonString(payload, ".operation"), "upgradeContracts");
        assertEq(vm.parseJsonUint(payload, ".executionDelayBlocks"), 50);
        assertTrue(vm.keyExistsJson(payload, ".upgrades[1]"), "two upgrades");
        assertFalse(vm.keyExistsJson(payload, ".upgrades[2]"), "only the deployed proxies");
        assertEq(vm.parseJsonAddress(payload, ".upgrades[0].proxy"), address(hub));
        assertEq(vm.parseJsonAddress(payload, ".upgrades[1].proxy"), address(adapter));
        assertEq(vm.parseJsonUint(payload, ".upgrades[1].chainId"), block.chainid);
        address impl = vm.parseJsonAddress(payload, ".upgrades[1].implementation");
        assertEq(address(HyperlaneGatewayAdapter(impl).MAILBOX()), mailbox, "mailbox kept");
    }

    function test_ChainListedTwice_IsPreparedOnce() public {
        _handOver();
        script.setSourceCommit("abc123");

        script.prepareChain(PK);
        script.prepareChain(PK);

        assertFalse(vm.keyExistsJson(script.proposal(), ".upgrades[2]"), "no duplicate upgrades");
    }

    /// @dev CREATE3 puts the stack at the same addresses on every chain, so one EVM stands in for two.
    function test_TwoChains_ShareOnePayload() public {
        _handOver();
        script.setSourceCommit("abc123");

        vm.chainId(1);
        script.prepareChain(PK);
        vm.chainId(2);
        script.prepareChain(PK);
        vm.chainId(1);
        script.prepareChain(PK);

        string memory payload = script.proposal();
        assertEq(vm.parseJsonUint(payload, ".upgrades[0].chainId"), 1);
        assertEq(vm.parseJsonUint(payload, ".upgrades[2].chainId"), 2);
        assertEq(vm.parseJsonAddress(payload, ".upgrades[3].proxy"), address(adapter));
        assertFalse(vm.keyExistsJson(payload, ".upgrades[4]"), "each chain once");
        assertEq(
            address(HyperlaneGatewayAdapter(vm.parseJsonAddress(payload, ".upgrades[3].implementation")).MAILBOX()),
            mailbox,
            "mailbox kept"
        );
    }

    function test_AnyKey_PreparesThePayloadOfTheDeployersStack() public {
        _handOver();
        script.setSourceCommit("abc123");
        script.setDeployer(deployer);

        script.prepareChain(OTHER_PK);

        assertEq(vm.parseJsonAddress(script.proposal(), ".upgrades[1].proxy"), address(adapter));
    }

    function test_RevertWhen_AnotherKeyUpgradesTheDeployersStack() public {
        script.setDeployer(deployer);

        vm.expectRevert(abi.encodeWithSelector(UpgradeProposal.NotTheDeployerKey.selector, deployer));
        script.prepareChain(OTHER_PK);
    }

    function test_RevertWhen_PayloadHasNoSourceCommit() public {
        _handOver();
        vm.expectRevert(UpgradeProposal.MissingSourceCommit.selector);
        script.prepareChain(PK);
    }

    function test_RevertWhen_OwnershipIsMixed() public {
        vm.prank(deployer);
        adapter.transferOwnership(GOVERNANCE);

        vm.expectRevert(abi.encodeWithSelector(UpgradeProposal.MixedOwnership.selector, address(adapter)));
        script.prepareChain(PK);
    }

    function _deploy(string memory label, address impl, bytes memory initData) internal returns (address) {
        return Create3Proxy.deploy(factory, keccak256(abi.encodePacked(label, SALT)), impl, initData);
    }

    function _handOver() internal {
        vm.startPrank(deployer);
        Ownable(address(hub)).transferOwnership(GOVERNANCE);
        Ownable(address(adapter)).transferOwnership(GOVERNANCE);
        vm.stopPrank();
    }

    function _implementation(address proxy) internal view returns (address) {
        return address(uint160(uint256(vm.load(proxy, ERC1967Utils.IMPLEMENTATION_SLOT))));
    }
}
