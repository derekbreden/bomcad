use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bomcad_books::{
    AccountRole, ActionSignOff, BooksWorkspace, ManualJournalLineInput, PostManualJournalRequest,
    de_decimal_flex, de_opt_decimal_flex, load_accounts_catalog, post_manual_journal,
};
use bomcad_erp_core::{
    AccountCode, AccountType, Actor, CompanyCode, Currency, CustomerId, DimensionTags, ErpError,
    ErpResult, EventEnvelope, EventFilter, EventStore, LotId, PartId, Permission, PlantId, Qty,
    Role, StorageLocation, Unit, accounts,
};
use bomcad_ledger::{
    InventoryClass, LedgerPolicy, LedgerService, MovementRequest, PartValuationConfig, StockBucket,
    StockLedger, ValuationMethod,
};
use bomcad_master::{CustomerRecord, ItemKind, ItemRecord, MasterStore, SalesOrderRecord};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::CrmEngine;
use crate::shared::{
    CRM_WRITER_ID, CrmContext, MemberInfo, ensure_scope, fmt_2dp, load_company_currency,
    load_customer_for_company, load_customers_map, load_items_map, parse_naive_date,
    resolve_company, resolve_default_plant, resolve_member_display, round_2dp, today_utc, trim_opt,
};

pub const AGG_RMA: &str = "crm_rma";
pub const EV_RMA_CREATED: &str = "crm.rma_created";
pub const EV_RMA_RECEIVED: &str = "crm.rma_received";
pub const EV_RMA_CREDITED: &str = "crm.rma_credit_memo_issued";

