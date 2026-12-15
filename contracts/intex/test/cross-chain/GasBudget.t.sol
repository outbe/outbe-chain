// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {AuctionResultLib} from "../utils/AuctionResultLib.sol";

import {CrossChainTest} from "../utils/CrossChainTest.sol";

import {IntexAuctionTargetRouter} from "@contracts/target/IntexAuctionTargetRouter.sol";
import {IntexNFT1155} from "@contracts/shared/IntexNFT1155.sol";
import {IIntexNFT1155} from "@contracts/shared/interfaces/IIntexNFT1155.sol";
import {BridgeMsgCodec} from "@contracts/shared/libs/BridgeMsgCodec.sol";
import {IntexGas} from "@contracts/shared/libs/IntexGas.sol";
import {DeployProxy} from "../utils/DeployProxy.sol";
import {OpenSeriesLib} from "../utils/OpenSeriesLib.sol";
import {CallNoticeBatchLib} from "../utils/CallNoticeBatchLib.sol";
import {IntexNFT1155Router} from "@contracts/shared/IntexNFT1155Router.sol";
import {MultiRecipientSendParam, RemoteRouter} from "@contracts/shared/interfaces/IIntexNFT1155Router.sol";
import {IntexNFT1155RouterCodec} from "@contracts/shared/libs/IntexNFT1155RouterCodec.sol";
import {IntexAuction} from "@contracts/target/IntexAuction.sol";
import {IIntexAuction} from "@contracts/target/interfaces/IIntexAuction.sol";
import {EscrowAdapter} from "@contracts/target/EscrowAdapter.sol";
import {MockTheCompact} from "@test-mocks/MockTheCompact.sol";
import {MockWCOEN} from "@test-mocks/MockWCOEN.sol";

