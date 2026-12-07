//! ERC-20 settlement scenarios that every factory passes on the VaultRouter rail.
#![allow(dead_code)]

use std::fmt::Debug;

use alloy_primitives::{Address, Bytes, U256};
use alloy_sol_types::{sol, SolCall, SolEvent};
use evm2::evm::{CacheDB, EmptyDB};
use outbe_evm::test_support::{install_code, runtime_code, seed_storage, EvmWorld};
use outbe_oracle::test_support::seed_trailing_vwap_window;
use outbe_paynote::api::settle_context;
use outbe_paynote::precompile::IPayNote;
use outbe_paynote::test_support::{deposit_call, spend_proof};
use outbe_primitives::chain::CHAIN_ID;
use outbe_primitives::storage::{StorageHandle, SubCallOutput, SubCallStatus};
use outbe_system_common::addresses::{PAYNOTE_ADDRESS, VAULT_ROUTER_ADDRESS};
use outbe_vaultrouter::{
    precompile::IVaultRouter::{self, StablecoinSource},
    settlement::ISettlementReceiver,
    test_support::{register_source, register_vault},
};
use outbe_zk::codec::field_to_b256;

sol! {
    interface IEurFixture {
        function configure(uint256 mode) external;
    }

    interface IFixture {
        function mint(address account, uint256 amount) external;
        function approve(address spender, uint256 amount) external returns (bool);
        function transferFrom(address from, address to, uint256 amount) external returns (bool);
        function balanceOf(address account) external view returns (uint256);
        function allowance(address owner, address spender) external view returns (uint256);
        function configure(uint256 mode, address factory, bytes reentry) external;
        function callbackRejected() external view returns (bool);
    }
}

pub const OWNER: Address = Address::new([0x11; 20]);
pub const ASSET: Address = Address::new([0x33; 20]);
pub const VAULT: Address = Address::new([0x55; 20]);
pub const THIRD_PARTY: Address = Address::new([0x77; 20]);
pub const TIMESTAMP: u64 = 1_700_000_000;
/// Funds the factory already holds; a failed or partial payment must never spend them.
pub const FACTORY_FLOAT: u64 = 17;

pub struct Quote {
    pub currency: u16,
    pub cost: U256,
    pub snapshot_id: U256,
}

/// One factory that settles its entities in ERC-20 through the VaultRouter.
pub trait Rail: Copy + Debug + Sized {
    const FACTORY: Address;
    const SOURCE: StablecoinSource;
    /// Addresses besides the token and vault that run the settlement fixture.
    const EXTRA_COUNTERPARTIES: &'static [Address] = &[];

    /// Issues the entity `OWNER` settles. Returns its id and settlement deadline.
    fn seed(self, storage: &StorageHandle<'_>, issuance_currency: u16) -> (U256, u64);

    /// Funds the entity's own counterparties once the EVM runs.
    fn prepare(self, _world: &mut World<Self>) {}

    fn quote(self, world: &mut World<Self>) -> Quote;

    /// The entity id and the extra data that `settle` takes for the entity.
    fn target(self, id: U256) -> (U256, Bytes) {
        (id, Bytes::new())
    }

    fn assert_settled(self, world: &World<Self>);

    /// The settled entity still belongs to `OWNER` after a third party paid.
    fn assert_kept_by_owner(self, world: &mut World<Self>);
}

pub struct World<R: Rail> {
    pub evm: EvmWorld,
    pub rail: R,
    pub payer: Address,
    pub cost: U256,
    pub id: U256,
}

impl<R: Rail> World<R> {
    pub fn new(rail: R, payer: Address, registered: bool) -> Self {
        Self::build(rail, payer, registered, 840).0
    }

    /// The entity is issued in EUR (978) against a USD entry price. The Credis fixture token
    /// answers ISO 978 in mode 6, and the trailing window prices COEN at 2 USD and 1 EUR, so
    /// the cost is half as many EUR units as USD units.
    pub fn issuance_rail(rail: R, payer: Address) -> Self {
        Self::build(rail, payer, true, 978).0
    }

