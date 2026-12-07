// SPDX-License-Identifier: UNLICENSED
pragma solidity ^0.8.30;

interface ICredisFactory {
    error InvalidAmount();
    error CredisReservationNotFound();
    error CredisReservationExpired();
    error CredisReservationOwnerMismatch();
    error ZeroIssueTerm();
    error InvalidOwner();
    error CredisAlreadyExists();
    error CredisClosed();
    error PaymentBelowFee();
    error NotCalled();
    error CredisNotFound();
    error CredisNotIssued();
    error SettlementDeadlineNotPassed();
    error SettlementDeadlinePassed();
    error NothingOutstanding();
    error NotCredisOwner();
    error PayoffOverflow();
    error AssetDecimalsUndecodable();
    error AssetCurrencyUndecodable();
    error AssetMetadataChanged();
    error CredisChangedDuringIssuance();
    error CollateralIncreased();
    error CollateralReleaseMismatch();
    error CredisChangedDuringPayment();
    error ForfeitureCollateralMismatch();
    error CannotForfeitInIssueBlock();
    error CannotFullySettleInIssueBlock();
    error SettlementAssetNotAllowed();
    error ZeroAddress();
    error InvalidAsset();
    error UnsupportedAssetDecimals();
    error CollateralPriceUnavailable();
    error ReferencePriceUnavailable();
    error PolicyRateTooOld();
    error TimestampOverflow();
    error CredisReservationIdOverflow();
    /// The value of `createCredisReservation` is below the COEN quantity.
    error CollateralValueTooLow(uint256 required, uint256 sent);
    /// The value of `issueCredis` is not exactly the collateral of the reservation.
    error CollateralValueMismatch(uint256 required, uint256 sent);
    error CredisReservationAlreadyFunded();
    /// Until `expiresAt`, only the CCA of the reservation can cancel it.
    error NotCredisReservationCca();
    error TokenCallFailed();
    error TransferAmountMismatch();

    /// One Credis reservation. It fixes every term of its Credis. This factory holds its
    /// escrow: `amountMinor` of `asset` from the vault, `collateralMinor` of native COEN
    /// from the CCA and, once `payer` is set, the payment of `amountMinor` of `asset`.
    struct CredisReservation {
        /// The account that made the reservation.
        address cca;
        /// The main account. It becomes the owner of the Credis.
        address owner;
        address asset;
        /// In the minor units of `asset`.
        uint256 amountMinor;
        /// The COEN quantity in native units (18 decimals): the COEN of the CCA, and the
        /// collateral of the Credis at the issue.
        uint256 collateralMinor;
        uint16 issuanceCurrency;
        uint16 referenceCurrency;
        /// VWAP of COEN in `referenceCurrency` at the reservation, scale 1e6.
        uint256 entryPriceMinor;
        /// The call price of the series, scale 1e6.
        uint256 callPriceMinor;
        uint256 policyRate;
        uint8 assetDecimals;
        uint256 snapshotId;
        bytes14 seriesId;
        /// The UTC hour of the reservation, 0-23.
        uint8 subSeries;
        /// The account of the CCA that gets the payment.
        address ccaReceiver;
        /// The account of the card issuer that gets the amount of the vault.
        address omnibus;
        uint64 expiresAt;
        /// The sender of `fundCredisReservation`. Zero while the escrow holds no payment.
        address payer;
    }

    event CredisReservationCreated(
        uint256 indexed credisReservationId,
        address indexed owner,
        address indexed cca,
        address asset,
        uint256 amountMinor,
        uint256 collateralMinor,
        uint64 expiresAt
    );
    /// `payer` paid the payment of the reservation into the escrow. `CredisReservationCreated`
    /// gives the asset and the amount.
    event CredisReservationFunded(uint256 indexed credisReservationId, address indexed payer);
    /// The reservation ended with no Credis. `CredisReservationCreated` gives its amounts.
    event CredisReservationCanceled(uint256 indexed credisReservationId, address indexed owner, address indexed cca);
    /// The issue of `credisId` used the reservation.
    event CredisReservationRedeemed(
        uint256 indexed credisReservationId, address indexed owner, uint256 indexed credisId
    );

    event CredisSeriesOpened(
        bytes14 indexed seriesId,
        uint16 indexed subSeriesId,
        uint16 issuanceCurrency,
        uint16 referenceCurrency,
        uint256 entryPriceMinor,
        uint256 callPriceMinor,
        uint64 callWindow,
        uint64 callThreshold,
        uint64 callNoticePeriod
    );
    /// Every unsettled Credis of the sub-series is called with its call group.
    event CredisSeriesCalled(
        bytes14 indexed seriesId,
        uint16 indexed subSeriesId,
        uint16 issuanceCurrency,
        uint16 referenceCurrency,
        uint64 calledAt,
        uint64 settlementDeadline
    );
    /// The deadline of the call group passed: the unsettled Credis of the sub-series are forfeited.
    event CredisSeriesClosed(
        bytes14 indexed seriesId,
        uint16 indexed subSeriesId,
        uint16 issuanceCurrency,
        uint16 referenceCurrency,
        uint32 forfeitedCount,
        uint256 forfeitedAmountMinor
    );

