// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Test} from "forge-std/Test.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";
import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Label} from "@shared/Create3Label.sol";
import {DeployScript} from "@shared/DeployScript.sol";
import {DeployAll} from "../../script/DeployAll.s.sol";
import {DeployAuction} from "../../script/2_DeployAuction.s.sol";
import {IntentCreate3} from "../../script/IntentCreate3.sol";
import {IntentAuction} from "../../src/IntentAuction.sol";
import {SolverAllocator} from "../../src/allocators/SolverAllocator.sol";
import {IntentRouter} from "../../src/router/IntentRouter.sol";
import {MockERC7786Bridge} from "../mocks/MockERC7786Bridge.sol";
import {MockTheCompact} from "../mocks/MockTheCompact.sol";

/// @dev The deploy places every intent proxy at its CREATE3 address with its owner, links, remote
///      routers and settings from initialize, a second run keeps it, and the read-back holds.
contract DeployAllTest is Test {
    string internal constant SALT = "v-test";
    address internal constant GOVERNANCE = address(0x60F);
    uint256 internal constant REMOTE = 97;

    DeployAll internal script;
    address internal factory;
    DeployAll.Config internal c;

    function setUp() public {
        script = new DeployAll();
        factory = address(new Create3Factory());
        c.owner = GOVERNANCE;
        c.compact = address(new MockTheCompact());
        c.bridge = address(new MockERC7786Bridge(block.chainid));
        c.collateralBps = 1000;
        c.remoteChainIds = [block.chainid, REMOTE];
        c.auction = DeployAuction.AuctionSettings({commitPeriod: 7, revealPeriod: 6, maxQuotesPerOrder: 4});
    }

    function test_Deploy_GivesEveryProxyItsOwnerLinksAndSettings() public {
        script.deployAll(factory, SALT, address(script), c);

        address[5] memory stack = _stack();
        script.checkStack(stack, c);
        address router = _predict(IntentCreate3.ROUTER);
        assertEq(stack[4], router, "router last");
        assertEq(
            SolverAllocator(_predict(IntentCreate3.SOLVER_ALLOCATOR)).arbiter(), _predict(IntentCreate3.SOLVER_ESCROW)
        );
        assertEq(IntentAuction(_predict(IntentCreate3.AUCTION)).commitPeriod(), 7, "commit period");
        assertEq(
            IntentRouter(router).remoteRouter(uint32(REMOTE)),
            InteroperableAddress.formatEvmV1(REMOTE, router),
            "remote"
        );
        assertEq(
            IntentRouter(router).remoteRouter(uint32(block.chainid)),
            InteroperableAddress.formatEvmV1(block.chainid, router),
            "own chain"
        );
    }

    function test_Deploy_SecondRunKeepsTheStack() public {
        script.deployAll(factory, SALT, address(script), c);
        uint256 nonce = vm.getNonce(address(script));

        script.deployAll(factory, SALT, address(script), c);

        assertEq(vm.getNonce(address(script)), nonce, "nothing deployed again");
        script.checkStack(_stack(), c);
    }

    function test_Check_RevertsOnAnotherOwner() public {
        script.deployAll(factory, SALT, address(script), c);
        c.owner = address(script);
        address[5] memory stack = _stack();

        vm.expectRevert(abi.encodeWithSelector(DeployScript.LinkMismatch.selector, stack[0], "owner"));
        script.checkStack(stack, c);
    }

    function _stack() internal view returns (address[5] memory) {
        return [
            _predict(IntentCreate3.AUCTION),
            _predict(IntentCreate3.SOLVER_ESCROW),
            _predict(IntentCreate3.ROUTER_ALLOCATOR),
            _predict(IntentCreate3.SOLVER_ALLOCATOR),
            _predict(IntentCreate3.ROUTER)
        ];
    }

    function _predict(string memory label) internal view returns (address) {
        return Create3Label.predict(factory, address(script), label, SALT);
    }
}
