//! Core `submitSU` and `multicall` settlement execution for `SpendingUnitV2`.

use alloy_primitives::{Address, Bytes, B256, U256};
use alloy_sol_types::SolCall;
use outbe_enclaveregistry::verify_ed25519_strict;
use outbe_fsepochregistry::{verify_eip2537_min_sig, EIP2537_G1_LEN};
use outbe_primitives::error::Result;

use crate::errors::SpendingUnitV2Error;
use crate::precompile::ISpendingUnitV2;
use crate::runtime::{
    require_canonical, seal_id, settlement_id, settlement_message, BN254_FR_MODULUS, HANDLE_PREFIX,
    MAX_SEALS, ONE_ETHER_ATTO, POOL_AFTER_DAY_SLACK, POOL_RETENTION_DAYS, SETTLE_SIG_LEN,
};
use crate::schema::{SpendingUnitV2Contract, SpendingUnitV2RecordEntryExt};
use crate::worldwide_day::{day_number, today_utc_plus_14};

impl SpendingUnitV2Contract<'_> {
    fn validate_mint_inputs(
        &self,
        mint: &ISpendingUnitV2::Mint,
        batch: &ISpendingUnitV2::Batch,
        seals: &[ISpendingUnitV2::Seal],
    ) -> Result<()> {
        if batch.settleSig.len() != SETTLE_SIG_LEN || seals.is_empty() || seals.len() > MAX_SEALS {
            return Err(SpendingUnitV2Error::MalformedInput.into());
        }
        if self.committed.read(&mint.suId)? {
            return Err(SpendingUnitV2Error::AlreadyExists.into());
        }
        if mint.currency == 0 {
            return Err(SpendingUnitV2Error::InvalidCurrency.into());
        }
        if (mint.amountBase == 0 && mint.amountAtto == 0) || mint.amountAtto >= ONE_ETHER_ATTO {
            return Err(SpendingUnitV2Error::InvalidAmount.into());
        }
        if mint.derivedOwner == B256::ZERO {
            return Err(SpendingUnitV2Error::InvalidDerivedOwner.into());
        }
        require_canonical(mint.derivedOwner)?;
        require_canonical(B256::from(mint.suId))
    }

    fn verify_all_seals(
        &self,
        caller: Address,
        batch: &ISpendingUnitV2::Batch,
        seals: &[ISpendingUnitV2::Seal],
    ) -> Result<Vec<B256>> {
        let batch_day =
            day_number(batch.worldwideDay).ok_or(SpendingUnitV2Error::MalformedInput)?;
        let today = today_utc_plus_14(self.storage.now_secs()?);
        let mut seal_ids = Vec::with_capacity(seals.len());
        let mut total_count: u128 = 0;
        let mut total_fold = U256::ZERO;

        for (i, seal) in seals.iter().enumerate() {
            if seal.handleSig.len() != EIP2537_G1_LEN
                || (i > 0 && seal.poolEpoch <= seals[i - 1].poolEpoch)
            {
                return Err(SpendingUnitV2Error::MalformedInput.into());
            }
            let sid = self.verify_pool(caller, batch, batch_day, today, seal)?;
            seal_ids.push(sid);
            total_count += u128::from(seal.count);
            total_fold = total_fold.add_mod(U256::from_be_bytes(seal.fFold.0), BN254_FR_MODULUS);
        }

        if total_count != u128::from(batch.count) || B256::from(total_fold) != batch.fFold {
            return Err(SpendingUnitV2Error::BatchTotalsMismatch.into());
        }
        Ok(seal_ids)
    }

    fn verify_pool(
        &self,
        caller: Address,
        batch: &ISpendingUnitV2::Batch,
        batch_day: u64,
        today: u64,
        seal: &ISpendingUnitV2::Seal,
    ) -> Result<B256> {
        let epoch_key = self.fetch_epoch_key(seal.poolEpoch)?;
        let pool_start = day_number(u64::from(epoch_key.start_wwd))
            .ok_or(SpendingUnitV2Error::MalformedInput)?;
        if today > pool_start.saturating_add(POOL_RETENTION_DAYS) {
            return Err(SpendingUnitV2Error::PoolEpochRetired {
                pool_epoch: seal.poolEpoch,
            }
            .into());
        }
        if pool_start > batch_day.saturating_add(POOL_AFTER_DAY_SLACK) {
            return Err(SpendingUnitV2Error::PoolEpochAfterDay {
                pool_epoch: seal.poolEpoch,
                worldwide_day: batch.worldwideDay,
            }
            .into());
        }

        let sid = seal_id(
            batch.ctx,
            batch.sequence,
            seal.poolEpoch,
            seal.count,
            seal.fFold,
        );
        let mut msg = Vec::with_capacity(HANDLE_PREFIX.len() + 20 + 32 + 4 + 32 + 8 + 32 + 4);
        msg.extend_from_slice(HANDLE_PREFIX);
        msg.extend_from_slice(caller.as_slice());
        msg.extend_from_slice(batch.ctx.as_slice());
        msg.extend_from_slice(&32u32.to_le_bytes());
        msg.extend_from_slice(sid.as_slice());
        msg.extend_from_slice(&seal.count.to_le_bytes());
        msg.extend_from_slice(seal.fFold.as_slice());
        msg.extend_from_slice(&seal.poolEpoch.to_le_bytes());

        if !verify_eip2537_min_sig(
            &epoch_key.pk_att,
            &msg,
            seal.handleSig.as_ref(),
            &epoch_key.dst,
        ) {
            return Err(SpendingUnitV2Error::HandleSignatureInvalid {
                pool_epoch: seal.poolEpoch,
            }
            .into());
        }
        Ok(sid)
    }

    fn record_settlement(
        &mut self,
        caller: Address,
        mint: &ISpendingUnitV2::Mint,
        batch: &ISpendingUnitV2::Batch,
        seals: &[ISpendingUnitV2::Seal],
        seal_ids: &[B256],
    ) -> Result<()> {
        let settled = self.settlements.read(&batch.ctx)?;
        if settled != B256::ZERO {
            return Err(SpendingUnitV2Error::AlreadySettled {
                ctx: batch.ctx,
                settled_id: settled,
            }
            .into());
        }
        if mint.suId.is_zero() {
            return Err(SpendingUnitV2Error::InvalidTokenId.into());
        }
        let sid_batch = settlement_id(batch.ctx, batch.sequence);
        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            self.settlements.write(&batch.ctx, sid_batch)?;
            self.committed.write(&mint.suId, true)?;
            let next_total = self.total_committed.read()?.wrapping_add(U256::from(1u64));
            self.total_committed.write(next_total)?;

            let entry = self.entities.entry(mint.suId);
            entry.stored_su_id().write(mint.suId)?;
            entry.derived_owner().write(mint.derivedOwner)?;
            entry.attester_address().write(caller)?;
            entry.referrer_address().write(mint.referrerAddress)?;
            entry.currency().write(mint.currency)?;
            entry.worldwide_day().write(batch.worldwideDay)?;
            entry.amount_base().write(mint.amountBase)?;
            entry.amount_atto().write(mint.amountAtto)?;
            entry.ctx().write(batch.ctx)?;
            entry.seal_id().write(sid_batch)?;

            self.emit(ISpendingUnitV2::SUCreated {
                suId: mint.suId,
                ctx: batch.ctx,
                settlementId: sid_batch,
                attester: caller,
                derivedOwner: mint.derivedOwner,
                worldwideDay: batch.worldwideDay,
                currency: mint.currency,
                amountBase: mint.amountBase,
                amountAtto: mint.amountAtto,
            })?;
            for (seal, sid) in seals.iter().zip(seal_ids.iter()) {
                self.emit(ISpendingUnitV2::SealSettled {
                    ctx: batch.ctx,
                    sealId: *sid,
                    poolEpoch: seal.poolEpoch,
                })?;
            }
            Ok(())
        })
    }

    /// Settles one sealed batch into one SpendingUnitV2.
    pub fn submit_su(
        &mut self,
        caller: Address,
        mint: &ISpendingUnitV2::Mint,
        batch: &ISpendingUnitV2::Batch,
        seals: &[ISpendingUnitV2::Seal],
    ) -> Result<()> {
        self.check_permitted_attester(caller)?;
        if self.paused.read()? {
            return Err(SpendingUnitV2Error::EnforcedPause.into());
        }
        self.validate_mint_inputs(mint, batch, seals)?;

        let rm_digest =
            self.check_enclave_and_rm_digest(mint.enclavePk, caller, mint.providerId)?;
        let seal_ids = self.verify_all_seals(caller, batch, seals)?;

        let msg = settlement_message(mint, batch, rm_digest)?;
        if !verify_ed25519_strict(mint.enclavePk, batch.settleSig.as_ref(), &msg) {
            return Err(SpendingUnitV2Error::SettlementSignatureInvalid {
                enclave_pk: mint.enclavePk,
            }
            .into());
        }

        self.record_settlement(caller, mint, batch, seals, &seal_ids)
    }

    /// Executes a batch of encoded `submitSU` calls atomically.
    pub fn multicall(&mut self, caller: Address, calls: &[Bytes]) -> Result<Vec<Bytes>> {
        for (i, item) in calls.iter().enumerate() {
            if item.len() < 4 || item[..4] != ISpendingUnitV2::submitSUCall::SELECTOR {
                return Err(SpendingUnitV2Error::MulticallMethodNotAllowed {
                    index: U256::from(i),
                }
                .into());
            }
        }
        let storage = self.storage.clone();
        storage.with_checkpoint(|| {
            let mut results = Vec::with_capacity(calls.len());
            for item in calls {
                let decoded = ISpendingUnitV2::submitSUCall::abi_decode(item.as_ref())
                    .map_err(|_| SpendingUnitV2Error::MalformedInput)?;
                self.submit_su(caller, &decoded.mint, &decoded.batch, &decoded.seals)?;
                results.push(Bytes::new());
            }
            Ok(results)
        })
    }
}
