// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {Test} from "forge-std/Test.sol";
import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {HyperlaneRelay} from "src/HyperlaneRelay.sol";
import {IHyperlaneRelay, IInterchainGasPaymaster, IIsm, IMailbox} from "src/interfaces/IHyperlane.sol";

/// A Mailbox that delivers a message when its first byte is not `REFUSE`. The first byte selects
/// the behaviour of the recipient: `BURN` uses all the gas, `REENTER` calls the relay again.
contract RelayTestMailbox {
    bytes1 constant REFUSE = 0x01;
    bytes1 constant BURN = 0x02;
    bytes1 constant REENTER = 0x03;

    mapping(bytes32 => bool) public delivered;
    HyperlaneRelay public relay;

    function setRelay(HyperlaneRelay relay_) external {
        relay = relay_;
    }

    function process(bytes calldata, bytes calldata message) external payable {
        bytes32 id = keccak256(message);
        require(!delivered[id], "Mailbox: already delivered");
        bytes1 kind = message[0];
        require(kind != REFUSE, "recipient: refused");
        if (kind == BURN) {
            while (true) {}
        }
        if (kind == REENTER) relay.deliver(new bytes[](0), new bytes[](0));
        delivered[id] = true;
    }
}

contract RelayTestIsm {
    address[] validators;

    constructor(address[] memory validators_) {
        validators = validators_;
    }

    function validatorsAndThreshold(bytes calldata) external view returns (address[] memory, uint8) {
        return (validators, 1);
    }
}

contract RelayTestIgp {
    address payable public beneficiary;
    uint256 public claims;

    function setBeneficiary(address payable beneficiary_) external {
        beneficiary = beneficiary_;
    }

    function claim() external {
        ++claims;
        (bool sent,) = beneficiary.call{value: address(this).balance}("");
        require(sent, "IGP: claim failed");
    }

    receive() external payable {}
}

