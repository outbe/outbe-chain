//! Real reservation, payment, issue and cancel of a Credis, with stateful ERC-20 and vault
//! calls. The COEN of the CCA is the value of `createCredisReservation`. The collateral is
//! native COEN that a real PayNote proof moves from the pool to the Credis module.
use alloy_primitives::{Address, Bytes, U256};
use alloy_sol_types::{sol, SolCall};
use evm2::evm::{AccountInfo, CacheDB, EmptyDB};
use outbe_credisfactory::precompile::ICredisFactory;
use outbe_evm::test_support::{install_code, runtime_code, seed_storage, EvmWorld};
use outbe_oracle::{api::AddressPair, schema::OracleContract};
use outbe_paynote::api::{credis_collateral_context, withdraw_context};
use outbe_paynote::precompile::IPayNote;
use outbe_paynote::test_support::{deposit_call, spend_proof, Note};
use outbe_primitives::{
    chain::CHAIN_ID,
    storage::{StorageHandle, SubCallInput, SubCallOutput, SubCallStatus},
};
use outbe_system_common::addresses::{
    CCA_REGISTRY_ADDRESS, CREDIS_ADDRESS, CREDIS_FACTORY_ADDRESS, PAYNOTE_ADDRESS,
    VAULT_ROUTER_ADDRESS,
};
use outbe_vaultrouter::{
    precompile::IVaultRouter,
    test_support::{register_source, register_target},
    VaultRouterContract,
};

sol! {
    interface IFixture {
        function mint(address account, uint256 amount) external;
        function configure(uint256 mode) external;
        function setPosition(uint256 id) external;
        function approve(address spender, uint256 amount) external returns (bool);
        function balanceOf(address account) external view returns (uint256);
    }
}
/// The main account. It funds the note of the collateral.
const OWNER: Address = Address::new([0x11; 20]);
/// The CCA. It is also its own receiving account.
const CCA: Address = Address::new([0x22; 20]);
const ASSET: Address = Address::new([0x33; 20]);
/// The owner of the reservation and of the Credis.
const ACCOUNT: Address = Address::new([0x44; 20]);
const VAULT: Address = Address::new([0x55; 20]);
const OMNIBUS: Address = Address::new([0x66; 20]);
/// A payer that is not the owner.
const PAYER: Address = Address::new([0x77; 20]);
const AMOUNT: u64 = 2_000_000;
const NOW: u64 = 1_700_000_000;
/// COEN in USD, scale 1e6. The amount of 2 USD costs one COEN.
const PRICE: u64 = 2_000_000;
/// What the CCA sends above the COEN quantity.
const EXTRA: u64 = 5;

macro_rules! call {
    ($evm:expr, $caller:expr, $target:expr, $value:expr, $call:expr) => {{
        $evm.evm.state_mut().account(&$caller)?;
        $evm.run(
            $caller,
            SubCallInput {
                target: $target,
                value: $value,
                calldata: $call.abi_encode().into(),
                gas_limit: 10_000_000,
                is_static: false,
            },
        )?
    }};
}

struct PaymentObservation {
    credis_id: U256,
    credis_call: outbe_credis::precompile::ICredis::getCredisCall,
    before: Bytes,
    collateral: U256,
}

/// The note of the main account and the proofs that spend it. The deposit is the same in
/// each world, so one set of proofs serves all of them.
struct Collateral {
    note: Note,
    deposit: IPayNote::depositCall,
    /// Spends the collateral of reservation 1.
    proof: Bytes,
    /// Spends the same quantity for reservation 2.
    other_reservation: Bytes,
    /// Binds reservation 1 and its collateral, but spends one unit less.
    short: Bytes,
    /// Pays the collateral to the Credis module as a withdrawal.
    withdrawal: Bytes,
}

fn collateral() -> &'static Collateral {
    static COLLATERAL: std::sync::OnceLock<Collateral> = std::sync::OnceLock::new();
    COLLATERAL.get_or_init(|| {
        let (deposit, note) = deposit_call(CHAIN_ID, 17, Address::ZERO, note_amount());
        let mut tree = outbe_paynote::client::new_tree(CHAIN_ID).unwrap();
        tree.append(note.commitment).unwrap();
        let bound =
            |reservation: u64| credis_collateral_context(U256::from(reservation), coen()).unwrap();
        let prove = |context, amount| -> Bytes {
            spend_proof(CHAIN_ID, &tree, 0, &note, context, amount).into()
        };
        Collateral {
            proof: prove(bound(1), coen()),
            other_reservation: prove(bound(2), coen()),
            short: prove(bound(1), coen() - U256::ONE),
            withdrawal: prove(withdraw_context(CREDIS_ADDRESS).unwrap(), coen()),
            note,
            deposit,
        }
    })
}