fn parse_rma_disposition(raw: &str) -> ErpResult<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "quarantine" => Ok("quarantine"),
        "restock" => Ok("restock"),
        "scrap" => Ok("scrap"),
        other => Err(ErpError::Validation(format!(
            "unsupported RMA disposition '{other}': choose quarantine, restock, or scrap"
        ))),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RmaLinePayload {
    line_no: u32,
    item_id: String,
    description: String,
    #[serde(with = "rust_decimal::serde::str")]
    qty_authorized: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    unit_cost: Decimal,
    unit: Unit,
    disposition: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RmaCreatedPayload {
    id: String,
    customer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sales_order_id: Option<String>,
    plant_id: String,
    currency: String,
    reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
    lines: Vec<RmaLinePayload>,
    created_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_by_display_name: Option<String>,
    created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RmaReceiptLineRecord {
    item_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    qty_received: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lot_id: Option<String>,
    stock_event_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    journal_entry_id: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    valuation_total: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RmaReceivedPayload {
    rma_id: String,
    plant_id: String,
    storage_location: String,
    bucket: String,
    posting_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    inspection_notes: Option<String>,
    lines: Vec<RmaReceiptLineRecord>,
    received_by: String,
    received_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RmaCreditMemoPayload {
    rma_id: String,
    credit_memo_id: String,
    journal_entry_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    credit_total: Decimal,
    currency: String,
    revenue_account: String,
    ar_account: String,
    posting_date: NaiveDate,
    memo: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adjustment_reason: Option<String>,
    issued_by: String,
    issued_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct RmaState {
    id: String,
    company: CompanyCode,
    customer_id: CustomerId,
    sales_order_id: Option<String>,
    plant_id: PlantId,
    currency: Currency,
    status: String,
    reason: String,
    notes: Option<String>,
    lines: Vec<RmaLinePayload>,
    received_by_item: BTreeMap<String, Decimal>,
    receipts: Vec<RmaReceivedPayload>,
    credit_memo: Option<RmaCreditMemoPayload>,
    created_by: String,
    created_by_display_name: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl RmaState {
    fn qty_received_for(&self, item_id: &str) -> Decimal {
        self.received_by_item
            .get(item_id)
            .copied()
            .unwrap_or(Decimal::ZERO)
    }

    fn total_authorized_value(&self) -> Decimal {
        round_2dp(
            self.lines
                .iter()
                .map(|l| round_2dp(l.qty_authorized * l.unit_price))
                .sum(),
        )
    }

    fn total_received_qty(&self) -> Decimal {
        self.received_by_item.values().copied().sum()
    }

    fn total_received_value(&self) -> Decimal {
        round_2dp(
            self.lines
                .iter()
                .map(|l| round_2dp(self.qty_received_for(&l.item_id) * l.unit_price))
                .sum(),
        )
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateRmaLineInput {
    #[serde(default)]
    pub line_no: Option<u32>,
    pub item_id: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub qty_authorized: Decimal,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub unit_price: Option<Decimal>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub disposition: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateRmaRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub sales_order_id: Option<String>,
    #[serde(default)]
    pub customer_id: Option<String>,
    #[serde(default)]
    pub plant_id: Option<String>,
    pub reason: String,
    #[serde(default)]
    pub notes: Option<String>,
    pub lines: Vec<CreateRmaLineInput>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReceiveRmaLineInput {
    pub item_id: String,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub qty_received: Decimal,
    #[serde(default)]
    pub lot_id: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub unit_cost: Option<Decimal>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReceiveRmaRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant_id: Option<String>,
    #[serde(default)]
    pub storage_location: Option<String>,
    #[serde(default)]
    pub bucket: Option<String>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default)]
    pub inspection_notes: Option<String>,
    pub lines: Vec<ReceiveRmaLineInput>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct IssueCreditMemoRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub posting_date: Option<String>,
    #[serde(default)]
    pub revenue_account: Option<String>,
    #[serde(default)]
    pub ar_account: Option<String>,
    #[serde(default)]
    pub memo: Option<String>,
    #[serde(default, deserialize_with = "de_opt_decimal_flex")]
    pub amount: Option<Decimal>,
    #[serde(default)]
    pub allow_without_receipt: bool,
    #[serde(default)]
    pub adjustment_reason: Option<String>,
}

impl CrmEngine {
    pub fn list_rmas(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        company: Option<&str>,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, company)?;
        ensure_scope(ctx.actor, &company, None, "read_rmas")?;

        let customers = load_customers_map(db, &company)?;
        let mut rmas: Vec<RmaState> = load_company_rmas(db, &company)?.into_values().collect();
        rmas.sort_by_key(|a| std::cmp::Reverse(a.created_at));

        let rows: Vec<Value> = rmas
            .iter()
            .map(|r| hydrate_rma_json(r, &customers, ctx.members))
            .collect();
        Ok(json!({
            "company": company.as_str(),
            "total": rows.len(),
            "rmas": rows,
        }))
    }

    pub fn get_rma(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        id: &str,
        company: Option<&str>,
    ) -> ErpResult<Value> {
        let rma = load_single_rma(db, ctx.actor, company, id)?;
        let customers = load_customers_map(db, &rma.company)?;
        Ok(hydrate_rma_json(&rma, &customers, ctx.members))
    }

    pub fn create_rma(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        req: CreateRmaRequest,
    ) -> ErpResult<Value> {
        let company = resolve_company(db, ctx.actor, req.company.as_deref())?;
        ensure_scope(ctx.actor, &company, None, "create_rma")?;

        let so_opt = if let Some(so_id) = trim_opt(req.sales_order_id.as_deref()) {
            let found = db
                .with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, &so_id))?
                .filter(|s| s.data.company == company)
                .ok_or_else(|| {
                    ErpError::Validation(format!(
                        "sales order '{so_id}' was not found in company '{}'",
                        company.as_str()
                    ))
                })?;
            Some(found.data)
        } else {
            None
        };

        let resolved_customer_id = trim_opt(req.customer_id.as_deref())
            .or_else(|| so_opt.as_ref().map(|so| so.customer_id.as_str().to_string()))
            .ok_or_else(|| {
                ErpError::Validation(
                    "provide either 'sales_order_id' or 'customer_id' to open an RMA".into(),
                )
            })?;
        let customer = load_customer_for_company(db, &company, &resolved_customer_id, true)?.data;

        let reason = req.reason.trim().to_string();
        if reason.is_empty() {
            return Err(ErpError::Validation("RMA reason cannot be empty".into()));
        }
        if req.lines.is_empty() {
            return Err(ErpError::Validation(
                "RMA requires at least one authorized return line".into(),
            ));
        }

        let plant_id = match trim_opt(req.plant_id.as_deref()) {
            Some(p) => PlantId::new(p),
            None => match so_opt.as_ref().map(|so| so.plant_id.clone()) {
                Some(p) => p,
                None => resolve_default_plant(db, &company, None)?,
            },
        };
        let currency = so_opt
            .as_ref()
            .map(|so| so.currency)
            .unwrap_or_else(|| load_company_currency(db, &company));

        let items_map = load_items_map(db, &company)?;
        let mut lines = Vec::with_capacity(req.lines.len());
        for (idx, line) in req.lines.into_iter().enumerate() {
            let item_id = line.item_id.trim().to_string();
            if item_id.is_empty() {
                return Err(ErpError::Validation(format!(
                    "RMA line {} item_id cannot be empty",
                    idx + 1
                )));
            }
            if line.qty_authorized <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "RMA line {} qty_authorized must be greater than zero",
                    idx + 1
                )));
            }
            let disposition = match trim_opt(line.disposition.as_deref()) {
                Some(raw) => parse_rma_disposition(&raw)?,
                None => "quarantine",
            };
            let so_line = so_opt
                .as_ref()
                .and_then(|so| so.lines.iter().find(|sl| sl.item_id.as_str() == item_id));
            let master_item = items_map.get(&item_id);

            let unit_price = line
                .unit_price
                .or_else(|| so_line.map(|sl| sl.unit_price))
                .or_else(|| master_item.map(|i| i.default_sell_price))
                .unwrap_or(Decimal::ZERO);
            if unit_price < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "RMA line {} unit_price cannot be negative",
                    idx + 1
                )));
            }

            let unit_cost = master_item
                .map(|i| i.standard_unit_cost_6dp)
                .filter(|c| *c > Decimal::ZERO)
                .unwrap_or(unit_price);

            let description = trim_opt(line.description.as_deref())
                .or_else(|| so_line.map(|sl| sl.description.clone()))
                .or_else(|| master_item.map(|i| i.name.clone()))
                .unwrap_or_else(|| item_id.clone());

            let unit = match trim_opt(line.unit.as_deref()) {
                Some(raw) => Unit::parse(&raw)?,
                None => so_line
                    .map(|sl| sl.unit)
                    .or_else(|| master_item.map(|i| i.base_unit))
                    .unwrap_or(Unit::Ea),
            };

            lines.push(RmaLinePayload {
                line_no: line.line_no.unwrap_or((idx as u32) + 1),
                item_id,
                description,
                qty_authorized: line.qty_authorized,
                unit_price: round_2dp(unit_price),
                unit_cost,
                unit,
                disposition: disposition.to_string(),
            });
        }

        let seq = db.next_sequence(&format!("RMA-{}", company.as_str()))?;
        let id = format!("RMA-{seq:05}");

        let payload = RmaCreatedPayload {
            id: id.clone(),
            customer_id: customer.id.as_str().to_string(),
            sales_order_id: so_opt.map(|so| so.id),
            plant_id: plant_id.as_str().to_string(),
            currency: currency.as_str().to_string(),
            reason,
            notes: trim_opt(req.notes.as_deref()),
            lines,
            created_by: ctx.actor.id.clone(),
            created_by_display_name: Some(ctx.actor.display_name.clone()),
            created_at: Utc::now(),
        };

        let ev = EventEnvelope::new(
            company.clone(),
            Some(plant_id),
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_RMA,
            &id,
            EV_RMA_CREATED,
            serde_json::to_value(&payload)?,
        );
        db.append(&[ev])?;

        let saved = load_single_rma(db, ctx.actor, Some(company.as_str()), &id)?;
        let customers = load_customers_map(db, &company)?;
        Ok(hydrate_rma_json(&saved, &customers, ctx.members))
    }

    pub fn receive_rma(
        db: &TenantDb,
        ctx: &CrmContext<'_>,
        id: &str,
        req: ReceiveRmaRequest,
    ) -> ErpResult<Value> {
        let rma = load_single_rma(db, ctx.actor, req.company.as_deref(), id)?;
        let company = rma.company.clone();

        let plant = match trim_opt(req.plant_id.as_deref()) {
            Some(p) => PlantId::new(p),
            None => rma.plant_id.clone(),
        };
        ensure_scope(ctx.actor, &company, Some(&plant), "receive_rma")?;

        if rma.status == "credited" || rma.status == "closed" {
            return Err(ErpError::Validation(format!(
                "RMA '{}' is already '{}' and cannot accept additional stock receipts",
                rma.id, rma.status
            )));
        }
        if req.lines.is_empty() {
            return Err(ErpError::Validation(
                "provide at least one received line to post RMA receipt".into(),
            ));
        }

        let bucket_str = match trim_opt(req.bucket.as_deref()) {
            None => "quarantine",
            Some(raw) => match raw.to_ascii_lowercase().as_str() {
                "quarantine" => "quarantine",
                "unrestricted" => "unrestricted",
                other => {
                    return Err(ErpError::Validation(format!(
                        "unsupported receipt stock bucket '{other}': choose quarantine or unrestricted"
                    )));
                }
            },
        };
        let stock_bucket = if bucket_str == "unrestricted" {
            StockBucket::Unrestricted
        } else {
            StockBucket::Quarantine
        };

        let sloc = StorageLocation::new(
            trim_opt(req.storage_location.as_deref()).unwrap_or_else(|| {
                if bucket_str == "quarantine" {
                    "RMA-QUAR".to_string()
                } else {
                    "WH-MAIN".to_string()
                }
            }),
        );
        let posting_date = match trim_opt(req.posting_date.as_deref()) {
            Some(raw) => parse_naive_date(&raw, "posting_date")?,
            None => today_utc(),
        };

        let mut pending_qty_by_item: BTreeMap<String, Decimal> = BTreeMap::new();
        let mut validated_lines: Vec<(&RmaLinePayload, Decimal, Option<LotId>, Decimal)> =
            Vec::with_capacity(req.lines.len());
        for (idx, rl) in req.lines.iter().enumerate() {
            let item_id = rl.item_id.trim();
            if rl.qty_received <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "receipt line {} qty_received must be greater than zero",
                    idx + 1
                )));
            }
            let Some(auth_line) = rma.lines.iter().find(|l| l.item_id == item_id) else {
                return Err(ErpError::Validation(format!(
                    "item '{item_id}' is not authorized on RMA '{}'",
                    rma.id
                )));
            };
            let prior = rma.qty_received_for(item_id);
            let in_batch = pending_qty_by_item
                .get(item_id)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let remaining = auth_line.qty_authorized - prior - in_batch;
            if rl.qty_received > remaining {
                return Err(ErpError::Validation(format!(
                    "receipt quantity {} for item '{item_id}' exceeds remaining authorized quantity {}",
                    rl.qty_received.normalize(),
                    remaining.max(Decimal::ZERO).normalize()
                )));
            }
            *pending_qty_by_item
                .entry(item_id.to_string())
                .or_insert(Decimal::ZERO) += rl.qty_received;

            let unit_cost = match rl.unit_cost {
                Some(c) if c < Decimal::ZERO => {
                    return Err(ErpError::Validation("unit_cost cannot be negative".into()));
                }
                Some(c) => c,
                None => auth_line.unit_cost,
            };
            let lot = trim_opt(rl.lot_id.as_deref()).map(LotId::new);
            validated_lines.push((auth_line, rl.qty_received, lot, unit_cost));
        }

        let items_map = load_items_map(db, &company)?;
        let policy = build_rma_ledger_policy(db, &company, rma.currency, &items_map, &rma.lines)?;

        // Quality inspectors receiving returned stock post into quarantine under their own actor ID.
        let ledger_actor = if ctx.actor.has_permission(Permission::PostStock) {
            ctx.actor.clone()
        } else {
            Actor {
                id: ctx.actor.id.clone(),
                display_name: ctx.actor.display_name.clone(),
                roles: vec![Role::WarehouseOperator, Role::QualityInspector],
                allowed_companies: vec![company.clone()],
                allowed_plants: vec![plant.clone()],
            }
        };

        let mut receipt_lines = Vec::with_capacity(validated_lines.len());
        let mut movements_json = Vec::with_capacity(validated_lines.len());

        for (auth_line, qty_received, lot, unit_cost) in validated_lines {
            let mut mvt = MovementRequest::goods_receipt_po(
                company.clone(),
                plant.clone(),
                sloc.clone(),
                PartId::new(&auth_line.item_id),
                Qty::new(qty_received, auth_line.unit),
                unit_cost,
                posting_date,
                format!("{}-RCV", rma.id),
            )
            .with_bucket(stock_bucket.clone())
            .with_order_id(rma.id.clone())
            .with_reason(format!("Customer RMA {} return receipt", rma.id));
            if let Some(ref lot_id) = lot {
                mvt = mvt.with_lot(lot_id.clone());
            }

            let posted = LedgerService::post_movement(db, &ledger_actor, &policy, mvt)?;
            let je_id = posted.journal_entry.as_ref().map(|j| j.id.clone());
            let val_total = round_2dp(posted.total_value.amount);

            receipt_lines.push(RmaReceiptLineRecord {
                item_id: auth_line.item_id.clone(),
                qty_received,
                lot_id: lot.as_ref().map(|l| l.as_str().to_string()),
                stock_event_id: posted.stock_event_id.to_string(),
                journal_entry_id: je_id.clone(),
                valuation_total: val_total,
            });
            movements_json.push(json!({
                "stock_event_id": posted.stock_event_id.to_string(),
                "journal_entry_id": je_id,
                "part_id": auth_line.item_id,
                "plant_id": plant.as_str(),
                "storage_location": sloc.as_str(),
                "bucket": bucket_str,
                "qty": posted.base_qty.value.normalize().to_string(),
                "unit": posted.base_qty.unit,
                "total_value": fmt_2dp(val_total),
                "currency": posted.total_value.currency.as_str(),
                "lot_id": lot.as_ref().map(|l| l.as_str()),
            }));
        }

        let recv_payload = RmaReceivedPayload {
            rma_id: rma.id.clone(),
            plant_id: plant.as_str().to_string(),
            storage_location: sloc.as_str().to_string(),
            bucket: bucket_str.to_string(),
            posting_date,
            inspection_notes: trim_opt(req.inspection_notes.as_deref()),
            lines: receipt_lines,
            received_by: ctx.actor.id.clone(),
            received_at: Utc::now(),
        };

        let ev = EventEnvelope::new(
            company.clone(),
            Some(plant),
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_RMA,
            &rma.id,
            EV_RMA_RECEIVED,
            serde_json::to_value(&recv_payload)?,
        );
        db.append(&[ev])?;

        let updated = load_single_rma(db, ctx.actor, Some(company.as_str()), &rma.id)?;
        let customers = load_customers_map(db, &company)?;

        Ok(json!({
            "rma": hydrate_rma_json(&updated, &customers, ctx.members),
            "stock_movements": movements_json,
        }))
    }

    pub fn issue_rma_credit_memo(
        db: &Arc<TenantDb>,
        ctx: &CrmContext<'_>,
        attachments_dir: &Path,
        id: &str,
        req: IssueCreditMemoRequest,
    ) -> ErpResult<Value> {
        let rma = load_single_rma(db, ctx.actor, req.company.as_deref(), id)?;
        let company = rma.company.clone();
        ensure_scope(ctx.actor, &company, None, "issue_rma_credit_memo")?;

        if let Some(ref existing_cm) = rma.credit_memo {
            return Err(ErpError::Validation(format!(
                "credit memo '{}' has already been issued for RMA '{}'",
                existing_cm.credit_memo_id, rma.id
            )));
        }

        let has_physical_receipt =
            rma.status == "received" || rma.total_received_qty() > Decimal::ZERO;
        let adjustment_reason = trim_opt(req.adjustment_reason.as_deref());
        if !has_physical_receipt {
            if !req.allow_without_receipt {
                return Err(ErpError::Validation(format!(
                    "RMA '{}' cannot be credited before returned goods are physically received. Record a return receipt first, or pass allow_without_receipt with an adjustment_reason for a non-return price concession.",
                    rma.id
                )));
            }
            if adjustment_reason.is_none() {
                return Err(ErpError::Validation(
                    "crediting an unreceived RMA with allow_without_receipt requires a non-empty adjustment_reason".into(),
                ));
            }
        }

        let credit_total = match req.amount {
            Some(a) => {
                if a <= Decimal::ZERO {
                    return Err(ErpError::Validation(
                        "credit memo amount must be greater than zero".into(),
                    ));
                }
                round_2dp(a)
            }
            None => {
                let received_val = rma.total_received_value();
                if received_val > Decimal::ZERO {
                    received_val
                } else {
                    rma.total_authorized_value()
                }
            }
        };
        if credit_total <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "credit memo total must be greater than zero; supply unit prices on RMA lines or an explicit amount".into(),
            ));
        }

        let posting_date = match trim_opt(req.posting_date.as_deref()) {
            Some(raw) => parse_naive_date(&raw, "posting_date")?,
            None => today_utc(),
        };

        let ws = BooksWorkspace::open_on_tenant_db(
            Arc::clone(db),
            company.clone(),
            attachments_dir.to_path_buf(),
            None,
        )?;
        let catalog = load_accounts_catalog(&ws)?;

        let revenue_account = match trim_opt(req.revenue_account.as_deref()) {
            Some(code) => code,
            None => {
                if catalog
                    .get(&AccountCode::from(accounts::PRODUCT_REVENUE))
                    .is_some_and(|a| a.active)
                {
                    accounts::PRODUCT_REVENUE.to_string()
                } else {
                    catalog
                        .values()
                        .find(|a| {
                            a.active
                                && (a.role == AccountRole::Revenue
                                    || a.account_type == AccountType::Revenue)
                        })
                        .map(|a| a.code.as_str().to_string())
                        .unwrap_or_else(|| accounts::PRODUCT_REVENUE.to_string())
                }
            }
        };

        let ar_account = match trim_opt(req.ar_account.as_deref()) {
            Some(code) => code,
            None => {
                if catalog
                    .get(&AccountCode::from(accounts::ACCOUNTS_RECEIVABLE))
                    .is_some_and(|a| a.active)
                {
                    accounts::ACCOUNTS_RECEIVABLE.to_string()
                } else {
                    catalog
                        .values()
                        .find(|a| a.active && a.role == AccountRole::Receivable)
                        .map(|a| a.code.as_str().to_string())
                        .unwrap_or_else(|| accounts::ACCOUNTS_RECEIVABLE.to_string())
                }
            }
        };

        let seq = db.next_sequence(&format!("CM-{}", company.as_str()))?;
        let credit_memo_id = format!("CM-{seq:05}");
        let journal_entry_id = format!("JE-CM-{seq:05}");

        let memo_text = trim_opt(req.memo.as_deref()).unwrap_or_else(|| {
            let base = match rma.sales_order_id.as_deref() {
                Some(so) => format!(
                    "AR Credit Memo {credit_memo_id} for RMA {} (SO {so}, Customer {})",
                    rma.id,
                    rma.customer_id.as_str()
                ),
                None => format!(
                    "AR Credit Memo {credit_memo_id} for RMA {} (Customer {})",
                    rma.id,
                    rma.customer_id.as_str()
                ),
            };
            match adjustment_reason.as_deref() {
                Some(reason) => format!("{base} — Concession: {reason}"),
                None => base,
            }
        });

        let mut dims = DimensionTags::new();
        dims.doc_type = Some("DG".to_string());
        dims.custom
            .insert("customer_id".to_string(), rma.customer_id.as_str().to_string());
        dims.custom.insert("rma_id".to_string(), rma.id.clone());
        dims.custom
            .insert("credit_memo_id".to_string(), credit_memo_id.clone());
        if let Some(ref so_id) = rma.sales_order_id {
            dims.custom
                .insert("sales_order_id".to_string(), so_id.clone());
        }
        if let Some(ref reason) = adjustment_reason {
            dims.custom
                .insert("adjustment_reason".to_string(), reason.clone());
        }

        let je_req = PostManualJournalRequest {
            entry_id: journal_entry_id,
            date: posting_date,
            reference: format!("{credit_memo_id} / {}", rma.id),
            memo: memo_text.clone(),
            period_13_adjustment: false,
            lines: vec![
                ManualJournalLineInput {
                    account: revenue_account.clone(),
                    debit: Some(credit_total),
                    credit: None,
                    memo: format!("Sales return credit {credit_memo_id} ({})", rma.id),
                    dimensions: Some(dims.clone()),
                    cost_center: None,
                    wbs: None,
                },
                ManualJournalLineInput {
                    account: ar_account.clone(),
                    debit: None,
                    credit: Some(credit_total),
                    memo: format!(
                        "AR credit memo {credit_memo_id} for customer {}",
                        rma.customer_id.as_str()
                    ),
                    dimensions: Some(dims),
                    cost_center: None,
                    wbs: None,
                },
            ],
            sign_off: actor_sign_off(ctx.actor),
        };

        let posted_je = post_manual_journal(&ws, je_req)?;

        let cm_payload = RmaCreditMemoPayload {
            rma_id: rma.id.clone(),
            credit_memo_id,
            journal_entry_id: posted_je.entry.id.clone(),
            credit_total,
            currency: rma.currency.as_str().to_string(),
            revenue_account,
            ar_account,
            posting_date,
            memo: memo_text,
            adjustment_reason,
            issued_by: ctx.actor.id.clone(),
            issued_at: Utc::now(),
        };

        let ev = EventEnvelope::new(
            company.clone(),
            Some(rma.plant_id.clone()),
            &ctx.actor.id,
            CRM_WRITER_ID,
            AGG_RMA,
            &rma.id,
            EV_RMA_CREDITED,
            serde_json::to_value(&cm_payload)?,
        );
        db.append(&[ev])?;

        let updated = load_single_rma(db, ctx.actor, Some(company.as_str()), &rma.id)?;
        let customers = load_customers_map(db, &company)?;

        Ok(json!({
            "credit_memo": hydrate_credit_memo_json(&cm_payload),
            "journal_entry": posted_je.entry,
            "rma": hydrate_rma_json(&updated, &customers, ctx.members),
        }))
    }
}

