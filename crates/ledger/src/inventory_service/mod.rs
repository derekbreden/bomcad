//! Tenant-scoped stock ledger, bar-stock remnant, and transfer policy helpers.

pub mod remnants;
pub mod stock;

use std::collections::BTreeMap;

use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, ErpError, EventEnvelope, EventStore, JournalEntry,
    PartId, Permission, PlantId, StorageLocation, Unit,
};
use bomcad_master::{
    CompanyRecord, ItemKind, ItemRecord, ListQuery, MasterEntity, MasterStore, PlantRecord,
};
use bomcad_platform_db::{StoRow, TenantDb};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use thiserror::Error;

use crate::{
    InventoryClass, LedgerPolicy, PartValuationConfig, StockBucket, StockLedger, ValuationMethod,
};

pub const PERMS_POST_STOCK: &[Permission] = &[Permission::PostStock];

/// Verified tenant caller context passed into inventory service operations.
#[derive(Clone, Copy)]
pub struct LedgerCaller<'a> {
    pub actor: &'a Actor,
    pub is_agent: bool,
}

/// Successful service result paired with an optional tenant SSE event payload.
#[derive(Debug, Clone)]
pub struct LedgerOutcome {
    pub data: Value,
    pub notify_event: Option<Value>,
}

impl LedgerOutcome {
    pub fn ok(data: Value) -> Self {
        Self {
            data,
            notify_event: None,
        }
    }

    pub fn with_event(data: Value, event: Value) -> Self {
        Self {
            data,
            notify_event: Some(event),
        }
    }
}

/// Domain errors returned by inventory, remnant, and movement workflows.
#[derive(Debug, Error)]
pub enum LedgerServiceError {
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Conflict(String),
    #[error(transparent)]
    Erp(#[from] ErpError),
}

pub type LedgerServiceResult<T> = Result<T, LedgerServiceError>;

/// Flexible numeric or string decimal input accepted on JSON API payloads.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum FlexDec {
    Str(String),
    Float(f64),
    Int(i64),
}

impl FlexDec {
    pub fn parse(&self, field: &str) -> LedgerServiceResult<Decimal> {
        match self {
            Self::Str(s) => s.trim().parse::<Decimal>().map_err(|_| {
                LedgerServiceError::Validation(format!(
                    "invalid decimal '{}' for '{field}'",
                    s.trim()
                ))
            }),
            Self::Float(f) => {
                if !f.is_finite() {
                    return Err(LedgerServiceError::Validation(format!(
                        "non-finite number for '{field}'"
                    )));
                }
                Decimal::try_from(*f).map_err(|_| {
                    LedgerServiceError::Validation(format!("invalid decimal for '{field}'"))
                })
            }
            Self::Int(n) => Ok(Decimal::from(*n)),
        }
    }
}

pub fn trim_non_empty(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub fn enforce_read(caller: LedgerCaller<'_>, company: &CompanyCode) -> LedgerServiceResult<()> {
    Authorizer::check(caller.actor, Permission::ReadAll, company, None)?;
    Ok(())
}

pub fn enforce_write(
    caller: LedgerCaller<'_>,
    company: &CompanyCode,
    plant: Option<&PlantId>,
    permission: Permission,
) -> LedgerServiceResult<()> {
    if caller.is_agent {
        return Err(LedgerServiceError::Forbidden(
            "agent tokens are read-only on direct write endpoints; submit a proposal instead"
                .into(),
        ));
    }
    Authorizer::check(caller.actor, permission, company, plant)?;
    Ok(())
}

pub fn enforce_write_any(
    caller: LedgerCaller<'_>,
    company: &CompanyCode,
    plant: Option<&PlantId>,
    permissions: &[Permission],
) -> LedgerServiceResult<()> {
    if caller.is_agent {
        return Err(LedgerServiceError::Forbidden(
            "agent tokens are read-only on direct write endpoints; submit a proposal instead"
                .into(),
        ));
    }
    Authorizer::check_any(caller.actor, permissions, company, plant)?;
    Ok(())
}

/// Resolves the target company code from an explicit value, master companies, known tenant
/// companies, the actor's allowed companies, or `"US01"`.
pub fn resolve_company_code(
    db: &TenantDb,
    actor: &Actor,
    requested: Option<&str>,
) -> LedgerServiceResult<CompanyCode> {
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(CompanyCode::new(raw));
    }

    if let Ok(companies) = db.with_reader(|conn| {
        let page = MasterStore::list::<CompanyRecord>(
            conn,
            &ListQuery {
                include_archived: false,
                limit: Some(50),
                ..Default::default()
            },
        )?;
        Ok(page
            .items
            .into_iter()
            .map(|item| item.data.company_code)
            .collect::<Vec<_>>())
    }) && let Some(co) = companies
        .into_iter()
        .find(|c| actor.can_access_scope(c, None))
    {
        return Ok(co);
    }

    if let Ok(known) = db.known_companies()
        && let Some(co) = known
            .into_iter()
            .find(|c| actor.can_access_scope(c, None))
    {
        return Ok(co);
    }

    if let Some(first) = actor.allowed_companies.first() {
        return Ok(first.clone());
    }

    Ok(CompanyCode::new("US01"))
}

