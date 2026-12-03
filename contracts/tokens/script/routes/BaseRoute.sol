// SPDX-License-Identifier: MIT
pragma solidity ^0.8.30;

import {Create3Factory} from "@shared/Create3Factory.sol";
import {Create3Label} from "@shared/Create3Label.sol";
import {Create3Proxy} from "@shared/Create3Proxy.sol";
import {DeployScript} from "@shared/DeployScript.sol";
import {InteroperableAddress} from "@openzeppelin/contracts/utils/draft-InteroperableAddress.sol";
import {ERC20Router} from "../../src/ERC20Router.sol";
import {TokensCreate3} from "../TokensCreate3.sol";

enum SyntheticSource {
    Erc7802,
    TokenFactory
}

/// @dev Everything a route needs to be deployed, except the token's creation code. The creation
///      code cannot be data, since `type(T).creationCode` is a compile-time construct. Each route
///      file in `script/routes/` supplies both.
struct RouteSpec {
    /// @dev Salt label of the token, and - suffixed with `Bridge` - of its bridge. Part of both CREATE3 addresses:
    ///      changing it moves every deployment of this route.
    string tokenLabel;
    /// @dev Which chain holds the canonical token - Outbe (WCOEN) or the external chain (USDT).
    bool canonicalOnOutbe;
    /// @dev Env var naming an already-deployed canonical token to adopt instead of deploying one - the issuer's USDT
    ///      on a real network. Read only on the chain where this route is canonical.
    string canonicalTokenEnv;
    /// @dev Env var naming an already-deployed synthetic token to adopt - a factory-issued stablecoin, which CREATE3
    ///      cannot place. Read only on the chain where this route is synthetic.
    string syntheticTokenEnv;
    SyntheticSource syntheticSource;
}

