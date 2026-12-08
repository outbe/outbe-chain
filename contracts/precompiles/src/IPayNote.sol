// SPDX-License-Identifier: GPL-2.0-or-later
pragma solidity ^0.8.0;

/// @title IPayNote
/// @notice Shielded pool at 0x0000000000000000000000000000000000001019.
/// A deposit pulls `amountMinor` of `asset` from the caller into this pool. Then it
/// appends a note commitment to an incremental Merkle tree. The pool keeps the
/// value until a spend. A settlement spend approves a settlement receiver for the
/// spent amount and calls it; the receiver pulls the amount. A withdrawal transfers the spent
/// amount to a recipient. The value of a change note stays in the pool. The runtime always derives the commitment from the
/// transfer it actually performed. Opaque caller-supplied commitments are
/// prohibited, so Merkle membership attests both the asset and the amount.
///
/// Spending consumes a frozen `outbe.paynote` UltraHonkKeccak proof.
/// Any address may send a `settle` or a `withdraw`: the proof binds the receiver
/// or the recipient.
///
/// A transfer locks a note to a recipient's public key, which is the note serial
/// of a key the recipient holds. The recipient accepts or declines it. After 30
/// days the sender may take it back.
///
/// The pool hides who owns a note, not who sends a transaction. The recipient
/// of a locked note sees the sender of the `transferPayNote` that created it. The
/// sender of a locked note knows its nullifier, so they see who resolves it.
/// To hide both addresses, the sender deposits for themselves and uses `transferPayNote`, and
/// the recipient calls `completePayNoteTransfer` before they spend. Any address may
/// send `transferPayNote`, `completePayNoteTransfer`, `mergePayNotes` and `withdraw` for the
/// holder: the proof fixes the outcome, so the sender of the transaction cannot change it.
interface IPayNote {
    /// @notice The pool holds no vault for this asset.
    error AssetVaultMissing(address asset);
    /// @notice A field-typed argument is not a canonical BN254 word.
    error NonCanonicalField(string field);
    /// @notice An argument that must be non-zero was zero.
    error MustBeNonZero(string field);
    /// @notice This commitment is already in the tree.
    error PayNoteCommitmentExists(bytes32 commitment);
    /// @notice The commitment tree is at its 2^32-leaf capacity.
    error PayNoteTreeFull();

    /// @notice Deposit `amountMinor` of `asset` into the pool under `noteSn`.
    /// @dev `noteSn` is the note serial number — a hiding commitment to the spend key,
    /// chosen off-chain as `P(NOTE_SN, [spendKey])`. It reveals nothing about the key.
    /// The deposit appends an ordinary note, which its holder can spend at once.
    /// `asset == address(0)` deposits native COEN: `msg.value` must equal `amountMinor`.
    /// An ERC20 deposit must send no value. A native note can be merged and
    /// withdrawn. It cannot settle.
    /// @param asset ERC20 to deposit, which must have a registered reserve vault,
    /// or `address(0)` for native COEN.
    /// @param amountMinor Units to deposit. For an ERC20, the caller must approve
    /// this pool, and the pool must receive exactly `amountMinor`.
    /// @param noteSn Caller-supplied note serial. Must be a non-zero canonical
    /// BN254 field word.
    function deposit(address asset, uint256 amountMinor, bytes32 noteSn) external payable;

    /// @notice Atomically consume 2..maxMergeInputs same-asset notes and append
    /// one ordinary note for their exact sum. Any address may send the proof.
    /// @dev Accepts the active outbe.paynote.merge combined proof. Amounts and
    /// keys remain private. No tokens move and no settlement is performed.
    function mergePayNotes(bytes calldata proof) external;

    /// @notice Transfer `spendAmountMinor` of one note out of the pool to `recipient`, as
    /// the note's ERC20 or, for a native note, as COEN. Any address may send
    /// the proof.
    /// @dev Verifies the proof, nullifies the note and appends the change note,
    /// if there is one. The proof must carry the withdrawal context of
    /// `recipient`: the canonical BN254 element of
    /// `keccak256(0x04 || bytes32(recipient) || bytes32(0) || bytes32(0))`. A
    /// proof bound to another recipient or to a settlement reverts.
    /// @param proof Combined public inputs and proof of `outbe.paynote`.
    /// @param recipient Receiver of the amount. Must not be zero or this pool.
    function withdraw(bytes calldata proof, address recipient) external;

