use std::time::Instant;

use alloy_primitives::{Address, Bytes, B256, U256};
use alloy_sol_types::SolValue;
use alloy_sol_types::{sol, SolCall};
use outbe_credis::CredisContract;
use outbe_credisfactory::precompile::ICredisFactory;
use outbe_credisfactory::{CredisFactoryContract, CredisReservation};
use outbe_oracle::schema::OracleContract;
use outbe_primitives::storage::{
    gas::PRECOMPILE_BASE_GAS, hashmap::HashMapStorageProvider, StorageHandle,
};
use outbe_system_common::addresses::{CREDIS_ADDRESS, CREDIS_FACTORY_ADDRESS, PAYNOTE_ADDRESS};
use outbe_system_common::time::timestamp_to_date_key;
use outbe_system_common::units::{checked_protocol_to_native, SCALE_1E6_U256};

use super::support::{capture_execution, elapsed_ns};
use crate::{
    BenchmarkScenario, CalldataStats, CryptoMode, ExecutionClass, GasComponent, GasLedger,
    Observation, Profile, ScenarioMetadata,
};

const CHAIN_ID: u64 = 1;
const BLOCK_GAS_LIMIT: u64 = 30_000_000;
const CREATED_AT: u64 = 1_700_000_000;
const BLOCK_NUMBER: u64 = 42;
const ISSUANCE_ISO: u16 = 840;
/// Threshold anchor elected by the benchmarked `issueCredis`.
const REFERENCE_ISO: u16 = ISSUANCE_ISO;
const ALICE: Address = Address::repeat_byte(0xaa);
const CCA: Address = Address::repeat_byte(0xcc);
const ASSET: Address = Address::new([
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x08, 0x88,
]);

sol! {
    interface IERC20Metadata {
        function decimals() external view returns (uint8);
        function transfer(address to, uint256 amount) external returns (bool);
        function transferFrom(address from, address to, uint256 amount) external returns (bool);
    }
}

pub struct CredisScenario;

impl CredisScenario {
    #[must_use]
    pub const fn request() -> Self {
        Self
    }
}

pub struct PreparedCredis {
    provider: HashMapStorageProvider,
    reservation_id: U256,
}

fn pledge_stables() -> U256 {
    U256::from(2_000_000)
}

fn pledge_cost() -> U256 {
    SCALE_1E6_U256
}

fn wcoen_minor() -> U256 {
    checked_protocol_to_native(pledge_cost()).expect("benchmark WCOEN fits 18 decimals")
}

fn oracle_rate() -> U256 {
    U256::from(2) * SCALE_1E6_U256
}

fn iso_word(iso: u16) -> Bytes {
    let mut bytes = vec![0_u8; 32];
    bytes[30..].copy_from_slice(&iso.to_be_bytes());
    Bytes::from(bytes)
}

