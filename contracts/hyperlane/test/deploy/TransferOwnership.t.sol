// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Test} from "forge-std/Test.sol";
import {InterchainAccountRouter} from "@hyperlane-xyz/core/contracts/middleware/InterchainAccountRouter.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {Ownable2Step} from "@openzeppelin/contracts/access/Ownable2Step.sol";
import {Create3Factory} from "@shared/Create3Factory.sol";
import {CROSSCHAIN_BRIDGE} from "@shared/DeployScript.sol";
import {Config, Core} from "../../script/HyperlaneCreate3.sol";
import {TransferOwnership} from "../../script/TransferOwnership.s.sol";

/// @dev The script gives each contract to governance, and the ISM waits for the HyperlaneController.
contract TransferOwnershipTest is Test {
    string internal constant SALT = "v-test";
    uint32 internal constant OUTBE = 54322345;
    uint32 internal constant REMOTE = 97;

    TransferOwnership internal script;
    address internal factory;
    Config internal c;

    function setUp() public {
        script = new TransferOwnership();
        factory = address(new Create3Factory());
        c.owner = address(script);
        c.validators = [makeAddr("validator")];
        c.threshold = 1;
        c.domains = [OUTBE, REMOTE];
    }

    function test_OtherChain_GovernanceIsTheInterchainAccount() public {
        vm.chainId(REMOTE);
        Core memory a = _deploy();
        address governance = script.governanceAccount(a, c);
        assertTrue(governance != address(0) && governance != CROSSCHAIN_BRIDGE);

        script.transferOwnership(a, c, governance);

        _assertOwned(a, governance);
        assertEq(Ownable(a.gasOracle).owner(), governance);
    }

    /// The router on Outbe and the router of another chain compute one account.
    function test_OutbeRouterComputesTheSameAccount() public {
        vm.chainId(REMOTE);
        InterchainAccountRouter remote = InterchainAccountRouter(payable(_deploy().icaRouter));
        vm.chainId(OUTBE);
        factory = address(new Create3Factory());
        InterchainAccountRouter outbe = InterchainAccountRouter(payable(_deploy().icaRouter));

        assertEq(
            outbe.getRemoteInterchainAccount(CROSSCHAIN_BRIDGE, address(remote), address(0), bytes32(0)),
            address(remote.getLocalInterchainAccount(OUTBE, CROSSCHAIN_BRIDGE, address(outbe), address(0)))
        );
    }

    function test_Outbe_GovernanceIsTheBridge() public {
        vm.chainId(OUTBE);
        c.outbe = true;
        Core memory a = _deploy();

        script.transferOwnership(a, c, script.governanceAccount(a, c));

        _assertOwned(a, CROSSCHAIN_BRIDGE);
    }

    function test_SecondRunKeepsTheOwners() public {
        vm.chainId(REMOTE);
        Core memory a = _deploy();
        address governance = script.governanceAccount(a, c);
        script.transferOwnership(a, c, governance);

        script.transferOwnership(a, c, governance);

        _assertOwned(a, governance);
    }

    function _deploy() private returns (Core memory) {
        script.deployAll(factory, SALT, address(script), c);
        return script.addresses(factory, SALT, address(script));
    }

    function _assertOwned(Core memory a, address governance) private view {
        address[5] memory owned = [a.mailbox, a.proxyAdmin, a.protocolFee, a.relay, a.icaRouter];
        for (uint256 i = 0; i < owned.length; i++) {
            assertEq(Ownable(owned[i]).owner(), governance);
        }
        assertEq(Ownable(a.ism).owner(), address(script), "the ISM waits for the HyperlaneController");
        assertEq(Ownable2Step(a.ism).pendingOwner(), governance);
    }
}
