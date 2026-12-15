// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {Test} from "forge-std/Test.sol";
import {Create3Factory} from "@shared/Create3Factory.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";
import {DeployScript} from "@shared/DeployScript.sol";
import {ERC7786Bridge} from "src/ERC7786Bridge.sol";
import {LayerZeroGatewayAdapter} from "src/adapters/LayerZeroGatewayAdapter.sol";
import {HyperlaneGatewayAdapter} from "src/adapters/HyperlaneGatewayAdapter.sol";
import {DeployAll} from "script/DeployAll.s.sol";
import {EndpointV2Mock} from "../mocks/MockLayerZeroEndpoint.sol";
import {MockHyperlaneMailbox} from "../mocks/MockHyperlaneMailbox.sol";

/// @dev The deploy gives the hub and both adapters their owner, delegate and remotes at initialize,
///      a second run keeps them, and the read-back holds.
contract DeployAllTest is Test {
    string internal constant SALT = "v-test";
    address internal constant GOVERNANCE = address(0x60F);
    uint32 internal constant REMOTE = 97;
    uint32 internal constant REMOTE_EID = 30_102;

    DeployAll internal script;
    address internal factory;
    DeployAll.Config internal c;

    function setUp() public {
        script = new DeployAll();
        factory = address(new Create3Factory());
        c.owner = GOVERNANCE;
        c.lzEndpoint = address(new EndpointV2Mock(1));
        c.mailbox = address(new MockHyperlaneMailbox(1));
        c.active = "hyperlane";
        c.remoteChainIds = [block.chainid, uint256(REMOTE)];
        c.remoteEids = [uint256(1), REMOTE_EID];
    }

    function test_Deploy_GivesTheHubItsOwnerAndRemotes() public {
        DeployAll.Hub memory hub = script.deployHub(factory, SALT, address(script), c);

        script.checkHub(hub, c);
        assertEq(hub.gateway, hub.hl, "the active gateway");
        assertEq(hub.outbeAdapter, address(0));
        assertEq(ERC7786Bridge(hub.bridge).getGateway(block.chainid), hub.hl);
        assertEq(LayerZeroGatewayAdapter(hub.lz).chainIdToEid(REMOTE), REMOTE_EID, "LayerZero chain");
        assertEq(HyperlaneGatewayAdapter(hub.hl).chainIdToDomain(REMOTE), REMOTE, "Hyperlane domain");
        assertEq(
            ERC7786Bridge(hub.bridge).remoteBridge(InteroperableAddress.formatEvmV1(block.chainid)),
            InteroperableAddress.formatEvmV1(block.chainid, hub.bridge),
            "own chain hub"
        );
        assertEq(
            HyperlaneGatewayAdapter(hub.hl).routers(uint32(block.chainid)),
            bytes32(uint256(uint160(hub.hl))),
            "own chain router"
        );
    }

    function test_OutbeUsesLoopbackOnlyForTheLocalDomain() public {
        c.deployOutbe = true;
        DeployAll.Hub memory hub = script.deployHub(factory, SALT, address(script), c);
        script.checkHub(hub, c);
        ERC7786Bridge bridge = ERC7786Bridge(hub.bridge);
        assertEq(hub.outbeAdapter, script.addresses(factory, SALT, address(script)).outbeAdapter);
        assertEq(bridge.getGateway(block.chainid), hub.outbeAdapter);
        assertNotEq(hub.outbeAdapter, hub.hl);
        assertEq(bridge.getGateway(REMOTE), hub.hl);
        address local = bridge.getGateway(block.chainid);
        script.deployHub(factory, SALT, address(script), c);
        assertEq(bridge.getGateway(block.chainid), local);
    }

    function test_LoopbackIncludesOwnHubWhenOnlyExternalDomainsAreListed() public {
        c.deployOutbe = true;
        c.remoteChainIds = [uint256(REMOTE)];
        c.remoteEids = [REMOTE_EID];
        DeployAll.Hub memory hub = script.deployHub(factory, SALT, address(script), c);
        script.checkHub(hub, c);
    }

    function test_Predict_MatchesTheDeploy() public {
        DeployAll.Hub memory hub = script.deployHub(factory, SALT, address(script), c);
        DeployAll.Hub memory predicted = script.addresses(factory, SALT, address(script));

        assertEq(predicted.bridge, hub.bridge, "bridge");
        assertEq(predicted.hl, hub.hl, "Hyperlane adapter");
        assertEq(predicted.lz, hub.lz, "LayerZero adapter");
    }

    function test_Deploy_SecondRunKeepsTheHub() public {
        DeployAll.Hub memory hub = script.deployHub(factory, SALT, address(script), c);
        uint256 nonce = vm.getNonce(address(script));

        DeployAll.Hub memory again = script.deployHub(factory, SALT, address(script), c);

        assertEq(vm.getNonce(address(script)), nonce, "nothing deployed again");
        assertEq(again.bridge, hub.bridge, "bridge");
        script.checkHub(again, c);
    }

    function test_Check_RevertsOnAnotherOwner() public {
        DeployAll.Hub memory hub = script.deployHub(factory, SALT, address(script), c);
        c.owner = address(script);

        vm.expectRevert(abi.encodeWithSelector(DeployScript.LinkMismatch.selector, hub.bridge, "owner"));
        script.checkHub(hub, c);
    }
}