fn seed_world(storage: StorageHandle<'_>) -> Result<U256, String> {
    storage
        .increase_balance(
            outbe_system_common::addresses::CCA_REGISTRY_ADDRESS,
            outbe_ccaregistry::constants::BOND_REQUIREMENT,
        )
        .map_err(|error| error.to_string())?;
    outbe_ccaregistry::runtime::bond(
        storage.clone(),
        CCA,
        outbe_ccaregistry::constants::BOND_REQUIREMENT,
        "Test CCA".into(),
    )
    .map_err(|error| error.to_string())?;
    outbe_oracle::api::register_pair(storage.clone(), outbe_oracle::api::DAY_TYPE_PAIR)
        .map_err(|error| error.to_string())?;
    outbe_oracle::api::set_exchange_rate(
        storage.clone(),
        Address::ZERO,
        outbe_oracle::api::DAY_TYPE_PAIR,
        outbe_oracle::api::RateObservation {
            rate: oracle_rate(),
            block_number: 1,
            timestamp: CREATED_AT,
        },
    )
    .map_err(|error| error.to_string())?;
    let oracle = OracleContract::new(storage.clone());
    oracle
        .policy_rate
        .write(&ISSUANCE_ISO, U256::from(43_000))
        .map_err(|error| error.to_string())?;
    // A publication time marks the rate as closed.
    oracle
        .policy_rate_published_at
        .write(&ISSUANCE_ISO, 1)
        .map_err(|error| error.to_string())?;
    let reservation_day = timestamp_to_date_key(CREATED_AT);

    let contract = CredisFactoryContract::new(storage.clone());
    let profile = outbe_credis::config::read(&storage).map_err(|error| error.to_string())?;
    let reservation_id = U256::from(1);
    contract
        .reservations
        .create(&CredisReservation {
            id: reservation_id,
            asset: ASSET,
            amount_minor: pledge_stables(),
            owner: ALICE,
            cca: CCA,
            expires_at: CREATED_AT + 15 * 60,
            collateral_minor: wcoen_minor(),
            snapshot_id: U256::from(17),
            entry_price_minor: oracle_rate(),
            call_price_minor: outbe_credisfactory::rules::compute_call_price(
                oracle_rate(),
                profile.call_rate,
            )
            .map_err(|error| error.to_string())?,
            policy_rate: U256::from(43_000),
            issuance_currency: ISSUANCE_ISO,
            asset_decimals: 6,
            reference_currency: REFERENCE_ISO,
            series_id: outbe_core_common::series_id::SeriesId::for_pair(
                reservation_day,
                ISSUANCE_ISO,
                REFERENCE_ISO,
            )
            .expect("series id"),
            sub_series: outbe_credis::CredisContract::sub_series_of(CREATED_AT),
            call_start_day: outbe_system_common::time::first_full_day(CREATED_AT)
                .expect("date step"),
            call_window_seconds: profile.call_window_seconds,
            call_threshold_seconds: profile.call_threshold_seconds,
            call_notice_period_seconds: profile.call_notice_period_seconds,
            cca_receiver: CCA,
            omnibus: Address::repeat_byte(0x0b),
            payer: Address::ZERO,
        })
        .map_err(|error| error.to_string())?;
    Ok(reservation_id)
}

impl BenchmarkScenario for CredisScenario {
    type Prepared = PreparedCredis;

    fn metadata(&self) -> ScenarioMetadata {
        ScenarioMetadata::new(
            "credis/create/request/marginal",
            "Credis issue (collateral from a PayNote, marginal child calls)",
            ExecutionClass::UserTransaction,
            Profile::Single,
        )
        .with_crypto_mode(CryptoMode::None)
    }

    fn prepare(&self, _profile: Profile) -> Result<Self::Prepared, String> {
        let mut provider = HashMapStorageProvider::new(CHAIN_ID);
        provider.set_timestamp(U256::from(CREATED_AT));
        provider.set_block_number(BLOCK_NUMBER);
        provider.enable_sub_call_stub();
        provider.stub_sub_call_at(ASSET, iso_word(ISSUANCE_ISO));
        // The transfers of the payment and of the amount of the vault succeed.
        for selector in [
            IERC20Metadata::transferCall::SELECTOR,
            IERC20Metadata::transferFromCall::SELECTOR,
        ] {
            provider.stub_sub_call_at_selector(ASSET, selector, iso_word(1));
        }
        provider.stub_sub_call_at_selector(
            ASSET,
            IERC20Metadata::decimalsCall::SELECTOR,
            iso_word(6),
        );
        let reservation_id = StorageHandle::enter(&mut provider, seed_world)?;
        // The PayNote spend is a child call, as the vault and token calls are. The stub
        // answers as the pool does for a proof that binds this reservation, and the
        // collateral it would move is in the Credis module from the start.
        let context = outbe_paynote::api::credis_collateral_context(reservation_id, wcoen_minor())
            .map_err(|error| error.to_string())?;
        provider.stub_sub_call_at(
            PAYNOTE_ADDRESS,
            (
                Address::ZERO,
                wcoen_minor(),
                context,
                B256::repeat_byte(0x01),
            )
                .abi_encode()
                .into(),
        );
        provider.set_balance(CREDIS_ADDRESS, wcoen_minor());
        // The escrow holds the COEN of the CCA.
        provider.set_balance(CREDIS_FACTORY_ADDRESS, wcoen_minor());
        Ok(PreparedCredis {
            provider,
            reservation_id,
        })
    }

