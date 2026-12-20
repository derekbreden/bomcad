//! New purchased items and their opening shelf balances share a transaction.

use std::collections::BTreeMap;

use bomcad_erp_core::{
    CompanyCode, Currency, ErpError, EventEnvelope, FiscalPeriod, Permission, PlantId, Qty, Unit,
    accounts,
};
use bomcad_master::{
    CompanyRecord, EntityKind, ItemKind, ItemRecord, MasterEngine, MasterError, MasterStore,
    MasterWriteAction, PlantRecord, permissions_for_master_kind,
};
use bomcad_platform_db::TenantDb;
use chrono::{Duration, NaiveDate};
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::json;

use super::{JournalNumbers, JournalSequence, LedgerService};
use crate::inventory_service::{
    LedgerCaller, LedgerServiceError, LedgerServiceResult, default_plant_for_company,
    enforce_write, enforce_write_any, list_all_master,
};
use crate::{
    InventoryClass, LedgerPolicy, MovementRequest, MovementType, PartValuationConfig, StockLedger,
    ValuationMethod,
};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningStockRequest {
    pub company: String,
    pub plant: String,
    pub posting_date: String,
    #[serde(deserialize_with = "read_rows")]
    pub rows: Vec<OpeningStockRow>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningStockRow {
    pub part_id: String,
    pub name: String,
    pub storage_location: String,
    pub qty: String,
    pub unit: String,
    pub unit_cost: String,
    #[serde(default, deserialize_with = "read_price")]
    pub sell_price: Option<String>,
}

fn read_price<'de, D: Deserializer<'de>>(value: D) -> Result<Option<String>, D::Error> {
    String::deserialize(value).map(Some)
}

// Malformed cells need the same one-based row number as stock and catalog errors.
fn read_rows<'de, D: Deserializer<'de>>(value: D) -> Result<Vec<OpeningStockRow>, D::Error> {
    struct Rows;

    impl<'de> de::Visitor<'de> for Rows {
        type Value = Vec<OpeningStockRow>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a list of stock items")
        }

        fn visit_seq<A: de::SeqAccess<'de>>(self, mut input: A) -> Result<Self::Value, A::Error> {
            let mut rows = Vec::new();
            while let Some(row) = input.next_element::<OpeningStockRow>().map_err(|error| {
                <A::Error as de::Error>::custom(format!("Row {} · {error}", rows.len() + 1))
            })? {
                rows.push(row);
            }
            Ok(rows)
        }
    }

    value.deserialize_seq(Rows)
}

#[derive(Debug, Serialize)]
pub struct OpeningStockResult {
    pub items: usize,
    pub total_value: String,
    pub currency: String,
}

struct Opening {
    item: ItemRecord,
    events: Vec<EventEnvelope>,
}

fn invalid(message: impl Into<String>) -> LedgerServiceError {
    LedgerServiceError::Validation(message.into())
}

fn row_label(index: usize, id: &str) -> String {
    if id.is_empty() {
        format!("Row {}", index + 1)
    } else {
        format!("Row {} ({id})", index + 1)
    }
}

fn amount(text: &str, label: &str, places: u32) -> LedgerServiceResult<Decimal> {
    let digits = text.trim();
    if digits.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && digits.as_bytes().last().is_some_and(u8::is_ascii_digit)
        && digits.bytes().all(|c| c.is_ascii_digit() || c == b'.')
        && let Ok(value) = Decimal::from_str_exact(digits)
        && value.scale() <= places
    {
        return Ok(value);
    }
    Err(invalid(format!(
        "Enter {label} with at most {places} decimal places."
    )))
}

