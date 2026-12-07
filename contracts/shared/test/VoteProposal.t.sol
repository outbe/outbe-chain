// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {Test} from "forge-std/Test.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {ERC1967Utils} from "@openzeppelin/contracts/proxy/ERC1967/ERC1967Utils.sol";
import {VoteProposal} from "../src/VoteProposal.sol";

contract OwnedProxy is Ownable {
    constructor(address owner_) Ownable(owner_) {}
}

contract VoteProposalHarness is VoteProposal {
    function recordOwnerCall(address deployer, address proxy, bytes memory callData) external {
        _recordOwnerCall(deployer, proxy, callData);
    }

    function _executionDelayBlocks() internal pure override returns (uint256) {
        return 50;
    }
}

contract VoteProposalTest is Test {
    address internal constant DEPLOYER = address(0xD0);
    address internal constant GOVERNANCE = address(0x60F);
    address internal constant IMPLEMENTATION = address(0x1A);

    VoteProposalHarness internal script;

    function setUp() public {
        script = new VoteProposalHarness();
    }

    function test_AnOwnerCallUpgradesToTheCurrentImplementation() public {
        address proxy = address(new OwnedProxy(GOVERNANCE));
        vm.store(proxy, ERC1967Utils.IMPLEMENTATION_SLOT, bytes32(uint256(uint160(IMPLEMENTATION))));

        script.recordOwnerCall(DEPLOYER, proxy, hex"8129fc1c");

        string memory json = script.proposal();
        assertEq(vm.parseJsonUint(json, ".executionDelayBlocks"), 50);
        assertEq(vm.parseJsonUint(json, ".upgrades[0].chainId"), block.chainid);
        assertEq(vm.parseJsonAddress(json, ".upgrades[0].proxy"), proxy);
        assertEq(vm.parseJsonAddress(json, ".upgrades[0].implementation"), IMPLEMENTATION);
        assertEq(vm.parseJsonBytes(json, ".upgrades[0].callData"), hex"8129fc1c");
    }

    function test_AProxyTheDeployerOwnsIsRefused() public {
        address proxy = address(new OwnedProxy(DEPLOYER));
        vm.expectRevert(abi.encodeWithSelector(VoteProposal.DeployerOwns.selector, proxy));
        script.recordOwnerCall(DEPLOYER, proxy, hex"8129fc1c");
    }

    function test_NoEntryIsAnEmptyProposal() public view {
        assertEq(script.proposal(), "");
    }
}