/// The COEN quantity of the reservation: `AMOUNT * 10^24 / (10^6 * PRICE)`, one COEN.
fn coen() -> U256 {
    U256::from(10u64).pow(U256::from(18u64))
}

/// The main account holds a note of twice the collateral, so the issue leaves a change note.
fn note_amount() -> U256 {
    coen() + coen()
}

/// Each failure mode of the issue: 0 succeeds; 1 and 2 fail a token transfer; 5 brings a proof
/// for another reservation; 6 and 7 change the asset metadata; 8 issues after expiry; 10 brings
/// a proof that spends less than the collateral. Mode 0 runs with the payment in the escrow and
/// with the payment from the owner.
#[test]
fn issue_reverts_as_a_whole_at_each_fault() {
    let cases = [0, 1, 2, 5, 6, 7, 8, 10]
        .map(|failure| (failure, false))
        .into_iter()
        .chain([(0, true)]);
    for (failure, funded) in cases {
        let mut evm = world().expect("world fixture succeeds");
        reserve(&mut evm).expect("reservation fixture succeeds");
        if funded {
            fund(&mut evm).expect("payment fixture succeeds");
        }
        match failure {
            1 | 2 | 6 | 7 => fixture_call(
                &mut evm,
                OWNER,
                ASSET,
                IFixture::configureCall {
                    mode: U256::from(failure),
                },
            )
            .expect("configure fixture succeeds"),
            8 => {
                let mut block = *evm.evm.block();
                block.timestamp = U256::from(NOW + 901);
                evm.evm.set_block(block);
            }
            _ => {}
        }
        let notes = collateral();
        let proof = match failure {
            5 => &notes.other_reservation,
            10 => &notes.short,
            _ => &notes.proof,
        };
        if failure == 0 {
            assert_proof_serves_only_the_issue(&mut evm, funded).expect("relay fixture succeeds");
        }
        let out = issue(&mut evm, proof, failure == 0).expect("issue fixture succeeds");
        assert_issuance_state(&mut evm, failure == 0, funded)
            .expect("issue state fixture succeeds");
        reset_counterparties(&mut evm).expect("reset counterparties fixture succeeds");
        if failure == 0 {
            // The reservation is gone and the note is spent, so the same proof cannot issue twice.
            issue(&mut evm, proof, false).expect("replayed issue fixture succeeds");
            settle_successful_issuance(&mut evm, &out)
                .expect("settle successful issuance fixture succeeds");
        } else if failure != 8 {
            // A failed issue moved nothing and spent no note, so the same reservation issues on
            // retry.
            issue(&mut evm, &notes.proof, true).expect("retried issue fixture succeeds");
            assert_issuance_state(&mut evm, true, funded)
                .expect("retried issue state fixture succeeds");
        }
    }
}

/// A cancel returns the COEN to the CCA, the amount of the vault to the vault and the payment
/// to its payer. Until the expiry, only the CCA can cancel.
#[test]
fn cancel_returns_the_whole_escrow() -> eyre::Result<()> {
    let mut evm = world()?;
    reserve(&mut evm)?;
    fund(&mut evm)?;
    assert_eq!(
        token_balance(&mut evm, ASSET, CREDIS_FACTORY_ADDRESS)?,
        U256::from(2 * AMOUNT)
    );

    let cancel = ICredisFactory::cancelCredisReservationCall {
        credisReservationId: U256::ONE,
    };
    let refused = call!(
        evm,
        ACCOUNT,
        CREDIS_FACTORY_ADDRESS,
        U256::ZERO,
        cancel.clone()
    );
    assert!(!succeeded(&refused));
    let out = call!(evm, CCA, CREDIS_FACTORY_ADDRESS, U256::ZERO, cancel.clone());
    assert!(succeeded(&out), "{:?}", out.returndata);

    assert_eq!(native_balance(&mut evm, CCA), coen() + U256::from(EXTRA));
    assert_eq!(native_balance(&mut evm, CREDIS_FACTORY_ADDRESS), U256::ZERO);
    for (token, account, expected) in [
        (ASSET, CREDIS_FACTORY_ADDRESS, 0),
        (ASSET, PAYER, AMOUNT),
        (ASSET, VAULT, AMOUNT),
        // The shares of the router in the vault.
        (VAULT, VAULT_ROUTER_ADDRESS, AMOUNT),
    ] {
        assert_eq!(
            token_balance(&mut evm, token, account)?,
            U256::from(expected)
        );
    }
    assert!(reservation(&mut evm).asset.is_zero());
    // The reservation is gone: a second cancel and an issue find nothing.
    let again = call!(evm, CCA, CREDIS_FACTORY_ADDRESS, U256::ZERO, cancel);
    assert!(!succeeded(&again));
    issue(&mut evm, &collateral().proof, false)?;
    assert!(!note_is_spent(&mut evm));
    Ok(())
}