contract HyperlaneRelayTest is Test {
    uint256 constant GAS_PRICE = 10 gwei;
    uint256 constant BASE_FEE = 4 gwei;

    address owner = makeAddr("owner");
    address validator = makeAddr("validator");
    address stranger = makeAddr("stranger");

    RelayTestMailbox mailbox;
    RelayTestIgp igp;
    HyperlaneRelay relay;

    function setUp() public {
        address[] memory validators = new address[](2);
        validators[0] = makeAddr("other validator");
        validators[1] = validator;
        mailbox = new RelayTestMailbox();
        igp = new RelayTestIgp();
        relay = new HyperlaneRelay(
            IMailbox(address(mailbox)),
            IIsm(address(new RelayTestIsm(validators))),
            IInterchainGasPaymaster(address(igp)),
            owner
        );
        mailbox.setRelay(relay);
        igp.setBeneficiary(payable(address(relay)));
        vm.txGasPrice(GAS_PRICE);
        vm.fee(BASE_FEE);
    }

    function test_BatchGivesAnEventForEachMessageThatIsNotDelivered() public {
        bytes[] memory messages = _messages(hex"00aa", hex"01bb", hex"00cc");
        _deliver(stranger, _messages(hex"00cc"));

        vm.recordLogs();
        _deliver(validator, messages);

        assertTrue(mailbox.delivered(keccak256(messages[0])));
        assertFalse(mailbox.delivered(keccak256(messages[1])));
        // The third message was delivered before: no event.
        assertEq(vm.getRecordedLogs().length, 2);
    }

    function test_EventsNameTheMessageAndTheRelayer() public {
        bytes[] memory messages = _messages(hex"00aa", hex"01bb");

        vm.expectEmit(address(relay));
        emit IHyperlaneRelay.Delivered(keccak256(messages[0]), validator);
        vm.expectEmit(address(relay));
        emit IHyperlaneRelay.Failed(keccak256(messages[1]), validator);
        _deliver(validator, messages);
    }

    function test_ValidatorGetsTheGasOfTheDeliveredMessages() public {
        vm.deal(address(relay), 1 ether);

        _deliver(validator, _messages(hex"00aa", hex"00bb"));

        uint256 refund = validator.balance;
        // Two delivered messages and one transaction, at the base fee.
        assertGt(refund, (60_000 + 2 * 30_000) * BASE_FEE);
        assertEq(refund % BASE_FEE, 0);
        assertEq(address(relay).balance, 1 ether - refund);
    }

    function test_NoRefundForAnAccountThatIsNoValidator() public {
        vm.deal(address(relay), 1 ether);

        bytes[] memory messages = _messages(hex"00aa");
        _deliver(stranger, messages);

        assertTrue(mailbox.delivered(keccak256(messages[0])));
        assertEq(stranger.balance, 0);
        assertEq(address(relay).balance, 1 ether);
    }

    function test_NoRefundForMessagesThatFailedOrWereDelivered() public {
        vm.deal(address(relay), 1 ether);
        _deliver(stranger, _messages(hex"00aa"));

        _deliver(validator, _messages(hex"00aa", hex"01bb"));

        assertEq(validator.balance, 0);
    }

    function test_NoBalanceDeliversWithNoRefund() public {
        bytes[] memory messages = _messages(hex"00aa");
        _deliver(validator, messages);

        assertTrue(mailbox.delivered(keccak256(messages[0])));
        assertEq(validator.balance, 0);
        assertEq(igp.claims(), 0);
    }

    function test_SmallBalancePaysAllOfIt() public {
        vm.deal(address(relay), 1 wei);

        _deliver(validator, _messages(hex"00aa"));

        assertEq(validator.balance, 1 wei);
        assertEq(address(relay).balance, 0);
    }

    function test_TakesTheIgpBalanceWhenItsOwnIsTooSmall() public {
        vm.deal(address(igp), 1 ether);

        _deliver(validator, _messages(hex"00aa"));

        assertEq(igp.claims(), 1);
        assertEq(address(igp).balance, 0);
        assertGt(validator.balance, 0);
        assertEq(address(relay).balance, 1 ether - validator.balance);
    }

    function test_DoesNotCallTheIgpWhenItsBalanceIsSufficient() public {
        vm.deal(address(relay), 1 ether);
        vm.deal(address(igp), 1 ether);

        _deliver(validator, _messages(hex"00aa"));

        assertEq(igp.claims(), 0);
        assertEq(address(igp).balance, 1 ether);
    }

    function test_IgpWithAnotherBeneficiaryDoesNotStopTheDelivery() public {
        igp.setBeneficiary(payable(address(this)));
        vm.deal(address(igp), 1 ether);

        bytes[] memory messages = _messages(hex"00aa");
        _deliver(validator, messages);

        assertTrue(mailbox.delivered(keccak256(messages[0])));
        assertEq(validator.balance, 0);
    }

    function test_RefundDoesNotPayThePriorityFee() public {
        vm.deal(address(relay), 100 ether);
        vm.txGasPrice(1000 gwei);

        _deliver(validator, _messages(hex"00aa"));

        assertEq(validator.balance % BASE_FEE, 0);
        assertLt(validator.balance, 1_000_000 * BASE_FEE);
    }

    function test_RecipientCannotEnterTheRelayAgain() public {
        bytes[] memory messages = _messages(hex"03aa");

        vm.expectEmit(address(relay));
        emit IHyperlaneRelay.Failed(keccak256(messages[0]), validator);
        _deliver(validator, messages);

        assertFalse(mailbox.delivered(keccak256(messages[0])));
    }

    function test_CallThatUsesAllTheGasReverts() public {
        bytes[] memory messages = _messages(hex"02aa");

        vm.prank(validator);
        vm.expectRevert(HyperlaneRelay.InsufficientGas.selector);
        relay.deliver{gas: 500_000}(new bytes[](1), messages);
    }

    function test_LengthMismatchReverts() public {
        vm.expectRevert(HyperlaneRelay.LengthMismatch.selector);
        relay.deliver(new bytes[](2), _messages(hex"00aa"));
    }

    function test_OwnerWithdraws() public {
        vm.deal(address(relay), 1 ether);

        vm.prank(owner);
        relay.withdraw(payable(stranger), 0.4 ether);

        assertEq(stranger.balance, 0.4 ether);
    }

    function test_OnlyTheOwnerWithdraws() public {
        vm.prank(stranger);
        vm.expectRevert(abi.encodeWithSelector(Ownable.OwnableUnauthorizedAccount.selector, stranger));
        relay.withdraw(payable(stranger), 1);
    }

    function _deliver(address relayer, bytes[] memory messages) private {
        vm.prank(relayer);
        relay.deliver(new bytes[](messages.length), messages);
    }

    function _messages(bytes memory a) private pure returns (bytes[] memory messages) {
        messages = new bytes[](1);
        messages[0] = a;
    }

    function _messages(bytes memory a, bytes memory b) private pure returns (bytes[] memory messages) {
        messages = new bytes[](2);
        (messages[0], messages[1]) = (a, b);
    }

    function _messages(bytes memory a, bytes memory b, bytes memory c) private pure returns (bytes[] memory messages) {
        messages = new bytes[](3);
        (messages[0], messages[1], messages[2]) = (a, b, c);
    }

    receive() external payable {}
}