/// @dev Outbe buys destination gas from `IntexGas` before it knows what the target will spend.
///      The budgets were last sized by estimate rather than measurement. These tests pin each
///      formula against the real consumption of a realistic message. A budget below actual cost
///      strands the delivery in redelivery, and one far above it just overpays every send.
contract GasBudgetTest is CrossChainTest {
    uint32 internal constant OUTBE_CHAIN_ID = 2;
    uint32 internal constant EMISSION_DAY = 20260501;
    bytes14 internal constant SERIES_PREFIX = "20260501-USD-U";
    bytes14 internal constant POISON = "20260501-EUR-U";

    IntexAuctionTargetRouter internal router;
    IntexNFT1155 internal intex;
    address internal srcProxy;
    address internal admin = address(this);
    address internal outbeIca = address(0x0B1);

    function setUp() public {
        _setUpBridge();
        address routerProxy = DeployProxy.reserve();
        srcProxy = DeployProxy.reserve();
        intex = DeployProxy.intexNFT1155(admin, DeployProxy.NftLinks(routerProxy, srcProxy, admin, admin, admin));
        router = DeployProxy.targetRouterAt(routerProxy, address(bridge), admin, _links(address(intex)));
        _wireOutbeIca(router, outbeIca);
    }

    function _links(address nft) internal returns (DeployProxy.TargetRouterLinks memory) {
        return DeployProxy.TargetRouterLinks(
            OUTBE_CHAIN_ID, DeployProxy.WCOEN_BRIDGE, makeAddr("auction"), nft, makeAddr("escrow"), outbeIca
        );
    }

    function _remote(address peer) internal pure returns (RemoteRouter[] memory remotes) {
        remotes = new RemoteRouter[](1);
        remotes[0] = RemoteRouter(OUTBE_CHAIN_ID, _interop(OUTBE_CHAIN_ID, peer));
    }

    function _measure(bytes14[] memory batch) internal returns (uint256 spent) {
        bytes memory packet = BridgeMsgCodec.encodeIntexSeriesCallNotice(EMISSION_DAY, uint32(block.timestamp), batch);
        uint256 before = gasleft();
        _deliver(OUTBE_CHAIN_ID, outbeIca, address(router), packet);
        spent = before - gasleft();
    }

    function _seed(bytes14[] memory batch) internal {
        for (uint256 i = 0; i < batch.length; ++i) {
            IIntexNFT1155.OpenSeriesParams memory p = OpenSeriesLib.params(EMISSION_DAY, 10_000, 0);
            p.seriesId = batch[i];
            vm.prank(address(router));
            intex.openSeries(p);
        }
    }

    function test_TheQuoteCoversAFullBatchThatApplies() public {
        bytes14[] memory batch = CallNoticeBatchLib.sized(SERIES_PREFIX, BridgeMsgCodec.MAX_SERIES_PER_CALL_NOTICE);
        _seed(batch);

        uint256 spent = _measure(batch);

        emit log_named_uint("apply_batch8", spent);
        assertLt(spent, IntexGas.intexSeriesCallNotice(batch.length), "a full applying batch must fit the quote");
    }

    /// @dev The cap bounds one series, not the batch: it buys the parking write room to run when a single
    ///      series runs away. A batch where most of them do is outside what the quote can carry.
    function test_TheQuoteSurvivesOneRunawaySeriesInAFullBatch() public {
        GasBurningIntex poisoned = new GasBurningIntex(POISON);
        IntexAuctionTargetRouter mocked = DeployProxy.targetRouter(address(bridge), admin, _links(address(poisoned)));
        _wireOutbeIca(mocked, outbeIca);

        bytes14[] memory batch = CallNoticeBatchLib.sized(SERIES_PREFIX, BridgeMsgCodec.MAX_SERIES_PER_CALL_NOTICE);
        batch[0] = POISON;
        bytes memory packet = BridgeMsgCodec.encodeIntexSeriesCallNotice(EMISSION_DAY, uint32(block.timestamp), batch);
        bytes memory call = abi.encodeCall(IntexAuctionTargetRouter.receiveFromOutbe, (packet));

        vm.prank(outbeIca);
        (bool ok,) = address(mocked).call{gas: IntexGas.intexSeriesCallNotice(batch.length)}(call);

        assertTrue(ok, "the message must land inside the gas its quote buys");
        assertEq(
            mocked.failedIntexSeriesCallNoticeApply(POISON), uint32(block.timestamp), "the runaway waits in its slot"
        );
    }

    function test_TheQuoteCoversAFullBatchThatParks() public {
        // No series exist, so every call notice reverts and parks - the heavier of the two paths.
        bytes14[] memory batch = CallNoticeBatchLib.sized(SERIES_PREFIX, BridgeMsgCodec.MAX_SERIES_PER_CALL_NOTICE);

        uint256 spent = _measure(batch);

        for (uint256 i = 0; i < batch.length; ++i) {
            assertEq(
                router.failedIntexSeriesCallNoticeApply(batch[i]),
                uint32(block.timestamp),
                "every series waits in its slot"
            );
        }
        emit log_named_uint("park_batch8", spent);
        assertLt(spent, IntexGas.intexSeriesCallNotice(batch.length), "a full parking batch must fit the quote");
    }

    /// @dev Existing series whose apply the token refuses: each failure event carries the revert data.
    ///      The token takes calls only from `router`, so it refuses every one of `refused`.
    function test_TheQuoteCoversAFullBatchWhoseApplyIsRefused() public {
        bytes14[] memory batch = CallNoticeBatchLib.sized(SERIES_PREFIX, BridgeMsgCodec.MAX_SERIES_PER_CALL_NOTICE);
        _seed(batch);
        IntexAuctionTargetRouter refused = DeployProxy.targetRouter(address(bridge), admin, _links(address(intex)));
        bytes memory packet = BridgeMsgCodec.encodeIntexSeriesCallNotice(EMISSION_DAY, uint32(block.timestamp), batch);
        bytes memory call = abi.encodeCall(IntexAuctionTargetRouter.receiveFromOutbe, (packet));

        vm.prank(outbeIca);
        uint256 before = gasleft();
        (bool ok,) = address(refused).call{gas: IntexGas.intexSeriesCallNotice(batch.length)}(call);
        emit log_named_uint("refused_batch8", before - gasleft());

        assertTrue(ok, "the message must land inside the gas its quote buys");
        for (uint256 i = 0; i < batch.length; ++i) {
            assertEq(refused.failedIntexSeriesCallNoticeApply(batch[i]), uint32(block.timestamp), "every series waits");
        }
    }

    function test_TheQuoteCoversASingleSeriesCallNotice() public {
        bytes14[] memory one = CallNoticeBatchLib.one(SERIES_PREFIX);
        _seed(one);
        emit log_named_uint("apply_batch1", _measure(one));

        bytes14[] memory absent = CallNoticeBatchLib.sized("20260501-EUR-U", 1);
        emit log_named_uint("park_batch1", _measure(absent));

        assertLt(_measure(one), IntexGas.intexSeriesCallNotice(1), "a single call notice must fit the quote");
    }

    /// @dev The costliest chunk the batcher can emit: every series slot filled.
    function test_TheQuoteCoversTheWidestIssuanceChunk() public {
        uint256 seriesCount = BridgeMsgCodec.MAX_SERIES_PER_ISSUANCE;

        BridgeMsgCodec.IntexSeriesPayload[] memory batch = new BridgeMsgCodec.IntexSeriesPayload[](seriesCount);
        for (uint256 s = 0; s < seriesCount; ++s) {
            batch[s] = BridgeMsgCodec.IntexSeriesPayload({
                seriesId: bytes14(uint112(uint112(SERIES_PREFIX) + s + 1)),
                emissionDay: EMISSION_DAY,
                issuedAt: uint32(block.timestamp),
                totalUnits: 10_000,
                promisLoadMinor: 1e6,
                entryPriceMinor: 100e6,
                callNoticePeriod: 0,
                // A day's series are distinct currency pairs.
                issuanceCurrency: uint16(100 + s),
                referenceCurrency: 840,
                callWindow: 0,
                callThreshold: 0,
                callPriceMinor: 200e6,
                transitMargin: 1 hours
            });
        }

        bytes memory packet = BridgeMsgCodec.encodeIntexSeries(EMISSION_DAY, 0, 1, batch);
        uint256 before = gasleft();
        _deliver(OUTBE_CHAIN_ID, outbeIca, address(router), packet);
        uint256 spent = before - gasleft();

        emit log_named_uint("issuance_full_series", spent);
        assertLt(spent, IntexGas.issuance(seriesCount), "the widest chunk must fit the quote");
        assertLt(IntexGas.issuance(seriesCount), 10_000_000, "no message may outgrow a block");
    }

    function _syncBatch(uint64 calledAtEach)
        internal
        view
        returns (BridgeMsgCodec.IntexSeriesPayload[] memory batch, uint64[] memory calledAt)
    {
        uint256 seriesCount = BridgeMsgCodec.MAX_SERIES_PER_ISSUANCE;
        batch = new BridgeMsgCodec.IntexSeriesPayload[](seriesCount);
        calledAt = new uint64[](seriesCount);
        for (uint256 s = 0; s < seriesCount; ++s) {
            batch[s] = BridgeMsgCodec.IntexSeriesPayload({
                seriesId: bytes14(uint112(uint112(SERIES_PREFIX) + s + 1)),
                emissionDay: EMISSION_DAY,
                issuedAt: uint32(block.timestamp),
                totalUnits: 10_000,
                promisLoadMinor: 1e6,
                entryPriceMinor: 100e6,
                callNoticePeriod: 0,
                issuanceCurrency: uint16(100 + s),
                referenceCurrency: 840,
                callWindow: 0,
                callThreshold: 0,
                callPriceMinor: 200e6,
                transitMargin: 1 hours
            });
            calledAt[s] = calledAtEach;
        }
    }

    function _measureSync(BridgeMsgCodec.IntexSeriesPayload[] memory batch, uint64[] memory calledAt)
        internal
        returns (uint256 spent)
    {
        bytes memory packet = BridgeMsgCodec.encodeIntexSeriesSync(batch, calledAt);
        uint256 before = gasleft();
        _deliver(OUTBE_CHAIN_ID, outbeIca, address(router), packet);
        spent = before - gasleft();
    }

    /// @dev Every slot a series that this chain creates and calls. A sync travels under the issuance quote.
    function test_TheQuoteCoversTheWidestSeriesSync() public {
        (BridgeMsgCodec.IntexSeriesPayload[] memory batch, uint64[] memory calledAt) =
            _syncBatch(uint64(block.timestamp));

        uint256 spent = _measureSync(batch, calledAt);

        emit log_named_uint("sync_full_called_series", spent);
        assertEq(
            uint8(intex.getIntexSeries(batch[batch.length - 1].seriesId).state), uint8(IIntexNFT1155.IntexState.Called)
        );
        assertLt(spent, IntexGas.issuance(batch.length), "the widest sync must fit the issuance quote");
    }

    /// @dev The costliest sync: Outbe's clock runs ahead, so the call notices of all its series came
    ///      first and wait in their slots, and the sync's own stamps are early too. Each series is created,
    ///      its slotted call fails and waits again, then the sync's call fails and waits.
    function test_TheQuoteCoversTheWidestSyncAfterParkedCallNotices() public {
        uint64 early = uint64(block.timestamp + 1 hours);
        (BridgeMsgCodec.IntexSeriesPayload[] memory batch, uint64[] memory calledAt) = _syncBatch(early);
        uint256 perNotice = BridgeMsgCodec.MAX_SERIES_PER_CALL_NOTICE;
        for (uint256 first = 0; first < batch.length; first += perNotice) {
            bytes14[] memory ids = new bytes14[](perNotice);
            for (uint256 i = 0; i < perNotice; ++i) {
                ids[i] = batch[first + i].seriesId;
            }
            _deliver(
                OUTBE_CHAIN_ID,
                outbeIca,
                address(router),
                BridgeMsgCodec.encodeIntexSeriesCallNotice(EMISSION_DAY, uint32(early), ids)
            );
        }

        uint256 spent = _measureSync(batch, calledAt);

        emit log_named_uint("sync_full_after_parked_notices", spent);
        bytes14 last = batch[batch.length - 1].seriesId;
        assertTrue(intex.seriesExists(last), "the sync creates the series");
        assertEq(router.failedIntexSeriesCallNoticeApply(last), early, "the early call waits in its slot");
        assertLt(spent, IntexGas.issuance(batch.length), "the costliest sync must fit the issuance quote");
    }

    function test_TheQuoteCoversABridgeMintAtItsWidest() public {
        uint256 items = IntexNFT1155RouterCodec.MAX_BATCH_SIZE;
        address dstProxy = DeployProxy.reserve();
        IntexNFT1155 dstToken =
            DeployProxy.intexNFT1155(admin, DeployProxy.NftLinks(admin, dstProxy, admin, admin, admin));
        IntexNFT1155Router src =
            DeployProxy.intexNFT1155RouterAt(srcProxy, address(intex), address(bridge), admin, _remote(dstProxy));
        IntexNFT1155Router dst =
            DeployProxy.intexNFT1155RouterAt(dstProxy, address(dstToken), address(bridge), admin, _remote(srcProxy));

        bytes14[] memory one = CallNoticeBatchLib.one(SERIES_PREFIX);
        _seed(one);
        dstToken.openSeries(OpenSeriesLib.params(EMISSION_DAY, 10_000, 0));

        // `multiSend` burns the whole batch from its caller and fans it out to `recipients`.
        address sender = address(0x3000);
        uint256 intexId = uint256(keccak256(abi.encodePacked(SERIES_PREFIX)));
        intex.issueIntex(sender, items, SERIES_PREFIX);

        bytes32[] memory to = new bytes32[](items);
        uint256[] memory ids = new uint256[](items);
        uint256[] memory amounts = new uint256[](items);
        for (uint256 i = 0; i < items; ++i) {
            to[i] = bytes32(uint256(uint160(address(uint160(0x4000 + i)))));
            ids[i] = intexId;
            amounts[i] = 1;
        }

        vm.prank(sender);
        src.multiSend(
            MultiRecipientSendParam({dstChainId: OUTBE_CHAIN_ID, recipients: to, intexIds: ids, units: amounts})
        );

        bytes memory payload = bridge.lastPayload();
        uint256 before = gasleft();
        _deliver(OUTBE_CHAIN_ID, address(src), address(dst), payload);
        uint256 spent = before - gasleft();

        emit log_named_uint("nft_mint_full_batch", spent);
        assertLt(spent, IntexGas.nftMint(items), "the widest bridge mint must fit the quote");
    }

    /// @dev The costly path is not the mint but its failure. The destination adapter records
    ///      every item that a recipient rejects, with its revert bytes, so the owner can retry.
    ///      Tokens are already burned on the source, so a budget that only covers the happy path
    ///      strands them.
    function test_TheQuoteCoversABridgeMintWhereEveryItemIsRejected() public {
        uint256 items = IntexNFT1155RouterCodec.MAX_BATCH_SIZE;
        address dstProxy = DeployProxy.reserve();
        IntexNFT1155 dstToken =
            DeployProxy.intexNFT1155(admin, DeployProxy.NftLinks(admin, dstProxy, admin, admin, admin));
        IntexNFT1155Router src =
            DeployProxy.intexNFT1155RouterAt(srcProxy, address(intex), address(bridge), admin, _remote(dstProxy));
        IntexNFT1155Router dst =
            DeployProxy.intexNFT1155RouterAt(dstProxy, address(dstToken), address(bridge), admin, _remote(srcProxy));

        _seed(CallNoticeBatchLib.one(SERIES_PREFIX));
        dstToken.openSeries(OpenSeriesLib.params(EMISSION_DAY, 10_000, 0));

        address sender = address(0x3000);
        uint256 intexId = uint256(keccak256(abi.encodePacked(SERIES_PREFIX)));
        intex.issueIntex(sender, items, SERIES_PREFIX);

        // One receiver that rejects every mint, so every item takes the recording path.
        RevertingReceiver rejecting = new RevertingReceiver();
        bytes32[] memory to = new bytes32[](items);
        uint256[] memory ids = new uint256[](items);
        uint256[] memory amounts = new uint256[](items);
        for (uint256 i = 0; i < items; ++i) {
            to[i] = bytes32(uint256(uint160(address(rejecting))));
            ids[i] = intexId;
            amounts[i] = 1;
        }

        vm.prank(sender);
        src.multiSend(
            MultiRecipientSendParam({dstChainId: OUTBE_CHAIN_ID, recipients: to, intexIds: ids, units: amounts})
        );

        bytes memory payload = bridge.lastPayload();
        uint256 before = gasleft();
        _deliver(OUTBE_CHAIN_ID, address(src), address(dst), payload);
        uint256 spent = before - gasleft();

        emit log_named_uint("nft_mint_full_batch_all_rejected", spent);
        assertLt(spent, IntexGas.nftMint(items), "the rejecting path must fit the quote too");
    }

    // The delivery runs inside the gas the quote buys. Uncapped, one runaway series spends it all
    // before the parking write, and the whole message reverts into redelivery.
    function test_ARunawaySeriesIsParkedAndTheBatchContinues() public {
        GasBurningIntex poisoned = new GasBurningIntex(POISON);
        IntexAuctionTargetRouter mocked = DeployProxy.targetRouter(address(bridge), admin, _links(address(poisoned)));
        _wireOutbeIca(mocked, outbeIca);

        bytes memory packet = BridgeMsgCodec.encodeIntexSeriesCallNotice(
            EMISSION_DAY, uint32(block.timestamp), CallNoticeBatchLib.two(POISON, SERIES_PREFIX)
        );
        bytes memory call = abi.encodeCall(IntexAuctionTargetRouter.receiveFromOutbe, (packet));
        vm.prank(outbeIca);
        (bool ok,) = address(mocked).call{gas: IntexGas.intexSeriesCallNotice(2)}(call);

        assertTrue(ok, "the message must land, not bounce back into redelivery");
        assertEq(
            mocked.failedIntexSeriesCallNoticeApply(POISON), uint32(block.timestamp), "the runaway waits in its slot"
        );
        assertEq(mocked.failedIntexSeriesCallNoticeApply(SERIES_PREFIX), 0, "its batch mate has no slot");
        assertEq(poisoned.markedCount(), 1, "its batch mate still applied");
    }
}

