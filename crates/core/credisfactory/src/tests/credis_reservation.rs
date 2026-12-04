//! The Credis reservation: its quote, its escrow in the factory, its payment and its cancel.
//!
//! The vault router and the asset are sub-call stubs, so these tests pin the calls that the
//! factory makes and the native COEN that it moves.

use alloy_primitives::{Address, Bytes, U256};
use alloy_sol_types::SolCall;
use outbe_oracle::api::AddressPair;
use outbe_oracle::schema::OracleContract;
use outbe_primitives::error::{PrecompileError, Result};
use outbe_primitives::storage::hashmap::HashMapStorageProvider;
use outbe_primitives::storage::{Bytecode, StorageHandle};
use outbe_system_common::addresses::{CREDIS_FACTORY_ADDRESS, VAULT_ROUTER_ADDRESS};
use outbe_vaultrouter::precompile::IVaultRouter;

use super::*;
use crate::credis_reservation::{
    cancel_credis_reservation, create_credis_reservation, credis_reservation_of,
    fund_credis_reservation, RESERVATION_TTL_SECS,
};
use crate::errors::CredisFactoryError;
use crate::precompile::ICredisFactory;
use crate::sol_ext::IERC20;

const USD: u16 = 840;
const EUR: u16 = 978;

/// The vector of the requirements: 1 USD at 3 USD for one COEN.
const AMOUNT: u64 = 1_000_000;
const PRICE: u64 = 3_000_000;

fn collateral() -> U256 {
    U256::from(333_333_333_333_333_333u64)
}

fn payer() -> Address {
    Address::repeat_byte(0xd1)
}

fn stranger() -> Address {
    Address::repeat_byte(0xe1)
}

fn receiver() -> Address {
    Address::repeat_byte(0xf1)
}

/// A world where the CCA can reserve `settlement_asset()`, a six-decimal USD asset with code.
/// COEN costs [`PRICE`] in USD. EUR is a reference currency with no price.
fn world() -> HashMapStorageProvider {
    let mut provider = env();
    StorageHandle::enter(&mut provider, |storage| {
        storage
            .set_code(settlement_asset(), Bytecode::new_raw(vec![0x00].into()))
            .unwrap();
        price(&storage, USD, PRICE);
        let oracle = OracleContract::new(storage.clone());
        oracle.policy_rate.write(&USD, policy_rate()).unwrap();
        oracle
            .policy_rate_published_at
            .write(&USD, storage.now_secs().unwrap())
            .unwrap();
    });
    provider
}

fn price(storage: &StorageHandle<'_>, iso: u16, price: u64) {
    let pair = AddressPair::new_coen_to(iso);
    if outbe_oracle::api::coen_pair_index_opt(storage.clone(), iso)
        .unwrap()
        .is_none()
    {
        outbe_oracle::api::register_pair(storage.clone(), pair).unwrap();
    }
    outbe_oracle::test_support::seed_covered_trailing_window(
        storage,
        pair,
        U256::from(price),
        U256::ONE,
    )
    .unwrap();
}

fn create_call(
    amount: u64,
    reference_currency: u16,
) -> ICredisFactory::createCredisReservationCall {
    ICredisFactory::createCredisReservationCall {
        owner: alice(),
        asset: settlement_asset(),
        amountMinor: U256::from(amount),
        referenceCurrency: reference_currency,
        ccaReceiver: receiver(),
        omnibus: omnibus(),
    }
}

/// The CCA sends `call` with `value`. The payable route credits the value to the factory
/// ahead of the dispatch.
fn send(
    storage: &StorageHandle<'_>,
    sender: Address,
    call: ICredisFactory::createCredisReservationCall,
    value: U256,
) -> Result<U256> {
    storage
        .increase_balance(CREDIS_FACTORY_ADDRESS, value)
        .unwrap();
    let out = create_credis_reservation(storage.clone(), sender, call, value);
    if out.is_err() {
        // The EVM returns the value of a reverted call.
        storage
            .decrease_balance(CREDIS_FACTORY_ADDRESS, value)
            .unwrap();
    }
    out
}

fn reserve(storage: &StorageHandle<'_>) -> U256 {
    send(storage, cca(), create_call(AMOUNT, USD), collateral()).unwrap()
}

