// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Vm} from "forge-std/Vm.sol";
import {Test} from "forge-std/Test.sol";
import {Mailbox} from "@hyperlane-xyz/core/contracts/Mailbox.sol";
import {MerkleTreeHook} from "@hyperlane-xyz/core/contracts/hooks/MerkleTreeHook.sol";
import {IGasOracle} from "@hyperlane-xyz/core/contracts/interfaces/IGasOracle.sol";
import {CheckpointLib} from "@hyperlane-xyz/core/contracts/libs/CheckpointLib.sol";
import {InterchainAccountRouter} from "@hyperlane-xyz/core/contracts/middleware/InterchainAccountRouter.sol";
import {CallLib} from "@hyperlane-xyz/core/contracts/middleware/libs/Call.sol";
import {TestRecipient} from "@hyperlane-xyz/core/contracts/test/TestRecipient.sol";
import {HYPERLANE_CONTROLLER} from "@precompiles/IHyperlaneController.sol";
import {Create3Factory} from "@shared/Create3Factory.sol";
import {CROSSCHAIN_BRIDGE, DeployScript} from "@shared/DeployScript.sol";
import {DeployAll} from "../../script/DeployAll.s.sol";
import {Config, Core} from "../../script/HyperlaneCreate3.sol";
import {ZeroFeeIcaHook} from "../../src/ZeroFeeIcaHook.sol";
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

    function test_OnOutbeOnlyCrosschainBridgeSendsThroughTheRouter_AndPaysNoFee() public {
        vm.chainId(DESTINATION);
        c.outbe = true;
        script.deployAll(factory, SALT, address(script), c);
        Core memory a = script.addresses(factory, SALT, address(script));
        script.checkCore(a, c);
        InterchainAccountRouter router = InterchainAccountRouter(payable(a.icaRouter));

        // The gas oracle of the other chain is the HyperlaneController. A test has no precompile,
        // so a call of the gas oracle reverts: the quote and the dispatch do not call it.
        assertEq(router.quoteGasPayment(ORIGIN), 0);
        uint32 count = Mailbox(a.mailbox).nonce();
        vm.prank(CROSSCHAIN_BRIDGE);
        router.callRemote(ORIGIN, _calls());
        assertEq(Mailbox(a.mailbox).nonce(), count + 1);

        vm.expectRevert(ZeroFeeIcaHook.UnauthorizedIcaCall.selector);
        router.callRemote(ORIGIN, _calls());
    }

    function test_TargetOnlyAcceptsIntexAsIcaOwnerAndStillChargesOtherTransports() public {
        script.deployAll(factory, SALT, address(script), c);
        Core memory a = script.addresses(factory, SALT, address(script));
        InterchainAccountRouter router = InterchainAccountRouter(payable(a.icaRouter));
        assertEq(router.quoteGasPayment(DESTINATION), 0);
        assertEq(address(router.hook()), address(0));
        vm.expectRevert(ZeroFeeIcaHook.UnauthorizedIcaCall.selector);
        router.callRemote(DESTINATION, _calls());
        assertEq(Mailbox(a.mailbox).nonce(), 0);
        vm.prank(a.intexAuctionTargetRouter);
        router.callRemote(DESTINATION, _calls());
        assertEq(Mailbox(a.mailbox).nonce(), 1);
        assertGt(Mailbox(a.mailbox).quoteDispatch(DESTINATION, _toBytes32(address(this)), "paid"), 0);
    }

    address private deliveredBy;

    function receiveFromTarget(bytes calldata payload) external returns (bytes4) {
        require(keccak256(payload) == keccak256("bids"));
        deliveredBy = msg.sender;
        return this.receiveFromTarget.selector;
    }

    function test_TargetIcaMatchesTheCallerOnOutbe() public {
        // Restore the pre-deploy state between domains to reproduce equal CREATE3 addresses.
        uint256 beforeDeployment = vm.snapshotState();
        script.deployAll(factory, SALT, address(script), c);
        Core memory a = script.addresses(factory, SALT, address(script));
        InterchainAccountRouter router = InterchainAccountRouter(payable(a.icaRouter));
        CallLib.Call[] memory calls = _calls();
        calls[0].data = abi.encodeCall(this.receiveFromTarget, ("bids"));
        bytes memory hook = abi.encodePacked(uint16(1), uint256(0), uint256(500_000), a.intexAuctionTargetRouter);
        vm.recordLogs();
        vm.prank(a.intexAuctionTargetRouter);
        bytes32 id = router.callRemote(DESTINATION, calls, hook);
        bytes memory message;
        Vm.Log[] memory logs = vm.getRecordedLogs();
        for (uint256 i; i < logs.length; ++i) {
            if (
                logs[i].emitter == a.mailbox && logs[i].topics[0] == keccak256("Dispatch(address,uint32,bytes32,bytes)")
            ) {
                message = abi.decode(logs[i].data, (bytes));
            }
        }
        assertEq(keccak256(message), id);
        bytes memory metadata = _sign(a, ORIGIN, id);

        assertTrue(vm.revertToState(beforeDeployment));
        vm.chainId(DESTINATION);
        c.outbe = true;
        script.deployAll(factory, SALT, address(script), c);
        address account =
            address(router.getLocalInterchainAccount(ORIGIN, a.intexAuctionTargetRouter, a.icaRouter, address(0)));
        _relay(a, id, message, metadata);
        assertEq(deliveredBy, account);
    }

    function test_MessageGoesFromOutbeToOutbe() public {
        vm.chainId(DESTINATION);
        c.outbe = true;
        script.deployAll(factory, SALT, address(script), c);
        Core memory a = script.addresses(factory, SALT, address(script));
        TestRecipient target = new TestRecipient();
        bytes32 recipient = _toBytes32(address(target));

        // 50_000 gas (the default of the IGP) at the gas price 8 and the rate 1.
        uint256 fee = Mailbox(a.mailbox).quoteDispatch(DESTINATION, recipient, "hello");
        assertEq(fee, 400_000);
        bytes32 id = Mailbox(a.mailbox).dispatch{value: fee}(DESTINATION, recipient, "hello");
        bytes memory message = abi.encodePacked(
            uint8(3), uint32(0), DESTINATION, _toBytes32(address(this)), DESTINATION, recipient, "hello"
        );

        _deliver(a, a, DESTINATION, id, message);

        assertTrue(Mailbox(a.mailbox).delivered(id));
        assertEq(target.lastData(), "hello");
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
        TestRecipient recipient = new TestRecipient();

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
        _relay(destination, id, message, _sign(origin, originDomain, id));
    }

    function _sign(Core memory origin, uint32 originDomain, bytes32 id) private view returns (bytes memory metadata) {
        bytes32 root = MerkleTreeHook(origin.merkleTreeHook).root();
        bytes32 digest = CheckpointLib.digest(originDomain, _toBytes32(origin.merkleTreeHook), root, 0, id);
        metadata = abi.encodePacked(_toBytes32(origin.merkleTreeHook), root, uint32(0));
        for (uint256 i = 0; i < keys.length; i++) {
            (uint8 v, bytes32 r, bytes32 s) = vm.sign(keys[i], digest);
            metadata = abi.encodePacked(metadata, r, s, v);
        }
    }

    function _relay(Core memory destination, bytes32 id, bytes memory message, bytes memory metadata) private {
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

    /// @dev One call of an Interchain Account.
    function _calls() private view returns (CallLib.Call[] memory calls) {
        calls = new CallLib.Call[](1);
        calls[0] = CallLib.Call(_toBytes32(address(this)), 0, "");
    }

    function _toBytes32(address account) private pure returns (bytes32) {
        return bytes32(uint256(uint160(account)));
    }
}
