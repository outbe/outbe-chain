// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

/// @dev CREATE3 labels of the hub and its adapters (see Create3Label). Each proxy address depends only
///      on (factory, deployer, label, salt), so every chain gets the same address for each contract.
library CrosschainCreate3 {
    string internal constant BRIDGE = "ERC7786Bridge";
    string internal constant HYPERLANE_ADAPTER = "HyperlaneGatewayAdapter";
    // Keep the original CREATE3 label so renaming the contract preserves its proxy address.
    string internal constant OUTBE_ADAPTER = "OutbeLoopbackAdapter";
    string internal constant LAYER_ZERO_ADAPTER = "LayerZeroGatewayAdapter";
}