pub fn list_all_master<T: MasterEntity>(
    db: &TenantDb,
    company: &CompanyCode,
) -> LedgerServiceResult<Vec<T>> {
    db.with_reader(|conn| {
        let mut out = Vec::new();
        let mut offset = 0usize;
        let limit = 1_000usize;
        loop {
            let page = MasterStore::list::<T>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: false,
                    limit: Some(limit),
                    offset,
                    ..Default::default()
                },
            )?;
            let fetched = page.items.len();
            out.extend(page.items.into_iter().map(|e| e.data));
            offset += fetched;
            if fetched < limit || (offset as u64) >= page.total {
                break;
            }
        }
        Ok(out)
    })
    .map_err(LedgerServiceError::Erp)
}

pub fn company_currency(db: &TenantDb, company: &CompanyCode) -> LedgerServiceResult<Currency> {
    let rec = db.with_reader(|conn| {
        Ok(MasterStore::get::<CompanyRecord>(conn, company.as_str())?.map(|s| s.data))
    })?;
    Ok(rec.map(|c| c.base_currency).unwrap_or(Currency::USD))
}

pub fn default_plant_for_company(
    db: &TenantDb,
    company: &CompanyCode,
) -> LedgerServiceResult<PlantId> {
    let mut plants = list_all_master::<PlantRecord>(db, company)?;
    plants.sort_by(|a, b| a.plant_id.as_str().cmp(b.plant_id.as_str()));
    Ok(plants
        .into_iter()
        .next()
        .map(|p| p.plant_id)
        .unwrap_or_else(|| PlantId::new(format!("{}-01", company.as_str()))))
}

pub fn build_tenant_ledger_policy(
    db: &TenantDb,
    company: &CompanyCode,
    writer_id: &str,
) -> LedgerServiceResult<LedgerPolicy> {
    let currency = company_currency(db, company)?;
    let mut policy = LedgerPolicy::new(currency)
        .with_writer(writer_id)
        .with_company_currency(company.clone(), currency);

    let items = list_all_master::<ItemRecord>(db, company)?;
    for item in items {
        let inv_class = match item.kind {
            ItemKind::Manufactured => InventoryClass::FinishedGoods,
            ItemKind::Purchased
            | ItemKind::RawBarStock
            | ItemKind::Service
            | ItemKind::NonInventory
            | ItemKind::Phantom => InventoryClass::Raw,
        };
        let mut cfg = PartValuationConfig::new(
            item.id,
            item.base_unit,
            ValuationMethod::Fifo,
            inv_class,
            currency,
        );
        cfg.non_stock = matches!(item.kind, ItemKind::Service | ItemKind::NonInventory);
        for conv in &item.uom_conversions {
            if let Ok(from_u) = Unit::parse(&conv.from_unit)
                && conv.factor > Decimal::ZERO
            {
                cfg.unit_factors.insert(from_u, conv.factor);
            }
        }
        policy.register_company_part(company.clone(), cfg);
    }

    Ok(policy)
}

