// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {CrossChainTest} from "../utils/CrossChainTest.sol";

import {IntexAuctionTargetRouter} from "@contracts/target/IntexAuctionTargetRouter.sol";
import {IIntexAuctionTargetRouter} from "@contracts/target/interfaces/IIntexAuctionTargetRouter.sol";
import {IIntexAuction} from "@contracts/target/interfaces/IIntexAuction.sol";
import {IntexNFT1155Router} from "@contracts/shared/IntexNFT1155Router.sol";
import {SendParam, RemoteRouter} from "@contracts/shared/interfaces/IIntexNFT1155Router.sol";
import {ERC7786Sender} from "@contracts/shared/ERC7786Sender.sol";
import {BridgeMsgCodec} from "@contracts/shared/libs/BridgeMsgCodec.sol";

import {IntexNFT1155} from "@contracts/shared/IntexNFT1155.sol";
import {DeployProxy} from "../utils/DeployProxy.sol";
import {OpenSeriesLib} from "../utils/OpenSeriesLib.sol";

/// @title PayNativeAccountingTest
/// @notice NFT sends charge the user. ICA bid delivery preserves the float for WCOEN proceeds.
contract PayNativeAccountingTest is CrossChainTest {
    uint32 internal constant BNB_CHAIN_ID = 1;
    uint32 internal constant OUTBE_CHAIN_ID = 2;

    uint256 internal constant BRIDGE_FEE = 0.001 ether;

    IntexAuctionTargetRouter internal bnbRouter;
    IntexNFT1155Router internal nftRouter;

    IntexNFT1155 internal intex;
    address internal admin = address(this);
    address internal auctionRole = address(0xA11C7);
    address internal outbeIca = makeAddr("outbeIca");

    uint32 internal constant SERIES_ID_DAY = 20260501;
    bytes14 internal constant SERIES_ID = "20260501-USD-U";
    uint256 internal constant INTEX_ID = uint256(keccak256(abi.encodePacked(SERIES_ID)));
    address internal owner = address(0xCAFE);

    function setUp() public {
        _setUpBridge();
        bridge.setFee(BRIDGE_FEE);

        address nftRouterProxy = DeployProxy.reserve();
        address bnbRouterProxy = DeployProxy.reserve();
        intex =
            DeployProxy.intexNFT1155(admin, DeployProxy.NftLinks(bnbRouterProxy, nftRouterProxy, admin, admin, admin));

        nftRouter = DeployProxy.intexNFT1155RouterAt(
            nftRouterProxy, address(intex), address(bridge), admin, new RemoteRouter[](0)
        );

        // Wire the remote router the batch adapter sends to.
        nftRouter.setRemoteRouter(OUTBE_CHAIN_ID, _interop(OUTBE_CHAIN_ID, address(nftRouter)));

        // Wire TM with a stub auction and the batch adapter.
        StubAuction stubAuction = new StubAuction();
        bnbRouter = DeployProxy.targetRouterAt(
            bnbRouterProxy,
            address(bridge),
            admin,
            DeployProxy.TargetRouterLinks(
                OUTBE_CHAIN_ID, DeployProxy.WCOEN_BRIDGE, address(stubAuction), address(intex), admin, outbeIca
            )
        );
        _wireOutbeIca(bnbRouter, outbeIca);

        // Series + owner balance so callSeries/owner enumeration and the entry-path bridge sends have tokens.
        vm.prank(address(bnbRouter));
        intex.openSeries(OpenSeriesLib.params(SERIES_ID_DAY, 10_000, 0));
        intex.issueIntex(owner, 5, SERIES_ID);
    }

    /// @dev A 1-token bridge-out to Outbe. The entry path (payable `send`) burns it from `owner`.
    function _sendParam() internal view returns (SendParam memory) {
        return
            SendParam({dstChainId: OUTBE_CHAIN_ID, to: bytes32(uint256(uint160(owner))), intexId: INTEX_ID, units: 1});
    }

    function _holderArrays() internal view returns (address[] memory owners, uint256[] memory amounts) {
        owners = new address[](1);
        owners[0] = owner;
        amounts = new uint256[](1);
        amounts[0] = 1;
    }

    // ---------------------------------------------------------------
    // Entry path - msg.value handling (IntexNFT1155Router.send)
    // ---------------------------------------------------------------

    function test_Entry_ExactFeeLeavesNoFloat() public {
        SendParam memory params = _sendParam();
        uint256 fee = nftRouter.quoteSend(params);
        assertEq(fee, BRIDGE_FEE, "fee mirrors the positive bridge fee");

        vm.deal(owner, fee);
        uint256 floatBefore = address(nftRouter).balance;

        vm.prank(owner);
        nftRouter.send{value: fee}(params);

        // `msg.value` flowed through to the bridge exactly. Nothing seeded the relay float.
        assertEq(address(nftRouter).balance, floatBefore, "no leakage on exact-fee entry");
        assertEq(owner.balance, 0, "caller paid the full fee");
    }

    function test_Entry_ExcessIsRefundedToCaller() public {
        SendParam memory params = _sendParam();
        uint256 fee = nftRouter.quoteSend(params);

        uint256 buffer = 0.5 ether;
        vm.deal(owner, fee + buffer);
        uint256 floatBefore = address(nftRouter).balance;

        vm.prank(owner);
        nftRouter.send{value: fee + buffer}(params);

        // Excess refunded out of `_sendTo`, not retained for future relay sends.
        assertEq(address(nftRouter).balance, floatBefore, "excess must not seed the relay float");
        assertEq(owner.balance, buffer, "caller refunded the excess");
    }

    function test_Entry_BelowFeeRevertsMsgValueBelowFee() public {
        SendParam memory params = _sendParam();
        uint256 fee = nftRouter.quoteSend(params);

        uint256 short = fee - 1;
        vm.deal(owner, fee);

        vm.prank(owner);
        vm.expectRevert(abi.encodeWithSelector(ERC7786Sender.MsgValueBelowFee.selector, short, fee));
        nftRouter.send{value: short}(params);
    }

    /// @notice Pin the no-leakage invariant across an entry-followed-by-entry sequence: the second entry must not see
    ///         the first's `msg.value` accumulated as float.
    function test_Entry_DoesNotLeakIntoFloatAcrossSends() public {
        SendParam memory params = _sendParam();
        uint256 fee = nftRouter.quoteSend(params);

        uint256 buffer = 1 ether;
        vm.deal(owner, (fee + buffer) * 2);
        uint256 floatBefore = address(nftRouter).balance;

        vm.prank(owner);
        nftRouter.send{value: fee + buffer}(params);
        assertEq(address(nftRouter).balance, floatBefore, "first entry: no leakage");

        vm.prank(owner);
        nftRouter.send{value: fee + buffer}(params);
        assertEq(address(nftRouter).balance, floatBefore, "second entry: no leakage");
        assertEq(owner.balance, 2 * buffer, "both excess values refunded");
    }

    function test_Entry_RefundFailsRevertsRefundFailed() public {
        // `_sendTo` refunds excess to msg.sender via `.call{value: refund}("")`. A caller whose
        // receive() reverts trips the ReturnFailed guard. Without it, a refactor that swallowed
        // the .call return would silently seed the relay float with the entry caller's excess.
        NftRefundRejector rejector = new NftRefundRejector(address(nftRouter));
        intex.issueIntex(address(rejector), 1, SERIES_ID);

        SendParam memory params = _sendParam();
        params.to = bytes32(uint256(uint160(address(rejector))));
        uint256 fee = nftRouter.quoteSend(params);
        uint256 buffer = 0.3 ether;
        vm.deal(address(rejector), fee + buffer);

        vm.expectRevert(ERC7786Sender.ReturnFailed.selector);
        rejector.callSend{value: fee + buffer}(params);
    }

    // ---------------------------------------------------------------
    // Relay / float path - fired from inside receiveFromOutbe (CLEARING)
    // ---------------------------------------------------------------

    function test_IcaRelayRequiresNoFloat() public {
        assertEq(address(bnbRouter).balance, 0);
        _deliverClearing();
        (,, bool done) = bnbRouter.getIntexAuctionBidsSendState(SERIES_ID_DAY);
        assertTrue(done);
    }

    function test_IcaRelayPreservesProceedsFloat() public {
        vm.deal(address(bnbRouter), 1 ether);
        _deliverClearing();
        (,, bool done) = bnbRouter.getIntexAuctionBidsSendState(SERIES_ID_DAY);
        assertTrue(done);
        assertEq(address(bnbRouter).balance, 1 ether);
    }

    function _deliverClearing() internal {
        _deliver(
            OUTBE_CHAIN_ID, outbeIca, address(bnbRouter), BridgeMsgCodec.encodeIntexAuctionClearingStart(SERIES_ID_DAY)
        );
    }
}

