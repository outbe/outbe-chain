// SPDX-License-Identifier: GPL-2.0-or-later
pragma solidity ^0.8.0;

/// @title IPayNoteRegistry
/// @notice Handle registry of the PayNote pool, served at the pool address
/// 0x0000000000000000000000000000000000001019 beside `IPayNote`.
///
/// A recipient publishes the keys a sender needs for `IPayNote.transferPayNote` under a
/// handle, in the style of ERC-6538. The sender resolves the handle and needs no
/// other channel to the recipient.
///
/// An entry names no account. The registry never stores or emits the sender of
/// a call, so any address may send `setPayNoteReceiver` for the recipient. A dedicated
/// secp256k1 key controls the entry. That key signs each change and never has
/// to send a transaction. To stay hidden, the recipient must send the call from
/// an address that nothing links to them, or let another party send it.
///
/// The signature is over the EIP-712 message
/// `SetPayNoteReceiver(string handle,bytes32 recipientPk,bytes32 viewX,bytes32 viewY,address newOwner,uint64 nonce)`
/// with the domain `{name: "PayNoteRegistry", version: "1", chainId, verifyingContract: this pool}`.
/// `nonce` is the current nonce of the handle, which `getPayNoteReceiver` returns.
///
/// The pool never reads the registry. A transfer to a recipient that has no
/// handle works as before.
interface IPayNoteRegistry {
    /// @notice The entry of `handle` changed. `nonce` is the nonce after the change.
    /// All-zero keys mean the owner revoked the entry.
    event PayNoteReceiverSet(
        string handle, bytes32 recipientPk, bytes32 viewX, bytes32 viewY, address owner, uint64 nonce
    );

    /// @notice Register `handle`, or change its entry.
    /// @dev The first valid call takes a free handle and its signer may be any
    /// key. Later calls must be signed by the current owner. A handle is never
    /// released: after a revocation only its owner can set keys again.
    /// @param handle 3 to 32 characters from `a-z`, `0-9`, `.`, `-` and `_`.
    /// @param recipientPk The note serial of a key the recipient holds. Must be
    /// a non-zero canonical BN254 field word.
    /// @param viewX The x coordinate of the recipient's Grumpkin view key.
    /// @param viewY The y coordinate. The point must be on the curve.
    /// Zero for all three keys revokes the entry. A free handle cannot be revoked.
    /// @param newOwner The address of the key that controls the entry from now
    /// on. Must be non-zero. Pass the current owner to keep it.
    /// @param signature 65 bytes `r || s || v` with `v` 27 or 28 and a low `s`.
    function setPayNoteReceiver(
        string calldata handle,
        bytes32 recipientPk,
        bytes32 viewX,
        bytes32 viewY,
        address newOwner,
        bytes calldata signature
    ) external;

    /// @notice The entry of `handle`. A free handle returns all zeros. A revoked
    /// handle returns zero keys and a non-zero owner.
    function getPayNoteReceiver(string calldata handle)
        external
        view
        returns (bytes32 recipientPk, bytes32 viewX, bytes32 viewY, address owner, uint64 nonce);
}