/// @dev Stands in for IntexNFT1155 so one series can be made to burn everything it is given.
contract GasBurningIntex {
    bytes14 private immutable poison;
    uint256 public markedCount;

    constructor(bytes14 _poison) {
        poison = _poison;
    }

    /// @dev The inbound path asks before it calls a series. Every series here is live.
    function seriesExists(bytes14) external pure returns (bool) {
        return true;
    }

    function callSeries(bytes14 seriesId, uint64) external {
        if (seriesId == poison) {
            // Spin until the frame's gas is gone.
            while (true) {
                markedCount = markedCount;
            }
        }
        markedCount++;
    }
}

/// @dev Rejects every ERC-1155 receive, so each item lands in the bridge's failed-mint record.
contract RevertingReceiver {
    error Rejected();

    function onERC1155Received(address, address, uint256, uint256, bytes calldata) external pure returns (bytes4) {
        revert Rejected();
    }

    function onERC1155BatchReceived(address, address, uint256[] calldata, uint256[] calldata, bytes calldata)
        external
        pure
        returns (bytes4)
    {
        revert Rejected();
    }
}

/// @dev The auction-side handlers need the real Auction and EscrowAdapter behind the router, so they
///      get their own fixture. CLEARING is the interesting one: its budget has to cover the bids relay
///      that fires from inside the same delivery, not just the stage flip.
contract AuctionGasBudgetTest is CrossChainTest {
    uint32 internal constant BNB_CHAIN_ID = 1;
    uint32 internal constant OUTBE_CHAIN_ID = 2;
    uint32 internal constant EMISSION_DAY = 20250101;
    uint32 internal constant TOTAL_UNITS = 10_000;
    uint64 internal constant ENTRY_PRICE = 100e6;

    IntexAuctionTargetRouter internal router;
    IntexAuction internal auction;
    IntexNFT1155 internal intex;
    EscrowAdapter internal escrow;
    MockTheCompact internal compact;
    MockWCOEN internal paymentToken;
    address internal admin = address(this);
    address internal outbeIca = address(0x0B1);

    function setUp() public {
        _setUpBridge();
        address routerProxy = DeployProxy.reserve();
        compact = new MockTheCompact();
        paymentToken = new MockWCOEN();
        // The test locks the bids itself, so it is the auction of the escrow.
        escrow = DeployProxy.escrowAdapter(admin, admin, routerProxy, address(compact), address(paymentToken));
        compact.setResetPeriodSeconds(0);
        intex = DeployProxy.intexNFT1155(admin, DeployProxy.NftLinks(routerProxy, admin, admin, admin, admin));
        auction = DeployProxy.intexAuction(admin, routerProxy, address(escrow), address(intex));
        router = DeployProxy.targetRouterAt(
            routerProxy,
            address(bridge),
            admin,
            DeployProxy.TargetRouterLinks(
                OUTBE_CHAIN_ID, DeployProxy.WCOEN_BRIDGE, address(auction), address(intex), address(escrow), outbeIca
            )
        );
        _wireOutbeIca(router, outbeIca);

        // The relay leaves from the router's own float.
        vm.deal(address(router), 100 ether);
    }

    function _deliver(bytes memory packet) internal returns (uint256 spent) {
        uint256 before = gasleft();
        _deliver(OUTBE_CHAIN_ID, outbeIca, address(router), packet);
        spent = before - gasleft();
    }

    /// @dev An AUCTION_STAGE_START with `rows` reference prices.
    function _startPacket(uint256 rows) internal view returns (bytes memory) {
        IIntexAuction.ReferenceCurrencyPrice[] memory prices = new IIntexAuction.ReferenceCurrencyPrice[](rows);
        for (uint256 i = 0; i < rows; ++i) {
            prices[i] = IIntexAuction.ReferenceCurrencyPrice({
                isoCode: uint16(840 + i), entryPriceMinor: ENTRY_PRICE, callPriceMinor: ENTRY_PRICE
            });
        }
        return BridgeMsgCodec.encodeIntexAuctionStart(
            EMISSION_DAY,
            uint32(block.timestamp + 1 days),
            uint32(block.timestamp + 2 days),
            uint32(block.timestamp + 3 days),
            1e6,
            60e6,
            prices,
            0,
            0,
            0,
            1,
            0
        );
    }

    function test_TheQuoteCoversAuctionStageStartAtItsWidest() public {
        // More rows than there are series-id letters (A-Z).
        uint256 rows = 36;

        uint256 spent = _deliver(_startPacket(rows));

        emit log_named_uint("auction_start_36prices", spent);
        assertLt(spent, IntexGas.intexAuctionStart(rows), "auction start must fit the quote");
    }

    function test_TheQuoteCoversAuctionStageCollectingBidsWithNoBids() public {
        _deliver(_startPacket(1));
        vm.warp(block.timestamp + 1 days);

        uint256 spent = _deliver(BridgeMsgCodec.encodeIntexAuctionClearingStart(EMISSION_DAY));

        emit log_named_uint("clearing_0bids", spent);
        assertLt(spent, IntexGas.INTEX_AUCTION_CLEARING_START, "clearing must fit the quote");
    }

    function test_TheQuoteCoversRefundsAtTheirWidest() public {
        uint256 winners = BridgeMsgCodec.MAX_PAYLOAD_ARRAY_LEN;

        address[] memory who = new address[](winners);
        for (uint256 i = 0; i < winners; ++i) {
            who[i] = address(uint160(0x5000 + i));
            paymentToken.mint(who[i], 1e18);
            vm.prank(who[i]);
            paymentToken.approve(address(escrow), type(uint256).max);
            escrow.lockIntexAuctionAsset(EMISSION_DAY, who[i], 1e6, 1_000_000, 1);
        }

        uint256 spent = _deliver(BridgeMsgCodec.encodeIntexAuctionWinners(EMISSION_DAY, 0, 1, 600_000, 1e6, who, 0, 0));

        emit log_named_uint("refund_full_chunk", spent);
        assertLt(spent, IntexGas.assetReturn(winners, true), "the widest refund chunk must fit the quote");
    }

    function test_TheQuoteCoversAuctionResult() public {
        _deliver(_startPacket(1));
        vm.warp(block.timestamp + 1 days);
        vm.prank(address(router));
        auction.startAuctionClearing(EMISSION_DAY);

        uint256 spent = _deliver(
            BridgeMsgCodec.encodeIntexAuctionResult(EMISSION_DAY, AuctionResultLib.day(TOTAL_UNITS, ENTRY_PRICE, 0))
        );

        emit log_named_uint("auction_result", spent);
        assertLt(spent, IntexGas.INTEX_AUCTION_RESULT, "auction result must fit the quote");
    }

    function test_TheQuoteCoversAuctionCancel() public {
        _deliver(_startPacket(1));

        uint256 spent = _deliver(BridgeMsgCodec.encodeIntexAuctionCancel(EMISSION_DAY, 1));

        emit log_named_uint("auction_cancel", spent);
        assertLt(spent, IntexGas.INTEX_AUCTION_CANCEL, "auction cancel must fit the quote");
    }
}

