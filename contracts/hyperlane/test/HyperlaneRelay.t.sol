// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {Test} from "forge-std/Test.sol";
import {TransparentUpgradeableProxy} from "@hyperlane-xyz/core/contracts/upgrade/TransparentUpgradeableProxy.sol";
import {InterchainGasPaymaster} from "@hyperlane-xyz/core/contracts/hooks/igp/InterchainGasPaymaster.sol";
import {IInterchainGasPaymaster} from "@hyperlane-xyz/core/contracts/interfaces/IInterchainGasPaymaster.sol";
import {IGasOracle} from "@hyperlane-xyz/core/contracts/interfaces/IGasOracle.sol";
import {HyperlaneRelay} from "src/HyperlaneRelay.sol";
import {IHyperlaneRelay, IIsm, IMailbox} from "src/interfaces/IHyperlane.sol";

/// A recipient below the Mailbox: one call level deeper than the Mailbox.
contract RelayTestRecipient {
    mapping(uint256 => uint256) slots;

    function burn() external pure {
        while (true) {}
    }

    /// About 220,000 gas.
    function work() external {
        for (uint256 i; i < 10; ++i) {
            slots[i] = 1;
        }
    }
}

/// A Mailbox that delivers a message when its first byte is not `REFUSE`. The first byte selects
/// the behaviour of the recipient: `BURN` uses all the gas, `REENTER` calls the relay again,
/// `BURN_BELOW` uses all the gas in a call of the Mailbox, `WORK` uses about 220,000 gas in a call
/// of the Mailbox.
contract RelayTestMailbox {
    bytes1 constant REFUSE = 0x01;
    bytes1 constant BURN = 0x02;
    bytes1 constant REENTER = 0x03;
    bytes1 constant BURN_BELOW = 0x04;
    bytes1 constant WORK = 0x05;

    RelayTestRecipient immutable RECIPIENT = new RelayTestRecipient();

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
        if (kind == BURN_BELOW) RECIPIENT.burn();
        if (kind == WORK) RECIPIENT.work();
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

/// A gas oracle with one price for each chain: 1 gas unit costs 1 gwei of the local token.
contract RelayTestOracle is IGasOracle {
    function getExchangeRateAndGasPrice(uint32) external pure returns (uint128, uint128) {
        return (1e10, 1 gwei);
    }
}

contract HyperlaneRelayTest is Test {
    uint256 constant GAS_PRICE = 10 gwei;
    uint256 constant BASE_FEE = 4 gwei;

    address owner = makeAddr("owner");
    address validator = makeAddr("validator");
    address stranger = makeAddr("stranger");
    address freeSender = makeAddr("free sender");

    RelayTestMailbox mailbox;
    HyperlaneRelay relay;

    function setUp() public {
        address[] memory validators = new address[](2);
        validators[0] = makeAddr("other validator");
        validators[1] = validator;
        mailbox = new RelayTestMailbox();
        address implementation = address(
            new HyperlaneRelay(IMailbox(address(mailbox)), IIsm(address(new RelayTestIsm(validators))), freeSender)
        );
        address proxy = _predictNext();
        relay = HyperlaneRelay(
            payable(new TransparentUpgradeableProxy(
                    implementation,
                    makeAddr("proxy admin"),
                    abi.encodeCall(InterchainGasPaymaster.initialize, (owner, proxy))
                ))
        );
        mailbox.setRelay(relay);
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
    }

    function test_SmallBalancePaysAllOfIt() public {
        vm.deal(address(relay), 1 wei);

        _deliver(validator, _messages(hex"00aa"));

        assertEq(validator.balance, 1 wei);
        assertEq(address(relay).balance, 0);
    }

    function test_FeeOfAMessageThatLeavesPaysTheRefund() public {
        InterchainGasPaymaster.GasParam[] memory params = new InterchainGasPaymaster.GasParam[](1);
        params[0] = InterchainGasPaymaster.GasParam(7, InterchainGasPaymaster.DomainGasConfig(new RelayTestOracle(), 0));
        vm.prank(owner);
        relay.setDestinationGasConfigs(params);
        uint256 fee = relay.quoteGasPayment(7, 1_000_000);
        vm.deal(stranger, fee);
        vm.prank(stranger);
        relay.payForGas{value: fee}(bytes32(uint256(1)), 7, 1_000_000, stranger);

        _deliver(validator, _messages(hex"00aa"));

        assertGt(validator.balance, 0);
        assertEq(address(relay).balance, fee - validator.balance);
    }

    function test_ClaimMovesNothing() public {
        assertEq(relay.beneficiary(), address(relay));
        vm.deal(address(relay), 1 ether);

        vm.prank(stranger);
        relay.claim();

        assertEq(address(relay).balance, 1 ether);
    }

    function test_ImplementationCannotBeInitialized() public {
        HyperlaneRelay implementation = new HyperlaneRelay(IMailbox(address(mailbox)), IIsm(address(0)), address(0));
        vm.expectRevert("Initializable: contract is already initialized");
        implementation.initialize(stranger, stranger);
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

    function test_CallBelowTheMailboxThatUsesAllTheGasReverts() public {
        bytes[] memory messages = _messages(hex"04aa");

        vm.prank(validator);
        vm.expectRevert(HyperlaneRelay.InsufficientGas.selector);
        relay.deliver{gas: 500_000}(new bytes[](1), messages);
    }

    function test_SmallGasLimitGivesNoFailedEvent() public {
        bytes[] memory messages = _messages(hex"05aa");

        // Less gas than the recipient uses: no Failed event, the call reverts.
        vm.prank(validator);
        vm.expectRevert(HyperlaneRelay.InsufficientGas.selector);
        relay.deliver{gas: 150_000}(new bytes[](1), messages);

        vm.expectEmit(address(relay));
        emit IHyperlaneRelay.Delivered(keccak256(messages[0]), validator);
        vm.prank(validator);
        relay.deliver{gas: 1_000_000}(new bytes[](1), messages);
    }

    function test_FreeSenderPaysNoFee() public {
        _setOracle();
        bytes memory message = _hyperlaneMessage(freeSender);

        assertEq(relay.quoteDispatch("", message), 0);
        vm.expectEmit(address(relay));
        emit IInterchainGasPaymaster.GasPayment(keccak256(message), 7, 50_000, 0);
        relay.postDispatch("", message);
    }

    function test_AnotherSenderPaysTheFee() public {
        _setOracle();
        bytes memory message = _hyperlaneMessage(stranger);

        // 50,000 gas (the default of the IGP) at 1 gwei.
        assertEq(relay.quoteDispatch("", message), 50_000 gwei);
        vm.expectRevert("IGP: insufficient interchain gas payment");
        relay.postDispatch("", message);
    }

    function test_FreeSenderDoesNotReadTheGasOracle() public {
        // No gas oracle for the domain: a quote for another sender reverts.
        assertEq(relay.quoteDispatch("", _hyperlaneMessage(freeSender)), 0);
        vm.expectRevert();
        relay.quoteDispatch("", _hyperlaneMessage(stranger));
    }

    function test_NoFreeSenderWhenItIsZero() public {
        HyperlaneRelay plain = new HyperlaneRelay(IMailbox(address(mailbox)), IIsm(address(0)), address(0));
        assertEq(plain.FREE_SENDER(), address(0));
        // The quote of the zero sender reads the gas oracle, as for each sender: there is none.
        vm.expectRevert();
        plain.quoteDispatch("", _hyperlaneMessage(address(0)));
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
        vm.expectRevert("Ownable: caller is not the owner");
        relay.withdraw(payable(stranger), 1);
    }

    /// The address of the next contract that this test creates.
    function _setOracle() private {
        InterchainGasPaymaster.GasParam[] memory params = new InterchainGasPaymaster.GasParam[](1);
        params[0] = InterchainGasPaymaster.GasParam(7, InterchainGasPaymaster.DomainGasConfig(new RelayTestOracle(), 0));
        vm.prank(owner);
        relay.setDestinationGasConfigs(params);
    }

    /// @dev A Hyperlane message from `sender` on this chain to domain 7.
    function _hyperlaneMessage(address sender) private view returns (bytes memory) {
        return abi.encodePacked(
            uint8(3), uint32(0), uint32(block.chainid), bytes32(uint256(uint160(sender))), uint32(7), bytes32(0), "body"
        );
    }

    function _predictNext() private view returns (address) {
        return vm.computeCreateAddress(address(this), vm.getNonce(address(this)));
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