fn assert_error(result: Result<impl std::fmt::Debug>, expected: impl Into<PrecompileError>) {
    assert_eq!(result.unwrap_err().to_string(), expected.into().to_string());
}

fn assert_no_reservation(storage: &StorageHandle<'_>) {
    let factory = CredisFactoryContract::new(storage.clone());
    assert!(factory.reservation_nonce.read().unwrap().is_zero());
    assert!(storage.balance(CREDIS_FACTORY_ADDRESS).unwrap().is_zero());
}

/// The calls that the factory made to `target` since `from`.
fn calls_to(provider: &HashMapStorageProvider, target: Address, from: usize) -> Vec<Bytes> {
    provider.sub_call_inputs()[from..]
        .iter()
        .filter(|input| input.target == target && !input.is_static)
        .map(|input| input.calldata.clone())
        .collect()
}

fn transfer(to: Address) -> Bytes {
    let amount = U256::from(AMOUNT);
    IERC20::transferCall { to, amount }.abi_encode().into()
}

/// The asset reports that the escrow grew by `amount` during the next pull.
fn answer_pull(provider: &mut HashMapStorageProvider, amount: u64) {
    provider.stub_sub_call_sequence_at_selector(
        settlement_asset(),
        IERC20::balanceOfCall::SELECTOR,
        [U256::ZERO, U256::from(amount)].map(|word| Bytes::from(word.to_be_bytes::<32>().to_vec())),
    );
}

#[test]
fn a_reservation_fixes_the_terms_and_takes_exactly_the_coen_quantity() {
    let mut provider = world();
    let before = provider.sub_call_inputs().len();
    let value = collateral() + U256::from(7u64);
    StorageHandle::enter(&mut provider, |storage| {
        storage.set_balance(cca(), U256::ZERO).unwrap();
        let id = send(&storage, cca(), create_call(AMOUNT, USD), value).unwrap();
        assert_eq!(id, U256::ONE);

        // G = floor(P * 10^24 / (10^d * V)). The rest of the value is back with the CCA.
        assert_eq!(
            storage.balance(CREDIS_FACTORY_ADDRESS).unwrap(),
            collateral()
        );
        assert_eq!(storage.balance(cca()).unwrap(), U256::from(7u64));

        let held = credis_reservation_of(&storage, id).unwrap();
        let call_rate = outbe_credis::config::read(&storage).unwrap().call_rate;
        assert_eq!(held.cca, cca());
        assert_eq!(held.owner, alice());
        assert_eq!(held.asset, settlement_asset());
        assert_eq!(held.amount_minor, U256::from(AMOUNT));
        assert_eq!(held.collateral_minor, collateral());
        assert_eq!(
            (held.issuance_currency, held.reference_currency),
            (USD, USD)
        );
        assert_eq!(held.asset_decimals, 6);
        assert_eq!(held.entry_price_minor, U256::from(PRICE));
        assert_eq!(
            held.call_price_minor,
            crate::rules::compute_call_price(U256::from(PRICE), call_rate).unwrap()
        );
        assert_eq!(held.policy_rate, policy_rate());
        assert!(!held.snapshot_id.is_zero());
        assert_eq!(held.cca_receiver, receiver());
        assert_eq!(held.omnibus, omnibus());
        assert_eq!(held.expires_at, CREATED_AT + RESERVATION_TTL_SECS);
        assert!(held.payer.is_zero());
    });

    // The vault gives the amount into the escrow of the factory.
    let withdraw = IVaultRouter::withdrawCall {
        asset: settlement_asset(),
        amountMinor: U256::from(AMOUNT),
        receiver: CREDIS_FACTORY_ADDRESS,
    };
    assert_eq!(
        calls_to(&provider, VAULT_ROUTER_ADDRESS, before),
        [Bytes::from(withdraw.abi_encode())]
    );
    let created: Vec<_> = factory_events::<ICredisFactory::CredisReservationCreated>(&provider);
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].collateralMinor, collateral());
    assert_eq!(created[0].expiresAt, CREATED_AT + RESERVATION_TTL_SECS);
}