    fn run_once(&self, prepared: &Self::Prepared) -> Result<Observation, String> {
        let mut provider = prepared.provider.clone();
        provider.set_gas_limit(BLOCK_GAS_LIMIT);
        provider.enable_production_storage_gas_metering();
        provider.enable_storage_trace();
        let event_offset = provider.get_ordered_events().len();
        let calldata = ICredisFactory::issueCredisCall {
            credisReservationId: prepared.reservation_id,
            payNoteProof: Bytes::new(),
        }
        .abi_encode();

        let started = Instant::now();
        let output = StorageHandle::enter(&mut provider, |storage| {
            outbe_credisfactory::precompile::dispatch(storage, &calldata, ALICE, U256::ZERO)
                .map_err(|error| error.to_string())
        })?;
        let latency_ns = elapsed_ns(started);
        let decoded = ICredisFactory::issueCredisCall::abi_decode_returns(&output)
            .map_err(|error| error.to_string())?;
        let runtime_gas = StorageHandle::enter(&mut provider, |storage| {
            storage.gas_used().map_err(|error| error.to_string())
        })?;
        let captured = capture_execution(
            &provider,
            event_offset,
            GasLedger::UserTransaction,
            runtime_gas,
            "credis_factory",
        )?;

        let record = StorageHandle::enter(&mut provider, |storage| {
            CredisContract::new(storage)
                .get_credis(decoded.credisId)
                .map_err(|error| error.to_string())
        })?;
        if record.owner != ALICE
            || record.outstanding_collateral_minor != wcoen_minor()
            || decoded.amountMinor != pledge_stables()
        {
            return Err("Credis request postcondition does not match the reservation".to_owned());
        }

        let calldata_stats = CalldataStats::ethereum(&calldata);
        let mut gas_components = vec![
            GasComponent::new(
                GasLedger::UserTransaction,
                "transaction.base",
                calldata_stats.transaction_base_gas,
                1,
            ),
            GasComponent::new(
                GasLedger::UserTransaction,
                "calldata.zero_bytes",
                calldata_stats.zero_byte_gas,
                calldata_stats.zero_bytes,
            ),
            GasComponent::new(
                GasLedger::UserTransaction,
                "calldata.nonzero_bytes",
                calldata_stats.nonzero_byte_gas,
                calldata_stats.nonzero_bytes,
            ),
            GasComponent::new(
                GasLedger::UserTransaction,
                "precompile.configured_base",
                PRECOMPILE_BASE_GAS,
                1,
            ),
        ];
        gas_components.extend(captured.gas_components);
        let total_gas = calldata_stats
            .intrinsic_gas()
            .saturating_add(PRECOMPILE_BASE_GAS)
            .saturating_add(captured.gas_total);
        let mut observation =
            Observation::new([(GasLedger::UserTransaction, total_gas)], gas_components)
                .with_total_latency(latency_ns)
                .with_latency("chain.credis.request_marginal", latency_ns)
                .with_calldata(calldata_stats)
                .with_postcondition("credis.created", "true")
                .with_postcondition("credis.collateral_recorded", "true")
                .with_postcondition("credis.child_frame_gas_included", "false")
                .with_postcondition("credis.credis_id", decoded.credisId.to_string());
        observation.storage = captured.storage;
        observation.events = captured.events;
        Ok(observation)
    }
}