/// @dev Route-agnostic half of the deployment: guards, salts, address prediction, and the deploy sequence itself.
///      It knows how to deploy *a* route, never which routes exist. See the sibling files in this
///      directory.
///
///      Addresses come from CREATE3, so they depend only on (factory, salt, deployer). They never
///      depend on the ERC-7786 hub, the bridge mode or the token metadata. That is what lets one
///      address hold the canonical token on one chain and the ERC-7802 synthetic on another. It
///      also puts each bridge at the same address on every chain, so the script knows every peer
///      before the remote chain is deployed.
///
abstract contract BaseRoute is DeployScript {
    error MissingCode(address target);
    error SyntheticTokenNotSet(string env);

    /// @dev Everything a deploy reads, read once before the broadcast.
    struct Config {
        address owner;
        address hub;
        uint256[] remoteChainIds;
        /// @dev Per route of `routes()`, a token on this chain to adopt instead of deploying one, or 0.
        address[] tokens;
        address mintRecipient;
        uint256 mintAmount;
    }

    // ================================================ Env accessors ================================================

    function _pk() internal view returns (uint256) {
        return vm.envUint("DEPLOYER_PK");
    }

    /// @dev `virtual` so a test harness can act as the deployer. The deployer is part of every salt.
    ///      A harness that cannot override it cannot exercise a deployment at all.
    function _deployer() internal view virtual returns (address) {
        return vm.addr(_pk());
    }

    /// @dev One remote router per entry of `remotes` other than this chain. CREATE3 puts the router at
    ///      `tokenBridge` on every chain.
    function _remoteRouters(address tokenBridge, uint256[] memory remotes)
        internal
        view
        returns (ERC20Router.RemoteRouter[] memory peers)
    {
        uint256 count;
        for (uint256 i = 0; i < remotes.length; i++) {
            if (remotes[i] != block.chainid) count++;
        }
        peers = new ERC20Router.RemoteRouter[](count);
        count = 0;
        for (uint256 i = 0; i < remotes.length; i++) {
            if (remotes[i] != block.chainid) {
                peers[count++] = ERC20Router.RemoteRouter(
                    _domain(remotes[i]), InteroperableAddress.formatEvmV1(remotes[i], tokenBridge)
                );
            }
        }
    }

    function _isCanonicalHere(RouteSpec memory spec) internal view returns (bool) {
        return onOutbe() == spec.canonicalOnOutbe;
    }

    // =================================================== Address ===================================================

    /// @dev The factory namespaces the salt with its caller, so a third party cannot squat the address with
    ///      their own bytecode. Consequence: the operator must deploy every chain from the same
    ///      key, or the addresses diverge.
    function _tokenAddress(address factory, string memory salt, RouteSpec memory spec) internal view returns (address) {
        return Create3Label.predict(factory, _deployer(), spec.tokenLabel, salt);
    }

    /// @dev Lets the configure and send scripts drop every address env var.
    function _bridgeAddress(address factory, string memory salt, RouteSpec memory spec)
        internal
        view
        returns (address)
    {
        return Create3Label.predict(factory, _deployer(), TokensCreate3.bridgeLabel(spec.tokenLabel), salt);
    }

    // =================================================== Guards ====================================================

    function _requireCode(address target) internal view {
        if (target.code.length == 0) revert MissingCode(target);
    }

    // =================================================== Deploy ====================================================

    /// @dev Creation code plus constructor arguments of the token that this chain holds for `spec`.
    ///      A synthetic token takes `tokenBridge` as its fixed mint authority.
    function _tokenInitCode(RouteSpec memory spec, bool canonical, address tokenBridge)
        internal
        virtual
        returns (bytes memory);

    /// @dev Deploys one route's token and bridge on the connected chain from `deployer`, which must be
    ///      the broadcaster. `configured` is a token to adopt, or 0. Each step checks on-chain state
    ///      first. Thus a re-run is a no-op, and this function completes a partially finished chain
    ///      rather than skipping it.
    ///
    ///      This function opens no broadcast on purpose. The entrypoints open a single one, and the
    ///      tests call this function directly.
    function _deployRoute(
        address factory,
        string memory salt,
        address deployer,
        RouteSpec memory spec,
        address configured,
        Config memory c
    ) internal returns (address token, address tokenBridge) {
        bool canonical = _isCanonicalHere(spec);
        _requireCode(c.hub);

        bytes32 tokenSalt = Create3Label.salt(spec.tokenLabel, salt);
        bytes32 bridgeSalt = Create3Label.salt(TokensCreate3.bridgeLabel(spec.tokenLabel), salt);

        // The two candidates for the token address, resolved independently:
        //   - `configured`: it already exists and is not ours to place. It is the issuer's USDT on
        //     a real network, or a factory-issued stablecoin on Outbe. Its address is then whatever
        //     the operator says.
        //   - `predicted`: where CREATE3 will put it if this script places it.
        address predicted = Create3Factory(factory).predict(deployer, tokenSalt);
        // Known before the bridge exists: CREATE3 ignores the constructor arguments. A synthetic
        // token takes it as its fixed mint authority.
        tokenBridge = Create3Factory(factory).predict(deployer, bridgeSalt);

        if (configured != address(0)) {
            token = configured;
            _requireCode(token);
        } else if (!canonical && spec.syntheticSource == SyntheticSource.TokenFactory) {
            // Issued by governance, never by this script, so it must be named or nothing.
            revert SyntheticTokenNotSet(spec.syntheticTokenEnv);
        } else {
            token = predicted;
            if (token.code.length == 0) {
                Create3Factory(factory).deploy(tokenSalt, _tokenInitCode(spec, canonical, tokenBridge));
            }
        }

        if (tokenBridge.code.length == 0) {
            address impl = address(new ERC20Router(token, c.hub, _bridgeMode(spec, canonical)));
            bytes memory init =
                abi.encodeCall(ERC20Router.initialize, (c.owner, _remoteRouters(tokenBridge, c.remoteChainIds)));
            Create3Proxy.deploy(Create3Factory(factory), bridgeSalt, impl, init);
        }
        _checkRoute(token, tokenBridge, c);
    }

    /// @dev Reverts unless the bridge holds the token, and the hub, owner and remote routers of `c`.
    function _checkRoute(address token, address tokenBridge, Config memory c) internal view {
        ERC20Router router = ERC20Router(tokenBridge);
        _check(tokenBridge, address(router.token()) == token, "token");
        _check(tokenBridge, address(router.bridge()) == c.hub, "bridge");
        _check(tokenBridge, router.owner() == c.owner, "owner");
        ERC20Router.RemoteRouter[] memory remotes = _remoteRouters(tokenBridge, c.remoteChainIds);
        for (uint256 i = 0; i < remotes.length; i++) {
            bytes memory held = router.remoteRouter(remotes[i].chainId);
            _check(tokenBridge, keccak256(held) == keccak256(remotes[i].interop), "remoteRouter");
        }
    }

    /// @dev The canonical side always takes custody. The synthetic side follows how its token is
    ///      issued.
    function _bridgeMode(RouteSpec memory spec, bool canonical) internal pure returns (ERC20Router.TokenBridgeMode) {
        if (canonical) return ERC20Router.TokenBridgeMode.LockUnlock;
        if (spec.syntheticSource == SyntheticSource.Erc7802) return ERC20Router.TokenBridgeMode.BurnMint;
        return ERC20Router.TokenBridgeMode.IssuerBurnMint;
    }

    /// @dev The token and the bridge of `spec`; `configured` is a token to adopt, or 0.
    function routeAddresses(
        address factory,
        string memory salt,
        address deployer,
        RouteSpec memory spec,
        address configured
    ) public view returns (address token, address tokenBridge) {
        token = configured != address(0) ? configured : Create3Label.predict(factory, deployer, spec.tokenLabel, salt);
        tokenBridge = Create3Label.predict(factory, deployer, TokensCreate3.bridgeLabel(spec.tokenLabel), salt);
    }

    function _logRoute(string memory label, address token, address tokenBridge) internal pure {
        _logAddress(string.concat(label, "_ADDRESS"), token);
        _logAddress(string.concat(label, "_BRIDGE_ADDRESS"), tokenBridge);
    }
}
