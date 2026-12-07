// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {CrossChainTest} from "../utils/CrossChainTest.sol";
import {DeployProxy} from "../utils/DeployProxy.sol";
import {OpenSeriesLib} from "../utils/OpenSeriesLib.sol";
import {IssuanceBatchLib} from "../utils/IssuanceBatch.sol";

import {IntexAuctionTargetRouter} from "@contracts/target/IntexAuctionTargetRouter.sol";
import {IIntexAuctionTargetRouter} from "@contracts/target/interfaces/IIntexAuctionTargetRouter.sol";
import {IntexNFT1155} from "@contracts/shared/IntexNFT1155.sol";
import {IIntexNFT1155} from "@contracts/shared/interfaces/IIntexNFT1155.sol";
import {BridgeMsgCodec} from "@contracts/shared/libs/BridgeMsgCodec.sol";
import {InboundReason} from "@contracts/shared/libs/InboundReason.sol";

/// INTEX_SERIES_SYNC gives a joining chain the series of any days: it creates each unknown one,
/// calls each one Outbe called, and ignores a series under other terms alone.
contract IntexAuctionTargetRouterSeriesSyncTest is CrossChainTest {
    uint32 internal constant DAY = 20_250_101;
    uint32 internal constant OTHER_DAY = 20_250_102;

    IntexAuctionTargetRouter internal router;
    IntexNFT1155 internal intex;
    address internal outbeIca = makeAddr("outbeIca");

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
                uint32(block.chainid),
                DeployProxy.WCOEN_BRIDGE,
                makeAddr("auction"),
                address(intex),
                makeAddr("escrow"),
                outbeIca
            )
        );
        _wireOutbeIca(router, outbeIca);
    }

    function _payload(uint32 day, uint32 totalUnits)
        internal
        view
        returns (BridgeMsgCodec.IntexSeriesPayload memory p)
    {
        p.seriesId = OpenSeriesLib.seriesId(day);
        p.emissionDay = day;
        p.issuedAt = uint64(block.timestamp);
        p.totalUnits = totalUnits;
        p.promisLoadMinor = 1;
        p.issuanceCurrency = 840;
        p.referenceCurrency = 840;
        p.callNoticePeriod = 7 days;
        p.transitMargin = 1 hours;
    }

    function _sync(BridgeMsgCodec.IntexSeriesPayload memory a, uint64 calledAtA) internal {
        BridgeMsgCodec.IntexSeriesPayload[] memory series = new BridgeMsgCodec.IntexSeriesPayload[](1);
        uint64[] memory calledAt = new uint64[](1);
        series[0] = a;
        calledAt[0] = calledAtA;
        _deliver(
            uint32(block.chainid), outbeIca, address(router), BridgeMsgCodec.encodeIntexSeriesSync(series, calledAt)
        );
    }

    function _state(uint32 day) internal view returns (IIntexNFT1155.IntexState) {
        return intex.getIntexSeries(OpenSeriesLib.seriesId(day)).state;
    }

    function encodeSync(BridgeMsgCodec.IntexSeriesPayload[] memory series, uint64[] memory calledAt)
        external
        pure
        returns (bytes memory)
    {
        return BridgeMsgCodec.encodeIntexSeriesSync(series, calledAt);
    }

    function test_ASyncCreatesAnUnknownSeriesAsIssued() public {
        _sync(_payload(DAY, 10), 0);
        assertTrue(intex.seriesExists(OpenSeriesLib.seriesId(DAY)));
        assertEq(uint8(_state(DAY)), uint8(IIntexNFT1155.IntexState.Issued));
    }

    function test_ASyncCreatesAndCallsASeriesOutbeCalled() public {
        uint64 calledAt = uint64(block.timestamp);
        vm.warp(block.timestamp + 1 hours);
        _sync(_payload(DAY, 10), calledAt);
        IIntexNFT1155.SeriesData memory data = intex.getIntexSeries(OpenSeriesLib.seriesId(DAY));
        assertEq(uint8(data.state), uint8(IIntexNFT1155.IntexState.Called));
        assertEq(data.calledAt, calledAt, "the series is called at Outbe's stamp");
    }

    function test_ASyncCallsAKnownIssuedSeriesAndLeavesTheIssuancePagesFree() public {
        _deliver(
            uint32(block.chainid),
            outbeIca,
            address(router),
            BridgeMsgCodec.encodeIntexSeries(DAY, 0, 1, IssuanceBatchLib.one(_payload(DAY, 10)))
        );
        _sync(_payload(OTHER_DAY, 10), 0);
        _sync(_payload(DAY, 10), uint64(block.timestamp));
        assertEq(uint8(_state(DAY)), uint8(IIntexNFT1155.IntexState.Called));
        assertFalse(router.intexSeriesPageApplied(OTHER_DAY, 0), "a sync takes no page of the day");
    }

    function test_ASyncForfeitsAKnownIssuedSeriesOutbeForfeitedWhileTheChainWasOff() public {
        BridgeMsgCodec.IntexSeriesPayload memory held = _payload(DAY, 10);
        _sync(held, 0);
        vm.warp(held.issuedAt + 8 days);
        _sync(held, held.issuedAt + 1 hours);
        assertEq(uint8(_state(DAY)), uint8(IIntexNFT1155.IntexState.Forfeited));
    }

    function test_ASyncOfAKnownCalledSeriesChangesNothing() public {
        _sync(_payload(DAY, 10), uint64(block.timestamp));
        uint64 calledAt = intex.getIntexSeries(OpenSeriesLib.seriesId(DAY)).calledAt;
        vm.warp(block.timestamp + 1 hours);
        _sync(_payload(DAY, 10), uint64(block.timestamp));
        assertEq(intex.getIntexSeries(OpenSeriesLib.seriesId(DAY)).calledAt, calledAt);
        assertEq(router.failedIntexSeriesCallNoticeApply(OpenSeriesLib.seriesId(DAY)), 0, "nothing waits in a slot");
    }

    function test_ASyncIgnoresOnlyTheSeriesUnderOtherTerms() public {
        _sync(_payload(DAY, 10), 0);
        BridgeMsgCodec.IntexSeriesPayload[] memory series = new BridgeMsgCodec.IntexSeriesPayload[](2);
        series[0] = _payload(DAY, 11);
        series[1] = _payload(OTHER_DAY, 10);
        vm.expectEmit(true, true, false, true, address(router));
        emit IIntexAuctionTargetRouter.IntexAuctionMessageIgnored(
            BridgeMsgCodec.MSG_INTEX_SERIES_SYNC, DAY, InboundReason.CONFLICT
        );
        _deliver(
            uint32(block.chainid),
            outbeIca,
            address(router),
            BridgeMsgCodec.encodeIntexSeriesSync(series, new uint64[](2))
        );
        assertEq(intex.getIntexSeries(OpenSeriesLib.seriesId(DAY)).totalUnits, 10, "the held terms stay");
        assertTrue(intex.seriesExists(OpenSeriesLib.seriesId(OTHER_DAY)), "the other series is created");
    }

    function test_ASyncCarriesOneToSixteenSeriesEachWithACallStamp() public {
        BridgeMsgCodec.IntexSeriesPayload[] memory none = new BridgeMsgCodec.IntexSeriesPayload[](0);
        vm.expectRevert(BridgeMsgCodec.EmptyIntexSeriesPage.selector);
        this.encodeSync(none, new uint64[](0));

        uint256 over = BridgeMsgCodec.MAX_SERIES_PER_ISSUANCE + 1;
        vm.expectRevert(
            abi.encodeWithSelector(
                BridgeMsgCodec.IntexSeriesPageTooLarge.selector, over, BridgeMsgCodec.MAX_SERIES_PER_ISSUANCE
            )
        );
        this.encodeSync(new BridgeMsgCodec.IntexSeriesPayload[](over), new uint64[](over));

        vm.expectRevert(abi.encodeWithSelector(BridgeMsgCodec.IntexSeriesSyncLengthMismatch.selector, 1, 2));
        this.encodeSync(new BridgeMsgCodec.IntexSeriesPayload[](1), new uint64[](2));
    }

    function test_ASyncRoundTripsThroughTheCodec() public view {
        BridgeMsgCodec.IntexSeriesPayload[] memory series = new BridgeMsgCodec.IntexSeriesPayload[](2);
        series[0] = _payload(DAY, 10);
        series[1] = _payload(OTHER_DAY, 20);
        uint64[] memory calledAt = new uint64[](2);
        calledAt[1] = 7;
        bytes memory message = BridgeMsgCodec.encodeIntexSeriesSync(series, calledAt);
        assertEq(uint8(message[1]), BridgeMsgCodec.MSG_INTEX_SERIES_SYNC);
        (BridgeMsgCodec.IntexSeriesPayload[] memory gotSeries, uint64[] memory gotCalledAt) =
            BridgeMsgCodec.decodeIntexSeriesSync(message);
        assertEq(gotSeries.length, 2);
        assertEq(gotSeries[1].seriesId, series[1].seriesId);
        assertEq(gotSeries[1].totalUnits, 20);
        assertEq(gotCalledAt[1], 7);
    }

    /// @dev The Rust encoder gives the same bytes (`a_series_sync_matches_the_solidity_golden`).
    function test_Golden_SeriesSync() public pure {
        BridgeMsgCodec.IntexSeriesPayload[] memory series = new BridgeMsgCodec.IntexSeriesPayload[](1);
        series[0] = BridgeMsgCodec.IntexSeriesPayload({
            seriesId: "20250101-USD-U",
            emissionDay: DAY,
            issuedAt: 1_700_000_000,
            totalUnits: 10,
            promisLoadMinor: 1_000_000,
            entryPriceMinor: 2_000_000,
            callNoticePeriod: 604_800,
            issuanceCurrency: 840,
            referenceCurrency: 978,
            callWindow: 86_400,
            callThreshold: 3_600,
            callPriceMinor: 4_560_000,
            transitMargin: 3_600
        });
        uint64[] memory calledAt = new uint64[](1);
        calledAt[0] = 1_700_086_400;
        assertEq(
            keccak256(BridgeMsgCodec.encodeIntexSeriesSync(series, calledAt)),
            0xc5afe1b568b68a964f8c0c78cf46798b86b3bdd5db7f5ba9df9b869a9feaa153
        );
    }
}