/// A world where the vault can give the amount, the oracle prices COEN in USD, and each
/// account holds what its step needs.
fn world() -> eyre::Result<EvmWorld> {
    let mut db = CacheDB::new(EmptyDB::default());
    let code = runtime_code(include_str!(
        "../../../testing/fixtures/evm/CredisIssuance.hex"
    ));
    for addr in [ASSET, VAULT] {
        install_code(&mut db, addr, &code);
    }
    for (account, balance) in [(OWNER, note_amount()), (CCA, coen() + U256::from(EXTRA))] {
        db.insert_account_info(
            &account,
            AccountInfo {
                balance,
                ..Default::default()
            },
        );
    }
    seed_storage(&mut db, NOW, OWNER, |storage| {
        seed_liquidity(storage.clone()).expect("seed liquidity fixture succeeds");
        seed_oracle(storage).expect("seed oracle fixture succeeds");
    });
    let mut evm =
        EvmWorld::new(db, std::sync::Arc::new(outbe_runtime::OutbeRuntime::new())).at(NOW);

    // The vault holds the amount, and the router holds the shares of the vault.
    for (token, account) in [
        (ASSET, VAULT),
        (VAULT, VAULT_ROUTER_ADDRESS),
        (ASSET, ACCOUNT),
        (ASSET, PAYER),
    ] {
        let amount = U256::from(AMOUNT);
        fixture_call(
            &mut evm,
            OWNER,
            token,
            IFixture::mintCall { account, amount },
        )?;
    }
    // A payer approves the factory for the payment. The router approves its vault, as the
    // registration of a vault does.
    for (owner, spender) in [
        (ACCOUNT, CREDIS_FACTORY_ADDRESS),
        (PAYER, CREDIS_FACTORY_ADDRESS),
        (VAULT_ROUTER_ADDRESS, VAULT),
    ] {
        let amount = U256::MAX;
        fixture_call(
            &mut evm,
            owner,
            ASSET,
            IFixture::approveCall { spender, amount },
        )?;
    }
    let deposit = call!(
        evm,
        OWNER,
        PAYNOTE_ADDRESS,
        note_amount(),
        collateral().deposit.clone()
    );
    assert!(succeeded(&deposit));
    Ok(evm)
}

fn seed_liquidity(storage: StorageHandle<'_>) -> eyre::Result<()> {
    storage.increase_balance(
        CCA_REGISTRY_ADDRESS,
        outbe_ccaregistry::constants::BOND_REQUIREMENT,
    )?;
    outbe_ccaregistry::runtime::bond(
        storage.clone(),
        CCA,
        outbe_ccaregistry::constants::BOND_REQUIREMENT,
        "CCA".into(),
    )?;
    let router = VaultRouterContract::new(storage.clone());
    router.asset_vault_set(ASSET).insert(VAULT)?;
    register_source(
        &storage,
        CREDIS_FACTORY_ADDRESS,
        IVaultRouter::StablecoinSource::CredisCostAmount,
    )?;
    register_target(
        &storage,
        CREDIS_FACTORY_ADDRESS,
        IVaultRouter::StablecoinTarget::Credis,
    )?;
    Ok(())
}

fn seed_oracle(storage: StorageHandle<'_>) -> eyre::Result<()> {
    let pair = AddressPair::new_coen_to(840);
    outbe_oracle::api::register_pair(storage.clone(), pair)?;
    outbe_oracle::test_support::seed_covered_trailing_window(
        &storage,
        pair,
        U256::from(PRICE),
        U256::ONE,
    )?;
    let oracle = OracleContract::new(storage.clone());
    oracle.policy_rate.write(&840, U256::from(43_000))?;
    oracle.policy_rate_published_at.write(&840, NOW)?;
    Ok(())
}