    /// Also returns the entity's settlement deadline.
    pub fn build(rail: R, payer: Address, registered: bool, issuance_currency: u16) -> (Self, u64) {
        let mut db = CacheDB::new(EmptyDB::default());
        let code = runtime_code(include_str!(
            "../../../../testing/fixtures/evm/FactorySettlement.hex"
        ));
        let eur_code = runtime_code(include_str!(
            "../../../../testing/fixtures/evm/CredisIssuance.hex"
        ));
        let token_code = if issuance_currency == 840 {
            &code
        } else {
            &eur_code
        };
        for addr in [ASSET, VAULT] {
            install_code(&mut db, addr, token_code);
        }
        for addr in R::EXTRA_COUNTERPARTIES {
            install_code(&mut db, *addr, &code);
        }
        let (id, deadline) = seed_storage(&mut db, TIMESTAMP, OWNER, |storage| {
            register_vault(&storage, ASSET, VAULT, issuance_currency).unwrap();
            if registered {
                register_source(&storage, R::FACTORY, R::SOURCE).unwrap();
            }
            let seeded = rail.seed(&storage, issuance_currency);
            if issuance_currency != 840 {
                seed_trailing_vwap_window(
                    &storage,
                    issuance_currency,
                    U256::from(2_000_000),
                    U256::from(1_000_000),
                )
                .unwrap();
            }
            seeded
        });
        let mut world = Self {
            evm: EvmWorld::new(db, std::sync::Arc::new(outbe_runtime::OutbeRuntime::new()))
                .at(TIMESTAMP),
            rail,
            payer,
            cost: U256::ZERO,
            id,
        };
        if issuance_currency != 840 {
            world.ok(
                OWNER,
                ASSET,
                IEurFixture::configureCall {
                    mode: U256::from(6),
                },
            );
        }
        let quote = rail.quote(&mut world);
        assert_eq!(quote.currency, issuance_currency, "{rail:?}");
        assert!(!quote.cost.is_zero(), "{rail:?}");
        // The quote names a snapshot only on the issuance rail.
        assert_eq!(
            quote.snapshot_id.is_zero(),
            issuance_currency == 840,
            "{rail:?}"
        );
        world.cost = quote.cost;
        rail.prepare(&mut world);
        world.fund();
        (world, deadline)
    }

    fn fund(&mut self) {
        let (payer, cost) = (self.payer, self.cost);
        self.ok(
            OWNER,
            ASSET,
            IFixture::mintCall {
                account: payer,
                amount: cost * U256::from(2),
            },
        );
        self.ok(
            OWNER,
            ASSET,
            IFixture::mintCall {
                account: R::FACTORY,
                amount: U256::from(FACTORY_FLOAT),
            },
        );
        // The factory takes the payment from the payer.
        self.ok(
            payer,
            ASSET,
            IFixture::approveCall {
                spender: R::FACTORY,
                amount: cost,
            },
        );
        self.ok(
            VAULT_ROUTER_ADDRESS,
            ASSET,
            IFixture::approveCall {
                spender: VAULT,
                amount: U256::MAX,
            },
        );
    }

    pub fn call(
        &mut self,
        caller: Address,
        target: Address,
        calldata: Bytes,
        is_static: bool,
    ) -> SubCallOutput {
        self.evm.call(caller, target, calldata, is_static)
    }

    pub fn ok<C: alloy_sol_types::SolCall>(
        &mut self,
        caller: Address,
        target: Address,
        call: C,
    ) -> C::Return {
        self.evm.ok(caller, target, call)
    }

    pub fn view<C: alloy_sol_types::SolCall>(&mut self, target: Address, call: C) -> C::Return {
        self.evm.view(OWNER, target, call)
    }

    /// `ISettlementReceiver.settle` of the entity with `cap` as the most the payer pays.
    pub fn settle_calldata(&self, cap: U256) -> Bytes {
        let (id, data) = self.rail.target(self.id);
        ISettlementReceiver::settleCall {
            id,
            asset: ASSET,
            amountCapMinor: cap,
            data,
        }
        .abi_encode()
        .into()
    }

    pub fn settle(&mut self) -> SubCallOutput {
        self.settle_capped(self.cost)
    }

    pub fn settle_capped(&mut self, cap: U256) -> SubCallOutput {
        let calldata = self.settle_calldata(cap);
        self.call(self.payer, R::FACTORY, calldata, false)
    }

