// SPDX-License-Identifier: MIT

pragma solidity ^0.8.30;

import {InterchainGasPaymaster} from "@hyperlane-xyz/core/contracts/hooks/igp/InterchainGasPaymaster.sol";
import {ReentrancyGuardTransient} from "@openzeppelin/contracts/utils/ReentrancyGuardTransient.sol";
import {IHyperlaneRelay, IIsm, IMailbox} from "./interfaces/IHyperlane.sol";

/**
 * @dev The InterchainGasPaymaster of Hyperlane and the delivery contract of the Hyperlane relayers
 * of Outbe, in one contract.
 *
 * It is the IGP hook of the local Mailbox: a message that leaves this chain pays its fee to this
 * contract. Each validator runs a relayer. The relayers send every delivery through this contract, and not
 * to the Mailbox. The contract:
 *
 * * delivers more than one message in one transaction,
 * * emits {Delivered} or {Failed} for each message, with the address of the relayer,
 * * pays the gas of the delivered messages back to a relayer that is a validator of the ISM. The
 *   payment comes from the fees of the IGP: they are the balance of this contract.
 *
 * The delivery check of the Hyperlane liveness reads the two events.
 *
 * The beneficiary of the IGP is this contract, so `claim` moves nothing. The owner takes the
 * balance with {withdraw}.
 *
 * A message of {FREE_SENDER} pays no fee. On Outbe that sender is the Interchain Account router:
 * only the CrosschainBridge precompile sends through it (see ZeroFeeIcaHook), so the
 * messages of the protocol need no balance.
 *
 * The Mailbox and the ISM are immutable. The contract is deployed behind a proxy, as the IGP of
 * Hyperlane is. It adds no storage to the IGP.
 */
contract HyperlaneRelay is InterchainGasPaymaster, IHyperlaneRelay, ReentrancyGuardTransient {
    /// @dev The local Hyperlane Mailbox.
    IMailbox public immutable MAILBOX;

    /// @dev The multisig ISM of the HyperlaneController on this chain. Its validators get a refund.
    IIsm public immutable ISM;

    /// @dev The sender whose messages pay no fee. The zero address: each sender pays.
    address public immutable FREE_SENDER;

    /// @dev `metadata` and `messages` do not have the same length.
    error LengthMismatch();

    /// @dev A Mailbox call did not have sufficient gas.
    error InsufficientGas();

    /// @dev The transfer of {withdraw} failed.
    error WithdrawFailed();

    constructor(IMailbox mailbox, IIsm ism, address freeSender) {
        MAILBOX = mailbox;
        ISM = ism;
        FREE_SENDER = freeSender;
        _disableInitializers();
    }

    /// @dev Takes a transfer from each account, and the transfer of `claim` from this contract.
    receive() external payable {}

    /**
     * @inheritdoc IHyperlaneRelay
     * @dev
     * For each message:
     *
     * * A message that is delivered is passed. It gets no event.
     * * A Mailbox call that passes gives {Delivered}.
     * * A Mailbox call that reverts gives {Failed}. The other messages are not affected.
     *
     * Reverts with {InsufficientGas} when a Mailbox call can have failed for lack of gas. A relayer
     * cannot get a {Failed} event with a small gas limit.
     *
     * Pays the gas of the delivered messages to the caller: see {_refund}.
     */
    function deliver(bytes[] calldata metadata, bytes[] calldata messages) external nonReentrant {
        uint256 count = messages.length;
        require(metadata.length == count, LengthMismatch());
        uint256 gasUsed;
        for (uint256 i; i < count; ++i) {
            bytes32 id = keccak256(messages[i]);
            if (MAILBOX.delivered(id)) continue;
            uint256 gasBefore = gasleft();
            try MAILBOX.process(metadata[i], messages[i]) {
                // 30,000 gas: the calldata of the message and the work around the Mailbox call. The
                // contract does not measure them. Measured with 14 signatures, plus a margin.
                gasUsed += gasBefore - gasleft() + 30_000;
                emit Delivered(id, msg.sender);
            } catch {
                // A call that fails for lack of gas leaves a small part of the gas. EIP-150: each
                // call level keeps 1/64 of its gas, so a failure 18 call levels below this one
                // leaves less than 1/4. A recipient that refuses the message returns the gas that
                // it did not use. To get a Failed event, the caller gives a gas limit that is 4/3
                // of the gas of the failed call or more.
                require(gasleft() > gasBefore / 4, InsufficientGas());
                emit Failed(id, msg.sender);
            }
        }
        // 60,000 gas: the base gas of a transaction, the first call of the Mailbox and the refund.
        if (gasUsed != 0) _refund(gasUsed + 60_000);
    }

    /// @dev The fee of a message: 0 for {FREE_SENDER}. The quote and the payment use it. It does
    ///      not read the gas oracle for {FREE_SENDER}.
    function _quoteGasPayment(address feeToken, uint32 destinationDomain, uint256 gasLimit, address sender)
        internal
        view
        override
        returns (uint256)
    {
        if (sender == FREE_SENDER && sender != address(0)) return 0;
        return super._quoteGasPayment(feeToken, destinationDomain, gasLimit, sender);
    }

    /// @dev Sends `amount` of the balance to `to`.
    function withdraw(address payable to, uint256 amount) external onlyOwner {
        (bool sent,) = to.call{value: amount}("");
        require(sent, WithdrawFailed());
    }

    /**
     * @dev Pays `gasUsed` gas units to the caller, when the caller is a validator of the ISM.
     *
     * The price of one gas unit is the base fee of the block. The caller pays the priority fee:
     * a caller that makes blocks cannot set a large priority fee and take it from the contract.
     * The payment is at most the balance: with no balance the caller gets nothing, and the
     * delivery stays.
     */
    function _refund(uint256 gasUsed) private {
        if (!_isValidator(msg.sender)) return;
        uint256 amount = gasUsed * block.basefee;
        if (amount > address(this).balance) amount = address(this).balance;
        if (amount == 0) return;
        // A caller that does not take the payment gets none. The delivery stays.
        (bool sent,) = msg.sender.call{value: amount}("");
        sent;
    }

    /// @dev True when `account` is a validator of the ISM. False when the ISM call reverts.
    function _isValidator(address account) private view returns (bool) {
        try ISM.validatorsAndThreshold("") returns (address[] memory validators, uint8) {
            for (uint256 i; i < validators.length; ++i) {
                if (validators[i] == account) return true;
            }
        } catch {}
        return false;
    }
}
