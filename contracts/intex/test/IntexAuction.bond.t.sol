// SPDX-License-Identifier: UNLICENSED
pragma solidity 0.8.30;

import {ReferenceCurrencyPriceLib} from "./utils/ReferenceCurrencyPriceLib.sol";
import {Test} from "forge-std/Test.sol";
import {StdStorage, stdStorage} from "forge-std/StdStorage.sol";
import {BridgeMsgCodec} from "@contracts/shared/libs/BridgeMsgCodec.sol";
import {IERC6909} from "@openzeppelin/contracts/interfaces/IERC6909.sol";
import {IntexAuction} from "@contracts/target/IntexAuction.sol";
import {EscrowAdapter} from "@contracts/target/EscrowAdapter.sol";
import {DeployProxy} from "./utils/DeployProxy.sol";
import {IIntexAuction} from "@contracts/target/interfaces/IIntexAuction.sol";
import {IEscrowAdapter} from "@contracts/target/interfaces/IEscrowAdapter.sol";
import {MockTheCompact} from "@test-mocks/MockTheCompact.sol";
import {MockWCOEN} from "@test-mocks/MockWCOEN.sol";

/// @dev Commit-bond lifecycle through the real IntexAuction + EscrowAdapter pair:
///      - commit takes the bond.
///      - reveal/cancel return it.
///      - a commit with no reveal waits for the full `UNREVEALED_BOND_LOCK_PERIOD`.
contract IntexAuctionBondTest is Test {
    using stdStorage for StdStorage;

    uint16 internal constant ISSUANCE_CCY = 840;
    uint16 internal constant REFERENCE_CCY = 840;

    IntexAuction auction;
    EscrowAdapter escrow;
    MockTheCompact compact;
    MockWCOEN paymentToken;

    address admin = address(1);
    address bridger = address(2);
    address outsider = address(7);

    uint256 iba1PrivateKey = 0x100;
    address iba1;

    bytes32 internal constant REVEAL_BID_TYPEHASH = keccak256(
        "RevealBid(uint32 emissionDay,address bidder,uint16 quantity,uint32 bidRate,uint16 issuanceCurrency,uint16 referenceCurrency)"
    );

    uint128 internal constant PROMIS_LOAD_MINOR = 100_000 * 1e6;
    uint64 internal constant ENTRY_PRICE = 1e6;
    // MockWCOEN has 18 decimals: 1e12 token units per protocol unit.
    uint256 internal constant WCOEN_SCALE = 1e12;
    uint128 internal constant BOND_PROTOCOL = 100e6;
    uint128 internal constant BOND = uint128(BOND_PROTOCOL * WCOEN_SCALE);
    // Protocol-scale basis/rate, well below BOND once scaled.
    uint16 internal constant QTY = 1;
    uint32 internal constant RATE = 1;
    uint128 internal constant LOCK_AMOUNT =
        uint128(uint256(QTY) * PROMIS_LOAD_MINOR * RATE / BridgeMsgCodec.SCALE_1E6 * WCOEN_SCALE);

    uint32 constant COMMIT_OFFSET = 100;
    uint32 constant REVEAL_OFFSET = 200;
    uint32 constant ISSUANCE_OFFSET = 300;

    uint32 emissionDay = 20260706;
    uint256 startTs;

    function setUp() public {
        iba1 = vm.addr(iba1PrivateKey);

        compact = new MockTheCompact();
        paymentToken = new MockWCOEN();
        address auctionAt = DeployProxy.reserve();
        escrow = DeployProxy.escrowAdapter(admin, auctionAt, bridger, address(compact), address(paymentToken));
        auction = DeployProxy.intexAuctionAt(auctionAt, admin, bridger, address(escrow), address(0x1E7E));
        compact.setResetPeriodSeconds(0);

        paymentToken.mint(iba1, 1000e18);
        vm.prank(iba1);
        paymentToken.approve(address(escrow), type(uint256).max);

        startTs = block.timestamp;
        vm.prank(bridger);
        auction.startAuction(emissionDay, _schedule(), _params(BOND_PROTOCOL));
    }

    // --- Helpers ---

    function _schedule() internal view returns (IIntexAuction.AuctionSchedule memory) {
        return IIntexAuction.AuctionSchedule({
            commitEnd: uint32(block.timestamp + COMMIT_OFFSET),
            revealEnd: uint32(block.timestamp + REVEAL_OFFSET),
            issuanceEnd: uint32(block.timestamp + ISSUANCE_OFFSET)
        });
    }

    function _params(uint128 bond) internal pure returns (IIntexAuction.AuctionParams memory) {
        return IIntexAuction.AuctionParams({
            promisLoadMinor: PROMIS_LOAD_MINOR,
            minBidRate: 1,
            prices: ReferenceCurrencyPriceLib.onePriced(840, ENTRY_PRICE, 200),
            callTrigger: IIntexAuction.IntexCallTrigger({callWindow: 0, callThreshold: 0, callNoticePeriod: 0}),
            minBidQuantity: 1,
            bidBondMinor: bond
        });
    }

    function _signature() internal view returns (bytes memory) {
        bytes32 structHash =
            keccak256(abi.encode(REVEAL_BID_TYPEHASH, emissionDay, iba1, QTY, RATE, ISSUANCE_CCY, REFERENCE_CCY));
        bytes32 domainSeparator = keccak256(
            abi.encode(
                keccak256("EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)"),
                keccak256(bytes("IntexAuction")),
                keccak256(bytes("1")),
                block.chainid,
                address(auction)
            )
        );
        bytes32 digest = keccak256(abi.encodePacked("\x19\x01", domainSeparator, structHash));
        (uint8 v, bytes32 r, bytes32 s) = vm.sign(iba1PrivateKey, digest);
        return abi.encodePacked(r, s, v);
    }

    function _commit() internal {
        vm.prank(iba1);
        auction.commitIntexAuctionBid(emissionDay, keccak256(_signature()));
    }

    function _enterRevealStage() internal {
        vm.warp(startTs + COMMIT_OFFSET + 1);
    }

    function _liveCompactBalance() internal view returns (uint256) {
        return IERC6909(address(compact)).balanceOf(address(escrow), escrow.lockId());
    }

    // --- commitIntexAuctionBid ---

    function test_RevealCapacityDoesNotReserveCommitSlotsOrPenalizeOverflow() public {
        uint256 capacity = BridgeMsgCodec.MAX_BIDS_PER_DAY;
        assertEq(capacity, 16_384);
        stdstore.enable_packed_slots()
            .target(address(auction))
            .sig(auction.auctionRunningCounts.selector)
            .with_key(uint256(emissionDay))
            .depth(0)
            .checked_write(capacity);
        _commit();
        _enterRevealStage();
        stdstore.enable_packed_slots()
            .target(address(auction))
            .sig(auction.auctionRunningCounts.selector)
            .with_key(uint256(emissionDay))
            .depth(1)
            .checked_write(capacity);
        bytes memory signature = _signature();
        vm.expectRevert(abi.encodeWithSelector(IIntexAuction.IntexAuctionBidCapacityReached.selector, emissionDay));
        vm.prank(iba1);
        auction.revealIntexAuctionBid(
            emissionDay, QTY, RATE, ISSUANCE_CCY, REFERENCE_CCY, uint64(block.chainid), signature
        );
        (uint32 committed, uint32 revealed) = auction.auctionRunningCounts(emissionDay);
        assertEq(committed, capacity + 1);
        assertEq(revealed, capacity);
        assertEq(auction.committedIntexAuctionBidsByHash(emissionDay, iba1), keccak256(signature));
        assertEq(escrow.getIntexAuctionBidLock(emissionDay, iba1).lockedAmount, 0);
        assertEq(escrow.getIntexAuctionBidBond(emissionDay, iba1).amount, BOND);
        auction.unlockIntexAuctionBidBond(emissionDay, iba1);
        assertEq(paymentToken.balanceOf(iba1), 1000e18);
    }

    function test_LastRevealFits() public {
        _commit();
        _enterRevealStage();
        stdstore.enable_packed_slots()
            .target(address(auction))
            .sig(auction.auctionRunningCounts.selector)
            .with_key(uint256(emissionDay))
            .depth(1)
            .checked_write(BridgeMsgCodec.MAX_BIDS_PER_DAY - 1);
        vm.prank(iba1);
        auction.revealIntexAuctionBid(
            emissionDay, QTY, RATE, ISSUANCE_CCY, REFERENCE_CCY, uint64(block.chainid), _signature()
        );
        (, uint32 revealed) = auction.auctionRunningCounts(emissionDay);
        assertEq(revealed, BridgeMsgCodec.MAX_BIDS_PER_DAY);
    }

    function test_CommitBid_TakesBond() public {
        _commit();

        assertEq(paymentToken.balanceOf(iba1), 1000e18 - BOND, "bidder debited the bond");
        assertEq(_liveCompactBalance(), BOND, "bond custodied in The Compact");
        IEscrowAdapter.IntexAuctionBidBond memory bond = escrow.getIntexAuctionBidBond(emissionDay, iba1);
        assertEq(bond.amount, BOND, "bond recorded");
    }

    function test_CommitBid_RevertsWithoutApproval() public {
        vm.prank(iba1);
        paymentToken.approve(address(escrow), 0);

        vm.prank(iba1);
        vm.expectRevert();
        auction.commitIntexAuctionBid(emissionDay, keccak256(_signature()));
    }

    function test_CommitBid_ZeroBond_SkipsEscrow() public {
        uint32 freeSeries = emissionDay + 1;
        vm.prank(bridger);
        auction.startAuction(freeSeries, _schedule(), _params(0));

        // No approval needed when the series carries no bond.
        address pauper = address(0xF00D);
        vm.prank(pauper);
        auction.commitIntexAuctionBid(freeSeries, keccak256("sealed"));

        assertEq(escrow.getIntexAuctionBidBond(freeSeries, pauper).amount, 0, "no bond taken");
        assertEq(auction.committedIntexAuctionBidsByHash(freeSeries, pauper), keccak256("sealed"), "commit recorded");
    }

    // --- cancelIntexAuctionBid / revealIntexAuctionBid return paths ---

    function test_CancelCommit_ReturnsBondAndAllowsRecommit() public {
        _commit();
        vm.prank(iba1);
        auction.cancelIntexAuctionBid(emissionDay);

        assertEq(paymentToken.balanceOf(iba1), 1000e18, "bond returned in full");
        assertEq(escrow.getIntexAuctionBidBond(emissionDay, iba1).amount, 0, "bond deleted");

        // The freed slot re-locks a fresh bond on re-commit.
        _commit();
        assertEq(escrow.getIntexAuctionBidBond(emissionDay, iba1).amount, BOND, "re-committed bond");
    }

    function test_RevealBid_ReturnsBondAndLocksEscrow() public {
        _commit();
        _enterRevealStage();

        vm.prank(iba1);
        auction.revealIntexAuctionBid(
            emissionDay, QTY, RATE, ISSUANCE_CCY, REFERENCE_CCY, uint64(block.chainid), _signature()
        );

        // The escrow returned the bond and took the bid lock. The net position is only the bid
        // lock.
        assertEq(paymentToken.balanceOf(iba1), 1000e18 - LOCK_AMOUNT, "net = bid lock only");
        assertEq(escrow.getIntexAuctionBidBond(emissionDay, iba1).amount, 0, "bond deleted");
        assertEq(escrow.getIntexAuctionBidLock(emissionDay, iba1).lockedAmount, LOCK_AMOUNT, "bid lock recorded");
        assertEq(_liveCompactBalance(), LOCK_AMOUNT, "Compact holds only the bid lock");
    }

    /// @dev The bond is released before the bid lock is taken, so it can fund the bid: a bidder
    ///      whose entire balance sits in the bond still reveals successfully.
    function test_RevealBid_BondFundsTheBid() public {
        // Burn everything beyond the bond, then commit (bond consumes the full balance).
        vm.prank(iba1);
        assertTrue(paymentToken.transfer(outsider, 1000e18 - BOND));
        _commit();
        assertEq(paymentToken.balanceOf(iba1), 0, "everything is in the bond");

        _enterRevealStage();
        vm.prank(iba1);
        auction.revealIntexAuctionBid(
            emissionDay, QTY, RATE, ISSUANCE_CCY, REFERENCE_CCY, uint64(block.chainid), _signature()
        );

        assertEq(paymentToken.balanceOf(iba1), BOND - LOCK_AMOUNT, "bond funded the bid");
        assertEq(escrow.getIntexAuctionBidLock(emissionDay, iba1).lockedAmount, LOCK_AMOUNT, "bid lock recorded");
    }

    // --- unlockIntexAuctionBidBond ---

    function test_ClaimCommitBond_CancelledDay_ReleasesAtOnce() public {
        _commit();
        vm.prank(bridger);
        auction.cancelAuction(emissionDay, 1);

        // A cancelled day has no reveal to miss, so its bond waits for no penalty window.
        vm.prank(outsider);
        auction.unlockIntexAuctionBidBond(emissionDay, iba1);
        assertEq(paymentToken.balanceOf(iba1), 1000e18, "the whole bond is back");
    }

    function test_ClaimCommitBond_NoReveal_RevertsBeforeWindow() public {
        _commit();
        _enterRevealStage();

        uint32 unlockableAt = uint32(startTs) + REVEAL_OFFSET + auction.UNREVEALED_BOND_LOCK_PERIOD();
        vm.warp(unlockableAt - 1);
        vm.prank(outsider);
        vm.expectRevert(
            abi.encodeWithSelector(
                IIntexAuction.IntexAuctionBidBondNotYetUnlockable.selector, unlockableAt, unlockableAt - 1
            )
        );
        auction.unlockIntexAuctionBidBond(emissionDay, iba1);
    }

    function test_ClaimCommitBond_NoReveal_ReleasesAfterWindow() public {
        _commit();
        _enterRevealStage();

        vm.warp(uint256(startTs) + REVEAL_OFFSET + auction.UNREVEALED_BOND_LOCK_PERIOD());
        vm.prank(outsider);
        auction.unlockIntexAuctionBidBond(emissionDay, iba1);

        assertEq(paymentToken.balanceOf(iba1), 1000e18, "bond returned after the penalty window");
        assertEq(paymentToken.balanceOf(outsider), 0, "caller gets nothing");
    }

    function test_ClaimCommitBond_RevertsForRevealedBidder() public {
        _commit();
        _enterRevealStage();
        vm.prank(iba1);
        auction.revealIntexAuctionBid(
            emissionDay, QTY, RATE, ISSUANCE_CCY, REFERENCE_CCY, uint64(block.chainid), _signature()
        );

        vm.warp(uint256(startTs) + REVEAL_OFFSET + auction.UNREVEALED_BOND_LOCK_PERIOD());
        vm.prank(outsider);
        vm.expectRevert(IEscrowAdapter.IntexAuctionBidBondNotFound.selector);
        auction.unlockIntexAuctionBidBond(emissionDay, iba1);
    }

    function test_ClaimCommitBond_RevertsOnUnknownSeries() public {
        vm.expectRevert(IIntexAuction.AuctionNotFound.selector);
        auction.unlockIntexAuctionBidBond(emissionDay + 42, iba1);
    }
}