    pub fn configure(&mut self, target: Address, mode: u64) {
        let reentry = self.settle_calldata(self.cost);
        self.ok(
            OWNER,
            target,
            IFixture::configureCall {
                mode: U256::from(mode),
                factory: R::FACTORY,
                reentry,
            },
        );
    }

    /// `[payer, factory, router, vault]` token balances and the router's vault shares.
    pub fn balances(&mut self) -> [U256; 5] {
        let [payer, factory, router, vault] = [self.payer, R::FACTORY, VAULT_ROUTER_ADDRESS, VAULT]
            .map(|account| self.view(ASSET, IFixture::balanceOfCall { account }));
        let shares = self.view(
            VAULT,
            IFixture::balanceOfCall {
                account: VAULT_ROUTER_ADDRESS,
            },
        );
        [payer, factory, router, vault, shares]
    }

    pub fn allowances(&mut self) -> [U256; 3] {
        [
            (self.payer, VAULT_ROUTER_ADDRESS),
            (self.payer, R::FACTORY),
            (VAULT_ROUTER_ADDRESS, VAULT),
        ]
        .map(|(owner, spender)| self.view(ASSET, IFixture::allowanceCall { owner, spender }))
    }

    pub fn paid_balances(&self) -> [U256; 5] {
        [
            self.cost,
            U256::from(FACTORY_FLOAT),
            U256::ZERO,
            self.cost,
            self.cost,
        ]
    }