pub fn append_journal_entries_to_db(
    db: &dyn EventStore,
    actor_id: &str,
    writer_id: &str,
    plant: Option<&PlantId>,
    entries: &[JournalEntry],
) -> LedgerServiceResult<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut envelopes = Vec::with_capacity(entries.len());
    for je in entries {
        je.validate_balanced()?;
        envelopes.push(EventEnvelope::new(
            je.company.clone(),
            plant.cloned(),
            actor_id,
            writer_id,
            "journal",
            &je.id,
            "journal.posted",
            serde_json::to_value(je).map_err(ErpError::Serialization)?,
        ));
    }
    db.append(&envelopes)?;
    Ok(())
}

pub fn parse_decimal_opt(raw: Option<&str>, field: &str) -> LedgerServiceResult<Option<Decimal>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => s.parse::<Decimal>().map(Some).map_err(|_| {
            LedgerServiceError::Validation(format!("invalid decimal '{s}' for '{field}'"))
        }),
    }
}

pub fn parse_decimal_req(raw: &str, field: &str) -> LedgerServiceResult<Decimal> {
    raw.trim().parse::<Decimal>().map_err(|_| {
        LedgerServiceError::Validation(format!("invalid decimal '{}' for '{field}'", raw.trim()))
    })
}

pub fn parse_date_opt(raw: Option<&str>, field: &str) -> LedgerServiceResult<Option<NaiveDate>> {
    match raw.map(str::trim) {
        None | Some("") => Ok(None),
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(Some)
            .map_err(|_| {
                LedgerServiceError::Validation(format!(
                    "invalid date '{s}' for '{field}'; expected YYYY-MM-DD"
                ))
            }),
    }
}

pub fn resolve_plant_primary_storage_location(
    ledger: &StockLedger,
    plant: &PlantId,
    part_id: Option<&PartId>,
) -> StorageLocation {
    let pick_best = |totals: BTreeMap<String, Decimal>| -> Option<StorageLocation> {
        totals
            .into_iter()
            .filter(|(sloc, qty)| !sloc.trim().is_empty() && *qty > Decimal::ZERO)
            .max_by(|(a_sloc, a_qty), (b_sloc, b_qty)| {
                a_qty.cmp(b_qty).then_with(|| b_sloc.cmp(a_sloc))
            })
            .map(|(sloc, _)| StorageLocation::new(sloc))
    };

    if let Some(target_part) = part_id {
        let mut by_part_sloc: BTreeMap<String, Decimal> = BTreeMap::new();
        for pos in ledger.positions() {
            if pos.key.plant == *plant
                && pos.key.part_id == *target_part
                && pos.key.bucket == StockBucket::Unrestricted
                && pos.on_hand > Decimal::ZERO
            {
                *by_part_sloc
                    .entry(pos.key.storage_location.as_str().trim().to_string())
                    .or_insert(Decimal::ZERO) += pos.on_hand;
            }
        }
        if let Some(sloc) = pick_best(by_part_sloc) {
            return sloc;
        }
    }

    let mut by_unrestricted_sloc: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut by_any_sloc: BTreeMap<String, Decimal> = BTreeMap::new();
    for pos in ledger.positions() {
        if pos.key.plant != *plant || pos.on_hand <= Decimal::ZERO {
            continue;
        }
        let sloc = pos.key.storage_location.as_str().trim().to_string();
        if sloc.is_empty() {
            continue;
        }
        if pos.key.bucket == StockBucket::Unrestricted {
            *by_unrestricted_sloc
                .entry(sloc.clone())
                .or_insert(Decimal::ZERO) += pos.on_hand;
        }
        if pos.key.bucket != StockBucket::InTransit {
            *by_any_sloc.entry(sloc).or_insert(Decimal::ZERO) += pos.on_hand;
        }
    }

    pick_best(by_unrestricted_sloc)
        .or_else(|| pick_best(by_any_sloc))
        .unwrap_or_else(|| StorageLocation::new("MAIN"))
}

pub fn is_sto_dest_sloc_valid_for_plant(
    ledger: &StockLedger,
    receiving_plant: &PlantId,
    supplying_plant: &PlantId,
    candidate: &str,
) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut recv_has_candidate = false;
    let mut recv_has_other = false;
    let mut sup_has_candidate = false;
    for pos in ledger.positions() {
        if pos.on_hand <= Decimal::ZERO || pos.key.bucket == StockBucket::InTransit {
            continue;
        }
        let sloc = pos.key.storage_location.as_str().trim();
        if pos.key.plant == *receiving_plant {
            if sloc == trimmed {
                recv_has_candidate = true;
            } else if !sloc.is_empty() {
                recv_has_other = true;
            }
        } else if pos.key.plant == *supplying_plant && sloc == trimmed {
            sup_has_candidate = true;
        }
    }
    if recv_has_candidate {
        return true;
    }
    !(recv_has_other && sup_has_candidate)
}

