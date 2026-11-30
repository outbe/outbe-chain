//! Executes one Worldwide Day linked to a due EmissionDay: the Nods of the day already
//! hold their loads, and Metadosis splits its limit with their sum.

use alloy_primitives::U256;
use outbe_emission::EmissionDay;
use outbe_primitives::{block::BlockRuntimeContext, error::Result, storage::StorageHandle};
use outbe_system_common::metadosis_bindings::MetadosisStorageExt;
use outbe_system_common::time::WorldwideDay;

use crate::{
    constants::METADOSIS_FAILED_LOADS_ABOVE_LIMIT,
    limits::{allocate_day_metadosis_limit, set_desis_limit_of_day},
    precompile::IMetadosis,
    schema::MetadosisContract,
};

/// The nominal and the Gratis loads of the Nods of one Worldwide Day.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DayLoads {
    pub(crate) nominal_minor: U256,
    pub(crate) loads_minor: U256,
}

impl DayLoads {
    /// The loads the Nods of the day can take at most: 32% of the nominal, within `limit`.
    pub(crate) fn lysis_limit(&self, limit: U256) -> U256 {
        (self
            .nominal_minor
            .saturating_mul(U256::from(outbe_nod::constants::LOAD_RATE_PCT))
            / U256::from(100u8))
        .min(limit)
    }

    /// What Metadosis writes into the record of the day.
    pub(crate) fn amounts(
        &self,
        limit: U256,
        nods: U256,
        desis_limit: U256,
    ) -> outbe_emission::api::MetadosisAmounts {
        outbe_emission::api::MetadosisAmounts {
            nominal_amount: self.nominal_minor,
            lysis_limit: self.lysis_limit(limit),
            nods,
            desis_limit,
        }
    }
}

/// Reads the sums of the Nods of `wwd` in the enclave. A day with no Nod has none.
pub(crate) fn day_loads(storage: &StorageHandle<'_>, wwd: WorldwideDay) -> Result<DayLoads> {
    if wwd.value() == 0 {
        return Ok(DayLoads::default());
    }
    let totals = outbe_worldwideday::worldwide_day_totals(storage.clone(), wwd)?;
    if totals.nod_count == 0 {
        return Ok(DayLoads::default());
    }
    Ok(DayLoads {
        nominal_minor: outbe_nod::offers::read_worldwide_day_sum(
            storage,
            outbe_nod::offers::worldwide_day_nominal_scope(wwd),
            &totals.encrypted_nominal,
        )?,
        loads_minor: outbe_nod::offers::read_worldwide_day_sum(
            storage,
            outbe_nod::offers::worldwide_day_load_scope(wwd),
            &totals.encrypted_load,
        )?,
    })
}

fn record_completion(
    metadosis: &mut MetadosisContract<'_>,
    emission_day: &EmissionDay,
    loads: &DayLoads,
    desis_limit: U256,
) -> Result<()> {
    outbe_emission::api::record_metadosis_completed(
        metadosis.storage.clone(),
        emission_day.day,
        loads.amounts(
            emission_day.metadosis_limit_minor(),
            loads.loads_minor,
            desis_limit,
        ),
    )?;
    metadosis.emit(IMetadosis::MetadosisCompleted {
        emissionDay: emission_day.day,
        nominalAmountMinor: loads.nominal_minor,
    })
}

pub(crate) fn execute(
    metadosis: &mut MetadosisContract<'_>,
    ctx: &BlockRuntimeContext<'_>,
    emission_day: &EmissionDay,
) -> Result<()> {
    ctx.storage.require_metadosis_process_ready()?;
    let loads = day_loads(&ctx.storage, emission_day.wwd)?;
    let limit = emission_day.metadosis_limit_minor();
    if loads.loads_minor > limit {
        return crate::lifecycle::fail_metadosis(
            metadosis,
            emission_day.day,
            METADOSIS_FAILED_LOADS_ABOVE_LIMIT,
        );
    }
    let split = allocate_day_metadosis_limit(
        ctx.storage.clone(),
        limit,
        loads.loads_minor,
        loads.nominal_minor,
    )?;
    let desis_limit = set_desis_limit_of_day(ctx.storage.clone(), emission_day.day, &split)?;
    record_completion(metadosis, emission_day, &loads, desis_limit)
}
