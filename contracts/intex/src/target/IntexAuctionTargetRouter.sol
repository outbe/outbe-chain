// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {OwnableUpgradeable} from "@openzeppelin/contracts-upgradeable/access/OwnableUpgradeable.sol";
import {ReentrancyGuardTransient} from "@openzeppelin/contracts/utils/ReentrancyGuardTransient.sol";
import {UUPSUpgradeable} from "@openzeppelin/contracts-upgradeable/proxy/utils/UUPSUpgradeable.sol";
import {SafeCast} from "@openzeppelin/contracts/utils/math/SafeCast.sol";
import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";

import {IIntexAuction} from "./interfaces/IIntexAuction.sol";
import {IIntexNFT1155} from "../shared/interfaces/IIntexNFT1155.sol";
import {IEscrowAdapter} from "./interfaces/IEscrowAdapter.sol";
import {IERC20Router} from "@tokens/interfaces/IERC20Router.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";
import {DESIS, IDesis} from "@precompiles/IDesis.sol";
import {IIntexFactory, INTEX_FACTORY} from "@precompiles/IIntexFactory.sol";
import {IIntexAuctionTargetRouter} from "./interfaces/IIntexAuctionTargetRouter.sol";
import {ERC7786Sender} from "../shared/ERC7786Sender.sol";
import {BridgeMsgCodec} from "../shared/libs/BridgeMsgCodec.sol";
import {IntexGas} from "../shared/libs/IntexGas.sol";
import {TargetInbound} from "./libs/TargetInbound.sol";
import {
    IntexIssuanceState,
    IntexAuctionBidsSendState,
    FailedIntexAuctionProceedsSend,
    IntexAuctionReturnState,
    IntexAuctionTargetRouterStorage,
    TargetLinks
} from "./IntexAuctionTargetRouterStorage.sol";