pub fn extract_sto_candidate_ids(order_id: Option<&str>, reference: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |val: &str| {
        let trimmed = val.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    };
    for raw in [order_id, reference].into_iter().flatten() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(stripped) = trimmed
            .strip_prefix("STO:")
            .or_else(|| trimmed.strip_prefix("sto:"))
        {
            push_unique(stripped);
        }
        push_unique(trimmed);
    }
    out
}

pub fn resolve_matching_sto_for_movement(
    db: &TenantDb,
    company: &CompanyCode,
    order_id: Option<&str>,
    reference: Option<&str>,
) -> LedgerServiceResult<Option<StoRow>> {
    for candidate in extract_sto_candidate_ids(order_id, reference) {
        if let Some(row) = db.get_sto(&candidate)?
            && row.company == *company
        {
            return Ok(Some(row));
        }
    }
    Ok(None)
}

pub fn sto_remaining_unshipped(sto: &StoRow) -> Decimal {
    let qty_ordered = sto
        .qty_ordered_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_received = sto
        .qty_received_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_in_transit = sto
        .qty_in_transit_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    (qty_ordered - qty_received - qty_in_transit).max(Decimal::ZERO)
}

pub fn resolve_matching_sto_for_ship(
    db: &TenantDb,
    company: &CompanyCode,
    order_id: Option<&str>,
    reference: Option<&str>,
    supplying_plant: &PlantId,
    receiving_plant: Option<&PlantId>,
    part_id: &PartId,
) -> LedgerServiceResult<Option<StoRow>> {
    if let Some(row) = resolve_matching_sto_for_movement(db, company, order_id, reference)?
        && row.part_id == part_id.as_str()
        && !matches!(
            row.status.trim().to_ascii_lowercase().as_str(),
            "received" | "closed" | "cancelled"
        )
    {
        return Ok(Some(row));
    }
    let Some(recv_plant) = receiving_plant else {
        return Ok(None);
    };
    let rows = db.list_stos(company, Some(recv_plant.as_str()), None)?;
    let mut candidates: Vec<StoRow> = rows
        .into_iter()
        .filter(|row| {
            let st_lower = row.status.trim().to_ascii_lowercase();
            !matches!(st_lower.as_str(), "received" | "closed" | "cancelled")
                && row.supplying_plant == supplying_plant.as_str()
                && row.receiving_plant == recv_plant.as_str()
                && row.part_id == part_id.as_str()
                && sto_remaining_unshipped(row) > Decimal::ZERO
        })
        .collect();
    if candidates.len() == 1 {
        return Ok(candidates.pop());
    }
    Ok(None)
}

pub fn apply_sto_ship_to_row(
    sto: &mut StoRow,
    ship_qty: Decimal,
    dest_sloc: Option<&str>,
    ship_movement_ids: &[String],
    actor_id: &str,
    updated_seq: u64,
) {
    let qty_ordered = sto
        .qty_ordered_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_in_transit = sto
        .qty_in_transit_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_received = sto
        .qty_received_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);

    let remaining_open = (qty_ordered - qty_received).max(Decimal::ZERO);
    let new_in_transit = (qty_in_transit + ship_qty).min(remaining_open);
    let now_iso = Utc::now().to_rfc3339();

    sto.qty_in_transit_str = new_in_transit.normalize().to_string();
    sto.status = "in_transit".to_string();
    sto.updated_seq = updated_seq;
    sto.updated_at = now_iso.clone();

    let mut payload_val: Value =
        serde_json::from_str(&sto.payload_json).unwrap_or_else(|_| json!({}));
    if let Some(obj) = payload_val.as_object_mut() {
        obj.insert("qty_in_transit".to_string(), json!(sto.qty_in_transit_str));
        obj.insert("status".to_string(), json!(sto.status));
        obj.insert("dispatched".to_string(), json!(true));
        if let Some(sloc) = dest_sloc.map(str::trim).filter(|s| !s.is_empty()) {
            obj.insert("dest_storage_location".to_string(), json!(sloc));
        }
        obj.insert("shipped_by".to_string(), json!(actor_id));
        obj.insert("shipped_at".to_string(), json!(now_iso));
        if !ship_movement_ids.is_empty() {
            for field in ["movement_ids", "ship_movement_ids"] {
                let mut existing_ids: Vec<String> = obj
                    .get(field)
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                for mid in ship_movement_ids {
                    if !existing_ids.iter().any(|x| x == mid) {
                        existing_ids.push(mid.clone());
                    }
                }
                obj.insert(field.to_string(), json!(existing_ids));
            }
        }
    }
    sto.payload_json = serde_json::to_string(&payload_val).unwrap_or_else(|_| "{}".to_string());
}

