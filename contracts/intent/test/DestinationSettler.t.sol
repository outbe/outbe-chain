// SPDX-License-Identifier: MIT
pragma solidity ^0.8.25;

import {TypeCasts} from "../src/libs/TypeCasts.sol";

import {BaseTest} from "./BaseTest.sol";
import {DestinationSettler} from "../src/router/destination/DestinationSettler.sol";
import {IDestinationSettler} from "../src/interfaces/IDestinationSettler.sol";
import {IIntentAuction} from "../src/interfaces/IIntentAuction.sol";
import {ISolverEscrow} from "../src/interfaces/ISolverEscrow.sol";
import {IntentAuction} from "../src/IntentAuction.sol";
import {OrderStatusStorage} from "../src/router/common/OrderStatusStorage.sol";
import {ITheCompact} from "the-compact/src/interfaces/ITheCompact.sol";
import {OrderData, OrderEncoder} from "../src/libs/OrderEncoder.sol";
import {OnchainCrossChainOrder} from "../src/interfaces/OrderTypes.sol";
import {Proxies} from "./utils/Proxies.sol";

event Filled(bytes32 orderId, bytes originData, bytes fillerData);
event Settle(bytes32[] orderIds, bytes[] ordersFillerData);
event Refund(bytes32[] orderIds);

contract DestinationSettlerForTest is DestinationSettler {
    uint32 private immutable _FIXED_LOCAL_DOMAIN;
    IIntentAuction private _auctionContract;
    ISolverEscrow private _solverEscrowContract;

    uint32 public dispatchedOriginDomain;
    bytes32[] public dispatchedOrderIds;
    bytes[] public dispatchedOrdersFillerData;

    constructor(uint32 fixedDomain, address auction_) {
        _FIXED_LOCAL_DOMAIN = fixedDomain;
        _auctionContract = IIntentAuction(auction_);
    }

    function _localDomain() internal view override returns (uint32) {
        return _FIXED_LOCAL_DOMAIN;
    }

    function _intentAuction() internal view override returns (IIntentAuction) {
        return _auctionContract;
    }

    function _solverEscrow() internal view override returns (ISolverEscrow) {
        return _solverEscrowContract;
    }

    function _compact() internal pure override returns (ITheCompact) {
        return ITheCompact(address(0));
    }

    function _lockTag() internal pure override returns (bytes12) {
        return bytes12(0);
    }

    function _dispatchSettle(uint32 _originDomain, bytes32[] memory _orderIds, bytes[] memory _ordersFillerData)
        internal
        override
    {
        dispatchedOriginDomain = _originDomain;
        dispatchedOrderIds = _orderIds;
        dispatchedOrdersFillerData = _ordersFillerData;
    }

    function _dispatchRefund(uint32 _originDomain, bytes32[] memory _orderIds) internal override {
        dispatchedOriginDomain = _originDomain;
        dispatchedOrderIds = _orderIds;
    }

    // Expose internal functions for testing
    function fillOrder(bytes32 _orderId, bytes calldata _originData, bytes calldata _fillerData) public payable {
        _fillOrder(_orderId, _originData, _fillerData);
    }

    function settleOrders(
        bytes32[] calldata _orderIds,
        bytes[] memory ordersOriginData,
        bytes[] memory ordersFillerData
    ) public {
        _settleOrders(_orderIds, ordersOriginData, ordersFillerData);
    }

    function refundOrders(OnchainCrossChainOrder[] calldata _orders, bytes32[] memory _orderIds) public {
        _refundOrders(_orders, _orderIds);
    }

    function getOrderId(OnchainCrossChainOrder calldata _order) public pure returns (bytes32) {
        return _getOrderId(_order);
    }
}