fn actor_sign_off(actor: &Actor) -> ActionSignOff {
    let role_str = if actor.roles.is_empty() || actor.roles.iter().all(|r| *r == Role::Agent) {
        "agent"
    } else if actor.roles.contains(&Role::Admin) {
        "admin"
    } else if actor.roles.contains(&Role::Accountant) {
        "accountant"
    } else if actor.roles.contains(&Role::Buyer) {
        "buyer"
    } else if actor.roles.contains(&Role::SalesRep) {
        "sales"
    } else if actor.roles.contains(&Role::Planner) {
        "planner"
    } else if actor.roles.contains(&Role::WarehouseOperator) {
        "warehouse"
    } else if actor.roles.contains(&Role::ShopFloorOperator) {
        "shop_floor"
    } else if actor.roles.contains(&Role::Auditor) {
        "auditor"
    } else if actor.roles.contains(&Role::Engineer) {
        "engineer"
    } else if actor.roles.contains(&Role::QualityInspector) {
        "quality_inspector"
    } else {
        "agent"
    };
    ActionSignOff {
        confirmed: true,
        actor_id: Some(actor.id.clone()),
        display_name: Some(actor.display_name.clone()),
        role: Some(role_str.to_string()),
    }
}

fn build_rma_ledger_policy(
    db: &TenantDb,
    company: &CompanyCode,
    currency: Currency,
    items_map: &BTreeMap<String, ItemRecord>,
    rma_lines: &[RmaLinePayload],
) -> ErpResult<LedgerPolicy> {
    let existing_ledger = StockLedger::project(db, company)?;
    let mut policy = LedgerPolicy::new(currency)
        .with_writer(CRM_WRITER_ID)
        .with_company_currency(company.clone(), currency);

    let mut existing_part_cfg: BTreeMap<PartId, (Unit, ValuationMethod, InventoryClass)> =
        BTreeMap::new();
    for pos in existing_ledger.positions() {
        if pos.on_hand > Decimal::ZERO {
            existing_part_cfg.entry(pos.key.part_id.clone()).or_insert((
                pos.base_unit,
                pos.valuation_method,
                pos.inventory_class,
            ));
        }
    }

    for item in items_map.values() {
        let (base_unit, method, inv_class) =
            if let Some((u, m, c)) = existing_part_cfg.get(&item.id) {
                (*u, *m, *c)
            } else {
                let class = match item.kind {
                    ItemKind::Manufactured => InventoryClass::FinishedGoods,
                    _ => InventoryClass::Raw,
                };
                (item.base_unit, ValuationMethod::Fifo, class)
            };
        let mut cfg =
            PartValuationConfig::new(item.id.clone(), base_unit, method, inv_class, currency);
        for conv in &item.uom_conversions {
            if let Ok(from_u) = Unit::parse(&conv.from_unit)
                && conv.factor > Decimal::ZERO
            {
                cfg.unit_factors.insert(from_u, conv.factor);
            }
        }
        policy.register_company_part(company.clone(), cfg);
    }

    for line in rma_lines {
        let pid = PartId::new(&line.item_id);
        if !items_map.contains_key(&line.item_id) {
            let (base_unit, method, inv_class) =
                if let Some((u, m, c)) = existing_part_cfg.get(&pid) {
                    (*u, *m, *c)
                } else {
                    (line.unit, ValuationMethod::Fifo, InventoryClass::FinishedGoods)
                };
            let cfg = PartValuationConfig::new(pid, base_unit, method, inv_class, currency);
            policy.register_company_part(company.clone(), cfg);
        }
    }

    Ok(policy)
}