#[test]
fn a_value_below_the_coen_quantity_reverts_and_changes_nothing() {
    let mut provider = world();
    let before = provider.sub_call_inputs().len();
    StorageHandle::enter(&mut provider, |storage| {
        let cca_coen = storage.balance(cca()).unwrap();
        let short = collateral() - U256::ONE;
        assert_error(
            send(&storage, cca(), create_call(AMOUNT, USD), short),
            CredisFactoryError::CollateralValueTooLow {
                required: collateral(),
                sent: short,
            },
        );
        assert_no_reservation(&storage);
        assert_eq!(storage.balance(cca()).unwrap(), cca_coen);
    });
    assert!(calls_to(&provider, VAULT_ROUTER_ADDRESS, before).is_empty());
}

#[test]
fn only_an_active_cca_reserves_and_each_account_must_be_named() {
    let mut provider = world();
    StorageHandle::enter(&mut provider, |storage| {
        assert_error(
            send(&storage, stranger(), create_call(AMOUNT, USD), collateral()),
            outbe_ccaregistry::errors::CcaError::NotRegistered,
        );
        for zeroed in 0..4 {
            let mut call = create_call(AMOUNT, USD);
            match zeroed {
                0 => call.owner = Address::ZERO,
                1 => call.asset = Address::ZERO,
                2 => call.ccaReceiver = Address::ZERO,
                _ => call.omnibus = Address::ZERO,
            }
            assert_error(
                send(&storage, cca(), call, collateral()),
                CredisFactoryError::ZeroAddress,
            );
        }
        assert_error(
            send(&storage, cca(), create_call(0, USD), collateral()),
            CredisFactoryError::InvalidAmount,
        );
        assert_no_reservation(&storage);
    });
}

#[test]
fn a_reservation_needs_every_price_and_a_fresh_policy_rate() {
    let mut provider = world();
    StorageHandle::enter(&mut provider, |storage| {
        let oracle = OracleContract::new(storage.clone());
        let now = storage.now_secs().unwrap();
        let max_age = u64::from(outbe_credis::constants::MAX_POLICY_RATE_AGE);
        let reserve_in =
            |currency| send(&storage, cca(), create_call(AMOUNT, currency), collateral());

        assert_error(
            reserve_in(999),
            outbe_oracle::errors::OracleError::NotReferenceCurrency { iso_code: 999 },
        );
        assert_error(
            reserve_in(EUR),
            CredisFactoryError::ReferencePriceUnavailable,
        );

        // A currency with no closed rate: its publication time is zero.
        oracle.policy_rate_published_at.write(&USD, 0).unwrap();
        assert_error(
            reserve_in(USD),
            outbe_oracle::errors::OracleError::NoPolicyRate { iso_code: USD },
        );
        oracle
            .policy_rate_published_at
            .write(&USD, now - max_age - 1)
            .unwrap();
        assert_error(reserve_in(USD), CredisFactoryError::PolicyRateTooOld);
        assert_no_reservation(&storage);

        // The oldest rate that is still valid.
        oracle
            .policy_rate_published_at
            .write(&USD, now - max_age)
            .unwrap();
        reserve_in(USD).unwrap();
    });
}

#[test]
fn a_reservation_rejects_an_asset_with_no_code_or_too_many_decimals() {
    let mut provider = world();
    StorageHandle::enter(&mut provider, |storage| {
        let mut call = create_call(AMOUNT, USD);
        call.asset = Address::repeat_byte(0x99);
        assert_error(
            send(&storage, cca(), call, collateral()),
            CredisFactoryError::InvalidAsset,
        );
    });
    provider.stub_sub_call_at_selector(
        settlement_asset(),
        IERC20::decimalsCall::SELECTOR,
        iso_word(19),
    );
    StorageHandle::enter(&mut provider, |storage| {
        assert_error(
            send(&storage, cca(), create_call(AMOUNT, USD), collateral()),
            CredisFactoryError::UnsupportedAssetDecimals,
        );
        assert_no_reservation(&storage);
    });
}