/// @dev These readings go through the mock, which stores the message body and so inflates a chunk
///      about twelvefold. The budgets are sized on `ClearingRelayMailboxGas.t.sol` instead. What is
///      pinned here is the behaviour: a day within a round finishes, a day beyond one stops and
///      resumes. The bids relay that CLEARING fires dominates the cost of CLEARING. The day's
///      revealed bids leave as chunks of `MAX_PAYLOAD_ARRAY_LEN`, and every chunk is an outbound
///      send paid from this same delivery. A stub auction supplies the bids so the slope is
///      measurable without the reveal flow.
contract ClearingRelayGasTest is CrossChainTest {
    uint32 internal constant OUTBE_CHAIN_ID = 2;
    uint32 internal constant EMISSION_DAY = 20250101;

    IntexAuctionTargetRouter internal router;
    BidStub internal stub;
    address internal admin = address(this);
    address internal outbeIca = address(0x0B1);

    function setUp() public {
        _setUpBridge();
        stub = new BidStub();
        router = DeployProxy.targetRouter(
            address(bridge),
            admin,
            DeployProxy.TargetRouterLinks(
                OUTBE_CHAIN_ID, DeployProxy.WCOEN_BRIDGE, address(stub), makeAddr("intex"), makeAddr("escrow"), outbeIca
            )
        );
        _wireOutbeIca(router, outbeIca);
        vm.deal(address(router), 100 ether);
    }

    /// @dev Deliver with exactly the budget's gas, as the transport does, so the relay stops where it
    ///      would stop in production rather than running on the test frame's whole allowance.
    function _clearingWithin(uint256 bids, uint256 gasCap) internal returns (bool delivered) {
        stub.setBidCount(bids);
        bytes memory packet = BridgeMsgCodec.encodeIntexAuctionClearingStart(EMISSION_DAY);
        vm.prank(outbeIca);
        (delivered,) =
            address(router).call{gas: gasCap}(abi.encodeCall(IntexAuctionTargetRouter.receiveFromOutbe, (packet)));
    }

    function _clearingCost(uint256 bids) internal returns (uint256 spent) {
        stub.setBidCount(bids);
        uint256 before = gasleft();
        _deliver(
            OUTBE_CHAIN_ID, outbeIca, address(router), BridgeMsgCodec.encodeIntexAuctionClearingStart(EMISSION_DAY)
        );
        spent = before - gasleft();
    }

    function test_AllReservedBidsFitInThePageBitmap() public {
        _clearingCost(BridgeMsgCodec.MAX_BIDS_PER_DAY);
        (uint16 next, uint16 pages, bool done) = router.getIntexAuctionBidsSendState(EMISSION_DAY);
        assertTrue(done);
        assertEq(next, 256);
        assertEq(pages, 256);
        assertEq(
            bridge.lastPayload(), BridgeMsgCodec.encodeBidsTotals(EMISSION_DAY, uint32(block.chainid), 256, 16_384)
        );
    }

    function test_OneChunkOfBidsRelaysInOneRound() public {
        emit log_named_uint("clearing_one_chunk", _clearingCost(BridgeMsgCodec.MAX_PAYLOAD_ARRAY_LEN));

        (,, bool done) = router.getIntexAuctionBidsSendState(EMISSION_DAY);
        assertTrue(done, "the day relayed whole");
    }

    function test_FourChunksOfBidsRelayInOneRound() public {
        emit log_named_uint("clearing_four_chunks", _clearingCost(4 * BridgeMsgCodec.MAX_PAYLOAD_ARRAY_LEN));

        (,, bool done) = router.getIntexAuctionBidsSendState(EMISSION_DAY);
        assertTrue(done, "the day relayed whole");
    }

    /// @dev A day too heavy for one delivery keeps the stage flip and stops mid-relay, so the next round
    ///      continues from the chunk it left rather than starting the day over.
    function test_ADayTooHeavyToRelayStopsPartWayThrough() public {
        // Through the mock a chunk costs about 2.4M, as the mock stores the whole body. So a round
        // of this size buys a couple of chunks. The real cost lives in
        // `ClearingRelayMailboxGas.t.sol`.
        assertTrue(_clearingWithin(16 * BridgeMsgCodec.MAX_PAYLOAD_ARRAY_LEN, 6_000_000), "the delivery must survive");

        (uint16 nextPage, uint16 totalPages, bool done) = router.getIntexAuctionBidsSendState(EMISSION_DAY);
        emit log_named_uint("clearing_1024bids_batches_sent", nextPage);
        assertFalse(done, "the day is not finished");
        assertEq(totalPages, 16, "the span is frozen by the first round");
        assertGt(nextPage, 0, "the round sent what it could afford");
        assertLt(nextPage, totalPages, "and left the rest");

        // The next round resumes the day where this one stopped.
        router.sendIntexAuctionBids(EMISSION_DAY);
        (uint16 after_,, bool doneAfter) = router.getIntexAuctionBidsSendState(EMISSION_DAY);
        assertTrue(after_ > nextPage || doneAfter, "the second round carried on");
    }
}

