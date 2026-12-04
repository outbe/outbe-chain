use outbe_core_common::nft_card::{self, Card, Trait, AMOUNT_PRECISION, PRICE_PRECISION};
use outbe_primitives::error::Result;
use outbe_system_common::units::UNITS_PER_PROTOCOL_MINOR;

use crate::constants::{TOKEN_DESCRIPTION, TOKEN_NAME};
use crate::runtime::{effective_state, outcome, settlement_deadline};
use crate::schema::{CredisContract, CredisState, CredisView};

/// The Credis's `tokenURI` at block time `now`. It evaluates accrued fee at `now`.
pub(crate) fn token_uri(record: &CredisView, now: u64) -> Result<String> {
    let effective = effective_state(record, now)?;
    let outcome = outcome(record, now)?;
    let state = match effective {
        CredisState::Issued => nft_card::ISSUED,
        CredisState::Called => nft_card::CALLED,
        CredisState::Settled => nft_card::SETTLED,
        CredisState::Forfeited => nft_card::FORFEITED,
    };
    let accrued_fee = CredisContract::accrued_fee(record, now)?;

    let mut rows = vec![
        (
            "Amount",
            nft_card::amount_grouped(record.amount_minor, AMOUNT_PRECISION),
        ),
        (
            "Outstanding",
            nft_card::amount_grouped(outcome.outstanding_amount_minor, AMOUNT_PRECISION),
        ),
        (
            "Accrued Fee",
            nft_card::amount_grouped(accrued_fee, AMOUNT_PRECISION),
        ),
        (
            "Entry Price",
            nft_card::amount_grouped(record.entry_price_minor, PRICE_PRECISION),
        ),
        (
            "Call Price",
            nft_card::amount_grouped(record.call_price_minor, PRICE_PRECISION),
        ),
    ];
    let mut traits = vec![
        Trait::text("State", state.label),
        Trait::text(
            "Series",
            format!("{}-{}", record.series_id, record.sub_series),
        ),
        Trait::amount("Amount", record.amount_minor, AMOUNT_PRECISION),
        Trait::amount(
            "Outstanding",
            outcome.outstanding_amount_minor,
            AMOUNT_PRECISION,
        ),
        Trait::amount("Accrued Fee", accrued_fee, AMOUNT_PRECISION),
        Trait::amount("Entry Price", record.entry_price_minor, PRICE_PRECISION),
        Trait::amount("Call Price", record.call_price_minor, PRICE_PRECISION),
        Trait::amount("Policy Rate", record.policy_rate, PRICE_PRECISION),
        // The card shows amounts at scale 1e6, and the collateral is native COEN.
        Trait::amount(
            "Collateral",
            record.collateral_minor / UNITS_PER_PROTOCOL_MINOR,
            AMOUNT_PRECISION,
        ),
        Trait::amount(
            "Collateral Locked",
            outcome.outstanding_collateral_minor / UNITS_PER_PROTOCOL_MINOR,
            AMOUNT_PRECISION,
        ),
        Trait::currency("Issuance Currency", record.issuance_currency),
        Trait::currency("Reference Currency", record.reference_currency),
        Trait::text("Asset", record.asset.to_string()),
        Trait::text("CCA", record.cca.to_string()),
        Trait::date("Issued At", record.issued_at),
    ];
    if record.called_at != 0 && matches!(effective, CredisState::Called | CredisState::Forfeited) {
        let deadline = settlement_deadline(record);
        rows.push(("Settlement Deadline", nft_card::timestamp_utc(deadline)));
        traits.push(Trait::date("Called At", record.called_at));
        traits.push(Trait::date("Settlement Deadline", deadline));
    }

    let id = nft_card::short_id(record.credis_id);
    let title = TOKEN_NAME.to_ascii_uppercase();
    let card = Card {
        title: &title,
        subtitle: &id,
        state,
        rows,
    };
    Ok(nft_card::token_uri(
        &format!("{TOKEN_NAME} {id}"),
        TOKEN_DESCRIPTION,
        &card,
        &traits,
    ))
}