    /// @notice Spend `spendAmountMinor` of one ERC20 note to settle entity `id` at
    /// `receiver`. Any address may send the proof.
    /// @dev Accepts an `outbe.paynote` proof. A locked transfer note must be
    /// completed with `completePayNoteTransfer` first. A native note cannot settle.
    /// The pool:
    /// - requires `receiver` to answer ERC-165 `supportsInterface` with true for
    ///   `type(ISettlementReceiver).interfaceId`
    /// - verifies the proof, nullifies the note and appends the change note, if
    ///   there is one
    /// - approves `receiver` for `spendAmountMinor` of the note's asset and calls
    ///   `receiver.settle(id, asset, spendAmountMinor, data)`, with the spent amount as
    ///   the cap of the payment
    /// - requires that the call took exactly `spendAmountMinor` from the pool, and
    ///   clears the allowance
    /// A revert of the receiver reverts the whole call with the receiver's revert
    /// data, and the note stays unspent.
    ///
    /// The receiver takes only what the settlement costs, so the note must spend
    /// exactly the cost. A cost in the issuance currency of an entity moves with the
    /// VWAP snapshot. Pay in the reference currency, where the cost has no
    /// conversion, to keep a proof valid until it is included.
    ///
    /// The proof must carry the settlement context: the canonical BN254 element of
    /// `keccak256(0x07 || bytes32(receiver) || bytes32(id) || keccak256(data))`. A
    /// proof bound to another receiver, id or data, or to a withdrawal, reverts.
    /// @param receiver Contract that implements `ISettlementReceiver`. Must
    /// not be zero or this pool.
    /// @param id Entity to settle inside `receiver`.
    /// @param data Extra arguments for `receiver`. Can be empty.
    /// @param proof Combined public inputs and proof of `outbe.paynote`.
    function settle(address receiver, uint256 id, bytes calldata data, bytes calldata proof) external;

    /// @notice Lock part of one note to a recipient and announce it to them.
    /// Any address may send the proof.
    /// @dev Accepts the active `outbe.paynote.transfer` combined proof. Nullifies
    /// the note and appends a locked transfer note and, for a partial transfer,
    /// the change note. Amounts and both parties remain private. No tokens move.
    /// The recipient can resolve the locked note at once. The sender can
    /// take it back from the proof's public `deadline` on, which must be at least
    /// 30 days after the block timestamp.
    ///
    /// The announcement follows ERC-5564. The pool does not open it. It only
    /// checks both lengths and that the proof's public `context` commits to
    /// both values, so the sender of the transaction cannot replace them.
    /// @param proof The combined transfer proof.
    /// @param ephemeralPubKey The sender's one-time Grumpkin public key, 64
    /// bytes: `x || y`.
    /// @param metadata 145 bytes. Byte 0 is the view tag. The next 112 bytes
    /// are the note details, encrypted to the recipient's view key. The last
    /// 32 bytes are the sender's KYC commitment in the clear: a canonical
    /// BN254 word, or zero for a transfer without KYC. The commitment is
    /// salted per transfer, so it does not link the transfers of one sender.
    /// The pool does not verify it yet.
    /// @param kycProof Reserved for the proof of a non-zero KYC commitment.
    /// The pool ignores it for now.
    function transferPayNote(
        bytes calldata proof,
        bytes calldata ephemeralPubKey,
        bytes calldata metadata,
        bytes calldata kycProof
    ) external;

    /// @notice Turn a locked transfer note into an ordinary note. Any address
    /// may send the proof.
    /// @dev Accepts the active `outbe.paynote.transfer_complete` combined proof. The
    /// recipient accepts with a serial of their own, or declines with the
    /// sender's return serial. The sender takes the note back once the deadline has
    /// passed. The proof's public `not_before` must not be after the block
    /// timestamp; a sender's proof holds only if the deadline is not after it.
    function completePayNoteTransfer(bytes calldata proof) external;

