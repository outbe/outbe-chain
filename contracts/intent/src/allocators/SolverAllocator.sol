// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {OwnableUpgradeable} from "@openzeppelin/contracts-upgradeable/access/OwnableUpgradeable.sol";
import {UUPSUpgradeable} from "@openzeppelin/contracts-upgradeable/proxy/utils/UUPSUpgradeable.sol";

import {IAllocator} from "the-compact/src/interfaces/IAllocator.sol";
import {ITheCompact} from "the-compact/src/interfaces/ITheCompact.sol";
import {IdLib} from "the-compact/src/lib/IdLib.sol";
import {ResetPeriod} from "the-compact/src/types/ResetPeriod.sol";
import {Scope} from "the-compact/src/types/Scope.sol";

/// @title SolverAllocator
/// @notice Allocator for The Compact that manages solver collateral resource locks.
/// @dev Roles:
///      - Standard ERC6909 transfers (attest): blocked - solvers must use escrow.withdraw().
///      - Allocated transfers / claims (authorizeClaim): only arbiter (escrow) is authorized.
///
/// Deploy order:
///   1. Deploy SolverAllocator(_compact, escrow) behind a proxy, with the escrow's CREATE3 address
///   2. lockTag = allocator.buildLockTag(Scope.ChainSpecific, ResetPeriod.ThirtyDays)
///   3. Deploy SolverEscrow(_compact, lockTag, ...)
///
/// UUPS upgradeable behind an ERC1967 proxy. The proxy registers itself with The Compact in
/// `initialize`, so the allocator id stays with the proxy address across upgrades.
contract SolverAllocator is IAllocator, OwnableUpgradeable, UUPSUpgradeable {
    // ============ Constants ============

    string public constant VERSION = "1.0.0";

    // ============ Immutables ============

    /// @notice The Compact contract
    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    ITheCompact public immutable COMPACT;

    /// @custom:oz-upgrades-unsafe-allow state-variable-immutable
    address private immutable ARBITER;

    // ============ State ============

    /// @custom:storage-location erc7201:outbe.intent.SolverAllocator
    struct SolverAllocatorStorage {
        /// @notice Allocator ID assigned by The Compact on registration
        uint96 allocatorId;
        /// @dev Unused: the arbiter is an implementation immutable.
        address unusedArbiter;
    }

    // keccak256(abi.encode(uint256(keccak256("outbe.intent.SolverAllocator")) - 1)) & ~bytes32(uint256(0xff))
    bytes32 private constant _STORAGE_SLOT = 0x6c10a7fd0f39fda798618c7bb9815bcc4909518d7bac8c9f27123a2f6b638600;

    // ============ Errors ============

    /// @notice Thrown when attest() is called (direct ERC6909 transfers are blocked)
    error DirectTransferBlocked();
    /// @notice Thrown when caller is not the authorized arbiter
    error UnauthorizedArbiter();
    /// @notice Thrown when a zero address is supplied as the arbiter
    error ZeroArbiter();
    /// @notice Thrown when a claim has expired
    error ClaimExpired(uint256 expires, uint256 currentTime);

    // ============ Constructor ============

    /// @param _compact The Compact contract address
    /// @param _arbiter The SolverEscrow, the only arbiter of withdrawals and slashing
    /// @custom:oz-upgrades-unsafe-allow constructor
    constructor(address _compact, address _arbiter) {
        if (_arbiter == address(0)) revert ZeroArbiter();
        COMPACT = ITheCompact(_compact);
        ARBITER = _arbiter;
        _disableInitializers();
    }

    /// @param _owner Authorizes upgrades
    function initialize(address _owner) external initializer {
        __Ownable_init(_owner);
        _s().allocatorId = COMPACT.__registerAllocator(address(this), "");
    }

    function _authorizeUpgrade(address) internal override onlyOwner {}

    function _s() private pure returns (SolverAllocatorStorage storage $) {
        assembly ("memory-safe") {
            $.slot := _STORAGE_SLOT
        }
    }

    /// @notice Allocator ID assigned by The Compact on registration
    function ALLOCATOR_ID() public view returns (uint96) {
        return _s().allocatorId;
    }

    /// @notice Authorized arbiter for withdrawals and slashing (SolverEscrow)
    function arbiter() public view returns (address) {
        return ARBITER;
    }

    // ============ View ============

    /// @notice Build a lockTag using this allocator's ID.
    function buildLockTag(Scope scope, ResetPeriod resetPeriod) external view returns (bytes12) {
        return IdLib.toLockTag(_s().allocatorId, scope, resetPeriod);
    }

    // ============ IAllocator ============

    /// @inheritdoc IAllocator
    /// @dev Allows ERC6909 transfers only when the operator is the arbiter (escrow).
    ///      This function blocks all other direct transfers. Solvers must use escrow.withdraw().
    function attest(
        address operator,
        address, /* from */
        address, /* to */
        uint256, /* id */
        uint256 /* amount */
    )
        external
        view
        override
        returns (bytes4)
    {
        if (operator != ARBITER) revert DirectTransferBlocked();
        return IAllocator.attest.selector;
    }

    /// @inheritdoc IAllocator
    /// @dev The Compact calls this when it processes allocatedTransfer() and claim().
    function authorizeClaim(
        bytes32 claimHash,
        address claimArbiter,
        address sponsor,
        uint256 nonce,
        uint256 expires,
        uint256[2][] calldata idsAndAmounts,
        bytes calldata allocatorData
    ) external view override returns (bytes4) {
        if (block.timestamp > expires) revert ClaimExpired(expires, block.timestamp);
        if (!isClaimAuthorized(claimHash, claimArbiter, sponsor, nonce, expires, idsAndAmounts, allocatorData)) {
            revert UnauthorizedArbiter();
        }
        return IAllocator.authorizeClaim.selector;
    }

    /// @inheritdoc IAllocator
    function isClaimAuthorized(
        bytes32, /* claimHash */
        address claimArbiter,
        address, /* sponsor */
        uint256, /* nonce */
        uint256 expires,
        uint256[2][] calldata, /* idsAndAmounts */
        bytes calldata /* allocatorData */
    ) public view override returns (bool) {
        // Only the arbiter (escrow) can claim, and not past expiry. Solvers must go through escrow.
        return claimArbiter == ARBITER && block.timestamp <= expires;
    }
}
