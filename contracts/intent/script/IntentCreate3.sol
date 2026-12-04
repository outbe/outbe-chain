// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

/// @dev CREATE3 labels of the intent contracts (see Create3Label). Each proxy address depends only on
///      (factory, deployer, label, salt), so every chain gets the same address for each contract.
library IntentCreate3 {
    string internal constant ROUTER = "Router";
    string internal constant ROUTER_ALLOCATOR = "RouterAllocator";
    string internal constant AUCTION = "Auction";
    string internal constant SOLVER_ESCROW = "SolverEscrow";
    string internal constant SOLVER_ALLOCATOR = "SolverAllocator";
}
