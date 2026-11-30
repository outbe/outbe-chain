//! Seed `genesis.json` with precompile storage entries for `outbe-chain`.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Map, Value};

use crate::error::GenesisError;
use crate::inputs::SeedOptions;
use crate::network::SEED_SECTIONS;
use crate::seed_alloc::{
    seed_external_contracts, seed_protocol_constants, validate_stablecoin_namespace_alloc,
};
use crate::seed_codec::{
    parse_header_timestamp, seed_profile_selector, StorageBuilder, ALL_PRECOMPILE_ADDRESSES,
    CREDIS_ADDRESS, CREDIS_PROFILE_SLOT, GEM_ADDRESS, GEM_PROFILE_SLOT, INTEX_ADDRESS,
    INTEX_FACTORY_ADDRESS, INTEX_PROFILE_SLOT, MARKER_CODE, NOD_ADDRESS, NOD_PROFILE_SLOT,
};
use crate::seed_economy::{merge_storage_into_alloc, seed_coen, seed_economic_state};
use crate::seed_intex::seed_intex_targets;
use crate::seed_system::seed_system_state;
use crate::seed_validators::seed_founders;

const PROFILE_SELECTOR_TARGETS: &[(&str, &str, u64, &str)] = &[
    ("intex_profile", INTEX_ADDRESS, INTEX_PROFILE_SLOT, "Intex"),
    ("gem_profile", GEM_ADDRESS, GEM_PROFILE_SLOT, "Gem"),
    ("nod_profile", NOD_ADDRESS, NOD_PROFILE_SLOT, "Nod"),
    (
        "credis_profile",
        CREDIS_ADDRESS,
        CREDIS_PROFILE_SLOT,
        "Credis",
    ),
];

/// Compute every derived value a genesis needs and write it into `genesis`.
pub fn apply_seed(
    genesis: &mut Value,
    seed: &Value,
    validators: Option<&[Value]>,
    options: Option<&SeedOptions>,
) -> Result<Value, GenesisError> {
    let default_options = SeedOptions::default();
    let options = options.unwrap_or(&default_options);
    seed_protocol_constants(genesis, seed)?;

    let validators = validators.unwrap_or(&[]);

    validate_seed_keys(seed)?;

    {
        let alloc = ensure_object_field(genesis, "alloc")?;
        validate_stablecoin_namespace_alloc(alloc, false)?;
        ensure_precompile_markers(alloc);
    }

    if let Some(balances) = seed.get("balance").and_then(Value::as_object) {
        let alloc = ensure_object_field(genesis, "alloc")?;
        seed_coen(alloc, balances)?;
        println!("  balance: {} entries", balances.len());
    }

    if !validators.is_empty() {
        let genesis_snapshot = genesis.clone();
        let alloc = ensure_object_field(genesis, "alloc")?;
        seed_founders(&genesis_snapshot, seed, validators, alloc)?;
    }

    {
        let mut genesis_snapshot = genesis.clone();
        {
            let alloc = ensure_object_field(genesis, "alloc")?;
            seed_system_state(&mut genesis_snapshot, seed, alloc)?;
        }
        if let Some(cfg) = genesis_snapshot.get("config").cloned() {
            if let Some(obj) = genesis.as_object_mut() {
                obj.insert("config".to_owned(), cfg);
            }
        }
        let genesis_timestamp = genesis
            .get("timestamp")
            .map(|_| parse_header_timestamp(genesis))
            .transpose()?;
        let own_chain_id = genesis.pointer("/config/chainId").and_then(Value::as_u64);
        let alloc = ensure_object_field(genesis, "alloc")?;
        seed_economic_state(seed, genesis_timestamp, alloc)?;
        if let Some(intex) = seed.get("intex") {
            let own_chain_id = own_chain_id
                .ok_or_else(|| GenesisError::validation("intex needs a numeric config.chainId"))?;
            let mut targets = StorageBuilder::new();
            seed_intex_targets(&mut targets, intex, own_chain_id)?;
            merge_storage_into_alloc(alloc, INTEX_FACTORY_ADDRESS, &targets)?;
        }
        let contracts_path = options.contracts_dir.as_deref().map(Path::new);
        seed_contract_alloc(alloc, seed, contracts_path)?;
    }

    sort_json_value(genesis);
    Ok(genesis.clone())
}

