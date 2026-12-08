// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Test} from "forge-std/Test.sol";
import {HYPERLANE_CONTROLLER} from "@precompiles/IHyperlaneController.sol";
import {Create3Factory} from "@shared/Create3Factory.sol";
import {CROSSCHAIN_BRIDGE} from "@shared/DeployScript.sol";
import {Config, Core} from "../../script/HyperlaneCreate3.sol";
import {ICrosschainBridgeFund, InitializeController} from "../../script/InitializeController.s.sol";

/// @dev On Outbe the script sends the top-up and the `initialize` call. It refuses each other chain.
contract InitializeControllerTest is Test {
    uint32 internal constant OUTBE = 54322345;
    uint32 internal constant REMOTE = 97;

    InitializeController internal script;
    Config internal c;
    Core internal a;

    function setUp() public {
        script = new InitializeController();
        c.outbe = true;
        c.domains = [OUTBE, REMOTE];
        a = script.addresses(address(new Create3Factory()), "v-test", address(script));
    }

    function test_SendsTheTopUpAndEveryChainToTheController() public {
        vm.deal(address(script), 1 ether);

        vm.expectCall(CROSSCHAIN_BRIDGE, 1 ether, abi.encodeCall(ICrosschainBridgeFund.fund, ()));
        vm.expectCall(HYPERLANE_CONTROLLER, script.initializeCall(a, c));
        script.initializeController(a, c, 1 ether);
    }

    function test_RefusesAChainThatIsNotOutbe() public {
        c.outbe = false;

        vm.expectRevert(abi.encodeWithSelector(InitializeController.NotOutbe.selector, block.chainid));
        script.initializeController(a, c, 0);
    }
}
