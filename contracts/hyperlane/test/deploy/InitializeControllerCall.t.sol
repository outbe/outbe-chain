// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Test} from "forge-std/Test.sol";
import {IHyperlaneController} from "@precompiles/IHyperlaneController.sol";
import {Create3Factory} from "@shared/Create3Factory.sol";
import {Config, Core} from "../../script/HyperlaneCreate3.sol";
import {InitializeControllerCall} from "../../script/InitializeControllerCall.s.sol";

/// @dev On Outbe the script gives the `initialize` call. It refuses each other chain.
contract InitializeControllerCallTest is Test {
    uint32 internal constant OUTBE = 54322345;
    uint32 internal constant REMOTE = 97;

    InitializeControllerCall internal script;
    Config internal c;
    Core internal a;

    function setUp() public {
        script = new InitializeControllerCall();
        c.outbe = true;
        c.domains = [OUTBE, REMOTE];
        a = script.addresses(address(new Create3Factory()), "v-test", address(script));
    }

    function test_TheCallHasTheContractsOfEveryChain() public view {
        address[] memory isms = new address[](2);
        address[] memory hooks = new address[](2);
        address[] memory validatorAnnounces = new address[](2);
        address[] memory relays = new address[](2);
        for (uint256 i = 0; i < 2; i++) {
            (isms[i], hooks[i], validatorAnnounces[i], relays[i]) =
            (a.ism, a.merkleTreeHook, a.validatorAnnounce, a.relay);
        }
        assertEq(
            script.initializeCall(a, c),
            abi.encodeCall(
                IHyperlaneController.initialize, (a.icaRouter, c.domains, isms, hooks, validatorAnnounces, relays)
            )
        );
    }

    function test_RefusesAChainThatIsNotOutbe() public {
        c.outbe = false;

        vm.expectRevert(abi.encodeWithSelector(InitializeControllerCall.NotOutbe.selector, block.chainid));
        script.initializeCall(a, c);
    }
}
