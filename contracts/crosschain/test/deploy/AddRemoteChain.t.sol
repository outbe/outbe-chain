// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {Test} from "forge-std/Test.sol";
import {ERC1967Utils} from "@openzeppelin/contracts/proxy/ERC1967/ERC1967Utils.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";
import {Create3Factory} from "@shared/Create3Factory.sol";
import {AddRemoteChainProposal} from "@shared/AddRemoteChainProposal.sol";
import {VoteProposal} from "@shared/VoteProposal.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {ERC7786Bridge} from "src/ERC7786Bridge.sol";
import {HyperlaneGatewayAdapter} from "src/adapters/HyperlaneGatewayAdapter.sol";
import {AddRemoteChain} from "../../script/AddRemoteChain.s.sol";
import {MockHyperlaneMailbox} from "../mocks/MockHyperlaneMailbox.sol";

contract AddRemoteChainHarness is AddRemoteChain {
    address internal factory;

    constructor(address factory_) {
        factory = factory_;
    }

    function create3Factory() public view override returns (address) {
        return factory;
    }

    function saltVersion() public pure override returns (string memory) {
        return "v-add-remote-chain";
    }

    function _executionDelayBlocks() internal pure override returns (uint256) {
        return 50;
    }
}

contract AddRemoteChainTest is Test {
    uint32 internal constant NEW_CHAIN = 424_242;
    address internal constant GOVERNANCE = address(0x60F);

    AddRemoteChainHarness internal script;
    address internal deployer = makeAddr("deployer");
    ERC7786Bridge internal hub;
    HyperlaneGatewayAdapter internal adapter;

    function setUp() public {
        Create3Factory factory = new Create3Factory();
        script = new AddRemoteChainHarness(address(factory));
        address mailbox = address(new MockHyperlaneMailbox(1));
        vm.startPrank(deployer);
        adapter = HyperlaneGatewayAdapter(
            _deploy(
                factory,
                "HyperlaneGatewayAdapter",
                address(new HyperlaneGatewayAdapter(mailbox)),
                abi.encodeCall(
                    HyperlaneGatewayAdapter.initialize, (GOVERNANCE, new HyperlaneGatewayAdapter.RemoteRouter[](0))
                )
            )
        );
        hub = ERC7786Bridge(
            _deploy(
                factory,
                "ERC7786Bridge",
                address(new ERC7786Bridge()),
                abi.encodeCall(ERC7786Bridge.initialize, (GOVERNANCE, address(adapter), new bytes[](0), address(0)))
            )
        );
        vm.stopPrank();
    }

    function test_TheVoteSetsTheNewChainOnTheHubAndTheDeployedAdapter() public {
        script.addRemoteChain(deployer, NEW_CHAIN);
        string memory json = script.proposal();

        assertEq(vm.parseJsonAddress(json, ".upgrades[0].proxy"), address(hub));
        assertEq(
            vm.parseJsonBytes(json, ".upgrades[0].callData"),
            abi.encodeCall(ERC7786Bridge.setRemoteBridge, (InteroperableAddress.formatEvmV1(NEW_CHAIN, address(hub))))
        );
        assertEq(vm.parseJsonAddress(json, ".upgrades[1].proxy"), address(adapter));
        assertEq(
            vm.parseJsonBytes(json, ".upgrades[1].callData"),
            abi.encodeCall(
                HyperlaneGatewayAdapter.setRouterWithChain,
                (NEW_CHAIN, bytes32(uint256(uint160(address(adapter)))), uint256(NEW_CHAIN))
            )
        );
        assertFalse(vm.keyExistsJson(json, ".upgrades[2]"), "no LayerZero adapter on this chain");
        assertEq(vm.parseJsonAddress(json, ".upgrades[0].implementation"), _implementation(address(hub)));
        assertEq(vm.parseJsonAddress(json, ".upgrades[1].implementation"), _implementation(address(adapter)));
    }

    function test_TheNewChainItselfIsRefused() public {
        vm.chainId(NEW_CHAIN);
        vm.expectRevert(abi.encodeWithSelector(AddRemoteChainProposal.NewChainListed.selector, NEW_CHAIN));
        script.addRemoteChain(deployer, NEW_CHAIN);
    }

    function test_AHubTheDeployerOwnsIsRefused() public {
        vm.prank(GOVERNANCE);
        hub.transferOwnership(deployer);
        vm.expectRevert(abi.encodeWithSelector(VoteProposal.DeployerOwns.selector, address(hub)));
        script.addRemoteChain(deployer, NEW_CHAIN);
    }

    function test_AChainIdAboveUint32IsRefused() public {
        uint256 chainId = uint256(type(uint32).max) + 1;
        vm.expectRevert(abi.encodeWithSelector(AddRemoteChainProposal.ChainIdTooLarge.selector, chainId));
        script.addRemoteChain(deployer, chainId);
    }

    function _implementation(address proxy) internal view returns (address) {
        return address(uint160(uint256(vm.load(proxy, ERC1967Utils.IMPLEMENTATION_SLOT))));
    }

    function _deploy(Create3Factory factory, string memory label, address impl, bytes memory initData)
        internal
        returns (address)
    {
        return Create3Proxy.deploy(factory, keccak256(abi.encodePacked(label, "v-add-remote-chain")), impl, initData);
    }
}