    pub fn succeeds(&self, out: SubCallOutput) {
        assert!(
            matches!(out.status, SubCallStatus::Success),
            "{:?}: {:?}",
            self.rail,
            out.status
        );
    }
}

/// An issuance-currency payment moves exactly the converted cost into the reserve.
pub fn issuance_currency_payment_moves_the_converted_cost<R: Rail>(rail: R) {
    let usd_cost = World::new(rail, OWNER, true).cost;
    let mut world = World::issuance_rail(rail, OWNER);
    assert_eq!(world.cost * U256::from(2), usd_cost, "{rail:?}");

    let out = world.settle();
    world.succeeds(out);
    assert_eq!(world.balances(), world.paid_balances(), "{rail:?}");
    rail.assert_settled(&world);
}

pub fn quoted_cost_moves_into_the_reserve_once<R: Rail>(rail: R) {
    let mut world = World::new(rail, OWNER, true);
    let out = world.settle();
    world.succeeds(out);
    assert_eq!(world.balances(), world.paid_balances(), "{rail:?}");
    rail.assert_settled(&world);
    // The factory used up the allowance of the payer, and the payer approved no one else.
    assert_eq!(world.allowances()[..2], [U256::ZERO; 2], "{rail:?}");
    let deposited: Vec<_> = world
        .evm
        .logs()
        .iter()
        .filter(|log| log.address == VAULT_ROUTER_ADDRESS)
        .map(|log| log.data.clone())
        .collect();
    assert_eq!(
        deposited,
        [IVaultRouter::StablecoinDeposited {
            sourceAddress: R::FACTORY,
            vault: VAULT,
            amountMinor: world.cost,
            shares: world.cost,
            sourceType: R::SOURCE,
        }
        .encode_log_data()],
        "{rail:?}"
    );

    let balances = world.balances();
    assert!(
        !matches!(world.settle().status, SubCallStatus::Success),
        "{rail:?}"
    );
    assert_eq!(world.balances(), balances, "{rail:?}");
}

pub fn third_party_pays_and_the_entity_stays_with_the_owner<R: Rail>(rail: R) {
    let mut world = World::new(rail, THIRD_PARTY, true);
    let out = world.settle();
    world.succeeds(out);
    assert_eq!(world.balances(), world.paid_balances(), "{rail:?}");
    rail.assert_settled(&world);
    rail.assert_kept_by_owner(&mut world);
}

/// A cap above the cost takes only the cost and leaves the rest of the allowance.
pub fn a_cap_above_the_cost_takes_only_the_cost<R: Rail>(rail: R) {
    let mut world = World::new(rail, OWNER, true);
    let (cost, spare) = (world.cost, U256::from(3));
    let approve = IFixture::approveCall {
        spender: R::FACTORY,
        amount: cost + spare,
    };
    world.ok(OWNER, ASSET, approve);
    let out = world.settle_capped(cost + spare);
    world.succeeds(out);
    assert_eq!(world.balances(), world.paid_balances(), "{rail:?}");
    assert_eq!(world.allowances()[1], spare, "{rail:?}");
    rail.assert_settled(&world);
}

/// The payer approves the factory. A payer that approved only the vault router pays
/// nothing and the entity stays unsettled.
pub fn a_payer_that_approved_only_the_vault_router_fails<R: Rail>(rail: R) {
    let mut world = World::new(rail, OWNER, true);
    let cost = world.cost;
    for (spender, amount) in [(R::FACTORY, U256::ZERO), (VAULT_ROUTER_ADDRESS, cost)] {
        world.ok(OWNER, ASSET, IFixture::approveCall { spender, amount });
    }
    let balances = world.balances();
    let logs = world.evm.logs().to_vec();
    assert!(
        !matches!(world.settle().status, SubCallStatus::Success),
        "{rail:?}"
    );
    assert_eq!(world.balances(), balances, "{rail:?}");
    assert_eq!(world.evm.logs(), logs, "{rail:?}");
}

/// False pull from the payer, vault revert, malformed bool, success without
/// movement, fee-on-transfer, and missing router authorization.
pub fn payment_failures_restore_balances_allowances_and_logs<R: Rail>(rail: R) {
    for (target, mode, registered) in [
        (ASSET, 1, true),
        (VAULT, 4, true),
        (ASSET, 6, true),
        (ASSET, 8, true),
        (ASSET, 9, true),
        (ASSET, 0, false),
    ] {
        let mut world = World::new(rail, OWNER, registered);
        world.configure(target, mode);
        let balances = world.balances();
        let allowances = world.allowances();
        let logs = world.evm.logs().to_vec();
        assert!(
            !matches!(world.settle().status, SubCallStatus::Success),
            "{rail:?} mode {mode}"
        );
        assert_eq!(world.balances(), balances, "{rail:?} mode {mode}");
        assert_eq!(world.allowances(), allowances, "{rail:?} mode {mode}");
        assert_eq!(world.evm.logs(), logs, "{rail:?} mode {mode}");

        // The rollback left the entity settleable.
        world.configure(target, 0);
        if registered {
            let out = world.settle();
            world.succeeds(out);
        }
    }
}

pub fn optional_empty_token_returns_are_accepted<R: Rail>(rail: R) {
    let mut world = World::new(rail, OWNER, true);
    world.configure(ASSET, 7);
    let out = world.settle();
    world.succeeds(out);
    assert_eq!(world.balances(), world.paid_balances(), "{rail:?}");
}

pub fn the_payer_cannot_reenter_settlement_during_transfer<R: Rail>(rail: R) {
    let mut world = World::new(rail, ASSET, true);
    world.configure(ASSET, 5);
    let out = world.settle();
    world.succeeds(out);
    assert!(world.view(ASSET, IFixture::callbackRejectedCall {}));
    assert_eq!(world.balances(), world.paid_balances(), "{rail:?}");
}

/// A deposited PayNote pays exactly the cost once through `IPayNote.settle`, relayed by
/// anyone. The factory pulls the spent amount from the pool into the reserve vault and keeps
/// none of it, and the pool keeps the change. A proof bound to another entity, a receiver
/// that is no settlement receiver, a note that spends another amount, a replay and a direct
/// `settle` without an allowance all revert and move nothing.
pub fn a_paynote_pays_exactly_the_cost_once<R: Rail>(rail: R) {
    let mut world = World::new(rail, THIRD_PARTY, true);
    let change = U256::from(5);
    let cost = world.cost;
    let deposit = cost + change;
    // The factory holds enough to pay the cost itself. No settlement may spend it.
    for (account, amount) in [(THIRD_PARTY, deposit), (R::FACTORY, cost)] {
        world.ok(OWNER, ASSET, IFixture::mintCall { account, amount });
    }
    world.ok(
        THIRD_PARTY,
        ASSET,
        IFixture::approveCall {
            spender: PAYNOTE_ADDRESS,
            amount: deposit,
        },
    );
    let (call, note) = deposit_call(CHAIN_ID, 23, ASSET, deposit);
    world.ok(THIRD_PARTY, PAYNOTE_ADDRESS, call);
    let mut tree = outbe_paynote::client::new_tree(CHAIN_ID).unwrap();
    tree.append(note.commitment).unwrap();
    let nullifier = field_to_b256(&note.nullifier).unwrap();
    let (id, data) = rail.target(world.id);
    let prove = |receiver, id, amount| -> Bytes {
        let context = settle_context(receiver, id, &data).unwrap();
        spend_proof(CHAIN_ID, &tree, 0, &note, context, amount).into()
    };
    let settle = |receiver, id, proof| -> Bytes {
        IPayNote::settleCall {
            receiver,
            id,
            data: data.clone(),
            proof,
        }
        .abi_encode()
        .into()
    };
    let proof = prove(R::FACTORY, id, cost);
    let other_id = id + U256::ONE;
    let balance =
        |world: &mut World<R>, account| world.view(ASSET, IFixture::balanceOfCall { account });
    let balances = |world: &mut World<R>| {
        [PAYNOTE_ADDRESS, R::FACTORY, VAULT].map(|account| balance(world, account))
    };
    let unpaid = balances(&mut world);

    let refused = [
        // The proof binds another entity than the call names, and the reverse.
        settle(R::FACTORY, id, prove(R::FACTORY, other_id, cost)),
        settle(R::FACTORY, other_id, proof.clone()),
        // `THIRD_PARTY` has no code, so it is no settlement receiver.
        settle(THIRD_PARTY, id, prove(THIRD_PARTY, id, cost)),
        // The factory takes only the cost, and the pool needs the whole spend taken.
        settle(R::FACTORY, id, prove(R::FACTORY, id, cost + U256::ONE)),
    ];
    for calldata in refused {
        let out = world.call(OWNER, PAYNOTE_ADDRESS, calldata, false);
        assert!(!matches!(out.status, SubCallStatus::Success), "{rail:?}");
    }
    // The caller of `settle` is the payer. One that approved nothing pays nothing,
    // and the factory does not pay for it.
    let direct = ISettlementReceiver::settleCall {
        id,
        asset: ASSET,
        amountCapMinor: cost,
        data: data.clone(),
    };
    let out = world.call(OWNER, R::FACTORY, direct.abi_encode().into(), false);
    assert!(!matches!(out.status, SubCallStatus::Success), "{rail:?}");
    assert!(!world.view(PAYNOTE_ADDRESS, IPayNote::isSpentCall { nullifier }));
    assert_eq!(balances(&mut world), unpaid, "{rail:?}");

    let logs = world.evm.logs().len();
    let out = world.call(
        OWNER,
        PAYNOTE_ADDRESS,
        settle(R::FACTORY, id, proof.clone()),
        false,
    );
    world.succeeds(out);
    rail.assert_settled(&world);
    rail.assert_kept_by_owner(&mut world);
    assert!(world.view(PAYNOTE_ADDRESS, IPayNote::isSpentCall { nullifier }));
    let [pool, factory, vault] = unpaid;
    assert_eq!(
        balances(&mut world),
        [pool - cost, factory, vault + cost],
        "{rail:?}"
    );
    assert_eq!(pool - cost, change, "{rail:?}");
    // No allowance outlives the settlement.
    for (owner, spender) in [
        (PAYNOTE_ADDRESS, R::FACTORY),
        (R::FACTORY, VAULT_ROUTER_ADDRESS),
    ] {
        let left = world.view(ASSET, IFixture::allowanceCall { owner, spender });
        assert_eq!(left, U256::ZERO, "{rail:?}");
    }
    // The factory made the deposit, so the router books it under the factory's source.
    let deposited: Vec<_> = world.evm.logs()[logs..]
        .iter()
        .filter(|log| log.address == VAULT_ROUTER_ADDRESS)
        .map(|log| log.data.clone())
        .collect();
    assert_eq!(
        deposited,
        [IVaultRouter::StablecoinDeposited {
            sourceAddress: R::FACTORY,
            vault: VAULT,
            amountMinor: cost,
            shares: cost,
            sourceType: R::SOURCE,
        }
        .encode_log_data()],
        "{rail:?}"
    );

    let replay = world.call(OWNER, PAYNOTE_ADDRESS, settle(R::FACTORY, id, proof), false);
    assert!(!matches!(replay.status, SubCallStatus::Success), "{rail:?}");
}
