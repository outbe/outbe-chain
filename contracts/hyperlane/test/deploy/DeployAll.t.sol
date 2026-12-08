// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Test} from "forge-std/Test.sol";
import {Mailbox} from "@hyperlane-xyz/core/contracts/Mailbox.sol";
import {MerkleTreeHook} from "@hyperlane-xyz/core/contracts/hooks/MerkleTreeHook.sol";
import {IGasOracle} from "@hyperlane-xyz/core/contracts/interfaces/IGasOracle.sol";
import {CheckpointLib} from "@hyperlane-xyz/core/contracts/libs/CheckpointLib.sol";
import {TestRecipient} from "@hyperlane-xyz/core/contracts/test/TestRecipient.sol";
import {HYPERLANE_CONTROLLER} from "@precompiles/IHyperlaneController.sol";
import {Create3Factory} from "@shared/Create3Factory.sol";
import {DeployScript} from "@shared/DeployScript.sol";
import {DeployAll} from "../../script/DeployAll.s.sol";
import {Config, Core} from "../../script/HyperlaneCreate3.sol";
import {HyperlaneRelay} from "../../src/HyperlaneRelay.sol";
import {IHyperlaneRelay} from "../../src/interfaces/IHyperlane.sol";

/// @dev The deploy places every Hyperlane contract at its CREATE3 address with its owner and links,
///      a second run keeps it, and a message goes from one deployment to another through the
///      HyperlaneRelay.
contract DeployAllTest is Test {
    string internal constant SALT = "v-test";
    uint32 internal constant ORIGIN = 97;
    uint32 internal constant DESTINATION = 54322345;

    DeployAll internal script;
    address internal factory;
    Config internal c;
    uint256[2] internal keys;

    function setUp() public {
        script = new DeployAll();
        factory = address(new Create3Factory());
        // The script sets the hooks and the routers, so it is the owner, as the deployer is.
        c.owner = address(script);
        (address a, uint256 keyA) = makeAddrAndKey("validator a");
        (address b, uint256 keyB) = makeAddrAndKey("validator b");
        c.validators = [a, b];
        keys = [keyA, keyB];
        c.threshold = 2;
        c.domains = [DESTINATION, ORIGIN];
        vm.chainId(ORIGIN);
    }

    function test_Deploy_GivesEveryContractItsOwnerAndLinks() public {
        script.deployAll(factory, SALT, address(script), c);

        Core memory a = script.addresses(factory, SALT, address(script));
        script.checkCore(a, c);
        assertEq(Mailbox(a.mailbox).localDomain(), ORIGIN);
        assertEq(HyperlaneRelay(payable(a.relay)).hookType(), 4, "the relay is the IGP");
    }

    function test_Deploy_OnOutbeTheGasOracleIsTheController() public {
        vm.chainId(DESTINATION);
        c.outbe = true;

        script.deployAll(factory, SALT, address(script), c);

        Core memory a = script.addresses(factory, SALT, address(script));
        script.checkCore(a, c);
        HyperlaneRelay relay = HyperlaneRelay(payable(a.relay));
        (IGasOracle remote,) = relay.destinationGasConfigs(ORIGIN);
        (IGasOracle own,) = relay.destinationGasConfigs(DESTINATION);
        assertEq(address(remote), HYPERLANE_CONTROLLER, "another chain");
        assertEq(address(own), a.gasOracle, "Outbe");
    }

    function test_MessageGoesFromOutbeToOutbe() public {
        vm.chainId(DESTINATION);
        c.outbe = true;
        script.deployAll(factory, SALT, address(script), c);
        Core memory a = script.addresses(factory, SALT, address(script));
        bytes32 recipient = _toBytes32(a.testRecipient);

        // 50_000 gas (the default of the IGP) at the gas price 8 and the rate 1.
        uint256 fee = Mailbox(a.mailbox).quoteDispatch(DESTINATION, recipient, "hello");
        assertEq(fee, 400_000);
        bytes32 id = Mailbox(a.mailbox).dispatch{value: fee}(DESTINATION, recipient, "hello");
        bytes memory message = abi.encodePacked(
            uint8(3), uint32(0), DESTINATION, _toBytes32(address(this)), DESTINATION, recipient, "hello"
        );

        _deliver(a, a, DESTINATION, id, message);

        assertTrue(Mailbox(a.mailbox).delivered(id));
        assertEq(TestRecipient(payable(a.testRecipient)).lastData(), "hello");
    }

    function test_Deploy_SecondRunKeepsTheContracts() public {
        script.deployAll(factory, SALT, address(script), c);
        uint256 nonce = vm.getNonce(address(script));

        script.deployAll(factory, SALT, address(script), c);

        assertEq(vm.getNonce(address(script)), nonce, "nothing deployed again");
    }

    function test_Check_RevertsOnAnotherOwner() public {
        script.deployAll(factory, SALT, address(script), c);
        Core memory a = script.addresses(factory, SALT, address(script));
        c.owner = address(this);

        vm.expectRevert(abi.encodeWithSelector(DeployScript.LinkMismatch.selector, a.proxyAdmin, "owner"));
        script.checkCore(a, c);
    }

    function test_MessageGoesFromOneDeploymentToAnother() public {
        script.deployAll(factory, SALT, address(script), c);
        Core memory origin = script.addresses(factory, SALT, address(script));
        vm.chainId(DESTINATION);
        address factory2 = address(new Create3Factory());
        script.deployAll(factory2, SALT, address(script), c);
        Core memory destination = script.addresses(factory2, SALT, address(script));
        TestRecipient recipient = TestRecipient(payable(destination.testRecipient));

        vm.chainId(ORIGIN);
        bytes memory message = abi.encodePacked(
            uint8(3), uint32(0), ORIGIN, _toBytes32(address(this)), DESTINATION, _toBytes32(address(recipient)), "hello"
        );
        // The default gas data of Outbe: 50_000 gas at the gas price 8.
        uint256 fee = Mailbox(origin.mailbox).quoteDispatch(DESTINATION, _toBytes32(address(recipient)), "hello");
        assertEq(fee, 400_000);
        bytes32 id = Mailbox(origin.mailbox).dispatch{value: fee}(DESTINATION, _toBytes32(address(recipient)), "hello");
        assertEq(id, keccak256(message), "message");

        vm.chainId(DESTINATION);
        _deliver(origin, destination, ORIGIN, id, message);

        assertTrue(Mailbox(destination.mailbox).delivered(id));
        assertEq(recipient.lastData(), "hello");
        assertGt(c.validators[0].balance, 0, "refund");
    }

    /// @dev The two validators sign the checkpoint of the first message of `origin`, and a validator
    ///      delivers the message through the HyperlaneRelay of `destination`.
    function _deliver(
        Core memory origin,
        Core memory destination,
        uint32 originDomain,
        bytes32 id,
        bytes memory message
    ) private {
        bytes32 root = MerkleTreeHook(origin.merkleTreeHook).root();
        bytes32 digest = CheckpointLib.digest(originDomain, _toBytes32(origin.merkleTreeHook), root, 0, id);
        bytes memory metadata = abi.encodePacked(_toBytes32(origin.merkleTreeHook), root, uint32(0));
        for (uint256 i = 0; i < keys.length; i++) {
            (uint8 v, bytes32 r, bytes32 s) = vm.sign(keys[i], digest);
            metadata = abi.encodePacked(metadata, r, s, v);
        }

        vm.fee(4 gwei);
        vm.deal(destination.relay, 1 ether);
        bytes[] memory metadatas = new bytes[](1);
        bytes[] memory messages = new bytes[](1);
        (metadatas[0], messages[0]) = (metadata, message);
        vm.expectEmit(destination.relay);
        emit IHyperlaneRelay.Delivered(id, c.validators[0]);
        vm.prank(c.validators[0]);
        HyperlaneRelay(payable(destination.relay)).deliver(metadatas, messages);
    }

    function _toBytes32(address account) private pure returns (bytes32) {
        return bytes32(uint256(uint160(account)));
    }
}
