// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {CrossChainTest} from "../utils/CrossChainTest.sol";
import {IntexNFT1155} from "@contracts/shared/IntexNFT1155.sol";
import {DeployProxy} from "../utils/DeployProxy.sol";
import {OpenSeriesLib} from "../utils/OpenSeriesLib.sol";
import {IntexNFT1155Router} from "@contracts/shared/IntexNFT1155Router.sol";
import {BatchSendParam, IIntexNFT1155Router, RemoteRouter} from "@contracts/shared/interfaces/IIntexNFT1155Router.sol";
import {IIntexNFT1155} from "@contracts/shared/interfaces/IIntexNFT1155.sol";

/// @dev Cross-chain conservation invariants for the IntexNFT1155 + IntexNFT1155Router pair:
///
///   - SI-08: `sum totalSupply(issuedId)` across chains equals what was issued. Mint+bridge+round-trip
///     moves balances between chains but cannot inflate the global pool.
///   - SI-09: a `crosschainBurn` of `amount` on the source mints exactly `amount` on the
///     destination, even when the inbound crosschainMint fails. In that case the parked-amount
///     `failedCrosschainReceives[receiveId][idx].units` holds the in-flight units until retry. Thus
///     the source-burned amount equals `destination-minted + destination-parked` until forfeiture.
contract CrossChainSupplyConservationTest is CrossChainTest {
    uint32 private constant A_CHAIN_ID = 1;
    uint32 private constant B_CHAIN_ID = 2;

    uint32 private constant SERIES_ID_DAY = 20260401;
    bytes14 private constant SERIES_ID = "20260401-USD-U";
    uint256 private constant INTEX_ID = uint256(keccak256(abi.encodePacked(SERIES_ID)));
    uint32 private constant TOTAL_UNITS = 10_000;

    IntexNFT1155 private tokenA;
    IntexNFT1155 private tokenB;
    IntexNFT1155Router private adapterA;
    IntexNFT1155Router private adapterB;

    address private user = address(0x1);

    function setUp() public {
        vm.deal(user, 1000 ether);

        _setUpBridge();

        address adapterAProxy = DeployProxy.reserve();
        tokenA = DeployProxy.intexNFT1155(
            address(this),
            DeployProxy.NftLinks(address(this), adapterAProxy, address(this), address(this), address(this))
        );
        address adapterBProxy = DeployProxy.reserve();
        tokenB = DeployProxy.intexNFT1155(
            address(this),
            DeployProxy.NftLinks(address(this), adapterBProxy, address(this), address(this), address(this))
        );

        adapterA = DeployProxy.intexNFT1155RouterAt(
            adapterAProxy, address(tokenA), address(bridge), address(this), new RemoteRouter[](0)
        );
        adapterB = DeployProxy.intexNFT1155RouterAt(
            adapterBProxy, address(tokenB), address(bridge), address(this), new RemoteRouter[](0)
        );

        adapterA.setRemoteRouter(B_CHAIN_ID, _interop(B_CHAIN_ID, address(adapterB)));
        adapterB.setRemoteRouter(A_CHAIN_ID, _interop(A_CHAIN_ID, address(adapterA)));

        tokenA.openSeries(OpenSeriesLib.params(SERIES_ID_DAY, TOTAL_UNITS, 0));
        tokenB.openSeries(OpenSeriesLib.params(SERIES_ID_DAY, TOTAL_UNITS, 0));
    }

    function test_HopAToB_TotalSupplyPreserved() public {
        uint256 minted = 100;
        tokenA.issueIntex(user, minted, SERIES_ID);

        uint256 bridged = 60;
        _send(adapterA, adapterB, A_CHAIN_ID, user, INTEX_ID, bridged);

        // Source burns exactly `bridged`; destination mints exactly `bridged`.
        assertEq(tokenA.totalSupply(INTEX_ID), minted - bridged, "A.totalSupply -= bridged");
        assertEq(tokenB.totalSupply(INTEX_ID), bridged, "B.totalSupply += bridged");

        // SI-08: the global pool equals the original mint.
        uint256 totalAcrossChains = tokenA.totalSupply(INTEX_ID) + tokenB.totalSupply(INTEX_ID);
        assertEq(totalAcrossChains, minted, "SI-08: sum preserved");
    }

    function test_RoundTripAToBToA_TotalSupplyPreserved() public {
        uint256 minted = 100;
        tokenA.issueIntex(user, minted, SERIES_ID);

        _send(adapterA, adapterB, A_CHAIN_ID, user, INTEX_ID, minted);
        assertEq(tokenA.totalSupply(INTEX_ID), 0, "A drained after outbound");
        assertEq(tokenB.totalSupply(INTEX_ID), minted, "B holds the bridged units");

        _send(adapterB, adapterA, B_CHAIN_ID, user, INTEX_ID, minted);
        assertEq(tokenA.totalSupply(INTEX_ID), minted, "A restored after return");
        assertEq(tokenB.totalSupply(INTEX_ID), 0, "B drained after return");

        uint256 totalAcrossChains = tokenA.totalSupply(INTEX_ID) + tokenB.totalSupply(INTEX_ID);
        assertEq(totalAcrossChains, minted, "SI-08: sum preserved end-to-end");
    }

    function test_ParkBranch_ConservesAcrossCrosschainBurnAndPark() public {
        // Pick a fresh series that exists on A but not on B: the inbound crosschainMint reverts
        // IntexNotFound and the transfer parks on B. Tokens are burned on A but not yet
        // minted on B - the missing amount lives in failedCrosschainReceives.
        uint32 parkDay = 20260601;
        bytes14 parkSeries = "20260601-USD-U";
        uint256 parkIntexId = uint256(keccak256(abi.encodePacked(parkSeries)));
        tokenA.openSeries(OpenSeriesLib.params(parkDay, TOTAL_UNITS, 0));

        uint256 minted = 100;
        uint256 bridged = 100;
        tokenA.issueIntex(user, minted, parkSeries);

        bytes32 receiveId = _send(adapterA, adapterB, A_CHAIN_ID, user, parkIntexId, bridged);

        // Source-side: the source intex burned the bridged amount; the supply on A is the remainder.
        assertEq(tokenA.totalSupply(parkIntexId), minted - bridged, "A.totalSupply -= bridged");
        assertEq(tokenB.totalSupply(parkIntexId), 0, "B not minted (series missing)");

        // Park entry holds the in-flight amount, so the global accounting still adds up.
        (,, uint256 parkedAmount, bool exists) = adapterB.getFailedCrosschainReceive(receiveId, 0);
        assertTrue(exists, "park entry present");
        assertEq(parkedAmount, bridged, "park amount == bridged");

        uint256 total = tokenA.totalSupply(parkIntexId) + tokenB.totalSupply(parkIntexId) + parkedAmount;
        assertEq(total, minted, "SI-09: source-burned == dest-minted + dest-parked");

        // Fix the destination cause and retry - parked moves into B.totalSupply with no
        // change to the global sum.
        tokenB.openSeries(OpenSeriesLib.params(parkDay, TOTAL_UNITS, 0));
        adapterB.retryIntexCrosschainReceive(receiveId, 0);

        assertEq(tokenB.totalSupply(parkIntexId), bridged, "B.totalSupply == bridged after retry");
        (,,, bool stillExists) = adapterB.getFailedCrosschainReceive(receiveId, 0);
        assertFalse(stillExists, "park entry cleared on retry");

        uint256 totalAfterRetry = tokenA.totalSupply(parkIntexId) + tokenB.totalSupply(parkIntexId);
        assertEq(totalAfterRetry, minted, "SI-09: sum preserved after retry");
    }

    function test_SendBackToSource_ReMintsHolderOnOriginAndConservesSupply() public {
        // A series that exists on A but not B: bridging A->B parks on B (crosschainMint reverts).
        uint32 parkDay = 20260601;
        bytes14 parkSeries = "20260601-USD-U";
        uint256 parkIntexId = uint256(keccak256(abi.encodePacked(parkSeries)));
        tokenA.openSeries(OpenSeriesLib.params(parkDay, TOTAL_UNITS, 0));

        uint256 minted = 100;
        tokenA.issueIntex(user, minted, parkSeries);

        bytes32 receiveId = _send(adapterA, adapterB, A_CHAIN_ID, user, parkIntexId, minted);

        (,, uint256 parkedAmount, bool exists) = adapterB.getFailedCrosschainReceive(receiveId, 0);
        assertTrue(exists, "parked on B");
        assertEq(parkedAmount, minted, "park holds the in-flight units");
        assertEq(tokenA.totalSupply(parkIntexId), 0, "A burned the bridged units");

        // Retry can never clear it while B lacks the series. Reclaim to the origin is the only
        // exit.
        adapterB.sendBackToSource(receiveId, 0);

        (,,, bool stillExists) = adapterB.getFailedCrosschainReceive(receiveId, 0);
        assertFalse(stillExists, "entry consumed on reclaim");

        // Deliver the reverse SEND_MULTI on A -> owner re-minted, global supply conserved end-to-end.
        _deliver(B_CHAIN_ID, address(adapterB), address(adapterA), bridge.lastPayload());
        assertEq(tokenA.totalSupply(parkIntexId), minted, "A restored via reclaim");
        assertEq(tokenB.totalSupply(parkIntexId), 0, "B holds nothing");
        assertEq(tokenA.balanceOf(user, parkIntexId), minted, "owner whole on origin");

        // A second reclaim reverts - the entry is gone.
        vm.expectRevert(
            abi.encodeWithSelector(IIntexNFT1155Router.NoSuchFailedCrosschainReceive.selector, receiveId, 0)
        );
        adapterB.sendBackToSource(receiveId, 0);
    }

    function test_LateReceiveExpiresOnlyTheConfirmedBatchItem() public {
        bytes14 series = "20260602-USD-U";
        uint256 id = uint256(keccak256(abi.encodePacked(series)));
        tokenA.openSeries(OpenSeriesLib.params(20260602, TOTAL_UNITS, 60));
        tokenA.issueIntex(user, 5, series);
        uint256[] memory ids = new uint256[](2);
        ids[0] = id;
        ids[1] = INTEX_ID;
        uint256[] memory amounts = new uint256[](2);
        amounts[0] = 5;
        amounts[1] = 2;
        tokenA.issueIntex(user, 2, SERIES_ID);
        BatchSendParam memory params = BatchSendParam(B_CHAIN_ID, bytes32(uint256(uint160(user))), ids, amounts);
        vm.prank(user);
        adapterA.batchSend(params);
        bytes memory payload = bridge.lastPayload();
        bytes32 receiveId = keccak256(abi.encode(_interop(A_CHAIN_ID, address(adapterA)), payload));
        tokenB.openSeries(OpenSeriesLib.params(20260602, TOTAL_UNITS, 60));
        tokenB.callSeries(series, uint32(block.timestamp));
        vm.warp(block.timestamp + 1 days);
        _deliver(A_CHAIN_ID, address(adapterA), address(adapterB), payload);
        adapterB.retryIntexCrosschainReceive(receiveId, 0);
        (,,, bool exists) = adapterB.getFailedCrosschainReceive(receiveId, 0);
        assertFalse(exists);
        assertEq(tokenB.totalSupply(id), 0);
        assertEq(tokenB.balanceOf(user, INTEX_ID), 2);
    }

    function test_RetryConsumesForfeitedItemOnce() public {
        _assertForfeitedReceive(false);
    }

    function test_SendBackConsumesForfeitedItemAndRefundsStaleFee() public {
        _assertForfeitedReceive(true);
    }

    function _assertForfeitedReceive(bool sendBack) private {
        uint32 day = 20260602;
        bytes14 series = "20260602-USD-U";
        uint256 id = uint256(keccak256(abi.encodePacked(series)));
        tokenA.openSeries(OpenSeriesLib.params(day, TOTAL_UNITS, 60));
        tokenA.issueIntex(user, 100, series);
        bytes32 receiveId = _send(adapterA, adapterB, A_CHAIN_ID, user, id, 60);
        (,, uint256 parked, bool exists) = adapterB.getFailedCrosschainReceive(receiveId, 0);
        assertTrue(exists, "parked on B");
        assertEq(tokenA.totalSupply(id) + tokenB.totalSupply(id) + parked, 100);

        vm.expectRevert(abi.encodeWithSelector(IIntexNFT1155.IntexNotFound.selector, id));
        adapterB.retryIntexCrosschainReceive(receiveId, 0);

        tokenB.openSeries(OpenSeriesLib.params(day, TOTAL_UNITS, 60));
        uint32 calledAt = uint32(block.timestamp);
        tokenA.callSeries(series, calledAt);
        tokenB.callSeries(series, calledAt);
        vm.warp(uint256(calledAt) + 1 days);
        assertEq(adapterB.quoteSendBackToSource(receiveId, 0), 0);
        bytes memory beforePayload = bridge.lastPayload();
        address caller = makeAddr("caller");
        vm.deal(caller, 1 ether);
        vm.expectEmit(true, true, true, true, address(adapterB));
        emit IIntexNFT1155Router.IntexCrosschainReceiveForfeited(receiveId, 0, id, 60);
        if (sendBack) {
            vm.prank(caller);
            assertEq(adapterB.sendBackToSource{value: 1 ether}(receiveId, 0), bytes32(0));
            assertEq(caller.balance, 1 ether);
        } else {
            adapterB.retryIntexCrosschainReceive(receiveId, 0);
        }
        (,,, exists) = adapterB.getFailedCrosschainReceive(receiveId, 0);
        assertFalse(exists);
        assertEq(bridge.lastPayload(), beforePayload);
        assertEq(tokenA.totalSupply(id), 40);
        assertEq(tokenB.totalSupply(id), 0);
        bytes memory missing =
            abi.encodeWithSelector(IIntexNFT1155Router.NoSuchFailedCrosschainReceive.selector, receiveId, 0);
        vm.expectRevert(missing);
        adapterB.sendBackToSource(receiveId, 0);
        vm.expectRevert(missing);
        adapterB.retryIntexCrosschainReceive(receiveId, 0);
    }

    /// A hop inside the call window carries the units but never the clock. `calledAt` and the
    /// sealed notice on both mirrors are byte-equal before and after. Thus the settlement deadline
    /// (`calledAt + callNoticePeriod`) is unchanged, and one second past it the return hop is refused.
    function test_CalledHop_KeepsCalledAtAndDeadlineOnBothChains() public {
        uint32 day = 20260603;
        bytes14 series = "20260603-USD-U";
        uint256 id = uint256(keccak256(abi.encodePacked(series)));
        tokenA.openSeries(OpenSeriesLib.params(day, TOTAL_UNITS, 60));
        tokenB.openSeries(OpenSeriesLib.params(day, TOTAL_UNITS, 60));
        tokenA.issueIntex(user, 100, series);

        uint32 calledAt = uint32(block.timestamp);
        tokenA.callSeries(series, calledAt);
        tokenB.callSeries(series, calledAt);
        IIntexNFT1155.SeriesData memory beforeA = tokenA.getIntexSeries(series);
        IIntexNFT1155.SeriesData memory beforeB = tokenB.getIntexSeries(series);
        uint256 deadlineA = uint256(beforeA.calledAt) + beforeA.callTrigger.callNoticePeriod;
        uint256 deadlineB = uint256(beforeB.calledAt) + beforeB.callTrigger.callNoticePeriod;
        assertEq(deadlineA, uint256(calledAt) + 60);
        assertEq(deadlineB, deadlineA, "both mirrors share one deadline");

        vm.warp(uint256(calledAt) + 30);
        _send(adapterA, adapterB, A_CHAIN_ID, user, id, 60);

        IIntexNFT1155.SeriesData memory afterA = tokenA.getIntexSeries(series);
        IIntexNFT1155.SeriesData memory afterB = tokenB.getIntexSeries(series);
        assertEq(uint8(afterA.state), uint8(IIntexNFT1155.IntexState.Called));
        assertEq(uint8(afterB.state), uint8(IIntexNFT1155.IntexState.Called));
        assertEq(afterA.calledAt, beforeA.calledAt, "source calledAt survives the hop");
        assertEq(afterB.calledAt, beforeB.calledAt, "destination calledAt survives the hop");
        assertEq(afterA.callTrigger.callNoticePeriod, beforeA.callTrigger.callNoticePeriod);
        assertEq(afterB.callTrigger.callNoticePeriod, beforeB.callTrigger.callNoticePeriod);
        assertEq(uint256(afterA.calledAt) + afterA.callTrigger.callNoticePeriod, deadlineA, "source deadline not reset");
        assertEq(
            uint256(afterB.calledAt) + afterB.callTrigger.callNoticePeriod, deadlineB, "destination deadline not reset"
        );
        assertEq(tokenA.balanceOf(user, id), 40);
        assertEq(tokenB.balanceOf(user, id), 60);
        assertEq(tokenA.totalSupply(id) + tokenB.totalSupply(id), 100, "SI-08: sum preserved across the called hop");

        // The hop bought no time: one second past the original deadline the return hop is refused.
        vm.warp(deadlineB + 1);
        uint256[] memory intexIds = new uint256[](1);
        intexIds[0] = id;
        uint256[] memory amounts = new uint256[](1);
        amounts[0] = 60;
        BatchSendParam memory back = BatchSendParam({
            dstChainId: A_CHAIN_ID, to: bytes32(uint256(uint160(user))), intexIds: intexIds, units: amounts
        });
        uint256 fee = adapterB.quoteBatchSend(back);
        vm.prank(user);
        vm.expectRevert(abi.encodeWithSelector(IIntexNFT1155.BridgeAfterDeadline.selector, id, uint32(deadlineB)));
        adapterB.batchSend{value: fee}(back);
    }

    function testFuzz_Hop_TotalSupplyPreserved(uint256 issuedSeed, uint256 bridgedSeed) public {
        uint256 minted = bound(issuedSeed, 1, TOTAL_UNITS);
        uint256 bridged = bound(bridgedSeed, 0, minted);

        tokenA.issueIntex(user, minted, SERIES_ID);
        if (bridged > 0) {
            _send(adapterA, adapterB, A_CHAIN_ID, user, INTEX_ID, bridged);
        }

        uint256 totalAcrossChains = tokenA.totalSupply(INTEX_ID) + tokenB.totalSupply(INTEX_ID);
        assertEq(totalAcrossChains, minted, "SI-08: sum preserved");
    }

    /// @dev Bridge a single intexId to `recipient` on the destination and deliver the packet.
    ///      Returns the destination `receiveId` (matching `MockERC7786Bridge._deliver`) so a parked
    ///      inbound can be retried.
    function _send(
        IntexNFT1155Router from,
        IntexNFT1155Router to,
        uint32 srcChainId,
        address recipient,
        uint256 intexId,
        uint256 amount
    ) internal returns (bytes32 receiveId) {
        uint32 dstChainId = srcChainId == A_CHAIN_ID ? B_CHAIN_ID : A_CHAIN_ID;

        uint256[] memory intexIds = new uint256[](1);
        intexIds[0] = intexId;
        uint256[] memory amounts = new uint256[](1);
        amounts[0] = amount;

        BatchSendParam memory params = BatchSendParam({
            dstChainId: dstChainId, to: bytes32(uint256(uint160(recipient))), intexIds: intexIds, units: amounts
        });

        uint256 fee = from.quoteBatchSend(params);
        vm.prank(recipient);
        from.batchSend{value: fee}(params);

        bytes memory packet = bridge.lastPayload();
        receiveId = keccak256(abi.encode(_interop(srcChainId, address(from)), packet));
        _deliver(srcChainId, address(from), address(to), packet);
    }
}