fn replay_rmas(events: Vec<EventEnvelope>) -> BTreeMap<String, RmaState> {
    let mut map: BTreeMap<String, RmaState> = BTreeMap::new();
    for ev in events {
        match ev.event_type.as_str() {
            EV_RMA_CREATED => {
                if let Ok(p) = serde_json::from_value::<RmaCreatedPayload>(ev.payload) {
                    let ccy = Currency::new(&p.currency).unwrap_or(Currency::USD);
                    map.insert(
                        p.id.clone(),
                        RmaState {
                            id: p.id,
                            company: ev.company,
                            customer_id: CustomerId::new(p.customer_id),
                            sales_order_id: p.sales_order_id,
                            plant_id: PlantId::new(p.plant_id),
                            currency: ccy,
                            status: "authorized".to_string(),
                            reason: p.reason,
                            notes: p.notes,
                            lines: p.lines,
                            received_by_item: BTreeMap::new(),
                            receipts: Vec::new(),
                            credit_memo: None,
                            created_by: p.created_by,
                            created_by_display_name: p.created_by_display_name,
                            created_at: p.created_at,
                            updated_at: p.created_at,
                        },
                    );
                }
            }
            EV_RMA_RECEIVED => {
                if let Ok(p) = serde_json::from_value::<RmaReceivedPayload>(ev.payload)
                    && let Some(st) = map.get_mut(&p.rma_id)
                {
                    for rl in &p.lines {
                        *st.received_by_item
                            .entry(rl.item_id.clone())
                            .or_insert(Decimal::ZERO) += rl.qty_received;
                    }
                    if st.status != "credited" {
                        st.status = "received".to_string();
                    }
                    st.updated_at = p.received_at;
                    st.receipts.push(p);
                }
            }
            EV_RMA_CREDITED => {
                if let Ok(p) = serde_json::from_value::<RmaCreditMemoPayload>(ev.payload)
                    && let Some(st) = map.get_mut(&p.rma_id)
                {
                    st.status = "credited".to_string();
                    st.updated_at = p.issued_at;
                    st.credit_memo = Some(p);
                }
            }
            _ => {}
        }
    }
    map
}

