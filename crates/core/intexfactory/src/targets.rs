//! The registry of the target chains and the chains of each day.

use outbe_primitives::error::Result;
use outbe_primitives::storage::StorageHandle;
use outbe_system_common::time::EmissionDate;

use crate::errors::IntexFactoryError;
use crate::precompile::IIntexFactory;
use crate::schema::IntexFactoryContract;

pub const MAX_TARGET_CHAINS: usize = 16;

/// What a target chain gets: Series gets the series and their call notices, Auctions also
/// the auctions of Desis.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TargetMode {
    Off = 0,
    Series = 1,
    Auctions = 2,
}

impl TargetMode {
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Off),
            1 => Some(Self::Series),
            2 => Some(Self::Auctions),
            _ => None,
        }
    }
}

pub fn pack_target(chain_id: u32, mode: TargetMode) -> u64 {
    u64::from(chain_id) | (u64::from(mode as u8) << 32)
}

fn unpack_target(word: u64) -> (u32, TargetMode) {
    let mode = TargetMode::from_u8((word >> 32) as u8).unwrap_or(TargetMode::Off);
    (word as u32, mode)
}

/// The chains that are not Off, with their modes, in registry order.
pub fn target_chains(storage: &StorageHandle<'_>) -> Result<Vec<(u32, TargetMode)>> {
    let factory = IntexFactoryContract::new(storage.clone());
    Ok(factory
        .target_chains
        .read_all()?
        .into_iter()
        .map(unpack_target)
        .filter(|(_, mode)| *mode != TargetMode::Off)
        .collect())
}

/// The mode of `chain_id` in the registry; `None` for a chain the registry never had.
pub fn target_mode(storage: &StorageHandle<'_>, chain_id: u32) -> Result<Option<TargetMode>> {
    Ok(IntexFactoryContract::new(storage.clone())
        .target_chains
        .read_all()?
        .into_iter()
        .map(unpack_target)
        .find(|(chain, _)| *chain == chain_id)
        .map(|(_, mode)| mode))
}

/// Sets the mode of `chain_id` in place or appends a new chain; an Off chain stays until a new
/// chain needs its place. A chain that leaves Off gets the held series by sync.
pub fn set_target_chain(
    storage: &StorageHandle<'_>,
    chain_id: u32,
    mode: TargetMode,
) -> Result<()> {
    if chain_id == 0 {
        return Err(IntexFactoryError::InvalidTargetChain(chain_id).into());
    }
    let list = IntexFactoryContract::new(storage.clone()).target_chains;
    let words = list.read_all()?;
    let entry = (0u32..)
        .zip(&words)
        .find(|(_, word)| unpack_target(**word).0 == chain_id)
        .map(|(index, word)| (index, unpack_target(*word).1));
    let previous = match entry {
        Some((index, previous)) => {
            list.set(index, pack_target(chain_id, mode))?;
            previous
        }
        None if words.len() < MAX_TARGET_CHAINS => {
            list.push(pack_target(chain_id, mode))?;
            TargetMode::Off
        }
        None => return Err(IntexFactoryError::TooManyTargetChains.into()),
    };
    if mode == TargetMode::Off && previous != TargetMode::Off {
        crate::sync::stop(storage, chain_id)?;
    } else if mode != TargetMode::Off && previous == TargetMode::Off {
        crate::sync::start(storage, chain_id)?;
    }
    crate::runtime::emit_event(
        storage,
        IIntexFactory::IntexTargetChainModeSet {
            chainId: chain_id,
            mode: mode as u8,
        },
    )
}

/// Whether the registry has no room for a new chain.
pub fn is_full(storage: &StorageHandle<'_>) -> Result<bool> {
    let len = IntexFactoryContract::new(storage.clone())
        .target_chains
        .len()?;
    Ok(len as usize >= MAX_TARGET_CHAINS)
}

/// Removes a chain in Off from the registry; the last entry takes its place.
pub fn remove_off_target_chain(storage: &StorageHandle<'_>, chain_id: u32) -> Result<()> {
    let list = IntexFactoryContract::new(storage.clone()).target_chains;
    let words = list.read_all()?;
    let Some((index, _)) = (0u32..)
        .zip(&words)
        .find(|(_, word)| unpack_target(**word) == (chain_id, TargetMode::Off))
    else {
        return Err(IntexFactoryError::InvalidTargetChain(chain_id).into());
    };
    if let Some(&last) = words.last() {
        list.set(index, last)?;
    }
    list.pop()?;
    Ok(())
}

/// The chains in Off that the registry keeps.
pub fn off_target_chains(storage: &StorageHandle<'_>) -> Result<Vec<u32>> {
    Ok(IntexFactoryContract::new(storage.clone())
        .target_chains
        .read_all()?
        .into_iter()
        .map(unpack_target)
        .filter(|(_, mode)| *mode == TargetMode::Off)
        .map(|(chain_id, _)| chain_id)
        .collect())
}

/// The chains that get the series and their call notices.
pub fn series_target_chains(storage: &StorageHandle<'_>) -> Result<Vec<u32>> {
    Ok(target_chains(storage)?
        .into_iter()
        .map(|(chain_id, _)| chain_id)
        .collect())
}

/// The chains in Auctions.
pub fn auction_target_chains(storage: &StorageHandle<'_>) -> Result<Vec<u32>> {
    Ok(target_chains(storage)?
        .into_iter()
        .filter(|(_, mode)| *mode == TargetMode::Auctions)
        .map(|(chain_id, _)| chain_id)
        .collect())
}

/// Freezes the chains in Auctions as the chains of `day` and returns them.
pub fn freeze_day_targets(storage: &StorageHandle<'_>, day: EmissionDate) -> Result<Vec<u32>> {
    let chains = auction_target_chains(storage)?;
    let list = IntexFactoryContract::new(storage.clone())
        .day_targets
        .list(&day);
    list.clear()?;
    for chain_id in &chains {
        list.push(*chain_id)?;
    }
    Ok(chains)
}

/// The chains `day` started on; empty for a day that never started.
pub fn day_targets(storage: &StorageHandle<'_>, day: EmissionDate) -> Result<Vec<u32>> {
    IntexFactoryContract::new(storage.clone())
        .day_targets
        .list(&day)
        .read_all()
}
