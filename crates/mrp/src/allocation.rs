use bomcad_erp_core::{ErpError, ErpResult, allocation::Weights};
use rust_decimal::Decimal;

pub(crate) fn split_qty_by_weights(total: Decimal, weights: &[Decimal]) -> ErpResult<Vec<Decimal>> {
    // An alternative group without probabilities uses the first priority.
    if weights.iter().all(Decimal::is_zero) {
        let mut shares = vec![Decimal::ZERO; weights.len()];
        let first = shares.first_mut().ok_or_else(|| {
            ErpError::Validation("cannot split a requirement without recipients".into())
        })?;
        *first = total.max(Decimal::ZERO).normalize();
        return Ok(shares);
    }
    Weights::new(weights)?.split_quantity(total)
}