fn succeeded(out: &SubCallOutput) -> bool {
    matches!(out.status, SubCallStatus::Success)
}

/// The CCA makes reservation 1 for `ACCOUNT` with more value than the COEN quantity. The
/// factory keeps exactly the quantity and the amount of the vault.
fn reserve(evm: &mut EvmWorld) -> eyre::Result<()> {
    let create = ICredisFactory::createCredisReservationCall {
        owner: ACCOUNT,
        asset: ASSET,
        amountMinor: U256::from(AMOUNT),
        referenceCurrency: 840,
        ccaReceiver: CCA,
        omnibus: OMNIBUS,
    };
    // A value below the COEN quantity reverts and keeps nothing.
    let short = call!(
        evm,
        CCA,
        CREDIS_FACTORY_ADDRESS,
        coen() - U256::ONE,
        create.clone()
    );
    assert!(!succeeded(&short));
    assert_eq!(native_balance(evm, CCA), coen() + U256::from(EXTRA));
    assert_eq!(token_balance(evm, ASSET, VAULT)?, U256::from(AMOUNT));

    let out = call!(
        evm,
        CCA,
        CREDIS_FACTORY_ADDRESS,
        coen() + U256::from(EXTRA),
        create
    );
    assert!(succeeded(&out), "{:?}", out.returndata);
    assert_eq!(
        ICredisFactory::createCredisReservationCall::abi_decode_returns(&out.returndata)?,
        U256::ONE
    );
    // The rest of the value is back with the CCA.
    assert_eq!(native_balance(evm, CCA), U256::from(EXTRA));
    assert_eq!(native_balance(evm, CREDIS_FACTORY_ADDRESS), coen());
    assert_eq!(
        token_balance(evm, ASSET, CREDIS_FACTORY_ADDRESS)?,
        U256::from(AMOUNT)
    );
    assert_eq!(token_balance(evm, ASSET, VAULT)?, U256::ZERO);
    let held = reservation(evm);
    assert_eq!((held.owner, held.cca), (ACCOUNT, CCA));
    assert_eq!(held.collateralMinor, coen());
    assert_eq!(held.entryPriceMinor, U256::from(PRICE));
    assert_eq!(held.expiresAt, NOW + 900);
    assert!(held.payer.is_zero());
    Ok(())
}

/// `PAYER` pays the payment of reservation 1 into the escrow. One reservation takes one
/// payment.
fn fund(evm: &mut EvmWorld) -> eyre::Result<()> {
    let fund = ICredisFactory::fundCredisReservationCall {
        credisReservationId: U256::ONE,
    };
    let out = call!(evm, PAYER, CREDIS_FACTORY_ADDRESS, U256::ZERO, fund.clone());
    assert!(succeeded(&out), "{:?}", out.returndata);
    assert_eq!(reservation(evm).payer, PAYER);
    let again = call!(evm, ACCOUNT, CREDIS_FACTORY_ADDRESS, U256::ZERO, fund);
    assert!(!succeeded(&again));
    Ok(())
}

fn reservation(evm: &mut EvmWorld) -> ICredisFactory::CredisReservation {
    evm.view(
        OWNER,
        CREDIS_FACTORY_ADDRESS,
        ICredisFactory::getCredisReservationCall {
            credisReservationId: U256::ONE,
        },
    )
}

fn native_balance(evm: &mut EvmWorld, account: Address) -> U256 {
    evm.evm
        .state_mut()
        .account(&account)
        .map_or(U256::ZERO, |account| account.balance())
}

fn note_is_spent(evm: &mut EvmWorld) -> bool {
    let nullifier = outbe_zk::codec::field_to_b256(&collateral().note.nullifier).unwrap();
    evm.view(OWNER, PAYNOTE_ADDRESS, IPayNote::isSpentCall { nullifier })
}