    /// @notice Maximum input count supported by the active merge circuit.
    function maxMergeInputs() external view returns (uint32 count);

    /// @notice Latest commitment-tree root.
    function currentRoot() external view returns (bytes32 root);

    /// @notice Number of leaves appended so far. `0` means a pristine tree.
    function leafCount() external view returns (uint64 count);

    /// @notice Whether `root` is inside the 32-root acceptance window. Proofs
    /// are built against a root that may go stale as deposits land, so the pool
    /// accepts any root in the window, not just the latest.
    function isKnownRoot(bytes32 root) external view returns (bool known);

    /// @notice Whether `nullifier` has already been spent.
    function isSpent(bytes32 nullifier) external view returns (bool spent);

    /// @notice Whether `commitment` is already a leaf of the tree.
    function hasCommitment(bytes32 commitment) external view returns (bool present);

    /// @notice A commitment was appended to the pool's tree.
    /// @param commitment The appended commitment (indexed).
    /// @param leafIndex Zero-based leaf position of the append.
    /// @param rootAfter Tree root after the append.
    /// @param asset The note's bound ERC20 (indexed).
    /// @param amountMinor Deposited public amount. `0` is the sentinel for a
    /// change or merged note, whose value is private.
    event PayNoteCreated(
        bytes32 indexed commitment, uint32 leafIndex, bytes32 rootAfter, address indexed asset, uint256 amountMinor
    );

    /// @notice A note was spent through `settle` or `withdraw`.
    /// @param asset The spent note's bound ERC20, or zero for COEN (indexed).
    /// @param context Statement bound by the proof (indexed).
    /// @param nullifier The spent nullifier (indexed).
    /// @param amountMinor Units that the spend takes from the note.
    event PayNoteRedeemed(
        address indexed asset, bytes32 indexed context, bytes32 indexed nullifier, uint256 amountMinor
    );

    /// @notice A `withdraw` transferred the spent amount to `recipient`. Follows the
    /// `PayNoteRedeemed` of the same spend, which gives the asset
    /// and the amount.
    /// @param nullifier The spent nullifier (indexed).
    /// @param recipient Receiver of the amount (indexed).
    event PayNoteWithdrawn(bytes32 indexed nullifier, address indexed recipient);

    /// @notice A note was locked to a recipient. `PayNoteCreated` follows for the
    /// locked note and for the change note, if there is one. A recipient scans
    /// these events with their view key to find the notes locked to them.
    /// @param asset The note's bound ERC20, or zero for COEN (indexed).
    /// @param lockedCommitment The locked transfer note (indexed).
    /// @param nullifier The spent nullifier (indexed).
    /// @param deadline Unix time from which the sender may take the note back.
    /// @param ephemeralPubKey The sender's one-time Grumpkin public key.
    /// @param metadata The view tag, then the encrypted note details.
    event PayNoteTransferred(
        address indexed asset,
        bytes32 indexed lockedCommitment,
        bytes32 indexed nullifier,
        uint64 deadline,
        bytes ephemeralPubKey,
        bytes metadata
    );

    /// @notice A locked transfer note became an ordinary note: accepted,
    /// declined or returned to the sender. `PayNoteCreated` follows for the output.
    /// @param asset The note's bound ERC20, or zero for COEN (indexed).
    /// @param outputCommitment The ordinary note created (indexed).
    /// @param nullifier The nullifier of the locked note (indexed).
    event PayNoteTransferCompleted(address indexed asset, bytes32 indexed outputCommitment, bytes32 indexed nullifier);

    /// @notice These canonical nullifiers were consumed to create one note.
    /// @dev Input commitments and all amounts remain private. PayNoteCreated supplies
    /// the output's tree index and root to existing indexers.
    event PayNotesMerged(address indexed asset, bytes32 indexed outputCommitment, bytes32[] nullifiers);
}
