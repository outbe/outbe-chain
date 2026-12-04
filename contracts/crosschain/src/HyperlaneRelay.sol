// SPDX-License-Identifier: MIT

pragma solidity ^0.8.30;

import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {ReentrancyGuardTransient} from "@openzeppelin/contracts/utils/ReentrancyGuardTransient.sol";
import {Math} from "@openzeppelin/contracts/utils/math/Math.sol";
import {IHyperlaneRelay, IInterchainGasPaymaster, IIsm, IMailbox} from "./interfaces/IHyperlane.sol";

/**
 * @dev The delivery contract of the Hyperlane relayers of Outbe.
 *
 * Each validator runs a relayer. The relayers send every delivery through this contract, and not
 * to the Mailbox. The contract:
 *
 * * delivers more than one message in one transaction,
 * * emits {Delivered} or {Failed} for each message, with the address of the relayer,
 * * pays the gas of the delivered messages back to a relayer that is a validator of the ISM,
 * * is the beneficiary of the IGP, and takes the balance of the IGP when its own is too small.
 *
 * The delivery check of the Hyperlane liveness reads the two events.
 *
 * The Mailbox, the ISM and the IGP are immutable. The contract is not upgradeable: a new version
 * is a new deploy and a new address in the HyperlaneController.
 */
contract HyperlaneRelay is IHyperlaneRelay, Ownable, ReentrancyGuardTransient {
    /// @dev The local Hyperlane Mailbox.
    IMailbox public immutable MAILBOX;

    /// @dev The multisig ISM of the HyperlaneController on this chain. Its validators get a refund.
    IIsm public immutable ISM;

    /// @dev The IGP of the local Mailbox. This contract is its beneficiary.
    IInterchainGasPaymaster public immutable IGP;

    /// @dev `metadata` and `messages` do not have the same length.
    error LengthMismatch();

    /// @dev A Mailbox call did not have sufficient gas.
    error InsufficientGas();

    /// @dev The transfer of {withdraw} failed.
    error WithdrawFailed();

    constructor(IMailbox mailbox, IIsm ism, IInterchainGasPaymaster igp, address owner_) Ownable(owner_) {
        MAILBOX = mailbox;
        ISM = ism;
        IGP = igp;
    }

    /// @dev Takes the balance of the IGP and the transfers of the owner.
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
                // EIP-150: the call got 63/64 of the gas. A call that used all of it leaves 1/64.
                require(gasleft() > gasBefore / 63, InsufficientGas());
                emit Failed(id, msg.sender);
            }
        }
        // 60,000 gas: the base gas of a transaction, the first call of the Mailbox and the refund.
        if (gasUsed != 0) _refund(gasUsed + 60_000);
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
     * When the balance is too small and the IGP has a balance, the contract takes the balance of
     * the IGP first. The payment is at most the balance: with no balance the caller
     * gets nothing, and the delivery stays.
     */
    function _refund(uint256 gasUsed) private {
        if (!_isValidator(msg.sender)) return;
        uint256 amount = gasUsed * block.basefee;
        if (address(this).balance < amount && address(IGP).balance != 0) {
            // An IGP with another beneficiary, or one that reverts, must not stop a delivery.
            try IGP.claim() {} catch {}
        }
        amount = Math.min(amount, address(this).balance);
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