fn prepare(
    db: &TenantDb,
    caller: LedgerCaller<'_>,
    request: &OpeningStockRequest,
    company: &CompanyCode,
    plant: &PlantId,
    date: NaiveDate,
) -> LedgerServiceResult<(Vec<Opening>, OpeningStockResult)> {
    let (currency, site) = db.with_reader(|conn| {
        let company_record = MasterStore::get::<CompanyRecord>(conn, company.as_str())?
            .filter(|record| record.status != "archived")
            .ok_or_else(|| ErpError::Validation("Choose an active company.".into()))?;
        let site = MasterStore::get::<PlantRecord>(conn, plant.as_str())?;
        Ok((company_record.data.base_currency, site))
    })?;
    let valid_plant = match site {
        Some(record) => record.status != "archived" && record.data.company == *company,
        None => default_plant_for_company(db, company)? == *plant,
    };
    if !valid_plant {
        return Err(invalid("Choose a plant in this company."));
    }
    // The balance projection records these two journal columns in signed minor units.
    let period = FiscalPeriod::from_date(date).key();
    let posted = db
        .query_gl_balances(company, Some(&period))?
        .into_iter()
        .filter(|line| line.currency == currency.as_str())
        .map(|line| match line.account_code.as_str() {
            accounts::INVENTORY_RAW => line.debit_cents,
            accounts::COMMON_STOCK => line.credit_cents,
            _ => 0,
        })
        .max()
        .unwrap_or(0)
        .max(0);
    let remaining = Decimal::new(i64::MAX - posted, currency.minor_units());
    let mut known = BTreeMap::new();
    for item in list_all_master::<ItemRecord>(db, company)? {
        known.insert(item.id.as_str().to_lowercase(), 0);
        known.insert(item.sku.to_lowercase(), 0);
    }
    let ledger = StockLedger::project(db, company)?;
    for (_, event) in ledger.stock_history() {
        known.insert(event.part_id.as_str().to_lowercase(), 0);
    }
    let first_time = super::resolve_occurred_at(&ledger, date, None);
    let mut numbers = JournalSequence::new(db, &[&ledger], &[], "JE", date)?;
    let mut policy = LedgerPolicy::new(currency).with_writer("ledger-service");
    let mut openings = Vec::with_capacity(request.rows.len());
    let mut total = Decimal::ZERO;
    for (index, row) in request.rows.iter().enumerate() {
        let id = row.part_id.trim();
        let error = |message: &str| invalid(format!("{} · {message}", row_label(index, id)));
        if id.is_empty() {
            return Err(error("Enter an item number."));
        }
        if let Some(previous) = known.insert(id.to_lowercase(), index + 1) {
            return Err(if previous == 0 {
                error("This item already exists. Use a stock count for an existing item.")
            } else {
                error(&format!("This item also appears in row {previous}."))
            });
        }
        let (item, qty) = row
            .item(db, caller, company, currency)
            .map_err(|issue| match issue {
                LedgerServiceError::Validation(message) => error(&message),
                other => other,
            })?;
        policy.register_company_part(
            company.clone(),
            PartValuationConfig::new(
                item.id.clone(),
                item.base_unit,
                ValuationMethod::Fifo,
                InventoryClass::Raw,
                currency,
            ),
        );
        let mut movement = MovementRequest::base(
            MovementType::OpeningStock,
            company.clone(),
            plant.clone(),
            row.storage_location.trim(),
            item.id.clone(),
            Qty::new(qty, item.base_unit),
            date,
            format!("Opening stock · {id}"),
        );
        movement.unit_cost = Some(item.standard_unit_cost_6dp);
        movement.occurred_at = Some(first_time + Duration::milliseconds(index as i64));
        // All parts are new and distinct. No row can change a later row's stock snapshot.
        let prepared = LedgerService::prepare_movement_on_ledger(
            db,
            &ledger,
            caller.actor,
            &policy,
            movement,
            None,
            None,
            id.to_owned(),
            0,
            JournalNumbers::Batch(&mut numbers),
        )
        .map_err(|issue| match issue {
            ErpError::Validation(message) => error(&message),
            other => other.into(),
        })?;
        total = total
            .checked_add(prepared.total_value.amount)
            .filter(|value| *value <= remaining)
            .ok_or_else(|| error("The opening value is too large."))?;
        openings.push(Opening {
            item,
            events: prepared.events,
        });
    }
    let result = OpeningStockResult {
        items: openings.len(),
        total_value: format!("{:.*}", currency.minor_units() as usize, total),
        currency: currency.to_string(),
    };
    Ok((openings, result))
}

impl OpeningStockRow {
    fn item(
        &self,
        db: &TenantDb,
        caller: LedgerCaller<'_>,
        company: &CompanyCode,
        currency: Currency,
    ) -> LedgerServiceResult<(ItemRecord, Decimal)> {
        let id = self.part_id.trim();
        let name = self.name.trim();
        if name.is_empty() {
            return Err(invalid("Enter an item name."));
        }
        if self.storage_location.trim().is_empty() {
            return Err(invalid("Enter a storage location."));
        }
        let unit: Unit = serde_json::from_value(json!(self.unit.trim()))
            .map_err(|_| invalid("Use the stock unit code, such as ea, kg or ft."))?;
        let qty = amount(&self.qty, "a positive quantity", 6)?;
        if qty.is_zero() {
            return Err(invalid("Enter a quantity greater than zero."));
        }
        let cost = amount(&self.unit_cost, "a nonnegative unit cost", 6)?;
        let sell = self
            .sell_price
            .as_deref()
            .map(|text| amount(text, "a nonnegative selling price", currency.minor_units()))
            .transpose()?
            .unwrap_or_default();
        let item = MasterEngine::prepare_create::<ItemRecord>(
            db,
            caller.actor,
            json!({
                "company": company, "id": id, "sku": id, "name": name,
                "kind": ItemKind::Purchased, "base_unit": unit, "valuation_method": "fifo",
                "standard_unit_cost_6dp": cost.to_string(), "default_sell_price": sell.to_string(),
            }),
        )
        .map_err(|issue| match issue {
            MasterError::Forbidden(message) => LedgerServiceError::Forbidden(message),
            MasterError::Erp(err) => err.into(),
            other => invalid(other.to_string()),
        })?;
        Ok((item, qty))
    }
}

pub fn post_opening_stock(
    db: &TenantDb,
    caller: LedgerCaller<'_>,
    request: OpeningStockRequest,
) -> LedgerServiceResult<OpeningStockResult> {
    let company = CompanyCode::new(request.company.trim());
    let plant = PlantId::new(request.plant.trim());
    enforce_write(caller, &company, Some(&plant), Permission::AdjustStock)?;
    enforce_write_any(
        caller,
        &company,
        None,
        permissions_for_master_kind(EntityKind::Item, MasterWriteAction::Create),
    )?;
    let date = NaiveDate::parse_from_str(request.posting_date.trim(), "%Y-%m-%d")
        .map_err(|_| invalid("Enter the opening date as YYYY-MM-DD."))?;
    if request.rows.is_empty() {
        return Err(invalid("Add at least one item."));
    }
    db.commit_from_snapshot(
        || prepare(db, caller, &request, &company, &plant, date),
        |tx, (openings, result)| {
            for (index, opening) in openings.into_iter().enumerate() {
                let row_error = |issue| match issue {
                    ErpError::Validation(message) => ErpError::Validation(format!(
                        "{} · {message}",
                        row_label(index, opening.item.id.as_str())
                    )),
                    other => other,
                };
                MasterStore::create(tx, &opening.item).map_err(row_error)?;
                let appended =
                    TenantDb::append_events_in_tx(tx, &opening.events).map_err(row_error)?;
                if appended.len() != opening.events.len() {
                    return Err(row_error(ErpError::Validation(
                        "The stock entry already exists.".into(),
                    )));
                }
            }
            Ok(result)
        },
    )
}