fn load_company_rmas(db: &TenantDb, company: &CompanyCode) -> ErpResult<BTreeMap<String, RmaState>> {
    let events = db.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some(AGG_RMA.to_string()),
        ..Default::default()
    })?;
    Ok(replay_rmas(events))
}

fn load_single_rma(
    db: &TenantDb,
    actor: &Actor,
    requested_company: Option<&str>,
    id: &str,
) -> ErpResult<RmaState> {
    let trimmed = id.trim();
    let preferred = resolve_company(db, actor, requested_company)?;
    let evs = db.query(&EventFilter {
        company: Some(preferred),
        aggregate_type: Some(AGG_RMA.to_string()),
        aggregate_id: Some(trimmed.to_string()),
        ..Default::default()
    })?;
    if let Some(r) = replay_rmas(evs).remove(trimmed) {
        ensure_scope(actor, &r.company, None, "read_rma")?;
        return Ok(r);
    }
    if requested_company.is_none() {
        let all = db.query(&EventFilter {
            aggregate_type: Some(AGG_RMA.to_string()),
            aggregate_id: Some(trimmed.to_string()),
            ..Default::default()
        })?;
        if let Some(r) = replay_rmas(all).remove(trimmed) {
            ensure_scope(actor, &r.company, None, "read_rma")?;
            return Ok(r);
        }
    }
    Err(ErpError::NotFound(format!("RMA '{trimmed}' was not found")))
}