/// The entry price and the call price are in the reference currency. The COEN quantity and
/// the policy rate stay with the currency of the asset.
#[test]
fn the_reference_currency_prices_the_call_and_the_asset_currency_the_collateral() {
    let mut provider = world();
    StorageHandle::enter(&mut provider, |storage| {
        price(&storage, EUR, 2_500_000);
        let id = send(&storage, cca(), create_call(AMOUNT, EUR), collateral()).unwrap();
        let held = credis_reservation_of(&storage, id).unwrap();
        assert_eq!(
            (held.issuance_currency, held.reference_currency),
            (USD, EUR)
        );
        assert_eq!(held.entry_price_minor, U256::from(2_500_000u64));
        assert_eq!(held.collateral_minor, collateral());
        assert_eq!(held.policy_rate, policy_rate());
    });
}

#[test]
fn the_series_is_the_utc_day_of_the_reservation_and_the_sub_series_its_hour() {
    let mut provider = world();
    StorageHandle::enter(&mut provider, |storage| {
        let day_start = CREATED_AT - CREATED_AT % DAY + DAY;
        let reserve_at = |at: u64| {
            advance_to(&storage, at);
            price(&storage, USD, PRICE);
            OracleContract::new(storage.clone())
                .policy_rate_published_at
                .write(&USD, at)
                .unwrap();
            credis_reservation_of(&storage, reserve(&storage)).unwrap()
        };
        let at_14_20 = reserve_at(day_start + 14 * 3_600 + 20 * 60);
        let at_14_50 = reserve_at(day_start + 14 * 3_600 + 50 * 60);
        let at_15_10 = reserve_at(day_start + 15 * 3_600 + 10 * 60);
        let next_day = reserve_at(day_start + DAY + 14 * 3_600 + 20 * 60);

        assert_eq!(at_14_20.series_id, at_14_50.series_id);
        assert_eq!((at_14_20.sub_series, at_14_50.sub_series), (14, 14));
        assert_eq!(at_14_20.call_price_minor, at_14_50.call_price_minor);
        assert_eq!(at_15_10.series_id, at_14_20.series_id);
        assert_eq!(at_15_10.sub_series, 15);
        assert_ne!(next_day.series_id, at_14_20.series_id);
        assert_eq!(next_day.sub_series, 14);
        // An id is never used again.
        assert_eq!(next_day.id, U256::from(4u64));
    });
}

#[test]
fn one_payment_goes_into_the_escrow_and_only_until_the_expiry() {
    let mut provider = world();
    let id = StorageHandle::enter(&mut provider, |storage| reserve(&storage));
    answer_pull(&mut provider, AMOUNT);
    let before = provider.sub_call_inputs().len();
    StorageHandle::enter(&mut provider, |storage| {
        assert_error(
            fund_credis_reservation(storage.clone(), payer(), U256::from(9u64)),
            CredisFactoryError::CredisReservationNotFound,
        );
        fund_credis_reservation(storage.clone(), payer(), id).unwrap();
        assert_eq!(credis_reservation_of(&storage, id).unwrap().payer, payer());
        assert_error(
            fund_credis_reservation(storage.clone(), stranger(), id),
            CredisFactoryError::CredisReservationAlreadyFunded,
        );
    });
    // The factory took exactly the amount of the reservation from the payer.
    let pull = IERC20::transferFromCall {
        from: payer(),
        to: CREDIS_FACTORY_ADDRESS,
        amount: U256::from(AMOUNT),
    };
    assert_eq!(
        calls_to(&provider, settlement_asset(), before),
        [Bytes::from(pull.abi_encode())]
    );

    // A token that moves another amount leaves the reservation with no payment.
    let short = StorageHandle::enter(&mut provider, |storage| reserve(&storage));
    answer_pull(&mut provider, AMOUNT - 1);
    StorageHandle::enter(&mut provider, |storage| {
        assert_error(
            fund_credis_reservation(storage.clone(), payer(), short),
            CredisFactoryError::TransferAmountMismatch,
        );
        assert!(credis_reservation_of(&storage, short)
            .unwrap()
            .payer
            .is_zero());

        advance_to(&storage, CREATED_AT + RESERVATION_TTL_SECS + 1);
        assert_error(
            fund_credis_reservation(storage.clone(), payer(), short),
            CredisFactoryError::CredisReservationExpired,
        );
    });
}

