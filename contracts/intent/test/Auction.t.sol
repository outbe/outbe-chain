// SPDX-License-Identifier: MIT
pragma solidity ^0.8.25;

import {Test} from "forge-std/Test.sol";

import {IntentAuction} from "../src/IntentAuction.sol";
import {IIntentAuction, RESTART_LOCK_FAILED} from "../src/interfaces/IIntentAuction.sol";
import {OrderData, OrderEncoder} from "../src/libs/OrderEncoder.sol";
import {Proxies} from "./utils/Proxies.sol";

contract AuctionTest is Test {
    IntentAuction internal auction;
    bytes32 internal orderId;
    bytes internal originData;

    bytes32 constant SALT = bytes32(uint256(42));

    function setUp() public {
        auction = Proxies.auction(address(this), makeAddr("intentRouter"));
        _setOrder(0);
    }

    function _setOrder(uint256 amountOut) internal {
        OrderData memory data;
        data.amountOut = amountOut;
        data.fillDeadline = uint32(block.timestamp + 1 days);
        orderId = OrderEncoder.id(data);
        originData = OrderEncoder.encode(data);
    }

    function _commit(address solver, uint256 outputAmount) internal {
        vm.prank(solver);
        auction.commitQuote(orderId, keccak256(abi.encode(orderId, solver, outputAmount, SALT)));
    }

    function _reveal(address solver, uint256 outputAmount) internal {
        vm.prank(solver);
        auction.revealQuote(orderId, outputAmount, SALT, originData);
    }

    function _toReveal() internal {
        vm.roll(vm.getBlockNumber() + auction.commitPeriod());
    }

    function _toEnd() internal {
        vm.roll(vm.getBlockNumber() + auction.commitPeriod() + auction.revealPeriod());
    }

    /// Low bids revealed first cannot exclude a later high bid: it replaces the lowest quote.
    function test_fullQuoteListEvictsLowestBid() public {
        auction.setMaxQuotesPerOrder(2);
        _commit(address(1), 100);
        _commit(address(2), 200);
        _commit(address(3), 50);
        _commit(address(4), 400);

        _toReveal();
        _reveal(address(1), 100);
        _reveal(address(2), 200);
        vm.expectRevert(IIntentAuction.MaxQuotesPerOrderReached.selector);
        _reveal(address(3), 50);
        _reveal(address(4), 400);

        vm.roll(vm.getBlockNumber() + auction.revealPeriod());
        (address winner, uint256 price) = auction.winner(orderId);
        assertEq(winner, address(4));
        assertEq(price, 200);
        assertEq(auction.quoteCount(orderId), 2);
    }

    /// The phases count blocks: time that passes without a new block does not move the phase.
    /// vm.getBlockNumber() is necessary: with via_ir the compiler can reuse an old block.number
    /// after vm.roll.
    function test_phasesFollowBlocksNotTime() public {
        _commit(address(1), 100);

        vm.warp(block.timestamp + 1 days);
        assertEq(auction.commitDeadline(orderId), vm.getBlockNumber() + auction.commitPeriod());
        _commit(address(2), 200); // still the commit phase

        vm.roll(vm.getBlockNumber() + auction.commitPeriod() - 1);
        vm.expectRevert(IIntentAuction.RevealPhaseNotActive.selector);
        _reveal(address(1), 100);

        vm.roll(vm.getBlockNumber() + 1);
        _reveal(address(1), 100);

        vm.roll(vm.getBlockNumber() + auction.revealPeriod() - 1);
        assertFalse(auction.isAuctionEnded(orderId));
        vm.roll(vm.getBlockNumber() + 1);
        assertTrue(auction.isAuctionEnded(orderId));
    }

    /// A period change does not move the deadline of an auction that already started.
    function test_periodChangeDoesNotMoveInFlightDeadline() public {
        _commit(address(1), 100);
        uint256 deadline = auction.revealDeadline(orderId);

        auction.setCommitPeriod(100);
        auction.setRevealPeriod(100);

        assertEq(auction.revealDeadline(orderId), deadline);
        _toEnd();
        assertTrue(auction.isAuctionEnded(orderId));
    }

    function test_setMaxQuotesRejectsValueAboveCeiling() public {
        uint256 maxQuotes = auction.MAX_QUOTES_PER_ORDER();
        vm.expectRevert(IIntentAuction.InvalidMaxQuotesPerOrder.selector);
        auction.setMaxQuotesPerOrder(maxQuotes + 1);
    }

    /// A zero bid on an order with a zero floor would make winner return address(0).
    function test_revealRejectsZeroOutput() public {
        _commit(address(1), 0);
        _toReveal();
        vm.expectRevert(IIntentAuction.ZeroOutputAmount.selector);
        _reveal(address(1), 0);
    }

    function test_initialize_emitsTheSettings() public {
        vm.expectEmit(false, false, false, true);
        emit IIntentAuction.CommitPeriodSet(5);
        vm.expectEmit(false, false, false, true);
        emit IIntentAuction.RevealPeriodSet(5);
        vm.expectEmit(false, false, false, true);
        emit IIntentAuction.MaxQuotesPerOrderSet(10);
        Proxies.auction(address(this), makeAddr("intentRouter"));
    }

    function test_restartAuction_onlyIntentRouter() public {
        vm.expectRevert(IIntentAuction.UnauthorizedIntentRouter.selector);
        auction.restartAuction(orderId, makeAddr("solver"), RESTART_LOCK_FAILED);

        vm.prank(auction.intentRouter());
        vm.expectEmit(true, true, false, true, address(auction));
        emit IIntentAuction.AuctionRestarted(orderId, makeAddr("solver"), RESTART_LOCK_FAILED);
        auction.restartAuction(orderId, makeAddr("solver"), RESTART_LOCK_FAILED);
    }

    function test_renounceOwnershipReverts() public {
        vm.expectRevert(IIntentAuction.RenounceDisabled.selector);
        auction.renounceOwnership();
        assertEq(auction.owner(), address(this));
    }
}
