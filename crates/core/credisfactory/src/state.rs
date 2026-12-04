//! Storage CRUD of the Credis reservations.

use alloy_primitives::U256;
use outbe_primitives::error::Result;

use crate::errors::CredisFactoryError;
use crate::schema::{CredisFactoryContract, CredisReservation};

impl CredisFactoryContract<'_> {
    /// The id of the next reservation: the counter grows by one.
    pub fn next_reservation_id(&self) -> Result<U256> {
        let id = self
            .reservation_nonce
            .read()?
            .checked_add(U256::ONE)
            .ok_or(CredisFactoryError::CredisReservationIdOverflow)?;
        self.reservation_nonce.write(id)?;
        Ok(id)
    }

    /// The reservation `id`. An unknown id fails.
    pub fn reservation(&self, id: U256) -> Result<CredisReservation> {
        self.reservations
            .get(id)?
            .ok_or_else(|| CredisFactoryError::CredisReservationNotFound.into())
    }
}