/// A third party gets nothing from the proof of the issue: the pool refuses it as a
/// withdrawal and from any caller but CredisFactory. A withdrawal to the Credis module is
/// no collateral, so the factory refuses its proof.
fn assert_proof_serves_only_the_issue(evm: &mut EvmWorld, funded: bool) -> eyre::Result<()> {
    let notes = collateral();
    let withdraw = IPayNote::withdrawCall {
        proof: notes.proof.clone(),
        recipient: CREDIS_ADDRESS,
    };
    let redeem = IPayNote::redeemPayNoteCall {
        proof: notes.proof.clone(),
    };
    for refused in [
        call!(evm, CCA, PAYNOTE_ADDRESS, U256::ZERO, withdraw),
        call!(evm, CCA, PAYNOTE_ADDRESS, U256::ZERO, redeem),
    ] {
        assert!(!succeeded(&refused));
    }
    issue(evm, &notes.withdrawal, false)?;
    assert_issuance_state(evm, false, funded)
}

fn fixture_call(
    evm: &mut EvmWorld,
    caller: Address,
    target: Address,
    call: impl SolCall,
) -> eyre::Result<()> {
    let out = call!(evm, caller, target, U256::ZERO, call);
    assert!(succeeded(&out));
    Ok(())
}

fn reset_counterparties(evm: &mut EvmWorld) -> eyre::Result<()> {
    for target in [ASSET, VAULT] {
        call!(
            evm,
            OWNER,
            target,
            U256::ZERO,
            IFixture::configureCall { mode: U256::ZERO }
        );
    }

    Ok(())
}

fn issue(evm: &mut EvmWorld, proof: &Bytes, succeeds: bool) -> eyre::Result<SubCallOutput> {
    let issue = ICredisFactory::issueCredisCall {
        credisReservationId: U256::ONE,
        payNoteProof: proof.clone(),
    };
    // Only the owner that the reservation names can issue.
    let refused = call!(evm, CCA, CREDIS_FACTORY_ADDRESS, U256::ZERO, issue.clone());
    assert!(!succeeded(&refused));
    let out = call!(evm, ACCOUNT, CREDIS_FACTORY_ADDRESS, U256::ZERO, issue);
    assert_eq!(
        succeeded(&out),
        succeeds,
        "{:?} {}",
        out.status,
        String::from_utf8_lossy(&out.returndata)
    );

    Ok(out)
}

fn token_balance(evm: &mut EvmWorld, token: Address, account: Address) -> eyre::Result<U256> {
    let balance = call!(
        evm,
        OWNER,
        token,
        U256::ZERO,
        IFixture::balanceOfCall { account }
    );
    Ok(IFixture::balanceOfCall::abi_decode_returns(
        &balance.returndata,
    )?)
}

/// The four amounts of the issue. An issue that failed moved none of them.
fn assert_issuance_state(evm: &mut EvmWorld, issued: bool, funded: bool) -> eyre::Result<()> {
    let moved = |amount: u64| if issued { amount } else { 0 };
    // The escrow of an open reservation: the amount of the vault, and the payment if funded.
    let escrow = match (issued, funded) {
        (true, _) => 0,
        (false, true) => 2 * AMOUNT,
        (false, false) => AMOUNT,
    };
    // The payment comes from the escrow of a funded reservation, else from the owner.
    let (account, payer) = if funded {
        (AMOUNT, 0)
    } else {
        (AMOUNT - moved(AMOUNT), AMOUNT)
    };
    for (holder, expected) in [
        (ACCOUNT, account),
        (PAYER, payer),
        (CCA, moved(AMOUNT)),
        (OMNIBUS, moved(AMOUNT)),
        (CREDIS_FACTORY_ADDRESS, escrow),
        (VAULT_ROUTER_ADDRESS, 0),
        (VAULT, 0),
    ] {
        assert_eq!(
            token_balance(evm, ASSET, holder)?,
            U256::from(expected),
            "{holder}"
        );
    }
    let coen_moved = if issued { coen() } else { U256::ZERO };
    // The COEN of the CCA went from the escrow to the owner.
    assert_eq!(native_balance(evm, ACCOUNT), coen_moved);
    assert_eq!(
        native_balance(evm, CREDIS_FACTORY_ADDRESS),
        coen() - coen_moved
    );
    assert_eq!(reservation(evm).asset.is_zero(), issued);
    // The collateral left the pool for the Credis module, and the change stays in the pool.
    assert_eq!(native_balance(evm, CREDIS_ADDRESS), coen_moved);
    assert_eq!(
        native_balance(evm, PAYNOTE_ADDRESS),
        note_amount() - coen_moved
    );
    assert_eq!(note_is_spent(evm), issued);

    Ok(())
}