fn sort_json_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = std::mem::take(map).into_iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.cmp(b));
            for (k, mut v) in entries {
                sort_json_value(&mut v);
                map.insert(k, v);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                sort_json_value(item);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn validate_seed_keys(seed: &Value) -> Result<(), GenesisError> {
    let Some(seed_obj) = seed.as_object() else {
        return Err(GenesisError::validation("seed must be a mapping"));
    };

    for unsupported_key in ["gratis_balances", "promis_balances", "gems"] {
        if seed_obj.contains_key(unsupported_key) {
            return Err(GenesisError::validation(format!(
                "{unsupported_key} is no longer supported at genesis: issue the Gem at \
                 runtime and mine Gem -> Promis; Gratis comes from mining NODs"
            )));
        }
    }
    if seed_obj.contains_key("intex_factory") {
        return Err(GenesisError::validation(
            "intex_factory was renamed to intex_profile",
        ));
    }
    if seed_obj
        .get("hyperlane_controller")
        .and_then(Value::as_object)
        .is_some_and(|hc| hc.contains_key("admin"))
    {
        return Err(GenesisError::validation(
            "hyperlane_controller.admin was renamed to hyperlane_controller.deployer",
        ));
    }

    let mut allowed: BTreeSet<&str> = SEED_SECTIONS.iter().copied().collect();
    allowed.insert("hyperlane_controller");
    let mut unknown: Vec<&str> = seed_obj
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed.contains(key))
        .collect();
    unknown.sort_unstable();
    if !unknown.is_empty() {
        let allowed_vec: Vec<&str> = allowed.into_iter().collect();
        return Err(GenesisError::validation(format!(
            "unknown key(s): {}; allowed: {}",
            unknown.join(", "),
            allowed_vec.join(", ")
        )));
    }
    Ok(())
}

fn ensure_precompile_markers(alloc: &mut Map<String, Value>) {
    for addr in ALL_PRECOMPILE_ADDRESSES {
        let entry = alloc
            .entry(addr.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(entry_obj) = entry.as_object_mut() {
            entry_obj.insert("code".to_owned(), Value::String(MARKER_CODE.to_owned()));
            entry_obj
                .entry("balance".to_owned())
                .or_insert_with(|| Value::String("0x0".to_owned()));
        }
    }
}

/// Seed profile selectors, external contracts, and default zero balances into `alloc`.
pub fn seed_contract_alloc(
    alloc: &mut Map<String, Value>,
    seed: &Value,
    contracts_dir: Option<&Path>,
) -> Result<(), GenesisError> {
    for &(section, address, slot, label) in PROFILE_SELECTOR_TARGETS {
        let Some(cfg) = seed.get(section) else {
            continue;
        };
        let mut profile_storage = StorageBuilder::new();
        seed_profile_selector(&mut profile_storage, cfg, section, slot)?;
        if !profile_storage.entries.is_empty() {
            let count = profile_storage.entries.len();
            merge_storage_into_alloc(alloc, address, &profile_storage)?;
            if let Some(entry_obj) = alloc.get_mut(address).and_then(Value::as_object_mut) {
                entry_obj
                    .entry("code".to_owned())
                    .or_insert_with(|| Value::String(MARKER_CODE.to_owned()));
            }
            println!("  {label}: {count} storage entries");
        }
    }

    if let Some(contracts) = seed.get("contracts") {
        let Some(dir) = contracts_dir else {
            return Err(GenesisError::validation(
                "contracts_dir is required to seed `contracts`",
            ));
        };
        let Some(contracts_list) = contracts.as_array() else {
            return Err(GenesisError::validation("contracts must be a list"));
        };
        seed_external_contracts(alloc, contracts_list, dir)?;
    }

    for account in alloc.values_mut() {
        if let Some(account_obj) = account.as_object_mut() {
            account_obj
                .entry("balance".to_owned())
                .or_insert_with(|| Value::String("0x0".to_owned()));
        }
    }

    validate_stablecoin_namespace_alloc(alloc, true)
}

fn ensure_object_field<'a>(
    root: &'a mut Value,
    key: &str,
) -> Result<&'a mut Map<String, Value>, GenesisError> {
    let Some(root_obj) = root.as_object_mut() else {
        return Err(GenesisError::validation("genesis must be a JSON object"));
    };
    let field = root_obj
        .entry(key.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    field
        .as_object_mut()
        .ok_or_else(|| GenesisError::validation(format!("{key} must be a JSON object")))
}
