// SPDX-License-Identifier: UNLICENSED
pragma solidity ^0.8.30;

/// @notice Amounts and fees are in the Credis asset's atomic units. Collateral amounts
///         are native COEN with 18 decimals. Prices are at scale 1e6.
interface ICredis {
    error CredisNotFound();
    error InvalidStateValue(uint8 value);
    error ArithmeticOverflow();
    error IndexOutOfBounds();
    error NonTransferable();
    error UnknownProfileSelector(uint8 value);
    error DateStep(uint8 kind, uint32 dateKey);
    error TooManyIds();

    /// Emitted when a Credis opens, and to address(0) when a forfeited Credis is deleted.
    event Transfer(address indexed from, address indexed to, uint256 indexed tokenId);
    // Declared for ERC-721 shape only. A Credis is bound to its owner, so these two
    // are never emitted.
    event Approval(address indexed owner, address indexed approved, uint256 indexed tokenId);
    event ApprovalForAll(address indexed owner, address indexed operator, bool approved);
    /// ERC-4906: emitted on every settlement. A lapsed Credis reads Forfeited until the
    ///         cleanup deletes it.
    event MetadataUpdate(uint256 _tokenId);
    /// ERC-4906: emitted over the whole id range when groups are called.
    event BatchMetadataUpdate(uint256 _fromTokenId, uint256 _toTokenId);

    event CredisIssued(
        uint256 indexed credisId,
        address indexed owner,
        bytes14 indexed seriesId,
        uint16 subSeriesId,
        uint16 issuanceCurrency,
        uint16 referenceCurrency,
        address cca,
        address asset,
        uint256 amountMinor,
        uint256 collateralMinor,
        uint256 policyRate
    );

    /// @notice The one end event of a Credis that is not settled: its owner forfeited it, or
    ///         `cleanupCredis` deleted it after the close of its call group. For a cleanup,
    ///         `burnedCollateralMinor` is the collateral of this Credis that the close burned. Records the amount forfeited. Unpaid fee is left out of this
    ///         event and out of `settledFeeMinor`.
    event CredisForfeited(
        uint256 indexed credisId,
        address indexed owner,
        uint16 issuanceCurrency,
        uint16 referenceCurrency,
        address indexed cca,
        address asset,
        uint256 unsettledAmountMinor,
        uint256 burnedCollateralMinor
    );

    /// @notice A settlement of a Credis. `amountMinor` is the whole payment, `feeMinor` its fee
    ///         part, in the units of the Credis asset. `freedCollateralMinor` is free again in
    ///         the main account. `asset` is the asset paid in.
    event CredisSettled(
        uint256 indexed credisId,
        address indexed owner,
        uint16 issuanceCurrency,
        uint16 referenceCurrency,
        address asset,
        uint256 amountMinor,
        uint256 feeMinor,
        uint256 freedCollateralMinor
    );

    /// @notice The full settlement deleted the Credis.
    event CredisBurned(uint256 indexed credisId, address indexed owner);

    /// @notice Lifecycle state of a Credis, mirroring the Rust `CredisState`.
    ///         `Issued -> (Called) -> Forfeited`. A Credis is settleable from the
    ///         moment it is issued, and its full settlement deletes it, so no read shows
    ///         `Settled`.
    enum State {
        Issued,
        Called,
        Settled,
        Forfeited
    }

    /// Call terms in the reference currency, sealed by the first Credis of the call group.
    struct CallTerms {
        /// entryPriceMinor marked up by the call rate.
        uint256 callPriceMinor;
        /// Breach window and threshold, in seconds.
        uint32 callWindow;
        uint32 callThreshold;
        /// Settlement notice after a call, in seconds.
        uint32 callNoticePeriod;
        /// 0 until the Credis is called.
        uint64 calledAt;
        /// Inclusive deadline: 0 when uncalled.
        uint64 settlementDeadline;
        /// Close time of the call group: 0 until the close.
        uint64 closedAt;
    }