#[test]
fn a_cancel_returns_the_coen_the_amount_of_the_vault_and_the_payment() {
    let mut provider = world();
    let id = StorageHandle::enter(&mut provider, |storage| reserve(&storage));
    answer_pull(&mut provider, AMOUNT);
    StorageHandle::enter(&mut provider, |storage| {
        fund_credis_reservation(storage.clone(), payer(), id).unwrap();
        storage.set_balance(cca(), U256::ZERO).unwrap();
        assert_error(
            cancel_credis_reservation(storage.clone(), stranger(), id),
            CredisFactoryError::NotCredisReservationCca,
        );
        assert_error(
            cancel_credis_reservation(storage.clone(), cca(), U256::from(9u64)),
            CredisFactoryError::CredisReservationNotFound,
        );
        assert_eq!(credis_reservation_of(&storage, id).unwrap().payer, payer());
    });

    let before = provider.sub_call_inputs().len();
    StorageHandle::enter(&mut provider, |storage| {
        cancel_credis_reservation(storage.clone(), cca(), id).unwrap();
        assert!(credis_reservation_of(&storage, id).unwrap().asset.is_zero());
        assert_eq!(storage.balance(cca()).unwrap(), collateral());
        assert!(storage.balance(CREDIS_FACTORY_ADDRESS).unwrap().is_zero());
        // The reservation is gone, so a second cancel finds nothing.
        assert_error(
            cancel_credis_reservation(storage.clone(), cca(), id),
            CredisFactoryError::CredisReservationNotFound,
        );
    });
    let amount = U256::from(AMOUNT);
    let approve = IERC20::approveCall {
        spender: VAULT_ROUTER_ADDRESS,
        amount,
    };
    assert_eq!(
        calls_to(&provider, settlement_asset(), before),
        [Bytes::from(approve.abi_encode()), transfer(payer())]
    );
    let back = IVaultRouter::depositFromCall {
        payer: CREDIS_FACTORY_ADDRESS,
        asset: settlement_asset(),
        assetsMinor: amount,
    };
    assert_eq!(
        calls_to(&provider, VAULT_ROUTER_ADDRESS, before),
        [Bytes::from(back.abi_encode())]
    );
    let canceled = factory_events::<ICredisFactory::CredisReservationCanceled>(&provider);
    assert_eq!(canceled.len(), 1);
    assert_eq!(canceled[0].credisReservationId, id);
}

#[test]
fn any_address_cancels_an_expired_reservation_and_the_coen_goes_to_its_cca() {
    let mut provider = world();
    StorageHandle::enter(&mut provider, |storage| {
        let id = reserve(&storage);
        storage.set_balance(cca(), U256::ZERO).unwrap();
        advance_to(&storage, CREATED_AT + RESERVATION_TTL_SECS);
        assert_error(
            cancel_credis_reservation(storage.clone(), stranger(), id),
            CredisFactoryError::NotCredisReservationCca,
        );
        advance_to(&storage, CREATED_AT + RESERVATION_TTL_SECS + 1);
        cancel_credis_reservation(storage.clone(), stranger(), id).unwrap();
        assert_eq!(storage.balance(cca()).unwrap(), collateral());
        assert!(storage.balance(stranger()).unwrap().is_zero());
    });
}

/// The issue of `id` by its owner, with the collateral as the value of the command.
fn issue_from_escrow(storage: &StorageHandle<'_>, id: U256) -> U256 {
    let value = credis_reservation_of(storage, id).unwrap().collateral_minor;
    storage.increase_balance(alice(), value).unwrap();
    issue_with_value(storage, alice(), id, alice(), value)
        .unwrap()
        .0
}