fn assert_payment_rollback(
    evm: &mut EvmWorld,
    mode: u64,
    observation: &PaymentObservation,
) -> eyre::Result<()> {
    let target = if mode == 3 { VAULT } else { ASSET };
    call!(
        evm,
        OWNER,
        target,
        U256::ZERO,
        IFixture::configureCall {
            mode: U256::from(mode)
        }
    );
    let logs = evm.logs().len();
    let payment = call!(
        evm,
        CCA,
        CREDIS_FACTORY_ADDRESS,
        U256::ZERO,
        ICredisFactory::settleCredisCall {
            credisId: observation.credis_id,
            asset: Address::ZERO,
            amountCapMinor: U256::from(1_000_000)
        }
    );
    assert!(!succeeded(&payment), "payment mode {mode} must roll back");
    if mode == 9 {
        assert!(
            String::from_utf8_lossy(&payment.returndata)
                .contains("outbe precompile reentrancy denied"),
            "{:?}",
            payment.returndata
        );
    }
    assert_eq!(evm.logs().len(), logs);
    assert_payment_credis_and_collateral_unchanged(evm, observation)?;
    assert_payment_token_balances(evm)?;
    call!(
        evm,
        OWNER,
        target,
        U256::ZERO,
        IFixture::configureCall { mode: U256::ZERO }
    );

    Ok(())
}

fn settle_successful_issuance(evm: &mut EvmWorld, out: &SubCallOutput) -> eyre::Result<()> {
    use outbe_credis::precompile::ICredis;
    let credis_id = ICredisFactory::issueCredisCall::abi_decode_returns(&out.returndata)?.credisId;
    call!(
        evm,
        OWNER,
        ASSET,
        U256::ZERO,
        IFixture::setPositionCall { id: credis_id }
    );
    call!(
        evm,
        CCA,
        ASSET,
        U256::ZERO,
        IFixture::approveCall {
            spender: VAULT_ROUTER_ADDRESS,
            amount: U256::MAX
        }
    );
    let credis_call = ICredis::getCredisCall {
        credisId: credis_id,
    };
    let before = call!(evm, OWNER, CREDIS_ADDRESS, U256::ZERO, credis_call.clone()).returndata;
    let collateral = native_balance(evm, CREDIS_ADDRESS);
    let owner_coen = native_balance(evm, ACCOUNT);
    let payment = PaymentObservation {
        credis_id,
        credis_call,
        before,
        collateral,
    };
    for mode in [1, 2, 3, 9] {
        assert_payment_rollback(evm, mode, &payment)?;
    }
    let paid = call!(
        evm,
        CCA,
        CREDIS_FACTORY_ADDRESS,
        U256::ZERO,
        ICredisFactory::settleCredisCall {
            credisId: credis_id,
            asset: Address::ZERO,
            amountCapMinor: U256::from(1_000_000)
        }
    );
    assert!(succeeded(&paid), "{:?}", paid.returndata);
    // Half of the amount is settled, so half of the collateral is free: the Credis module
    // sent it to the owner as native COEN. The payer got none of it.
    let half = coen() / U256::from(2);
    assert_eq!(native_balance(evm, CREDIS_ADDRESS), half);
    assert_eq!(native_balance(evm, ACCOUNT), owner_coen + half);

    Ok(())
}

fn assert_payment_credis_and_collateral_unchanged(
    evm: &mut EvmWorld,
    observation: &PaymentObservation,
) -> eyre::Result<()> {
    assert_eq!(
        call!(
            evm,
            OWNER,
            CREDIS_ADDRESS,
            U256::ZERO,
            observation.credis_call.clone()
        )
        .returndata,
        observation.before
    );
    assert_eq!(native_balance(evm, CREDIS_ADDRESS), observation.collateral);

    Ok(())
}

fn assert_payment_token_balances(evm: &mut EvmWorld) -> eyre::Result<()> {
    for (account, expected) in [
        (CCA, 2_000_000),
        (VAULT, 0),
        (VAULT_ROUTER_ADDRESS, 0),
        (CREDIS_FACTORY_ADDRESS, 0),
    ] {
        let balance = call!(
            evm,
            OWNER,
            ASSET,
            U256::ZERO,
            IFixture::balanceOfCall { account }
        );
        assert_eq!(
            IFixture::balanceOfCall::abi_decode_returns(&balance.returndata).unwrap(),
            U256::from(expected)
        );
    }

    Ok(())
}