/// @dev Supplies a settable number of revealed bids. The stage flip itself is a no-op.
contract BidStub {
    uint256 public bidCount;

    function setBidCount(uint256 n) external {
        bidCount = n;
    }

    function startAuctionClearing(uint32) external {}

    function getAuctionDetails(uint32)
        external
        view
        returns (IIntexAuction.AuctionData memory data, IIntexAuction.SubmittedIntexAuctionBidData[] memory bids)
    {
        bids = new IIntexAuction.SubmittedIntexAuctionBidData[](bidCount);
        for (uint256 i = 0; i < bidCount; ++i) {
            bids[i] = IIntexAuction.SubmittedIntexAuctionBidData({
                bidder: address(uint160(0xCAFE + i)),
                intexQuantity: 1,
                intexBidRate: 100e6,
                timestamp: uint32(block.timestamp),
                issuanceCurrency: 840,
                referenceCurrency: 840
            });
        }
    }

    function revealedIntexAuctionBidsCount(uint32) external view returns (uint256) {
        return bidCount;
    }

    function revealedIntexAuctionBidsSlice(uint32, uint256 offset, uint256 limit)
        external
        view
        returns (IIntexAuction.SubmittedIntexAuctionBidData[] memory slice)
    {
        uint256 length = bidCount;
        if (offset >= length) return new IIntexAuction.SubmittedIntexAuctionBidData[](0);
        uint256 end = offset + limit;
        if (end > length) end = length;
        slice = new IIntexAuction.SubmittedIntexAuctionBidData[](end - offset);
        for (uint256 i = 0; i < slice.length; ++i) {
            slice[i] = IIntexAuction.SubmittedIntexAuctionBidData({
                bidder: address(uint160(0xCAFE + offset + i)),
                intexQuantity: 1,
                intexBidRate: 100e6,
                timestamp: uint32(block.timestamp),
                issuanceCurrency: 840,
                referenceCurrency: 840
            });
        }
    }

    function auctionStage(uint32) external pure returns (IIntexAuction.AuctionStage) {
        return IIntexAuction.AuctionStage.AwaitingResult;
    }
}