#[test]
fn the_issue_pays_from_the_escrow_and_gives_the_coen_of_the_cca_to_the_owner() {
    for funded in [true, false] {
        let mut provider = world();
        let id = StorageHandle::enter(&mut provider, |storage| reserve(&storage));
        if funded {
            answer_pull(&mut provider, AMOUNT);
            StorageHandle::enter(&mut provider, |storage| {
                fund_credis_reservation(storage, payer(), id).unwrap();
            });
        }
        let before = provider.sub_call_inputs().len();
        let credis_id = StorageHandle::enter(&mut provider, |storage| {
            storage.set_balance(alice(), U256::ZERO).unwrap();
            let credis_id = issue_from_escrow(&storage, id);
            // The COEN of the CCA is with the owner, and the collateral with the Credis module.
            assert_eq!(storage.balance(alice()).unwrap(), collateral());
            assert!(storage.balance(CREDIS_FACTORY_ADDRESS).unwrap().is_zero());
            assert_eq!(collateral_held(&storage), collateral());
            assert!(credis_reservation_of(&storage, id).unwrap().asset.is_zero());
            let record = CredisContract::new(storage.clone())
                .get_credis(credis_id)
                .unwrap();
            assert_eq!(record.collateral_minor, collateral());
            assert_eq!(record.entry_price_minor, U256::from(PRICE));
            credis_id
        });

        // The payment goes to the receiving account of the CCA: from the escrow, or from the
        // owner when the escrow holds none. The amount of the vault goes to the omnibus account.
        let payment = if funded {
            transfer(receiver())
        } else {
            let pull = IERC20::transferFromCall {
                from: alice(),
                to: receiver(),
                amount: U256::from(AMOUNT),
            };
            pull.abi_encode().into()
        };
        assert_eq!(
            calls_to(&provider, settlement_asset(), before),
            [payment, transfer(omnibus())]
        );
        let issued = factory_events::<ICredisFactory::CredisReservationRedeemed>(&provider);
        assert_eq!(issued.len(), 1);
        assert_eq!(issued[0].credisId, credis_id);
        assert_eq!(issued[0].owner, alice());
    }
}

#[test]
fn the_value_of_the_issue_is_exactly_the_collateral() {
    let mut provider = world();
    let id = StorageHandle::enter(&mut provider, |storage| reserve(&storage));
    let before = provider.storage.clone();
    let sent = provider.sub_call_inputs().len();
    StorageHandle::enter(&mut provider, |storage| {
        storage
            .set_balance(alice(), collateral() + U256::ONE)
            .unwrap();
        for value in [collateral() - U256::ONE, collateral() + U256::ONE] {
            let err = issue_with_value(&storage, alice(), id, alice(), value).unwrap_err();
            let mismatch = CredisFactoryError::CollateralValueMismatch {
                required: collateral(),
                sent: value,
            };
            assert_eq!(err.to_string(), PrecompileError::from(mismatch).to_string());
            // No record, no collateral and no COEN of the escrow moved.
            assert!(!credis_reservation_of(&storage, id).unwrap().asset.is_zero());
            assert!(collateral_held(&storage).is_zero());
            assert_eq!(
                storage.balance(CREDIS_FACTORY_ADDRESS).unwrap(),
                collateral()
            );
        }
        storage.set_balance(alice(), U256::ZERO).unwrap();
    });
    assert_eq!(provider.storage, before);
    assert_eq!(provider.sub_call_inputs().len(), sent);

    StorageHandle::enter(&mut provider, |storage| {
        issue_from_escrow(&storage, id);
        assert_eq!(collateral_held(&storage), collateral());
    });
}

#[test]
fn two_credis_of_one_sub_series_keep_their_entry_prices_and_one_call_price() {
    let mut provider = env();
    StorageHandle::enter(&mut provider, |storage| {
        bootstrap(&storage, pledge_cost());
        bootstrap_for(&storage, bob(), pledge_cost());
        let first_price = oracle_rate();
        let second_price = oracle_rate() + U256::from(100_000u64);
        let first = open_at(&storage, alice(), Placement::hour(&storage, 9, first_price));
        let second = open_at(&storage, bob(), Placement::hour(&storage, 9, second_price));

        let credis = CredisContract::new(storage.clone());
        let (first, second) = (
            credis.get_credis(first).unwrap(),
            credis.get_credis(second).unwrap(),
        );
        assert_eq!(first.call_group, second.call_group);
        assert_eq!(first.entry_price_minor, first_price);
        assert_eq!(second.entry_price_minor, second_price);
        // The first Credis sealed the call price of the sub-series.
        assert_eq!(first.call_price_minor, second.call_price_minor);
    });
    let opened = factory_events::<ICredisFactory::CredisSeriesOpened>(&provider);
    assert_eq!(opened.len(), 1);
}