    /// Where the amount and the collateral went, cumulative.
    struct Outcome {
        uint256 settledAmountMinor;
        /// Amount left unpaid at forfeiture.
        uint256 forfeitedAmountMinor;
        uint256 freedCollateralMinor;
        /// Collateral burned at forfeiture.
        uint256 forfeitedCollateralMinor;
    }

    /// amountMinor = settledAmountMinor + outstandingAmountMinor + forfeitedAmountMinor
    /// and collateralMinor = freedCollateralMinor + outstandingCollateralMinor + forfeitedCollateralMinor.
    struct CredisData {
        uint256 credisId;
        address owner;
        address cca;
        address asset;
        /// ISO 4217 numeric code of the disbursed asset.
        uint16 issuanceCurrency;
        /// ISO 4217 numeric code of the reference currency elected at origination
        /// and fixed for the Credis's life.
        uint16 referenceCurrency;
        /// P - the stablecoin amount disbursed. Never changes.
        uint256 amountMinor;
        /// P_out - decreases with each settlement; 0 once Settled or Forfeited.
        uint256 outstandingAmountMinor;
        /// G - the collateral in native COEN, which the Credis module holds. The reservation
        /// fixes it.
        uint256 collateralMinor;
        /// The share of G still locked; 0 once Settled or Forfeited.
        uint256 outstandingCollateralMinor;
        /// r - the annual policy rate of the issuance currency, scale 1e6, fixed by the reservation.
        uint256 policyRate;
        /// Entry price, scale 1e6: the 24-hour VWAP in the reference currency at the reservation hour.
        uint256 entryPriceMinor;
        /// Issuance timestamp.
        uint64 issuedAt;
        /// Anchor of the fee day count: issuance, advanced by the whole days each
        /// settlement charges. It may differ from the last settlement's time.
        uint64 lastSettledAt;
        /// See {State}. Read-time: a Called Credis past its settlement deadline reads
        /// Forfeited, with its outcome, until the cleanup deletes it.
        uint8 state;
        /// Sum of the fees settled on this Credis, in asset minor units. The fee accrued since
        /// the last settlement is `feeMinor` of `ICredisFactory.quoteSettlement`.
        uint256 settledFeeMinor;
        CallTerms call;
        Outcome outcome;
        /// The Credis series the Credis belongs to: its reservation's UTC day and currencies.
        bytes14 seriesId;
        /// The sub-series: the UTC hour of the reservation, 0-23.
        uint8 subSeries;
        /// The call group of the series of the Credis.
        bytes32 callGroupId;
    }

    function name() external view returns (string memory);
    function symbol() external view returns (string memory);
    function tokenURI(uint256 credisId) external view returns (string memory);

    function getCredis(uint256 credisId) external view returns (CredisData memory);
    function ownerOf(uint256 credisId) external view returns (address);

    /// @notice Burn the token and delete the record of each named Credis whose call group is
    ///         closed. Any address may send it. It moves no value. A Credis that does not
    ///         exist, or whose call group is not closed, changes nothing. More than 64 ids
    ///         revert with `TooManyIds`.
    function cleanupCredis(uint256[] calldata credisIds) external;

    // ERC-721 transfer surface. A Credis is bound to its owner: transfers and
    // approvals always revert.
    function transferFrom(address from, address to, uint256 credisId) external;
    function safeTransferFrom(address from, address to, uint256 credisId) external;
    function safeTransferFrom(address from, address to, uint256 credisId, bytes calldata data) external;
    function approve(address to, uint256 credisId) external;
    function setApprovalForAll(address operator, bool approved) external;
    // No approval can exist: these read address(0) and false.
    function getApproved(uint256 credisId) external view returns (address);
    function isApprovedForAll(address owner, address operator) external view returns (bool);

    function balanceOf(address owner) external view returns (uint256 balance);
    function tokensByOwner(address owner) external view returns (uint256[] memory tokenIds);

    function supportsInterface(bytes4 interfaceId) external view returns (bool);
}