pub fn apply_sto_receipt_to_row(
    sto: &mut StoRow,
    receive_qty: Decimal,
    dest_sloc: Option<&str>,
    receipt_movement_ids: &[String],
    actor_id: &str,
    updated_seq: u64,
) {
    let qty_ordered = sto
        .qty_ordered_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_in_transit = sto
        .qty_in_transit_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);
    let qty_received = sto
        .qty_received_str
        .trim()
        .parse::<Decimal>()
        .unwrap_or(Decimal::ZERO);

    let new_received = qty_received + receive_qty;
    let remaining_open = (qty_ordered - new_received).max(Decimal::ZERO);
    let new_in_transit = (qty_in_transit - receive_qty)
        .max(Decimal::ZERO)
        .min(remaining_open);
    let new_status = if new_received >= qty_ordered {
        "received"
    } else {
        "partially_received"
    };
    let now_iso = Utc::now().to_rfc3339();

    sto.qty_received_str = new_received.normalize().to_string();
    sto.qty_in_transit_str = new_in_transit.normalize().to_string();
    sto.status = new_status.to_string();
    sto.updated_seq = updated_seq;
    sto.updated_at = now_iso.clone();

    let mut payload_val: Value =
        serde_json::from_str(&sto.payload_json).unwrap_or_else(|_| json!({}));
    if let Some(obj) = payload_val.as_object_mut() {
        obj.insert("qty_received".to_string(), json!(sto.qty_received_str));
        obj.insert("qty_in_transit".to_string(), json!(sto.qty_in_transit_str));
        obj.insert("status".to_string(), json!(sto.status));
        if let Some(sloc) = dest_sloc.map(str::trim).filter(|s| !s.is_empty()) {
            obj.insert("dest_storage_location".to_string(), json!(sloc));
        }
        obj.insert("received_by".to_string(), json!(actor_id));
        obj.insert("received_at".to_string(), json!(now_iso));
        if !receipt_movement_ids.is_empty() {
            let mut existing_ids: Vec<String> = obj
                .get("receipt_movement_ids")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            for mid in receipt_movement_ids {
                if !existing_ids.iter().any(|x| x == mid) {
                    existing_ids.push(mid.clone());
                }
            }
            obj.insert("receipt_movement_ids".to_string(), json!(existing_ids));
        }
    }
    sto.payload_json = serde_json::to_string(&payload_val).unwrap_or_else(|_| "{}".to_string());
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_master::PostalAddress;

    #[test]
    fn default_plant_for_company_orders_by_plant_id_ascending() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let company = CompanyCode::new("US01");
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            for (id, name) in [("P100", "Primary Plant"), ("P200", "Secondary Plant")] {
                let rec = PlantRecord {
                    plant_id: PlantId::new(id),
                    company: company.clone(),
                    name: name.to_string(),
                    address: PostalAddress::default(),
                    country_iso2: "US".to_string(),
                    timezone: "America/Chicago".to_string(),
                    calendar_code: "US".to_string(),
                };
                MasterStore::create(tx, &rec)?;
            }
            tx.execute(
                "UPDATE master_entities SET updated_at = '2099-01-01T00:00:00Z' \
                 WHERE entity_kind = 'plant' AND id = 'P200'",
                [],
            )?;
            Ok(())
        })
        .expect("seed plants");

        let resolved = default_plant_for_company(&db, &company).expect("default plant");
        assert_eq!(resolved, PlantId::new("P100"));
    }
}