fn hydrate_credit_memo_json(cm: &RmaCreditMemoPayload) -> Value {
    json!({
        "rma_id": cm.rma_id,
        "credit_memo_id": cm.credit_memo_id,
        "journal_entry_id": cm.journal_entry_id,
        "credit_total": fmt_2dp(cm.credit_total),
        "currency": cm.currency,
        "revenue_account": cm.revenue_account,
        "ar_account": cm.ar_account,
        "posting_date": cm.posting_date,
        "memo": cm.memo,
        "adjustment_reason": cm.adjustment_reason,
        "issued_by": cm.issued_by,
        "issued_at": cm.issued_at,
    })
}

fn hydrate_rma_json(
    rma: &RmaState,
    customers: &BTreeMap<String, CustomerRecord>,
    members: &[MemberInfo],
) -> Value {
    let customer_name = customers
        .get(rma.customer_id.as_str())
        .map(|c| c.name.clone())
        .unwrap_or_else(|| rma.customer_id.as_str().to_string());
    let (created_by_name, _) = resolve_member_display(
        members,
        &rma.created_by,
        rma.created_by_display_name.as_deref(),
    );
    let lines_json: Vec<Value> = rma
        .lines
        .iter()
        .map(|l| {
            let received = rma.qty_received_for(&l.item_id);
            let remaining = (l.qty_authorized - received).max(Decimal::ZERO);
            json!({
                "line_no": l.line_no,
                "item_id": l.item_id,
                "description": l.description,
                "qty_authorized": l.qty_authorized.normalize().to_string(),
                "qty_received": received.normalize().to_string(),
                "qty_remaining": remaining.normalize().to_string(),
                "unit_price": fmt_2dp(l.unit_price),
                "unit_cost": l.unit_cost.normalize().to_string(),
                "unit": l.unit,
                "disposition": l.disposition,
            })
        })
        .collect();

    json!({
        "id": rma.id,
        "company": rma.company.as_str(),
        "customer_id": rma.customer_id.as_str(),
        "customer_name": customer_name,
        "sales_order_id": rma.sales_order_id,
        "plant_id": rma.plant_id.as_str(),
        "currency": rma.currency.as_str(),
        "status": rma.status,
        "reason": rma.reason,
        "notes": rma.notes,
        "authorized_total": fmt_2dp(rma.total_authorized_value()),
        "received_total": fmt_2dp(rma.total_received_value()),
        "lines": lines_json,
        "receipts": rma.receipts,
        "credit_memo": rma.credit_memo.as_ref().map(hydrate_credit_memo_json),
        "credit_memo_id": rma.credit_memo.as_ref().map(|c| c.credit_memo_id.as_str()),
        "journal_entry_id": rma.credit_memo.as_ref().map(|c| c.journal_entry_id.as_str()),
        "created_by": rma.created_by,
        "created_by_name": created_by_name,
        "created_at": rma.created_at,
        "updated_at": rma.updated_at,
    })
}