/// @dev A chunk that lands two months after the run's first one, for series this chain already holds.
contract GasBudgetLateIssuanceTest is CrossChainTest {
    uint32 internal constant OUTBE_CHAIN_ID = 2;
    uint32 internal constant EMISSION_DAY = 20260430;
    uint32 internal constant ISSUED_AT = 1_777_550_400;
    bytes14 internal constant SERIES_PREFIX = "20260430-USD-U";

    IntexAuctionTargetRouter internal router;
    IntexNFT1155 internal intex;
    address internal outbeIca = address(0x0B1);

    function setUp() public {
        _setUpBridge();
        address routerProxy = DeployProxy.reserve();
        intex = DeployProxy.intexNFT1155(
            address(this), DeployProxy.NftLinks(routerProxy, address(this), address(this), address(this), address(this))
        );
        router = DeployProxy.targetRouterAt(
            routerProxy,
            address(bridge),
            address(this),
            DeployProxy.TargetRouterLinks(
                OUTBE_CHAIN_ID,
                DeployProxy.WCOEN_BRIDGE,
                makeAddr("auction"),
                address(intex),
                makeAddr("escrow"),
                outbeIca
            )
        );
        _wireOutbeIca(router, outbeIca);

        vm.warp(ISSUED_AT);
        _deliver(OUTBE_CHAIN_ID, outbeIca, address(router), _chunk(0));
        vm.warp(ISSUED_AT + 62 days);
    }

    function _chunk(uint16 index) internal view returns (bytes memory) {
        uint256 seriesCount = BridgeMsgCodec.MAX_SERIES_PER_ISSUANCE;
        BridgeMsgCodec.IntexSeriesPayload[] memory batch = new BridgeMsgCodec.IntexSeriesPayload[](seriesCount);
        for (uint256 s = 0; s < seriesCount; ++s) {
            batch[s] = BridgeMsgCodec.IntexSeriesPayload({
                seriesId: bytes14(uint112(uint112(SERIES_PREFIX) + s + 1)),
                emissionDay: EMISSION_DAY,
                issuedAt: ISSUED_AT,
                totalUnits: 10_000,
                promisLoadMinor: 1e6,
                entryPriceMinor: 100e6,
                callNoticePeriod: 0,
                issuanceCurrency: uint16(100 + s),
                referenceCurrency: 840,
                callWindow: 0,
                callThreshold: 0,
                callPriceMinor: 200e6,
                transitMargin: 1 hours
            });
        }
        return BridgeMsgCodec.encodeIntexSeries(EMISSION_DAY, index, 2, batch);
    }

    function test_TheQuoteCoversALateChunkOfKnownSeries() public {
        uint256 seriesCount = BridgeMsgCodec.MAX_SERIES_PER_ISSUANCE;
        bytes memory packet = _chunk(1);
        uint256 before = gasleft();
        _deliver(OUTBE_CHAIN_ID, outbeIca, address(router), packet);
        uint256 spent = before - gasleft();

        emit log_named_uint("issuance_late_known_series", spent);
        assertTrue(router.intexSeriesPageApplied(EMISSION_DAY, 1), "the late chunk applies");
        assertLt(spent, IntexGas.issuance(seriesCount), "a late chunk must fit the quote");
    }
}
