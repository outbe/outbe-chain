// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {Test} from "forge-std/Test.sol";
import {CROSSCHAIN_BRIDGE} from "@precompiles/ICrosschainBridge.sol";
import {DeployScript} from "../src/DeployScript.sol";

contract DeployScriptHarness is DeployScript {
    uint32 internal constant OUTBE = 54_322_345;
    address public account = address(0x1CA);

    function setAccount(address next) external {
        account = next;
    }

    function outbeChainId() public pure override returns (uint32) {
        return OUTBE;
    }

    function _governanceAccount(uint32) internal view override returns (address) {
        return account;
    }
}

contract DeployScriptTest is Test {
    DeployScriptHarness internal script;

    function setUp() public {
        script = new DeployScriptHarness();
    }

    function test_GovernanceIsCrosschainBridgeOnOutbe() public {
        vm.chainId(script.outbeChainId());
        assertTrue(script.onOutbe());
        assertEq(script.governanceOwner(), CROSSCHAIN_BRIDGE);
    }

    function test_GovernanceIsTheInterchainAccountElsewhere() public {
        vm.chainId(97);
        assertFalse(script.onOutbe());
        assertEq(script.governanceOwner(), address(0x1CA));
    }

    function test_NoInterchainAccountReverts() public {
        vm.chainId(97);
        script.setAccount(address(0));
        vm.expectRevert(abi.encodeWithSelector(DeployScript.NoGovernanceAccount.selector, uint32(97)));
        script.governanceOwner();
    }

    function test_AChainIdAboveUint32Reverts() public {
        uint256 chainId = uint256(type(uint32).max) + 1;
        vm.chainId(chainId);
        vm.expectRevert(abi.encodeWithSelector(DeployScript.DomainTooLarge.selector, chainId));
        script.governanceOwner();
    }
}