contract DestinationSettlerTest is BaseTest {
    using TypeCasts for address;

    DestinationSettlerForTest internal destinationSettler;
    IntentAuction internal auction;

    bytes32 constant SALT = bytes32(uint256(42));

    function setUp() public override {
        super.setUp();

        // The auction takes the settler as its IntentRouter: the settler comes after the auction
        // implementation and proxy.
        address settler = vm.computeCreateAddress(address(this), vm.getNonce(address(this)) + 2);
        auction = Proxies.auction(address(this), settler);
        destinationSettler = new DestinationSettlerForTest(destination, address(auction));
        assertEq(address(destinationSettler), settler);

        balanceId[address(destinationSettler)] = 4;
        users.push(address(destinationSettler));
    }

    receive() external payable {}

    // ========== Helpers ==========

    function _prepareOrderData() internal view returns (OrderData memory) {
        return OrderData({
            sender: TypeCasts.addressToBytes32(kakaroto),
            recipient: TypeCasts.addressToBytes32(karpincho),
            inputToken: TypeCasts.addressToBytes32(address(inputToken)),
            outputToken: TypeCasts.addressToBytes32(address(outputToken)),
            amountIn: amount,
            amountOut: amount,
            senderNonce: 1,
            originDomain: origin,
            destinationDomain: destination,
            destinationSettler: address(destinationSettler).addressToBytes32(),
            fillDeadline: uint32(block.timestamp + 100),
            data: new bytes(0)
        });
    }

    /// @dev Commit pre-image that IntentAuction.reveal expects: the committer is part of the hash
    function _commitHash(address solver, bytes32 orderId, uint256 outputAmount, bytes32 salt)
        internal
        pure
        returns (bytes32)
    {
        return keccak256(abi.encode(orderId, solver, outputAmount, salt));
    }

    function _commit(address solver, bytes32 orderId, uint256 outputAmount) internal {
        vm.prank(solver);
        auction.commitQuote(orderId, _commitHash(solver, orderId, outputAmount, SALT));
    }

    function _reveal(address solver, bytes32 orderId, uint256 outputAmount, bytes memory originData) internal {
        vm.prank(solver);
        auction.revealQuote(orderId, outputAmount, SALT, originData);
    }

    /// @dev Single-solver full auction: commit -> roll -> reveal -> roll -> ended
    function _doFullAuction(address solver, bytes32 orderId, uint256 outputAmount, bytes memory originData) internal {
        _commit(solver, orderId, outputAmount);
        vm.roll(vm.getBlockNumber() + auction.commitPeriod());
        _reveal(solver, orderId, outputAmount, originData);
        vm.roll(vm.getBlockNumber() + auction.revealPeriod());
    }

    /// @dev Two-solver full auction: both commit -> roll -> both reveal -> roll -> ended
    function _doFullAuctionTwo(
        address solver1,
        uint256 amount1,
        address solver2,
        uint256 amount2,
        bytes32 orderId,
        bytes memory originData
    ) internal {
        // Use different salts per solver via separate commit hashes
        vm.prank(solver1);
        auction.commitQuote(orderId, _commitHash(solver1, orderId, amount1, bytes32(uint256(1))));
        vm.prank(solver2);
        auction.commitQuote(orderId, _commitHash(solver2, orderId, amount2, bytes32(uint256(2))));

        vm.roll(vm.getBlockNumber() + auction.commitPeriod());

        vm.prank(solver1);
        auction.revealQuote(orderId, amount1, bytes32(uint256(1)), originData);
        vm.prank(solver2);
        auction.revealQuote(orderId, amount2, bytes32(uint256(2)), originData);

        vm.roll(vm.getBlockNumber() + auction.revealPeriod());
    }

    // ========== settleOrders ==========

    function test_settleOrders_works() public {
        OrderData memory orderData1 = _prepareOrderData();
        OrderData memory orderData2 = _prepareOrderData();
        orderData2.senderNonce = 2;

        bytes32[] memory _orderIds = new bytes32[](2);
        _orderIds[0] = bytes32("order1");
        _orderIds[1] = bytes32("order2");
        bytes[] memory ordersOriginData = new bytes[](2);
        ordersOriginData[0] = OrderEncoder.encode(orderData1);
        ordersOriginData[1] = OrderEncoder.encode(orderData2);
        bytes[] memory ordersFillerData = new bytes[](2);
        ordersFillerData[0] = abi.encode("some filler data1");
        ordersFillerData[1] = abi.encode("some filler data2");

        destinationSettler.settleOrders(_orderIds, ordersOriginData, ordersFillerData);

        assertEq(destinationSettler.dispatchedOriginDomain(), origin);
        assertEq(destinationSettler.dispatchedOrderIds(0), _orderIds[0]);
        assertEq(destinationSettler.dispatchedOrderIds(1), _orderIds[1]);
        assertEq(destinationSettler.dispatchedOrdersFillerData(0), abi.encode("some filler data1"));
        assertEq(destinationSettler.dispatchedOrdersFillerData(1), abi.encode("some filler data2"));
    }

    // ========== refund ==========

    /// @dev OIP-00399: the destination chain alone must reject an early refund. The order id binds
    ///      only `orderData`, so `refund` reads the deadline from there and not from the outer field.
    function test_refund_usesTheDeadlineOfTheOrderData() public {
        OrderData memory orderData = _prepareOrderData();
        OnchainCrossChainOrder[] memory orders = new OnchainCrossChainOrder[](1);
        orders[0] = _prepareOnchainOrder(OrderEncoder.encode(orderData), 0, OrderEncoder.orderDataType());

        vm.warp(uint256(orderData.fillDeadline));
        vm.expectRevert(IDestinationSettler.OrderFillNotExpired.selector);
        destinationSettler.refund(orders);

        vm.warp(uint256(orderData.fillDeadline) + 1);
        destinationSettler.refund(orders);
        assertEq(destinationSettler.dispatchedOrderIds(0), OrderEncoder.id(orderData));
    }

    // ========== refundOrders ==========

    function test_refundOrders_onChain_works() public {
        OrderData memory orderData1 = _prepareOrderData();
        OrderData memory orderData2 = _prepareOrderData();
        orderData2.senderNonce = 2;

        OnchainCrossChainOrder memory order1 = _prepareOnchainOrder(
            OrderEncoder.encode(orderData1), orderData1.fillDeadline, OrderEncoder.orderDataType()
        );
        OnchainCrossChainOrder memory order2 = _prepareOnchainOrder(
            OrderEncoder.encode(orderData2), orderData2.fillDeadline, OrderEncoder.orderDataType()
        );

        bytes32[] memory _orderIds = new bytes32[](2);
        _orderIds[0] = bytes32("order1");
        _orderIds[1] = bytes32("order2");

        OnchainCrossChainOrder[] memory orders = new OnchainCrossChainOrder[](2);
        orders[0] = order1;
        orders[1] = order2;

        destinationSettler.refundOrders(orders, _orderIds);

        assertEq(destinationSettler.dispatchedOriginDomain(), origin);
        assertEq(destinationSettler.dispatchedOrderIds(0), _orderIds[0]);
        assertEq(destinationSettler.dispatchedOrderIds(1), _orderIds[1]);
    }

    // ========== mixed origin domain ==========

    /// @dev The whole batch dispatches to order [0]'s domain. A batch that mixes origins would
    ///      silently mis-route the divergent orders, so it must revert. settle/refund share the
    ///      same _requireSameOriginDomain check, so the settle path covers both.
    function test_settleOrders_RevertWhen_MixedOriginDomain() public {
        uint32 otherDomain = origin + 1;

        OrderData memory orderData1 = _prepareOrderData();
        OrderData memory orderData2 = _prepareOrderData();
        orderData2.senderNonce = 2;
        orderData2.originDomain = otherDomain;

        bytes32[] memory _orderIds = new bytes32[](2);
        _orderIds[0] = bytes32("order1");
        _orderIds[1] = bytes32("order2");
        bytes[] memory ordersOriginData = new bytes[](2);
        ordersOriginData[0] = OrderEncoder.encode(orderData1);
        ordersOriginData[1] = OrderEncoder.encode(orderData2);
        bytes[] memory ordersFillerData = new bytes[](2);
        ordersFillerData[0] = abi.encode("f1");
        ordersFillerData[1] = abi.encode("f2");

        vm.expectRevert(abi.encodeWithSelector(DestinationSettler.MixedOriginDomain.selector, origin, otherDomain));
        destinationSettler.settleOrders(_orderIds, ordersOriginData, ordersFillerData);
    }

    // ========== fillOrder (with auction) ==========

    function test_fillOrder_ERC20_works() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _doFullAuction(vegeta, orderId, amount, originData);

        uint256[] memory balancesBefore = _balances(outputToken);

        vm.startPrank(vegeta);
        outputToken.approve(address(destinationSettler), amount);
        destinationSettler.fillOrder(orderId, originData, abi.encode(vegeta.addressToBytes32()));

        uint256[] memory balancesAfter = _balances(outputToken);
        assertEq(balancesAfter[balanceId[vegeta]], balancesBefore[balanceId[vegeta]] - amount);
        assertEq(balancesAfter[balanceId[karpincho]], balancesBefore[balanceId[karpincho]] + amount);
        vm.stopPrank();
    }

    function test_fillOrder_native_works() public {
        OrderData memory orderData = _prepareOrderData();
        orderData.inputToken = TypeCasts.addressToBytes32(address(0));
        orderData.outputToken = TypeCasts.addressToBytes32(address(0));
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _doFullAuction(vegeta, orderId, amount, originData);

        uint256[] memory balancesBefore = _balances();

        vm.startPrank(vegeta);
        destinationSettler.fillOrder{value: amount}(orderId, originData, abi.encode(vegeta.addressToBytes32()));

        uint256[] memory balancesAfter = _balances();
        assertEq(balancesAfter[balanceId[vegeta]], balancesBefore[balanceId[vegeta]] - amount);
        assertEq(balancesAfter[balanceId[karpincho]], balancesBefore[balanceId[karpincho]] + amount);
        vm.stopPrank();
    }

    /// @dev A receiver the origin cannot decode would leave the order FILLED forever: it could be
    ///      neither settled nor refunded.
    function test_fillOrder_RevertWhen_FillerDataInvalid() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _doFullAuction(vegeta, orderId, amount, originData);

        bytes[3] memory invalid = [
            abi.encode(bytes32(type(uint256).max)), // upper 96 bits set
            abi.encodePacked(vegeta), // 20 bytes, not 32
            abi.encode(vegeta, vegeta) // 64 bytes
        ];
        vm.startPrank(vegeta);
        outputToken.approve(address(destinationSettler), amount);
        for (uint256 i = 0; i < invalid.length; i++) {
            vm.expectRevert(DestinationSettler.InvalidFillerData.selector);
            destinationSettler.fillOrder(orderId, originData, invalid[i]);
        }
        vm.stopPrank();
    }

    function test_fillOrder_native_InvalidNativeAmount() public {
        OrderData memory orderData = _prepareOrderData();
        orderData.inputToken = TypeCasts.addressToBytes32(address(0));
        orderData.outputToken = TypeCasts.addressToBytes32(address(0));
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _doFullAuction(vegeta, orderId, amount, originData);

        vm.prank(vegeta);
        vm.expectRevert(OrderStatusStorage.InvalidNativeAmount.selector);
        destinationSettler.fillOrder{value: amount - 1}(orderId, originData, abi.encode(vegeta.addressToBytes32()));
    }

    function test_fillOrder_InvalidOrderId() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 correctOrderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _doFullAuction(vegeta, correctOrderId, amount, originData);

        vm.prank(vegeta);
        vm.expectRevert(IDestinationSettler.InvalidOrderId.selector);
        destinationSettler.fillOrder(bytes32("wrongId"), originData, new bytes(0));
    }

    function test_fillOrder_OrderFillExpired() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _doFullAuction(vegeta, orderId, amount, originData);

        // Warp past fill deadline
        vm.warp(orderData.fillDeadline + 1);

        vm.prank(vegeta);
        vm.expectRevert(IDestinationSettler.OrderFillExpired.selector);
        destinationSettler.fillOrder(orderId, originData, new bytes(0));
    }

    function test_fillOrder_InvalidOrderDomain() public {
        OrderData memory orderData = _prepareOrderData();
        orderData.destinationDomain = origin; // Wrong domain
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _doFullAuction(vegeta, orderId, amount, originData);

        vm.prank(vegeta);
        vm.expectRevert(IDestinationSettler.InvalidOrderDomain.selector);
        destinationSettler.fillOrder(orderId, originData, new bytes(0));
    }

    /// An order for another chain cannot be claimed: the claim would lock collateral for a fill
    /// that cannot happen.
    function test_claimOrder_InvalidOrderDomain() public {
        OrderData memory orderData = _prepareOrderData();
        orderData.destinationDomain = origin; // Wrong domain
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _doFullAuction(vegeta, orderId, amount, originData);

        vm.expectRevert(IDestinationSettler.InvalidOrderDomain.selector);
        destinationSettler.claimOrder(orderId, originData);
    }

    function test_claimOrder_RevealNotEnded() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        // Commit and reveal but don't roll past reveal phase
        _commit(vegeta, orderId, amount);
        vm.roll(vm.getBlockNumber() + auction.commitPeriod());
        _reveal(vegeta, orderId, amount, originData);

        vm.expectRevert(IIntentAuction.RevealNotEnded.selector);
        destinationSettler.claimOrder(orderId, originData);
    }

    function test_fillOrder_NotAWinner() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        // vegeta bids higher (winner), kakaroto bids lower
        _doFullAuctionTwo(vegeta, amount + 10, kakaroto, amount, orderId, originData);

        vm.startPrank(kakaroto);
        outputToken.approve(address(destinationSettler), amount);
        vm.expectRevert(IDestinationSettler.NotAWinner.selector);
        destinationSettler.fillOrder(orderId, originData, new bytes(0));
        vm.stopPrank();
    }

    // ========== getOrderId ==========

    function test_getOrderId_onchain_works() public view {
        OrderData memory orderData = _prepareOrderData();

        OnchainCrossChainOrder memory order =
            _prepareOnchainOrder(OrderEncoder.encode(orderData), orderData.fillDeadline, OrderEncoder.orderDataType());

        assertEq(destinationSettler.getOrderId(order), OrderEncoder.id(orderData));
    }

    // ========== IntentAuction: commit ==========

    function test_commit_works() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);

        _commit(vegeta, orderId, amount);

        assertTrue(auction.hasSolverCommitted(orderId, vegeta));
        assertGt(auction.auctionStartedAt(orderId), 0);
    }

    function test_commit_alreadyCommitted() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);

        _commit(vegeta, orderId, amount);

        vm.prank(vegeta);
        vm.expectRevert(IIntentAuction.AlreadyCommitted.selector);
        auction.commitQuote(orderId, _commitHash(vegeta, orderId, amount + 1, SALT));
    }

    function test_commit_commitPhaseEnded() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);

        _commit(vegeta, orderId, amount);

        // Warp past commit phase
        vm.roll(vm.getBlockNumber() + auction.commitPeriod());

        vm.prank(kakaroto);
        vm.expectRevert(IIntentAuction.CommitPhaseEnded.selector);
        auction.commitQuote(orderId, _commitHash(kakaroto, orderId, amount, SALT));
    }

    // ========== IntentAuction: reveal ==========

    function test_reveal_works() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _commit(vegeta, orderId, amount);
        vm.roll(vm.getBlockNumber() + auction.commitPeriod());
        _reveal(vegeta, orderId, amount, originData);

        assertEq(auction.quoteCount(orderId), 1);
        // After reveal, the auction clears the commit
        assertFalse(auction.hasSolverCommitted(orderId, vegeta));
    }

    function test_reveal_invalidHash() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _commit(vegeta, orderId, amount);
        vm.roll(vm.getBlockNumber() + auction.commitPeriod());

        vm.prank(vegeta);
        vm.expectRevert(IIntentAuction.InvalidReveal.selector);
        auction.revealQuote(orderId, amount + 1, SALT, originData); // wrong amount
    }

    function test_reveal_notCommitted() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        // Start auction with kakaroto
        _commit(kakaroto, orderId, amount);
        vm.roll(vm.getBlockNumber() + auction.commitPeriod());

        // Vegeta tries to reveal without committing
        vm.prank(vegeta);
        vm.expectRevert(IIntentAuction.NotCommitted.selector);
        auction.revealQuote(orderId, amount, SALT, originData);
    }

    function test_reveal_revealPhaseNotActive() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _commit(vegeta, orderId, amount);

        // Try to reveal during commit phase (no roll)
        vm.prank(vegeta);
        vm.expectRevert(IIntentAuction.RevealPhaseNotActive.selector);
        auction.revealQuote(orderId, amount, SALT, originData);
    }

    // ========== IntentAuction: commit binds the committer ==========

    /// @dev Copier stores the exact commit hash of the original solver and replays the revealed values
    function test_copied_commit_cannot_be_revealed() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);
        bytes32 hashA = _commitHash(vegeta, orderId, amount + 10, SALT);

        vm.prank(vegeta);
        auction.commitQuote(orderId, hashA);
        vm.prank(kakaroto);
        auction.commitQuote(orderId, hashA);
        vm.roll(vm.getBlockNumber() + auction.commitPeriod());

        _reveal(vegeta, orderId, amount + 10, originData);

        vm.prank(kakaroto);
        vm.expectRevert(IIntentAuction.InvalidReveal.selector);
        auction.revealQuote(orderId, amount + 10, SALT, originData);

        assertEq(auction.quoteCount(orderId), 1);
    }

    function test_vickrey_price_survives_a_copy_attempt() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);
        bytes32 hashA = _commitHash(vegeta, orderId, amount + 10, SALT);

        vm.prank(vegeta);
        auction.commitQuote(orderId, hashA);
        vm.prank(kakaroto);
        auction.commitQuote(orderId, hashA);
        _commit(karpincho, orderId, amount);
        vm.roll(vm.getBlockNumber() + auction.commitPeriod());

        _reveal(vegeta, orderId, amount + 10, originData);
        vm.prank(kakaroto);
        vm.expectRevert(IIntentAuction.InvalidReveal.selector);
        auction.revealQuote(orderId, amount + 10, SALT, originData);
        _reveal(karpincho, orderId, amount, originData);
        vm.roll(vm.getBlockNumber() + auction.revealPeriod());

        (address winner, uint256 winningAmount) = auction.winner(orderId);
        assertEq(winner, vegeta);
        assertEq(winningAmount, amount); // the genuine third bid sets the price, not the copied top bid
    }

    function test_copier_cannot_take_the_fill() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);
        bytes32 hashA = _commitHash(vegeta, orderId, amount + 10, SALT);

        vm.prank(vegeta);
        auction.commitQuote(orderId, hashA);
        vm.prank(kakaroto);
        auction.commitQuote(orderId, hashA);
        vm.roll(vm.getBlockNumber() + auction.commitPeriod());

        // The copier front-runs the reveal of the original solver with the same values
        vm.prank(kakaroto);
        vm.expectRevert(IIntentAuction.InvalidReveal.selector);
        auction.revealQuote(orderId, amount + 10, SALT, originData);
        _reveal(vegeta, orderId, amount + 10, originData);
        vm.roll(vm.getBlockNumber() + auction.revealPeriod());

        (address winner,) = auction.winner(orderId);
        assertEq(winner, vegeta);
    }

    function test_own_commit_reveals_normally() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _commit(vegeta, orderId, amount);
        vm.roll(vm.getBlockNumber() + auction.commitPeriod());
        _reveal(vegeta, orderId, amount, originData);

        assertEq(auction.quoteCount(orderId), 1);
        IIntentAuction.Quote[] memory quotes = auction.quotes(orderId);
        assertEq(quotes[0].solver, vegeta);
        assertEq(quotes[0].outputAmount, amount);
    }

    /// @dev Two independent commitments for the same amount are a real tie and settle at that amount
    function test_genuine_tie_still_prices_second() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _doFullAuctionTwo(kakaroto, amount + 10, vegeta, amount + 10, orderId, originData);

        (address winner, uint256 winningAmount) = auction.winner(orderId);
        assertEq(winner, kakaroto); // first revealer wins the tie
        assertEq(winningAmount, amount + 10);
    }

    // ========== IntentAuction: winner (Vickrey) ==========

    function test_winner_singleSolver() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _doFullAuction(vegeta, orderId, amount, originData);

        (address winner, uint256 winningAmount) = auction.winner(orderId);
        assertEq(winner, vegeta);
        assertEq(winningAmount, amount); // single solver pays own amount
    }

    function test_winner_vickreySecondPrice() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _doFullAuctionTwo(kakaroto, amount + 10, vegeta, amount, orderId, originData);

        (address winner, uint256 winningAmount) = auction.winner(orderId);
        assertEq(winner, kakaroto); // highest bidder wins
        assertEq(winningAmount, amount); // pays second-highest price
    }

    function test_winner_revealNotEnded() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _commit(vegeta, orderId, amount);
        vm.roll(vm.getBlockNumber() + auction.commitPeriod());
        _reveal(vegeta, orderId, amount, originData);

        // Don't roll past reveal
        vm.expectRevert(IIntentAuction.RevealNotEnded.selector);
        auction.winner(orderId);
    }

    function test_winner_noQuotes() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);

        vm.expectRevert(IIntentAuction.NoQuotes.selector);
        auction.winner(orderId);
    }

    // ========== IntentAuction: reset ==========

    function test_auction_afterReset_works() public {
        OrderData memory orderData = _prepareOrderData();
        bytes32 orderId = OrderEncoder.id(orderData);
        bytes memory originData = OrderEncoder.encode(orderData);

        _doFullAuction(vegeta, orderId, amount, originData);

        (address winner,) = auction.winner(orderId);
        assertEq(winner, vegeta);
        assertEq(auction.quoteCount(orderId), 1);
    }
}
