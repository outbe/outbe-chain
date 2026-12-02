// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Test} from "forge-std/Test.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {CROSSCHAIN_BRIDGE} from "@precompiles/ICrosschainBridge.sol";
import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {HandOver} from "../script/5_HandOver.s.sol";
import {IntentCreate3} from "../script/IntentCreate3.sol";
import {IntentAuction} from "../src/IntentAuction.sol";
import {Proxies} from "./utils/Proxies.sol";

/// @dev A test has no Outbe node, so the harness supplies the Interchain Account of CrosschainBridge.
contract HandOverHarness is HandOver {
    address internal constant GOVERNANCE_ICA = address(uint160(0x1CA));

    function _governanceAccount(uint32) internal pure override returns (address) {
        return GOVERNANCE_ICA;
    }
}

contract HandOverTest is Test {
    address internal constant GOVERNANCE = address(uint160(0x60F));

    HandOverHarness internal script;

    function setUp() public {
        script = new HandOverHarness();
    }

    function test_HandOver_GivesEveryContractToGovernance() public {
        // The script is the deployer: it owns every contract until the hand-over. Every intent
        // contract is a plain Ownable, so five IntentAuction proxies stand for the five contracts.
        address owner = address(script);
        address[5] memory owned = [
            address(Proxies.auction(owner, owner)),
            address(Proxies.auction(owner, owner)),
            address(Proxies.auction(owner, owner)),
            address(Proxies.auction(owner, owner)),
            address(Proxies.auction(owner, owner))
        ];

        script.handOver(GOVERNANCE, owned);
        script.handOver(GOVERNANCE, owned);

        for (uint256 i = 0; i < owned.length; i++) {
            assertEq(Ownable(owned[i]).owner(), GOVERNANCE);
        }
    }

    function test_GovernanceOwner_IsCrosschainBridgeOnOutbeAndItsAccountElsewhere() public {
        vm.setEnv("OUTBE_CHAIN_ID", vm.toString(block.chainid));
        assertEq(script.governanceOwner(), CROSSCHAIN_BRIDGE, "Outbe");

        vm.setEnv("OUTBE_CHAIN_ID", vm.toString(block.chainid + 1));
        assertEq(script.governanceOwner(), address(uint160(0x1CA)), "other chain");
    }

    /// @dev A stack governance owns already: a run sends no transfer and keeps every owner.
    function test_Run_KeepsAStackGovernanceOwns() public {
        Create3Factory factory = new Create3Factory();
        string[5] memory labels = [
            IntentCreate3.AUCTION,
            IntentCreate3.SOLVER_ESCROW,
            IntentCreate3.ROUTER_ALLOCATOR,
            IntentCreate3.SOLVER_ALLOCATOR,
            IntentCreate3.ROUTER
        ];
        address impl = address(new IntentAuction(address(1)));
        for (uint256 i = 0; i < labels.length; i++) {
            vm.prank(vm.addr(1));
            Create3Proxy.deploy(
                factory,
                IntentCreate3.salt(labels[i], "v-test"),
                impl,
                abi.encodeCall(IntentAuction.initialize, (CROSSCHAIN_BRIDGE, 5, 5, 10))
            );
        }
        vm.setEnv("OUTBE_CHAIN_ID", vm.toString(block.chainid));
        vm.setEnv("DEPLOYER_PK", "1");
        vm.setEnv("CREATE3_FACTORY_ADDRESS", vm.toString(address(factory)));
        vm.setEnv("CONTRACT_SALT", "v-test");

        script.run();

        address[5] memory stack = script.stack(vm.addr(1));
        for (uint256 i = 0; i < stack.length; i++) {
            assertEq(Ownable(stack[i]).owner(), CROSSCHAIN_BRIDGE);
        }
    }

    function test_Stack_PredictsTheRouterLast() public {
        Create3Factory factory = new Create3Factory();
        vm.setEnv("CREATE3_FACTORY_ADDRESS", vm.toString(address(factory)));
        vm.setEnv("CONTRACT_SALT", "v-test");

        address[5] memory stack = script.stack(address(this));

        assertEq(stack[0], IntentCreate3.predict(address(factory), address(this), IntentCreate3.AUCTION, "v-test"));
        assertEq(stack[4], IntentCreate3.predict(address(factory), address(this), IntentCreate3.ROUTER, "v-test"));
    }
}