/// @title IntexAuctionTargetRouter
/// @author Outbe
/// @notice BNB-side router: sends BIDS_BATCH to Outbe over the protocol-agnostic ERC-7786 bridge (the
///         `crosschain` hub), which selects the active transport, and receives auction/series messages
///         from the Interchain Account of Outbe.
/// @dev UUPS upgradeable behind an ERC1967 proxy. The bridge (from {ERC7786Sender}) and every
///      contract the router drives or hears from are implementation immutables, so every upgrade
///      must pass the same ones to the constructor.
///      All auction/series auction messages are keyed by `emissionDay`. Series messages
///      (issuance/mark) are keyed by `seriesId`.
contract IntexAuctionTargetRouter is
    IIntexAuctionTargetRouter,
    ERC7786Sender,
    OwnableUpgradeable,
    ReentrancyGuardTransient,
    UUPSUpgradeable
{
    using SafeERC20 for IERC20;

    error InvalidDesisResponse();

    /// @notice Max BIDS_BATCH count per day's relay. The receiver's 256-bit arrival mask bounds it.
    uint16 internal constant MAX_BIDS_PAGES = 256;

    /// @notice Destination chainId of Outbe. It is the sole peer for every outbound send and the
    ///         only accepted source.
    uint32 public immutable OUTBE_CHAIN_ID;

    /// @dev The ERC20Router of WCOEN, which carries the proceeds to Outbe. CREATE3 puts it at the
    ///      same address on every chain.
    IERC20Router private immutable ERC20_ROUTER;

    /// @dev The auction whose stages the router drives.
    IIntexAuction private immutable INTEX_AUCTION;
    /// @dev The collection the series messages apply to.
    IIntexNFT1155 private immutable INTEX_NFT1155;
    /// @dev The escrow the winners pages charge.
    IEscrowAdapter private immutable ESCROW_ADAPTER;
    /// @dev The Interchain Account of Outbe on this chain, the only caller of `receiveFromOutbe`.
    address private immutable OUTBE_ICA;

    // keccak256(abi.encode(uint256(keccak256("outbe.intex.IntexAuctionTargetRouter")) - 1)) & ~bytes32(uint256(0xff))
    bytes32 private constant _STORAGE_SLOT = 0x44ee08f7512088ecc03eef76086fda81f7ab9de278097e366e1b36675dea4500;

    function _ts() private pure returns (IntexAuctionTargetRouterStorage storage $) {
        assembly ("memory-safe") {
            $.slot := _STORAGE_SLOT
        }
    }

    /// @custom:oz-upgrades-unsafe-allow constructor
    constructor(
        address bridge_,
        uint32 outbeChainId_,
        address erc20Router_,
        address intexAuction_,
        address intexNFT1155_,
        address escrowAdapter_,
        address outbeIca_
    ) ERC7786Sender(bridge_) {
        if (erc20Router_ == address(0)) revert ZeroAddress("erc20Router");
        if (intexAuction_ == address(0)) revert ZeroAddress("intexAuction");
        if (intexNFT1155_ == address(0)) revert ZeroAddress("intexNFT1155");
        if (escrowAdapter_ == address(0)) revert ZeroAddress("escrowAdapter");
        if (outbeIca_ == address(0)) revert ZeroAddress("outbeIca");
        OUTBE_CHAIN_ID = outbeChainId_;
        ERC20_ROUTER = IERC20Router(erc20Router_);
        INTEX_AUCTION = IIntexAuction(intexAuction_);
        INTEX_NFT1155 = IIntexNFT1155(intexNFT1155_);
        ESCROW_ADAPTER = IEscrowAdapter(escrowAdapter_);
        OUTBE_ICA = outbeIca_;
        _disableInitializers();
    }

    /// @notice Initializes the proxy with its owner.
    /// @param owner_ The owner, who upgrades the contract.
    function initialize(address owner_) external initializer {
        if (owner_ == address(0)) revert ZeroAddress("owner");
        __Ownable_init(owner_);
    }

    /// @dev The owner gates upgrades.
    function _authorizeUpgrade(address newImplementation) internal override onlyOwner {}

    // --- Storage getters ---
    /// @notice Auction contract that originates outbound bids and receives inbound stage
    ///         transitions.
    function intexAuction() external view returns (IIntexAuction) {
        return INTEX_AUCTION;
    }

    /// @notice IntexNFT1155 contract that issuance and mark-called messages apply to.
    function intexNFT1155() external view returns (IIntexNFT1155) {
        return INTEX_NFT1155;
    }

    /// @notice EscrowAdapter contract that refund instructions are forwarded to for finalization.
    function escrowAdapter() external view returns (IEscrowAdapter) {
        return ESCROW_ADAPTER;
    }

    /// @notice The ERC20Router of WCOEN that carries the proceeds to Outbe.
    function erc20Router() external view returns (IERC20Router) {
        return ERC20_ROUTER;
    }

    /// @notice The Interchain Account of Outbe on this chain, the only caller of `receiveFromOutbe`.
    function outbeIca() external view returns (address) {
        return OUTBE_ICA;
    }

    /// @notice Parked proceeds route by enqueue index.
    function getFailedIntexAuctionProceedsSend(uint256 idx)
        external
        view
        returns (uint32 emissionDay, uint16 pageIndex, uint128 amount, bool exists, bool done)
    {
        FailedIntexAuctionProceedsSend storage p = _ts().failedIntexAuctionProceedsSend[idx];
        return (p.emissionDay, p.pageIndex, p.amount, p.exists, p.done);
    }

    /// @notice How many proceeds sends have ever failed here. `done` in the view tells which are
    ///         resolved.
    function failedIntexAuctionProceedsSendCount() external view returns (uint256) {
        return _ts().nextFailedIntexAuctionProceedsSendIdx;
    }

    /// @notice How far the day's bids relay has got.
    /// @param emissionDay Emission day (yyyymmdd).
    function getIntexAuctionBidsSendState(uint32 emissionDay)
        external
        view
        returns (uint16 nextPage, uint16 totalPages, bool done)
    {
        IntexAuctionBidsSendState storage p = _ts().intexAuctionBidsSendState[emissionDay];
        return (p.nextPage, p.totalPages, p.done);
    }

    /// @notice Issuance chunk progress of `emissionDay` on this chain: applied so far and the
    ///         declared total (0 until the first chunk lands).
    function getIntexIssuanceState(uint32 emissionDay) external view returns (uint16 seen, uint16 total) {
        IntexAuctionTargetRouterStorage storage $ = _ts();
        IntexIssuanceState memory progress = $.intexIssuanceState[emissionDay];
        return (progress.pagesSeen, progress.totalPages);
    }

    /// @notice Refund chunk progress of `emissionDay` on this chain: applied so far and the
    ///         declared total (0 until the first chunk lands).
    function getIntexAuctionReturnState(uint32 emissionDay) external view returns (uint16 seen, uint16 total) {
        IntexAuctionTargetRouterStorage storage $ = _ts();
        IntexAuctionReturnState memory progress = $.intexAuctionReturnState[emissionDay];
        return (progress.pagesSeen, progress.totalPages);
    }

    /// @notice Whether issuance chunk `pageIndex` of `emissionDay` has been applied here.
    function intexSeriesPageApplied(uint32 emissionDay, uint16 pageIndex) external view returns (bool) {
        // forge-lint: disable-next-line(incorrect-shift) -- the bit of chunk `pageIndex`
        return _ts().intexSeriesPagesApplied[emissionDay] & (1 << pageIndex) != 0;
    }

    /// @notice Call time of the Called mark waiting for `seriesId` to land here (0 = none).
    function failedIntexSeriesCallNoticeApply(bytes14 seriesId) external view returns (uint64 calledAt) {
        return _ts().failedIntexSeriesCallNoticeApplies[seriesId];
    }

    // --- Receive ---
    /// @inheritdoc IIntexAuctionTargetRouter
    /// @dev nonReentrant guards against re-entry through downstream
    ///      `intexAuction`/`escrowAdapter`/`intexNFT1155` calls.
    function receiveFromOutbe(bytes calldata message) external nonReentrant {
        if (msg.sender != OUTBE_ICA) revert UnauthorizedCaller(msg.sender);
        _dispatch(message);
    }

    /// @dev Dispatch by msgType. A premature message (prerequisite stage not applied) reverts. The
    ///      Interchain Account call reverts with it, and the relayer redelivers once the prerequisite
    ///      lands.
    function _dispatch(bytes calldata message) private {
        uint32 srcChainId = OUTBE_CHAIN_ID;
        TargetLinks memory links =
            TargetLinks({intexAuction: INTEX_AUCTION, intexNFT1155: INTEX_NFT1155, escrowAdapter: ESCROW_ADAPTER});
        uint8 msgType = BridgeMsgCodec.readHeader(message);
        BridgeMsgCodec.assertMinLength(message, msgType);

        if (msgType == BridgeMsgCodec.MSG_INTEX_AUCTION_START) {
            TargetInbound.handleIntexAuctionStart(links, srcChainId, message);
        } else if (msgType == BridgeMsgCodec.MSG_INTEX_AUCTION_CLEARING_START) {
            TargetInbound.handleIntexAuctionClearingStart(_ts(), links, srcChainId, message);
        } else if (msgType == BridgeMsgCodec.MSG_INTEX_AUCTION_RESULT) {
            TargetInbound.handleIntexAuctionResult(_ts(), links, srcChainId, message);
        } else if (msgType == BridgeMsgCodec.MSG_INTEX_AUCTION_CANCEL) {
            TargetInbound.handleIntexAuctionCancel(links, srcChainId, message);
        } else if (msgType == BridgeMsgCodec.MSG_INTEX_SERIES) {
            TargetInbound.handleIntexSeries(_ts(), links, srcChainId, message);
        } else if (msgType == BridgeMsgCodec.MSG_INTEX_AUCTION_WINNERS) {
            TargetInbound.handleIntexAuctionWinners(_ts(), links, srcChainId, message);
        } else if (msgType == BridgeMsgCodec.MSG_INTEX_SERIES_CALL_NOTICE) {
            TargetInbound.handleIntexSeriesCallNotice(_ts(), links, srcChainId, message);
        } else if (msgType == BridgeMsgCodec.MSG_INTEX_SERIES_SYNC) {
            TargetInbound.handleIntexSeriesSync(_ts(), links, srcChainId, message);
        } else {
            revert BridgeMsgCodec.UnknownMsgType(msgType);
        }
    }

    /// @notice Self-call shim around the relay: lets an inbound delivery bound its gas and keep the
    ///         stage flip even when the relay cannot finish.
    /// @param emissionDay Emission day (yyyymmdd) whose revealed bids are relayed to Outbe.
    function sendIntexAuctionBidsToOutbe(uint32 emissionDay) external {
        if (msg.sender != address(this)) revert NotSelf();
        _sendIntexAuctionBids(emissionDay);
    }

    /// @notice Self-call shim reporting an unfinished day home, isolated so a failed report cannot
    ///         take the round that just succeeded with it.
    /// @param emissionDay Emission day (yyyymmdd) whose remainder is reported.
    function sendIntexAuctionBidsPause(uint32 emissionDay) external {
        if (msg.sender != address(this)) revert NotSelf();
        IntexAuctionBidsSendState storage p = _ts().intexAuctionBidsSendState[emissionDay];
        bytes memory message =
            BridgeMsgCodec.encodeBidsPause(emissionDay, uint32(block.chainid), p.nextPage, p.totalPages);
        bytes32 sendId = _sendToDesis(message, IntexGas.BIDS_PAUSE);
        emit IntexAuctionBidsPauseSent(sendId, emissionDay, p.nextPage, p.totalPages);
    }

    /// @notice Permissionless push for a day whose bids have not all left, for a relay float that
    ///         ran dry. Only a day past its reveal accepts it, and only the inbound CLEARING sets
    ///         that stage.
    /// @param emissionDay Emission day (yyyymmdd) to continue relaying.
    function sendIntexAuctionBids(uint32 emissionDay) external nonReentrant {
        IntexAuctionTargetRouterStorage storage $ = _ts();
        if ($.intexAuctionBidsSendState[emissionDay].done) revert NoIntexAuctionBidsToSend(emissionDay);
        if (INTEX_AUCTION.auctionStage(emissionDay) != IIntexAuction.AuctionStage.AwaitingResult) {
            revert NoIntexAuctionBidsToSend(emissionDay);
        }
        uint16 pageBefore = $.intexAuctionBidsSendState[emissionDay].nextPage;
        // Sends go to the immutable bridge. The writes after them are the relay's own progress.
        // slither-disable-next-line reentrancy-eth
        _sendIntexAuctionBids(emissionDay);
        _sendIntexAuctionBidsPauseIfAdvanced(emissionDay, pageBefore);
    }

    function _sendIntexAuctionBidsPauseIfAdvanced(uint32 emissionDay, uint16 pageBefore) internal {
        IntexAuctionBidsSendState storage p = _ts().intexAuctionBidsSendState[emissionDay];
        if (!TargetInbound.advanced(p, pageBefore)) return;
        try this.sendIntexAuctionBidsPause(emissionDay) {}
        catch (bytes memory errorData) {
            emit IntexAuctionBidsPauseSendFailed(emissionDay, p.nextPage, p.totalPages, errorData);
        }
    }

    /// @notice Relay the day's revealed bids in chunked BIDS_BATCH sends, resuming where the last
    ///         round stopped.
    /// @dev The first round freezes the span. Reveals are closed by then, so a bid's chunk never
    ///      moves. Every chunk carries `pageIndex`/`totalPages` for the unordered bridge. The
    ///      marker goes with the last chunk. No bids -> one empty batch (0 of 1).
    function _sendIntexAuctionBids(uint32 emissionDay) internal {
        IntexAuctionTargetRouterStorage storage $ = _ts();
        IntexAuctionBidsSendState storage progress = $.intexAuctionBidsSendState[emissionDay];
        if (progress.done) return;

        uint256 bidsCount = INTEX_AUCTION.revealedIntexAuctionBidsCount(emissionDay);
        uint16 totalPages = progress.totalPages;
        if (totalPages == 0) {
            uint256 maxPage = BridgeMsgCodec.MAX_PAYLOAD_ARRAY_LEN;
            totalPages = bidsCount == 0 ? 1 : SafeCast.toUint16((bidsCount + maxPage - 1) / maxPage);
            // The receiver tracks page arrival in a 256-bit mask, so it rejects any relay with
            // more than 256 pages. Fail here instead of sending a doomed relay it drops page by page.
            if (totalPages > MAX_BIDS_PAGES) revert TooManyIntexAuctionBidsPages(emissionDay, totalPages);
            progress.totalPages = totalPages;
        }

        uint16 firstPage = progress.nextPage;
        uint16 page = firstPage;
        while (page < totalPages) {
            // The last chunk has to leave room for the marker that follows it in the same round.
            uint256 need =
                page + 1 == totalPages ? IntexGas.SEND_PAGE_GAS + IntexGas.SEND_TOTALS_GAS : IntexGas.SEND_PAGE_GAS;
            if (gasleft() <= need) break;
            _sendBidsPage(emissionDay, page, totalPages, bidsCount);
            ++page;
        }
        progress.nextPage = page;

        if (page < totalPages) {
            // A run that sent some pages is reported by its pause message instead.
            if (page == firstPage) revert IntexAuctionBidsSendOutOfGas(emissionDay, page, totalPages);
            return;
        }

        progress.done = true;
        // Completeness marker in the same round as the last chunk, so it can never outrun a lost
        // sibling.
        // slither-disable-next-line reentrancy-eth
        _sendIntexAuctionBidsTotals(emissionDay, totalPages, SafeCast.toUint32(bidsCount));
    }

    /// @dev Read and send one chunk: pull from the auction only the bids it carries.
    function _sendBidsPage(uint32 emissionDay, uint16 pageIndex, uint16 totalPages, uint256 bidsCount) private {
        uint256 maxPage = BridgeMsgCodec.MAX_PAYLOAD_ARRAY_LEN;
        uint256 offset = uint256(pageIndex) * maxPage;
        uint256 pageLen = bidsCount > offset ? bidsCount - offset : 0;
        if (pageLen > maxPage) pageLen = maxPage;

        address[] memory bidders = new address[](pageLen);
        uint256[] memory packedBids = new uint256[](pageLen);
        if (pageLen != 0) {
            IIntexAuction.SubmittedIntexAuctionBidData[] memory bids =
                INTEX_AUCTION.revealedIntexAuctionBidsSlice(emissionDay, offset, pageLen);
            for (uint256 i = 0; i < pageLen; i++) {
                IIntexAuction.SubmittedIntexAuctionBidData memory bid = bids[i];
                bidders[i] = bid.bidder;
                packedBids[i] = BridgeMsgCodec.packBid(
                    bid.intexQuantity, bid.intexBidRate, bid.timestamp, bid.issuanceCurrency, bid.referenceCurrency
                );
            }
        }

        _sendOneIntexAuctionBidsPage(emissionDay, pageIndex, totalPages, bidders, packedBids);
    }

    /// @dev Encode and `_sendTo` the BIDS_TOTALS completeness marker for a day. Carries this chain's
    ///      chainId as its source. The receiver cross-checks it against the authenticated source.
    function _sendIntexAuctionBidsTotals(uint32 emissionDay, uint16 totalPages, uint32 totalBids) internal {
        bytes memory message =
            BridgeMsgCodec.encodeBidsTotals(emissionDay, uint32(block.chainid), totalPages, totalBids);
        bytes32 sendId = _sendToDesis(message, IntexGas.BIDS_TOTALS);
        emit IntexAuctionBidsTotalsSent(sendId, emissionDay, totalPages, totalBids);
    }

    /// @dev Encode and `_sendTo` a single BIDS_BATCH to Outbe. The body carries this chain's chainId
    ///      as its source (cross-checked by the receiver against the authenticated source). The
    ///      relay float funds the send.
    function _sendOneIntexAuctionBidsPage(
        uint32 emissionDay,
        uint16 pageIndex,
        uint16 totalPages,
        address[] memory bidders,
        uint256[] memory packedBids
    ) internal returns (bytes32 sendId) {
        bytes memory message = BridgeMsgCodec.encodeBidsPage(
            emissionDay, uint32(block.chainid), pageIndex, totalPages, bidders, packedBids
        );
        sendId = _sendToDesis(message, IntexGas.bidsPage(bidders.length));
        emit IntexAuctionBidsSent(sendId, emissionDay, pageIndex, totalPages, uint32(bidders.length));
    }

    /// @notice Self-call shim around one Called mark. It isolates a series that will not take it.
    /// @param seriesId Series the mark applies to.
    /// @param calledAt Origin's call timestamp.
    function applyIntexSeriesCallNotice(bytes14 seriesId, uint64 calledAt) external {
        if (msg.sender != address(this)) revert NotSelf();
        INTEX_NFT1155.callSeries(seriesId, calledAt);
    }

    /// @notice Permissionless apply of the mark waiting in `seriesId`'s slot. Reverts if nothing
    ///         waits or the series still will not take it, leaving the slot in place.
    /// @param seriesId Series whose slotted mark to apply.
    function retryIntexSeriesCallNoticeApply(bytes14 seriesId) external nonReentrant {
        IntexAuctionTargetRouterStorage storage $ = _ts();
        uint64 calledAt = $.failedIntexSeriesCallNoticeApplies[seriesId];
        if (calledAt == 0) revert NoFailedIntexSeriesCallNoticeApply(seriesId);
        delete $.failedIntexSeriesCallNoticeApplies[seriesId];
        INTEX_NFT1155.callSeries(seriesId, calledAt);
    }

    /// @notice Self-call shim around `_sendIntexAuctionProceeds`. Only callable by this contract itself.
    function sendIntexAuctionProceedsExt(uint32 emissionDay, uint16 pageIndex, uint128 amount) external {
        if (msg.sender != address(this)) revert NotSelf();
        _sendIntexAuctionProceeds(emissionDay, pageIndex, amount);
    }

    /// @notice Permissionless retry of a previously deferred proceeds route.
    /// @param idx Index of the parked route to flush.
    function retryIntexAuctionProceedsSend(uint256 idx) external nonReentrant {
        FailedIntexAuctionProceedsSend storage p = _ts().failedIntexAuctionProceedsSend[idx];
        if (!p.exists) revert NoSuchFailedIntexAuctionProceedsSend(idx);
        if (p.done) revert AlreadyResolved(idx);
        p.done = true;
        _sendIntexAuctionProceeds(p.emissionDay, p.pageIndex, p.amount);
    }

    /// @dev Local delivery has no transport id. A failed delivery unwinds the whole local round.
    function _sendToDesis(bytes memory message, uint256 gasLimit) private returns (bytes32) {
        if (block.chainid != OUTBE_CHAIN_ID) return _sendTo(_desis(), message, gasLimit);
        bytes4 ack = IDesis(DESIS).receiveFromTarget(message);
        if (ack != IDesis.receiveFromTarget.selector) revert InvalidDesisResponse();
        return bytes32(0);
    }

    /// @dev Desis on Outbe, the recipient of the bids.
    function _desis() private view returns (bytes memory) {
        return InteroperableAddress.formatEvmV1(OUTBE_CHAIN_ID, DESIS);
    }

    /// @dev Route `amount` WCOEN of a chunk to IntexFactory on Outbe, which burns it.
    function _sendIntexAuctionProceeds(uint32 emissionDay, uint16 pageIndex, uint128 amount) internal {
        bytes32 sendId;
        if (OUTBE_CHAIN_ID == block.chainid) _handOverProceeds(emissionDay, pageIndex, amount);
        else sendId = _bridgeProceeds(emissionDay, pageIndex, amount);
        emit IntexAuctionProceedsSent(sendId, emissionDay, pageIndex, amount);
    }

    /// @dev The WCOEN the escrow paid out for the day; the token bridge carries only its own token.
    function _proceedsToken(uint32 emissionDay) private view returns (IERC20 token) {
        token = ESCROW_ADAPTER.dayIntexAuctionAsset(emissionDay);
        IERC20 bridgeToken = ERC20_ROUTER.token();
        if (token != bridgeToken) revert ProceedsTokenNotBridged(address(token), address(bridgeToken));
    }

    /// @dev On Outbe itself IntexFactory sits on this chain and takes the WCOEN in one call.
    function _handOverProceeds(uint32 emissionDay, uint16 pageIndex, uint128 amount) private {
        _proceedsToken(emissionDay).forceApprove(INTEX_FACTORY, amount);
        IIntexFactory(INTEX_FACTORY).receiveLocalProceeds(emissionDay, pageIndex, amount);
    }

    /// @dev The token bridge carries the WCOEN with the day and the page, and the relay float pays its fee.
    function _bridgeProceeds(uint32 emissionDay, uint16 pageIndex, uint128 amount) private returns (bytes32 sendId) {
        bytes memory extraData = abi.encode(emissionDay, uint32(pageIndex));
        _proceedsToken(emissionDay).forceApprove(address(ERC20_ROUTER), amount);
        uint256 fee =
            ERC20_ROUTER.quoteSend(OUTBE_CHAIN_ID, INTEX_FACTORY, amount, extraData, IntexGas.PROCEEDS_COMPOSE);
        // slither-disable-next-line arbitrary-send-eth
        sendId = ERC20_ROUTER.sendAndCall{value: fee}(
            OUTBE_CHAIN_ID, INTEX_FACTORY, amount, extraData, IntexGas.PROCEEDS_COMPOSE
        );
    }
}
