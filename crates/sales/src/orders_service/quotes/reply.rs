//! A reply refers to one offer, including the terms in force when the buyer saw it.
use super::*;
use bomcad_erp_core::Currency;
use bomcad_master::CompanyRecord;
use sha2::{Digest, Sha256};

struct Customer {
    name: String,
    days: u16,
}

pub(super) struct Terms {
    seller: String,
    currency: Currency,
    buyers: BTreeMap<String, Option<Customer>>,
}

impl Terms {
    pub(super) fn load(db: &TenantDb, company: &CompanyCode) -> ErpResult<Self> {
        let seller = db.with_reader(|c| MasterStore::get::<CompanyRecord>(c, company.as_str()))?;
        Ok(Self {
            currency: seller
                .as_ref()
                .map_or(Currency::USD, |s| s.data.base_currency),
            seller: seller.map_or_else(|| company.to_string(), |s| s.data.legal_name),
            buyers: BTreeMap::new(),
        })
    }

    pub(super) fn project(
        &mut self,
        db: &TenantDb,
        q: &QuoteEstimateRecord,
        row: &mut Value,
    ) -> ErpResult<()> {
        let id = q.customer_id.as_str();
        if !self.buyers.contains_key(id) {
            let customer = db
                .with_reader(|c| MasterStore::get::<CustomerRecord>(c, id))?
                .filter(|c| c.company == q.company)
                .map(|c| Customer {
                    name: c.data.name,
                    days: c.data.payment_terms_days,
                });
            self.buyers.insert(id.into(), customer);
        }
        let buyer = self.buyers[id].as_ref();
        let days = buyer.map(|b| b.days);
        let name = buyer.map_or(id, |b| b.name.as_str());
        let terms = serde_json::to_vec(&(
            &q.company,
            &self.seller,
            self.currency,
            id,
            name,
            days,
            &q.id,
            q.quote_date,
            q.valid_until,
            &q.title,
            &q.notes,
            &q.mode,
            &q.lines,
            &q.qty_options,
            q.tax_amount,
        ))?;
        let hash = format!("{:X}", Sha256::digest(terms));
        row["offer_key"] = json!(&hash[..24]);
        row["offer_seller"] = json!(self.seller);
        row["currency"] = json!(self.currency);
        row["payment_terms_days"] = json!(days);
        Ok(())
    }
}

pub fn check_offer(db: &TenantDb, q: &QuoteEstimateRecord, expected: &str) -> ErpResult<()> {
    let mut row = json!({});
    Terms::load(db, &q.company)?.project(db, q, &mut row)?;
    if row["offer_key"] != expected {
        return Err(ErpError::Validation(
            "The customer or terms changed. Check the current offer before recording this reply."
                .into(),
        ));
    }
    Ok(())
}

pub fn proposed_lines(
    db: &TenantDb,
    source: &QuoteEstimateRecord,
    lines: Vec<QuoteLineRecord>,
    today: NaiveDate,
) -> ErpResult<Vec<QuoteLineRecord>> {
    let invalid = || {
        ErpError::Validation("Check the items, quantity and price in your revised offer.".into())
    };
    if lines.is_empty() || !source.tax_amount.is_zero() {
        return Err(invalid());
    }
    let original = alternatives::display_line(source)
        .and_then(|l| l.configuration_json.as_ref())
        .and_then(|v| v.get("study"));
    let mut changed = false;
    for (index, line) in lines.iter().enumerate() {
        if line.qty <= Decimal::ZERO
            || line.description.trim().is_empty()
            || line.unit_price < Decimal::ZERO
            || line.unit_price.round_dp(2) != line.unit_price
            || line.qty.checked_mul(line.unit_price).map(|s| {
                s.round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero)
            }) != Some(line.line_total)
        {
            return Err(invalid());
        }
        let config = line.configuration_json.as_ref().unwrap_or(&Value::Null);
        if [
            "pickup_hold",
            "repeat_cost",
            "repeat_order_id",
            "quote_id",
            "service_visit_id",
            "replaces_quote_id",
        ]
        .iter()
        .any(|field| config.get(*field).is_some())
        {
            return Err(invalid());
        }
        if let Some(study) = config.get("study") {
            let prior = original.ok_or_else(invalid)?;
            let plant = prior["plant"].as_str().ok_or_else(invalid)?;
            if index != 0
                || [
                    "plant",
                    "company",
                    "bomId",
                    "partId",
                    "fromRevision",
                    "toRevision",
                ]
                .iter()
                .any(|k| study[*k] != prior[*k])
                || study["ticketId"].is_string()
                || study["evidence"]["repeatRequest"]
                    .as_str()
                    .is_none_or(|id| id.is_empty())
                || study["evidence"]["repeatRequest"] == prior["evidence"]["repeatRequest"]
                || study["unitPrice"]
                    .as_str()
                    .and_then(|p| p.parse::<Decimal>().ok())
                    != Some(line.unit_price)
            {
                return Err(invalid());
            }
            configuration::checked_batch(line, config, study, &PlantId::new(plant), today)
                .map_err(|_| invalid())?;
            changed = true;
        } else if configuration::is_configured(line) {
            return Err(invalid());
        }
    }
    if original.is_some() != changed {
        return Err(invalid());
    }
    configuration::price_basis(db, &source.company, lines).map_err(|_| invalid())
}
