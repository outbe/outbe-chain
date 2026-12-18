// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {Test} from "forge-std/Test.sol";
import {ZeroFeeIcaHook} from "src/ZeroFeeIcaHook.sol";

/// @dev The hook passes only a call message of an Interchain Account of CrosschainBridge.
contract ZeroFeeIcaHookTest is Test {
    address router = makeAddr("ICA router");
    address bridge = makeAddr("crosschain bridge");
    ZeroFeeIcaHook hook;

    function setUp() public {
        hook = new ZeroFeeIcaHook(router, bridge);
    }

    function test_PassesACallMessageOfCrosschainBridge() public {
        hook.postDispatch("", _message(_body(0, bridge)));
    }

    function test_RevertsForAnotherOwner() public {
        vm.expectRevert(ZeroFeeIcaHook.UnauthorizedIcaCall.selector);
        hook.postDispatch("", _message(_body(0, makeAddr("stranger"))));
    }

    function test_RevertsForACommitmentMessage() public {
        vm.expectRevert(ZeroFeeIcaHook.UnauthorizedIcaCall.selector);
        hook.postDispatch("", _message(_body(1, bridge)));
    }

    function test_RevertsForARevealMessage() public {
        // A reveal message has no owner: the type, the ISM and the commitment.
        vm.expectRevert(ZeroFeeIcaHook.UnauthorizedIcaCall.selector);
        hook.postDispatch("", _message(abi.encodePacked(uint8(2), bytes32(uint256(uint160(bridge))), bytes32(0))));
    }

    function test_RevertsForAShortBody() public {
        vm.expectRevert(ZeroFeeIcaHook.UnauthorizedIcaCall.selector);
        hook.postDispatch("", _message(abi.encodePacked(uint8(0), bytes31(0))));
        vm.expectRevert(ZeroFeeIcaHook.UnauthorizedIcaCall.selector);
        hook.postDispatch("", _message(""));
    }

    function test_RevertsForAPayment() public {
        vm.expectRevert(ZeroFeeIcaHook.ValueNotZero.selector);
        hook.postDispatch{value: 1}("", _message(_body(0, bridge)));
    }

    function test_QuoteIsZeroAlsoForAnEmptyBody() public view {
        assertEq(hook.quoteDispatch("", _message("")), 0);
        assertEq(hook.hookType(), 0);
        assertTrue(hook.supportsMetadata(""));
    }

    /// @dev The body of an Interchain Account message: the type, the owner, the ISM, the salt.
    function _body(uint8 messageType, address owner) private pure returns (bytes memory) {
        return abi.encodePacked(messageType, bytes32(uint256(uint160(owner))), bytes32(0), bytes32(0), "calls");
    }

    /// @dev A Hyperlane message with `body`.
    function _message(bytes memory body) private view returns (bytes memory) {
        return abi.encodePacked(
            uint8(3), uint32(0), uint32(1), bytes32(uint256(uint160(router))), uint32(2), bytes32(0), body
        );
    }
}