    /// An active CCA fixes the terms of one Credis for `owner`, for 900 seconds. The value of
    /// the command is the COEN of the CCA, as a maximum: this factory takes exactly the COEN
    /// quantity of the quote and returns the rest to the sender. A value below the quantity
    /// reverts. The reserve vault of `asset` gives `amountMinor` into the escrow. The quote
    /// fixes the COEN quantity, the entry price and the call price in `referenceCurrency`,
    /// and the policy rate of the currency of `asset`.
    function createCredisReservation(
        address owner,
        address asset,
        uint256 amountMinor,
        uint16 referenceCurrency,
        address ccaReceiver,
        address omnibus
    ) external payable returns (uint256 credisReservationId);
    /// The sender pays the payment of the reservation into the escrow, ahead of the issue:
    /// exactly its `amountMinor` of its asset. The sender must have approved this factory.
    /// One reservation takes one payment. Reverts after `expiresAt`.
    function fundCredisReservation(uint256 credisReservationId) external;
    /// End an unused reservation: its CCA at any time, any address after `expiresAt`. The
    /// COEN goes back to the CCA, the amount of the vault to the vault and the payment to
    /// its payer, all or none.
    function cancelCredisReservation(uint256 credisReservationId) external;
    /// The reservation held under `credisReservationId`, or a zeroed struct if none.
    function getCredisReservation(uint256 credisReservationId)
        external
        view
        returns (CredisReservation memory reservation);

    /// Issue the Credis of the reservation with every term it fixed, the call terms included.
    /// The caller must be the owner that the reservation names. If the reservation holds no
    /// payment, the caller pays it and must have approved the amount of the asset to this
    /// factory. The payment goes to the receiving account of the CCA, the COEN of the CCA to
    /// the caller and the amount of the vault to the omnibus account. The value of the
    /// command is the collateral, as native COEN: it must be exactly `collateralMinor` of
    /// the reservation. The Credis module holds it as the collateral of the Credis.
    function issueCredis(uint256 credisReservationId) external payable returns (uint256 credisId, uint256 amountMinor);
    /// Any payer may repay. Freed collateral goes to the owner as native COEN.
    /// The payer approves the VaultRouter for the repayment first. `asset` zero pays in the
    /// asset of the Credis. Another registered asset of the issuance currency is allowed only
    /// while the asset of the Credis has no vault, at par. `amountCapMinor` is in the units of
    /// the Credis asset. The full settlement deletes the Credis and fails in its issue block.
    function settleCredis(uint256 credisId, address asset, uint256 amountCapMinor)
        external
        returns (uint256 settledAmountMinor, uint256 settledFeeMinor);
    /// `IPayNoteSettlementReceiver`: settle Credis `id` with `amount` of `asset` that the
    /// caller approved to this factory. The PayNote pool calls it from `IPayNote.settle`.
    /// `asset` must be the asset of the Credis and `data` must be empty. `amount` must be
    /// exactly what the settlement takes: the accrued fee plus a part of the outstanding
    /// amount, or `payoffMinor` of `quoteSettlement` for the full settlement. Any other
    /// amount reverts `CostMismatch`. The factory takes `amount` from the caller and
    /// deposits it into the reserve vault of the asset. Freed collateral goes to the owner
    /// as native COEN. `CredisSettled` carries the settled amount and fee.
    function settleWithPayNote(uint256 id, address asset, uint256 amount, bytes calldata data) external;
    /// What paying the Credis off now takes: `payoffMinor` is its outstanding amount plus
    /// `feeMinor`, the fee accrued since the last settlement. `feeMinor` is also the smallest
    /// amount `settleCredis` takes. Both are zero once it is Forfeited by its deadline; a full
    /// settlement or a forfeit deletes the Credis, and then the read reverts. Fee
    /// grows by whole days, so a payment landing a day later needs that day more;
    /// `settleCredis` takes only what is owed, so paying more is safe.
    function quoteSettlement(uint256 credisId) external view returns (uint256 payoffMinor, uint256 feeMinor);

    /// @notice How close a right is to its group's call. The window ends at the last
    ///         finalized UTC day. Prices are COEN in `referenceCurrency` at scale 1e6.
    struct CallState {
        uint32 callWindowDays;
        uint32 callThresholdDays;
        /// Window days since the group's start, priced or not.
        uint32 daysChecked;
        /// Of them, days whose VWAP was above `callPriceMinor`.
        uint32 daysAboveCallPrice;
        /// The fewest further days above the call price before the call, as the oldest
        /// days leave the window. 0 once the call is decided.
        uint32 minDaysToCall;
        uint16 referenceCurrency;
        uint256 callPriceMinor;
        /// VWAP of the last finalized day, 0 when it has none.
        uint256 lastDayPriceMinor;
    }

    /// @notice Read the call progress of `credisId`. Reverts `CredisNotFound`, or
    ///         `CredisNotIssued` once it is Called, Settled or Forfeited.
    function getCallState(uint256 credisId) external view returns (CallState memory);
    /// The owner gives up an Issued or Called Credis before its settlement deadline: its remaining
    /// collateral burns, the amount is forfeited and the Credis is deleted.
    function forfeitCredis(uint256 credisId)
        external
        returns (uint256 forfeitedCollateralMinor, uint256 forfeitedAmountMinor);
    function supportsInterface(bytes4 interfaceId) external view returns (bool);
}