/// @dev Auction stub with one bid, so an inbound CLEARING produces exactly one page and its totals.
contract StubAuction {
    function startAuction(uint32, IIntexAuction.AuctionSchedule calldata, IIntexAuction.AuctionParams calldata)
        external {}
    function startAuctionClearing(uint32) external {}
    function completeAuction(uint32, uint32, uint32, uint32, uint64, uint64) external {}

    function getAuctionDetails(uint32)
        external
        view
        returns (IIntexAuction.AuctionData memory data, IIntexAuction.SubmittedIntexAuctionBidData[] memory bids)
    {
        bids = new IIntexAuction.SubmittedIntexAuctionBidData[](1);
        bids[0] = IIntexAuction.SubmittedIntexAuctionBidData({
            bidder: address(0xCAFE),
            intexQuantity: 1,
            intexBidRate: 100e6,
            timestamp: uint32(block.timestamp),
            issuanceCurrency: 840,
            referenceCurrency: 840
        });
    }

    function revealedIntexAuctionBidsCount(uint32) external view returns (uint256) {
        return 1;
    }

    function revealedIntexAuctionBidsSlice(uint32, uint256 offset, uint256 limit)
        external
        view
        returns (IIntexAuction.SubmittedIntexAuctionBidData[] memory slice)
    {
        uint256 length = 1;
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

/// @dev Holds a bridgeable token (accepts the ERC-1155 mint), but its `receive()` reverts.
///      Tests use it to pin `_sendTo`'s ReturnFailed guard on the entry path via the NFT router.
contract NftRefundRejector {
    IntexNFT1155Router private immutable bridge;

    constructor(address _bridge) {
        bridge = IntexNFT1155Router(payable(_bridge));
    }

    function callSend(SendParam calldata params) external payable {
        bridge.send{value: msg.value}(params);
    }

    function onERC1155Received(address, address, uint256, uint256, bytes calldata) external pure returns (bytes4) {
        return this.onERC1155Received.selector;
    }

    receive() external payable {
        revert("refund-rejected");
    }
}
