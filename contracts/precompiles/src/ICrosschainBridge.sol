// SPDX-License-Identifier: UNLICENSED
pragma solidity ^0.8.30;

/// @dev The CrosschainBridge precompile. Matches `CROSSCHAIN_BRIDGE_ADDRESS` in
///      crates/blockchain/primitives/src/addresses.rs.
address constant CROSSCHAIN_BRIDGE = 0x000000000000000000000000000000000000EE15;

/// CrosschainBridge precompile at `CROSSCHAIN_BRIDGE`.
///
/// The owner of every multi-chain contract: on Outbe directly, on another chain
/// through its Interchain Account. It has no vote of its own. Only node code makes the owner
/// calls: an upgrade or a configuration change of our contracts (the `upgradeContracts` vote
/// of IUpdate), a Hyperlane chain change (a vote of IHyperlaneController) and the Intex
/// messages of Desis and IntexFactory.
interface ICrosschainBridge {
    /// Caller-facing domain revert.
    error NotOwnerCall();
    error NotInitialized();
    error InvalidAddress();
    error InvalidDomain();
    error EmptyCalls();
    error InvalidGasLimit();
    error ZeroFund();
    error InsufficientBalance(uint256 required, uint256 available);
    error UndecodableReturn(string value);

    /// A remote call through the Interchain Account router. `sendId` is the Hyperlane message
    /// id, `dstChainId` is the Hyperlane domain of the destination. `feeMinor` pays for
    /// `gasLimit` gas on the destination.
    event RemoteCallSent(bytes32 indexed sendId, uint32 indexed dstChainId, uint256 feeMinor, uint256 gasLimit);
    /// A call on Outbe as the owner: a Hyperlane controller call or an approved upgrade.
    event LocalCallApplied(address indexed target, uint256 valueMinor);
    /// `from` adds COEN to the balance that pays the fees of the remote calls.
    event RemoteCallFeeAdded(address indexed from, uint256 amountMinor);

    /// Tops up the balance that pays Interchain Account dispatch fees (IGP quote).
    function fund() external payable;

    /// Interchain Account of the owner on `domain`. It executes every remote call of the owner,
    /// so it is the governance owner of contracts on that chain.
    function remoteAccount(uint32 domain) external view returns (address);
}
