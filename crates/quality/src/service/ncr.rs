//! Non-Conformance Report (NCR) lifecycle, physical stock quarantine, work-order quality holds,
//! MRB disposition with balanced GL postings, and ECO spawning from quality defects.

use bomcad_erp_core::{
    Actor, CompanyCode, EventEnvelope, EventStore, FiscalPeriod, JournalEntry, JournalLine, LotId,
    PartId, PlantId, Qty, Revision, SerialNo, Unit, WbsId, accounts,
};
use bomcad_ledger::{LedgerService, MovementRequest, StockBucket, StockLedger, StockPosition};
use bomcad_master::{
    EcoBomChangeRecord, EcoRecord, EcoRoutingChangeRecord, ItemKind, ItemRecord, MasterStore,
    WorkOrderRecord, WorkOrderStatus, capture_eco_workflow_snapshot, ensure_default_eco_workflows,
    has_master_schema,
};
use bomcad_platform_db::TenantDb;
use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{Disposition, DispositionDecision, Ncr, NcrId, NcrStatus, OpenNcrInput};

use super::{
    CapaMetaRecord, EVENT_CAPA_META, EVENT_NCR_META, FlexDecimal, NcrMetaRecord, QUALITY_WRITER_ID,
    QualityCaller, QualityError, QualityMember, QualityOutcome, QualityResult,
    append_journal_entry, build_member_display_name_map, build_quality_ledger_policy,
    bump_quality_rev, company_currency, default_plant, enforce_quality_or_eng_write,
    enforce_quality_write_role, enforce_tenant_read, hydrate_quality_engine, load_capa_meta,
    load_ncr_meta, parse_flexible_date, parse_mrb_disposition, parse_ncr_severity,
    resolve_company_code, resolve_quality_actor_name, serialize_ncr,
};

#[derive(Debug, Default, Deserialize)]
pub struct ListNcrsQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateNcrBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default, alias = "id")]
    pub ncr_id: Option<String>,
    #[serde(default)]
    pub work_order_id: Option<String>,
    #[serde(default)]
    pub inspection_record_id: Option<String>,
    pub part_id: String,
    #[serde(default)]
    pub revision: Option<String>,
    #[serde(default)]
    pub lot_id: Option<String>,
    #[serde(default)]
    pub serial_no: Option<String>,
    #[serde(default)]
    pub affected_qty: Option<FlexDecimal>,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub unit_cost: Option<FlexDecimal>,
    #[serde(default)]
    pub source_inventory_account: Option<String>,
    pub severity: String,
    pub description: String,
    #[serde(default)]
    pub defect_codes: Vec<String>,
    #[serde(default)]
    pub defect_code: Option<String>,
    #[serde(default)]
    pub storage_location: Option<String>,
    #[serde(default)]
    pub opened_at: Option<String>,
    #[serde(default)]
    pub wbs_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DispositionNcrBody {
    #[serde(default)]
    pub company: Option<String>,
    pub disposition: String,
    #[serde(default, alias = "notes", alias = "mrb_notes")]
    pub rationale: Option<String>,
    #[serde(default, alias = "authority", alias = "approved_by")]
    pub concession_approver: Option<String>,
    #[serde(default)]
    pub rework_routing_id: Option<String>,
    #[serde(default)]
    pub vendor_rma_ref: Option<String>,
    #[serde(default)]
    pub decided_at: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct SpawnQualityEcoBody {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub eco_id: Option<String>,
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub from_rev: Option<String>,
    #[serde(default)]
    pub to_rev: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub affected_op_seq: Option<u32>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub workflow_id: Option<String>,
    #[serde(default)]
    pub bom_changes: Vec<EcoBomChangeRecord>,
    #[serde(default)]
    pub routing_changes: Vec<EcoRoutingChangeRecord>,
}

pub fn list_ncrs(
    db: &TenantDb,
    caller: &QualityCaller,
    members: &[QualityMember],
    query: &ListNcrsQuery,
) -> QualityResult<Value> {
    let company = resolve_company_code(db, &caller.actor, query.company.as_deref())?;
    enforce_tenant_read(caller, &company)?;

    let wo_filter = query
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    let meta = load_ncr_meta(db, &company)?;
    let mut list: Vec<&Ncr> = qe
        .ncrs()
        .values()
        .filter(|n| caller.actor.can_access_scope(&n.company, Some(&n.plant)))
        .filter(|n| {
            wo_filter.is_none_or(|wo| {
                meta.get(n.id.as_str())
                    .and_then(|m| m.work_order_id.as_deref())
                    .or(n.work_order_id.as_deref())
                    == Some(wo)
            })
        })
        .collect();
    list.sort_by(|a, b| b.opened_at.cmp(&a.opened_at).then(a.id.cmp(&b.id)));

    let member_names = build_member_display_name_map(members, caller);
    let ncrs: Vec<Value> = list
        .into_iter()
        .map(|n| {
            let opened_by_name = resolve_quality_actor_name(&member_names, &n.opened_by);
            serialize_ncr(n, meta.get(n.id.as_str()), opened_by_name)
        })
        .collect();
    Ok(json!({
        "company": company.as_str(),
        "ncrs": ncrs,
    }))
}

fn resolve_stock_plant_for_ncr(
    db: &TenantDb,
    company: &CompanyCode,
    part_id: &str,
    lot_id: Option<&str>,
    serial_no: Option<&str>,
    storage_location: Option<&str>,
    qty_val: Decimal,
) -> Option<PlantId> {
    fn position_rank<'a>(
        p: &'a StockPosition,
        lot_id: Option<&str>,
        serial_no: Option<&str>,
        storage_location: Option<&str>,
        qty_val: Decimal,
    ) -> (u8, u8, u8, u8, &'a str) {
        let lot_rank = match lot_id {
            Some(lot) => u8::from(p.key.lot_id.as_ref().map(LotId::as_str) != Some(lot)),
            None => 0u8,
        };
        let serial_rank = match serial_no {
            Some(sn) => u8::from(p.key.serial_no.as_ref().map(SerialNo::as_str) != Some(sn)),
            None => u8::from(p.key.serial_no.is_some()),
        };
        let sloc_rank = match storage_location {
            Some(sl) => u8::from(p.key.storage_location.as_str() != sl),
            None => 0u8,
        };
        let qty_rank = u8::from(p.available() < qty_val);
        (
            lot_rank,
            serial_rank,
            sloc_rank,
            qty_rank,
            p.key.plant.as_str(),
        )
    }

    if part_id.is_empty() {
        return None;
    }
    let stock_ledger = StockLedger::project(db, company).ok()?;
    stock_ledger
        .positions()
        .filter(|p| {
            p.key.company == *company
                && p.key.part_id.as_str() == part_id
                && matches!(p.key.bucket, StockBucket::Unrestricted)
                && p.on_hand > Decimal::ZERO
                && p.available() > Decimal::ZERO
        })
        .min_by(|a, b| {
            position_rank(a, lot_id, serial_no, storage_location, qty_val).cmp(&position_rank(
                b,
                lot_id,
                serial_no,
                storage_location,
                qty_val,
            ))
        })
        .map(|p| p.key.plant.clone())
}

pub fn open_ncr(
    db: &TenantDb,
    caller: &QualityCaller,
    members: &[QualityMember],
    req: CreateNcrBody,
) -> QualityResult<QualityOutcome> {
    enforce_quality_write_role(caller)?;
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;
    let mut qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;

    let resolved_work_order_id: Option<String> = req
        .work_order_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            req.inspection_record_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|insp_id| qe.inspection(insp_id))
                .and_then(|rec| rec.work_order_id.clone())
        });

    let wo_rec = if let Some(ref wo_id) = resolved_work_order_id {
        db.with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            Ok(MasterStore::get::<WorkOrderRecord>(conn, wo_id)?.map(|s| s.data))
        })?
        .filter(|w| w.company == company)
    } else {
        None
    };
    let part_id_str = req.part_id.trim();
    let requested_lot = req
        .lot_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let requested_serial = req
        .serial_no
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let requested_sloc = req
        .storage_location
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let hint_qty = req
        .affected_qty
        .as_ref()
        .and_then(|v| v.parse("affected_qty").ok())
        .unwrap_or(Decimal::ONE);
    let plant = match req.plant.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PlantId::new(p),
        None => match wo_rec.as_ref() {
            Some(wo) => wo.plant_id.clone(),
            None => match resolve_stock_plant_for_ncr(
                db,
                &company,
                part_id_str,
                requested_lot,
                requested_serial,
                requested_sloc,
                hint_qty,
            ) {
                Some(stock_plant) => stock_plant,
                None => default_plant(db, &company, None)?,
            },
        },
    };
    let qe_actor = enforce_quality_or_eng_write(caller, &company, Some(&plant))?;

    if part_id_str.is_empty() {
        return Err(QualityError::Validation("part_id must not be empty".into()));
    }
    let item_rec = db
        .with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            Ok(MasterStore::get::<ItemRecord>(conn, part_id_str)?.map(|s| s.data))
        })?
        .filter(|i| i.company == company);

    let severity = parse_ncr_severity(&req.severity)?;
    let opened_at = match req.opened_at.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "opened_at")?,
        _ => Utc::now().date_naive(),
    };
    let ncr_id = match req
        .ncr_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => NcrId::new(id),
        None => {
            let seq = db.next_sequence(&format!("NCR-{}", company.as_str()))?;
            NcrId::new(format!("NCR-{}-{seq:04}", opened_at.format("%Y")))
        }
    };
    let revision = req
        .revision
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Revision::new)
        .or_else(|| wo_rec.as_ref().map(|w| w.revision.clone()))
        .or_else(|| item_rec.as_ref().and_then(|i| i.revision.clone()))
        .unwrap_or_else(|| Revision::new("A"));
    let qty_val = match req.affected_qty {
        Some(v) => v.parse("affected_qty")?,
        None => Decimal::ONE,
    };
    let unit = match req.unit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(u) => Unit::parse(u)?,
        None => item_rec.as_ref().map(|i| i.base_unit).unwrap_or(Unit::Ea),
    };
    let unit_cost = match req.unit_cost {
        Some(v) => v.parse("unit_cost")?,
        None => item_rec
            .as_ref()
            .map(|i| i.standard_unit_cost_6dp)
            .filter(|c| *c > Decimal::ZERO)
            .unwrap_or(Decimal::ZERO),
    };
    let currency = company_currency(db, &company)?;
    let source_inventory_account = req
        .source_inventory_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            if resolved_work_order_id.is_some() {
                accounts::INVENTORY_WIP.to_string()
            } else if let Some(ref item) = item_rec {
                if let Some(ref acct) = item.inventory_account {
                    acct.as_str().to_string()
                } else if item.kind == ItemKind::Manufactured {
                    accounts::INVENTORY_FG.to_string()
                } else {
                    accounts::INVENTORY_RAW.to_string()
                }
            } else {
                accounts::INVENTORY_WIP.to_string()
            }
        });

    let mut defect_codes: Vec<String> = req
        .defect_codes
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if let Some(dc) = req
        .defect_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !defect_codes.iter().any(|existing| existing == dc)
    {
        defect_codes.push(dc.to_string());
    }

    let out = qe.open_ncr(
        db,
        &qe_actor,
        OpenNcrInput {
            id: ncr_id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            inspection_record_id: req.inspection_record_id,
            part_id: PartId::new(part_id_str),
            revision,
            lot_id: req
                .lot_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(LotId::new),
            serial_no: req
                .serial_no
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(SerialNo::new),
            affected_qty: Qty::new(qty_val, unit),
            unit_cost,
            currency,
            source_inventory_account,
            severity,
            description: req.description.trim().to_string(),
            defect_codes,
            opened_at,
            wbs_id: req
                .wbs_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(WbsId::new)
                .or_else(|| wo_rec.as_ref().and_then(|w| w.wbs_id.clone())),
        },
    )?;

    let mut quarantined_in_stock_ledger = false;
    let mut posted_journal_entry: Option<JournalEntry> = None;
    let mut quarantined_value = Decimal::ZERO;
    let mut quarantined_qty = Decimal::ZERO;
    let mut quarantined_storage_location: Option<String> = None;
    let mut quarantined_source_bucket: Option<StockBucket> = None;
    let mut quarantine_failure_reason: Option<String> = None;

    if let Ok(stock_ledger) = StockLedger::project(db, &company) {
        let requested_sloc = req
            .storage_location
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let matched_pos = stock_ledger
            .positions()
            .filter(|p| {
                p.key.company == company
                    && p.key.plant == plant
                    && p.key.part_id == out.ncr.part_id
                    && p.key.bucket.can_issue_or_deliver()
                    && requested_sloc.is_none_or(|sl| p.key.storage_location.as_str() == sl)
                    && match out.ncr.lot_id.as_ref() {
                        Some(lot) => p.key.lot_id.as_ref() == Some(lot),
                        None => true,
                    }
                    && match out.ncr.serial_no.as_ref() {
                        Some(sn) => p.key.serial_no.as_ref() == Some(sn),
                        None => p.key.serial_no.is_none(),
                    }
                    && p.available() >= qty_val
            })
            .min_by_key(|p| {
                let bucket_rank = if matches!(p.key.bucket, StockBucket::Unrestricted) {
                    0u8
                } else {
                    1u8
                };
                let lot_rank = if out.ncr.lot_id.is_none() && p.key.lot_id.is_none() {
                    0u8
                } else {
                    1u8
                };
                (
                    bucket_rank,
                    lot_rank,
                    p.key.storage_location.as_str().to_string(),
                )
            })
            .cloned();

        if let Some(pos) = matched_pos {
            let policy = build_quality_ledger_policy(
                db,
                &company,
                Some((
                    &out.ncr.part_id,
                    pos.base_unit,
                    pos.valuation_method,
                    pos.inventory_class,
                )),
            )?;
            let mut mvt = MovementRequest::move_to_quarantine(
                company.clone(),
                plant.clone(),
                pos.key.storage_location.clone(),
                out.ncr.part_id.clone(),
                Qty::new(qty_val, unit),
                opened_at,
                out.ncr.id.as_str(),
            );
            mvt.bucket = pos.key.bucket.clone();
            mvt.lot_id = pos.key.lot_id.clone();
            mvt.serial_no = pos.key.serial_no.clone();
            mvt.wbs_id = out.ncr.wbs_id.clone();
            mvt.order_id = resolved_work_order_id.clone();
            mvt.reason = Some(format!(
                "NCR {} physical quarantine: {}",
                out.ncr.id.as_str(),
                out.ncr.description
            ));
            let sys_actor = Actor::system_admin(caller.actor.id.clone());
            match LedgerService::post_movement(db, &sys_actor, &policy, mvt) {
                Ok(mvt_res) => {
                    quarantined_in_stock_ledger = true;
                    quarantined_qty = qty_val;
                    quarantined_value = mvt_res.total_value.amount;
                    quarantined_storage_location =
                        Some(pos.key.storage_location.as_str().to_string());
                    quarantined_source_bucket = Some(pos.key.bucket.clone());
                    posted_journal_entry = mvt_res.journal_entry;
                }
                Err(err) => {
                    quarantine_failure_reason = Some(err.to_string());
                }
            }
        }
    }

    let (quarantine_status, quarantine_warning) = if quarantined_in_stock_ledger {
        ("quarantined".to_string(), None)
    } else {
        let lot_clause = out
            .ncr
            .lot_id
            .as_ref()
            .map(|l| format!(" (lot '{}')", l.as_str()))
            .unwrap_or_default();
        let detail = quarantine_failure_reason
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        (
            "not_in_stock".to_string(),
            Some(format!(
                "No unrestricted shelf stock of '{}'{lot_clause} was available for {} {}; no physical quarantine transfer or GL 1340 entry was posted{detail}.",
                out.ncr.part_id.as_str(),
                qty_val,
                unit,
            )),
        )
    };

    let mut events = Vec::new();
    let mut wo_quality_hold_placed = false;
    let mut prior_work_order_status: Option<WorkOrderStatus> = None;
    if let Some(ref wo_id) = resolved_work_order_id {
        let (placed, held_plant, prev_status) = db.with_writer_tx(|tx| {
            if !has_master_schema(tx)? {
                return Ok((false, None, None));
            }
            if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id)?
                && stored.data.company == company
                && !matches!(
                    stored.data.status,
                    WorkOrderStatus::Completed
                        | WorkOrderStatus::Closed
                        | WorkOrderStatus::Cancelled
                )
            {
                let prev = stored.data.status;
                let captured_prev = (prev != WorkOrderStatus::OnHold).then_some(prev);
                if prev != WorkOrderStatus::OnHold {
                    stored.data.status = WorkOrderStatus::OnHold;
                    let _ = MasterStore::update(tx, &stored.data, stored.version)?;
                }
                return Ok((true, Some(stored.data.plant_id.clone()), captured_prev));
            }
            Ok((false, None, None))
        })?;

        if placed {
            wo_quality_hold_placed = true;
            prior_work_order_status = prev_status;
            let hold_env = EventEnvelope::new(
                company.clone(),
                held_plant.or_else(|| Some(plant.clone())),
                &caller.actor.id,
                QUALITY_WRITER_ID,
                "wo",
                wo_id,
                "wo.quality_hold_placed",
                json!({
                    "work_order_id": wo_id,
                    "ncr_id": out.ncr.id.as_str(),
                    "part_id": out.ncr.part_id.as_str(),
                    "severity": out.ncr.severity,
                    "reason": out.ncr.description,
                    "quality_hold": true,
                    "prior_status": prior_work_order_status,
                    "placed_by": caller.actor.id,
                    "placed_at": opened_at.to_string(),
                }),
            );
            db.append(&[hold_env])?;
            events.push(json!({
                "kind": "wo.quality_hold_placed",
                "company": company.as_str(),
                "work_order_id": wo_id,
                "ncr_id": out.ncr.id.as_str(),
                "actor": caller.actor.id,
            }));
        }
    }

    let gl_journal_entry_id = posted_journal_entry.as_ref().map(|j| j.id.clone());
    let meta = NcrMetaRecord {
        ncr_id: ncr_id.as_str().to_string(),
        work_order_id: resolved_work_order_id,
        linked_eco_id: None,
        quarantined_in_stock_ledger,
        quarantine_status: Some(quarantine_status.clone()),
        quarantine_warning: quarantine_warning.clone(),
        quarantined_storage_location,
        quarantined_source_bucket,
        quarantined_qty: Some(quarantined_qty.to_string()),
        quarantined_value: Some(quarantined_value.to_string()),
        gl_journal_entry_id: gl_journal_entry_id.clone(),
        work_order_quality_hold_placed: wo_quality_hold_placed,
        prior_work_order_status,
        quarantine_released: false,
        disposition_movement_event_id: None,
        disposition_journal_entry_id: None,
    };
    let meta_env = EventEnvelope::new(
        company.clone(),
        Some(plant),
        &caller.actor.id,
        QUALITY_WRITER_ID,
        "ncr",
        ncr_id.as_str(),
        EVENT_NCR_META,
        serde_json::to_value(&meta)
            .map_err(|e| QualityError::Internal(format!("serializing NCR meta: {e}")))?,
    );
    db.append(&[meta_env])?;

    events.push(json!({
        "kind": "ncr.opened",
        "company": company.as_str(),
        "ncr_id": out.ncr.id.as_str(),
        "part_id": out.ncr.part_id.as_str(),
        "severity": out.ncr.severity,
        "quarantined_in_stock_ledger": quarantined_in_stock_ledger,
        "quarantine_status": quarantine_status,
        "work_order_quality_hold_placed": wo_quality_hold_placed,
        "actor": caller.actor.id,
    }));

    let member_names = build_member_display_name_map(members, caller);
    let opened_by_name = resolve_quality_actor_name(&member_names, &out.ncr.opened_by);
    Ok(QualityOutcome {
        data: json!({
            "ncr": serialize_ncr(&out.ncr, Some(&meta), opened_by_name),
            "journal_entry": posted_journal_entry,
            "quarantined_in_stock_ledger": quarantined_in_stock_ledger,
            "quarantine_status": quarantine_status,
            "quarantine_warning": quarantine_warning,
            "quarantined_qty": quarantined_qty.to_string(),
            "quarantined_value": quarantined_value.to_string(),
            "gl_journal_entry_id": gl_journal_entry_id,
            "work_order_quality_hold_placed": wo_quality_hold_placed,
        }),
        events,
    })
}

pub fn disposition_ncr(
    db: &TenantDb,
    caller: &QualityCaller,
    members: &[QualityMember],
    id: &str,
    req: DispositionNcrBody,
) -> QualityResult<QualityOutcome> {
    enforce_quality_write_role(caller)?;
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;

    let mut qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    let ncr_id = NcrId::new(id.trim());
    let existing = qe
        .ncr(&ncr_id)
        .cloned()
        .ok_or_else(|| QualityError::NotFound(format!("NCR '{}' not found", ncr_id.as_str())))?;
    let qe_actor = enforce_quality_or_eng_write(caller, &company, Some(&existing.plant))?;

    let disposition = parse_mrb_disposition(&req.disposition)?;
    let rationale = req
        .rationale
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            QualityError::Validation("Please provide an MRB rationale for this disposition".into())
        })?
        .to_string();
    let decided_at = match req.decided_at.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => parse_flexible_date(s, "decided_at")?,
        _ => Utc::now().date_naive(),
    };

    let clean_opt = |opt: Option<String>| -> Option<String> {
        opt.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    };
    let concession_approver = clean_opt(req.concession_approver)
        .or_else(|| (disposition == Disposition::UseAsIs).then(|| caller.display_name.clone()));
    let rework_routing_id = clean_opt(req.rework_routing_id).or_else(|| {
        (disposition == Disposition::Rework).then(|| format!("RWK-{}", existing.part_id.as_str()))
    });
    let vendor_rma_ref = clean_opt(req.vendor_rma_ref).or_else(|| {
        (disposition == Disposition::ReturnToVendor)
            .then(|| format!("RMA-{}", existing.id.as_str()))
    });

    let decision = DispositionDecision {
        disposition,
        decided_by: caller.actor.id.clone(),
        decided_at,
        rationale,
        concession_approver,
        rework_routing_id: rework_routing_id.clone(),
        vendor_rma_ref: vendor_rma_ref.clone(),
        financial_impact: None,
    };

    let mut ncr_meta = load_ncr_meta(db, &company)?;
    let existing_meta = ncr_meta.get(existing.id.as_str()).cloned();

    let out = qe.disposition_ncr(db, &qe_actor, &ncr_id, decision)?;

    let linked_work_order_id = existing_meta
        .as_ref()
        .and_then(|m| m.work_order_id.clone())
        .or_else(|| out.ncr.work_order_id.clone());
    let quarantined_qty_num = existing_meta
        .as_ref()
        .and_then(|m| m.quarantined_qty.as_deref())
        .and_then(|s| s.parse::<Decimal>().ok())
        .unwrap_or_else(|| {
            if existing_meta
                .as_ref()
                .is_some_and(|m| m.quarantined_in_stock_ledger)
            {
                out.ncr.affected_qty.value
            } else {
                Decimal::ZERO
            }
        });
    let has_physical_quarantine = existing_meta
        .as_ref()
        .is_some_and(|m| m.quarantined_in_stock_ledger && !m.quarantine_released)
        && quarantined_qty_num > Decimal::ZERO;

    let mut quarantine_released = false;
    let mut disposition_movement_event_id: Option<String> = None;
    let mut posted_disposition_je: Option<JournalEntry> = None;
    let mut next_quarantine_status: Option<String> = None;

    if has_physical_quarantine
        && let Ok(stock_ledger) = StockLedger::project(db, &company)
    {
        let saved_sloc = existing_meta
            .as_ref()
            .and_then(|m| m.quarantined_storage_location.as_deref());
        let matched_q_pos = stock_ledger
            .positions()
            .filter(|p| {
                p.key.company == company
                    && p.key.plant == out.ncr.plant
                    && p.key.part_id == out.ncr.part_id
                    && matches!(p.key.bucket, StockBucket::Quarantine)
                    && match out.ncr.lot_id.as_ref() {
                        Some(lot) => p.key.lot_id.as_ref() == Some(lot),
                        None => true,
                    }
                    && match out.ncr.serial_no.as_ref() {
                        Some(sn) => p.key.serial_no.as_ref() == Some(sn),
                        None => p.key.serial_no.is_none(),
                    }
                    && p.on_hand > Decimal::ZERO
            })
            .min_by_key(|p| {
                let sloc_rank = if saved_sloc.is_some_and(|s| p.key.storage_location.as_str() == s)
                {
                    0u8
                } else {
                    1u8
                };
                let qty_rank = if p.on_hand >= quarantined_qty_num {
                    0u8
                } else {
                    1u8
                };
                (
                    sloc_rank,
                    qty_rank,
                    p.key.storage_location.as_str().to_string(),
                )
            })
            .cloned();

        if let Some(pos) = matched_q_pos {
            let policy = build_quality_ledger_policy(
                db,
                &company,
                Some((
                    &out.ncr.part_id,
                    pos.base_unit,
                    pos.valuation_method,
                    pos.inventory_class,
                )),
            )?;
            let movement_date = decided_at.max(out.ncr.opened_at);
            let move_qty = Qty::new(quarantined_qty_num, out.ncr.affected_qty.unit);
            let restore_bucket = existing_meta
                .as_ref()
                .and_then(|m| m.quarantined_source_bucket.clone())
                .unwrap_or(StockBucket::Unrestricted);
            let sys_actor = Actor::system_admin(caller.actor.id.clone());

            match disposition {
                Disposition::UseAsIs => {
                    let mut mvt = MovementRequest::release_from_quarantine(
                        company.clone(),
                        out.ncr.plant.clone(),
                        pos.key.storage_location.clone(),
                        out.ncr.part_id.clone(),
                        move_qty,
                        movement_date,
                        out.ncr.id.as_str(),
                    );
                    mvt.dest_bucket = Some(restore_bucket);
                    mvt.lot_id = pos.key.lot_id.clone();
                    mvt.serial_no = pos.key.serial_no.clone();
                    mvt.wbs_id = out.ncr.wbs_id.clone();
                    mvt.order_id = linked_work_order_id.clone();
                    mvt.reason = Some(format!(
                        "MRB UseAsIs release for NCR {}",
                        out.ncr.id.as_str()
                    ));
                    let res = LedgerService::post_movement(db, &sys_actor, &policy, mvt)?;
                    quarantine_released = true;
                    disposition_movement_event_id = Some(res.stock_event_id.to_string());
                    posted_disposition_je = res.journal_entry;
                    next_quarantine_status = Some("released".to_string());
                }
                Disposition::Scrap => {
                    let mut mvt = MovementRequest::scrap(
                        company.clone(),
                        out.ncr.plant.clone(),
                        pos.key.storage_location.clone(),
                        out.ncr.part_id.clone(),
                        move_qty,
                        movement_date,
                        out.ncr.id.as_str(),
                    );
                    mvt.bucket = StockBucket::Quarantine;
                    mvt.lot_id = pos.key.lot_id.clone();
                    mvt.serial_no = pos.key.serial_no.clone();
                    mvt.wbs_id = out.ncr.wbs_id.clone();
                    mvt.order_id = linked_work_order_id.clone();
                    mvt.reason = Some(format!(
                        "MRB Scrap write-off for NCR {}",
                        out.ncr.id.as_str()
                    ));
                    let res = LedgerService::post_movement(db, &sys_actor, &policy, mvt)?;
                    quarantine_released = true;
                    disposition_movement_event_id = Some(res.stock_event_id.to_string());
                    posted_disposition_je = res.journal_entry;
                    next_quarantine_status = Some("scrapped".to_string());
                }
                Disposition::ReturnToVendor => {
                    let rma_ref = vendor_rma_ref
                        .clone()
                        .unwrap_or_else(|| format!("RMA-{}", out.ncr.id.as_str()));
                    let mut mvt = MovementRequest::scrap(
                        company.clone(),
                        out.ncr.plant.clone(),
                        pos.key.storage_location.clone(),
                        out.ncr.part_id.clone(),
                        move_qty,
                        movement_date,
                        rma_ref.clone(),
                    );
                    mvt.bucket = StockBucket::Quarantine;
                    mvt.lot_id = pos.key.lot_id.clone();
                    mvt.serial_no = pos.key.serial_no.clone();
                    mvt.wbs_id = out.ncr.wbs_id.clone();
                    mvt.order_id = linked_work_order_id.clone();
                    mvt.reason = Some(format!(
                        "MRB ReturnToVendor ({rma_ref}) for NCR {}",
                        out.ncr.id.as_str()
                    ));
                    let res = LedgerService::post_movement(db, &sys_actor, &policy, mvt)?;
                    quarantine_released = true;
                    disposition_movement_event_id = Some(res.stock_event_id.to_string());
                    next_quarantine_status = Some("returned_to_vendor".to_string());

                    if res.total_value.amount > Decimal::ZERO {
                        let reclass_seq =
                            db.next_sequence(&format!("JE-RTV-{}", company.as_str()))?;
                        let reclass_je = JournalEntry {
                            id: format!("JE-RTV-{}-{reclass_seq:04}", out.ncr.id.as_str()),
                            company: company.clone(),
                            posting_date: movement_date,
                            document_date: movement_date,
                            period: FiscalPeriod::from_date(movement_date),
                            reference: rma_ref.clone(),
                            source_event_id: Some(res.stock_event_id),
                            reverses_entry_id: None,
                            lines: vec![
                                JournalLine::debit(
                                    accounts::GR_IR_CLEARING,
                                    res.total_value.amount,
                                    res.total_value.currency,
                                    format!(
                                        "MRB ReturnToVendor {rma_ref} claim for NCR {}",
                                        out.ncr.id.as_str()
                                    ),
                                )
                                .with_wbs(out.ncr.wbs_id.clone())
                                .with_part(Some(out.ncr.part_id.clone()), pos.key.lot_id.clone()),
                                JournalLine::credit(
                                    accounts::SCRAP_CYCLE_VARIANCE,
                                    res.total_value.amount,
                                    res.total_value.currency,
                                    format!(
                                        "Reclassify RTV {rma_ref} out of scrap variance ({})",
                                        out.ncr.id.as_str()
                                    ),
                                )
                                .with_wbs(out.ncr.wbs_id.clone())
                                .with_part(Some(out.ncr.part_id.clone()), pos.key.lot_id.clone()),
                            ],
                            posted_by: caller.actor.id.clone(),
                        };
                        append_journal_entry(
                            db,
                            &caller.actor.id,
                            Some(&out.ncr.plant),
                            &reclass_je,
                        )?;
                        posted_disposition_je = Some(reclass_je);
                    } else {
                        posted_disposition_je = res.journal_entry;
                    }
                }
                Disposition::Rework => {
                    let mut rel_mvt = MovementRequest::release_from_quarantine(
                        company.clone(),
                        out.ncr.plant.clone(),
                        pos.key.storage_location.clone(),
                        out.ncr.part_id.clone(),
                        move_qty,
                        movement_date,
                        out.ncr.id.as_str(),
                    );
                    rel_mvt.dest_bucket = Some(restore_bucket.clone());
                    rel_mvt.lot_id = pos.key.lot_id.clone();
                    rel_mvt.serial_no = pos.key.serial_no.clone();
                    rel_mvt.wbs_id = out.ncr.wbs_id.clone();
                    rel_mvt.order_id = linked_work_order_id.clone();
                    rel_mvt.reason = Some(format!(
                        "MRB Rework release from quarantine for NCR {}",
                        out.ncr.id.as_str()
                    ));
                    let _ = LedgerService::post_movement(db, &sys_actor, &policy, rel_mvt)?;

                    let rework_order_id = linked_work_order_id
                        .clone()
                        .or(rework_routing_id.clone())
                        .unwrap_or_else(|| format!("RWK-{}", out.ncr.id.as_str()));
                    let mut wip_mvt = MovementRequest::goods_issue_to_order(
                        company.clone(),
                        out.ncr.plant.clone(),
                        pos.key.storage_location.clone(),
                        out.ncr.part_id.clone(),
                        move_qty,
                        movement_date,
                        rework_order_id,
                    );
                    wip_mvt.bucket = restore_bucket.clone();
                    wip_mvt.lot_id = pos.key.lot_id.clone();
                    wip_mvt.serial_no = pos.key.serial_no.clone();
                    wip_mvt.wbs_id = restore_bucket
                        .wbs_id()
                        .cloned()
                        .or_else(|| out.ncr.wbs_id.clone());
                    wip_mvt.reason = Some(format!(
                        "MRB Rework issue to WIP for NCR {}",
                        out.ncr.id.as_str()
                    ));
                    let wip_res = LedgerService::post_movement(db, &sys_actor, &policy, wip_mvt)?;
                    quarantine_released = true;
                    disposition_movement_event_id = Some(wip_res.stock_event_id.to_string());
                    posted_disposition_je = wip_res.journal_entry;
                    next_quarantine_status = Some("rework".to_string());
                }
            }
        }
    }

    let mut events = Vec::new();
    let mut wo_quality_hold_released = false;
    let mut restored_wo_status: Option<WorkOrderStatus> = None;
    if let Some(ref wo_id) = linked_work_order_id {
        let other_open_ncr_holds_wo = qe.ncrs().values().any(|other| {
            other.id != out.ncr.id
                && other.status == NcrStatus::Open
                && ncr_meta
                    .get(other.id.as_str())
                    .and_then(|m| m.work_order_id.as_deref())
                    .or(other.work_order_id.as_deref())
                    == Some(wo_id.as_str())
        });
        if !other_open_ncr_holds_wo {
            let target_status = existing_meta
                .as_ref()
                .and_then(|m| m.prior_work_order_status)
                .or_else(|| {
                    ncr_meta
                        .values()
                        .filter(|m| m.work_order_id.as_deref() == Some(wo_id.as_str()))
                        .find_map(|m| m.prior_work_order_status)
                })
                .filter(|st| {
                    !matches!(
                        st,
                        WorkOrderStatus::OnHold
                            | WorkOrderStatus::Completed
                            | WorkOrderStatus::Closed
                            | WorkOrderStatus::Cancelled
                    )
                })
                .unwrap_or(WorkOrderStatus::Released);
            let (released, rel_plant) = db.with_writer_tx(|tx| {
                if !has_master_schema(tx)? {
                    return Ok((false, None));
                }
                if let Some(mut stored) = MasterStore::get::<WorkOrderRecord>(tx, wo_id)?
                    && stored.data.company == company
                    && stored.data.status == WorkOrderStatus::OnHold
                {
                    stored.data.status = target_status;
                    let _ = MasterStore::update(tx, &stored.data, stored.version)?;
                    return Ok((true, Some(stored.data.plant_id.clone())));
                }
                Ok((false, None))
            })?;

            if released {
                wo_quality_hold_released = true;
                restored_wo_status = Some(target_status);
                let rel_env = EventEnvelope::new(
                    company.clone(),
                    rel_plant.or_else(|| Some(out.ncr.plant.clone())),
                    &caller.actor.id,
                    QUALITY_WRITER_ID,
                    "wo",
                    wo_id,
                    "wo.quality_hold_released",
                    json!({
                        "work_order_id": wo_id,
                        "ncr_id": out.ncr.id.as_str(),
                        "disposition": disposition,
                        "restored_status": target_status,
                        "released_by": caller.actor.id,
                        "released_at": decided_at.to_string(),
                    }),
                );
                db.append(&[rel_env])?;
                events.push(json!({
                    "kind": "wo.quality_hold_released",
                    "company": company.as_str(),
                    "work_order_id": wo_id,
                    "ncr_id": out.ncr.id.as_str(),
                    "restored_status": target_status,
                    "actor": caller.actor.id,
                }));
            }
        }
    }

    if quarantine_released || posted_disposition_je.is_some() {
        let mut updated_meta = existing_meta.unwrap_or_else(|| NcrMetaRecord {
            ncr_id: out.ncr.id.as_str().to_string(),
            ..Default::default()
        });
        updated_meta.ncr_id = out.ncr.id.as_str().to_string();
        if quarantine_released {
            updated_meta.quarantine_released = true;
            updated_meta.quarantine_status = next_quarantine_status;
        }
        if disposition_movement_event_id.is_some() {
            updated_meta.disposition_movement_event_id = disposition_movement_event_id.clone();
        }
        if let Some(ref je) = posted_disposition_je {
            updated_meta.disposition_journal_entry_id = Some(je.id.clone());
        }
        let meta_env = EventEnvelope::new(
            company.clone(),
            Some(out.ncr.plant.clone()),
            &caller.actor.id,
            QUALITY_WRITER_ID,
            "ncr",
            out.ncr.id.as_str(),
            EVENT_NCR_META,
            serde_json::to_value(&updated_meta)
                .map_err(|e| QualityError::Internal(format!("serializing NCR meta: {e}")))?,
        );
        db.append(&[meta_env])?;
        ncr_meta.insert(out.ncr.id.as_str().to_string(), updated_meta);
    }

    events.push(json!({
        "kind": "ncr.dispositioned",
        "company": company.as_str(),
        "ncr_id": out.ncr.id.as_str(),
        "disposition": disposition,
        "quarantine_released": quarantine_released,
        "work_order_hold_released": wo_quality_hold_released,
        "actor": caller.user_id,
    }));

    let member_names = build_member_display_name_map(members, caller);
    let opened_by_name = resolve_quality_actor_name(&member_names, &out.ncr.opened_by);
    Ok(QualityOutcome {
        data: json!({
            "ncr": serialize_ncr(&out.ncr, ncr_meta.get(out.ncr.id.as_str()), opened_by_name),
            "journal_entry": posted_disposition_je,
            "quarantine_released": quarantine_released,
            "stock_movement_event_id": disposition_movement_event_id,
            "work_order_hold_released": wo_quality_hold_released,
            "restored_work_order_status": restored_wo_status,
        }),
        events,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_eco_from_quality(
    db: &TenantDb,
    company: &CompanyCode,
    plant: &PlantId,
    caller: &QualityCaller,
    req: SpawnQualityEcoBody,
    default_part_id: PartId,
    default_from_rev: Revision,
    default_title: String,
    source_ncr_id: Option<String>,
    source_capa_id: Option<String>,
    wbs_id: Option<WbsId>,
) -> QualityResult<(EcoRecord, Option<u32>, Value)> {
    let part_id = req
        .part_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PartId::new)
        .unwrap_or(default_part_id);

    let item_rev = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(None);
        }
        Ok(MasterStore::get::<ItemRecord>(conn, part_id.as_str())?.and_then(|s| s.data.revision))
    })?;
    let from_rev = req
        .from_rev
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Revision::new)
        .or(item_rev)
        .unwrap_or(default_from_rev);
    let to_rev = req
        .to_rev
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Revision::new)
        .unwrap_or_else(|| Revision::new(bump_quality_rev(from_rev.as_str())));

    let eco_id = match req
        .eco_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(id) => id.to_string(),
        None => {
            let seq = db.next_sequence(&format!("ECO-{}", company.as_str()))?;
            format!("ECO-{}-{seq:04}", Utc::now().format("%Y"))
        }
    };
    if db.get_eco(&eco_id)?.is_some() {
        return Err(QualityError::Conflict(format!("Change order {eco_id} already exists.")));
    }
    if let Some(id) = source_ncr_id.as_ref()
        && let Some(other) = load_ncr_meta(db, company)?.remove(id).and_then(|m| m.linked_eco_id)
    {
        return Err(QualityError::Conflict(format!("{id} is already linked to {other}.")));
    }
    if let Some(id) = source_capa_id.as_ref()
        && let Some(other) = load_capa_meta(db, company)?.remove(id).and_then(|m| m.linked_eco_id)
        && !other.is_empty()
    {
        return Err(QualityError::Conflict(format!("{id} is already linked to {other}.")));
    }
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or(default_title);

    let workflows = ensure_default_eco_workflows(db, company)?;
    let requested_wf_id = req
        .workflow_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let resolved_workflow = if let Some(req_wf) = requested_wf_id {
        db.get_eco_workflow(req_wf)?
            .filter(|w| w.company == *company)
            .or_else(|| workflows.iter().find(|w| w.workflow_id == req_wf).cloned())
    } else {
        workflows
            .iter()
            .find(|w| w.lane.eq_ignore_ascii_case("quality_capa_fix"))
            .or_else(|| workflows.iter().find(|w| w.workflow_id == "WF-CAPA-FIX"))
            .or_else(|| workflows.iter().find(|w| w.is_default))
            .or_else(|| workflows.first())
            .cloned()
    };
    let workflow_id = resolved_workflow
        .as_ref()
        .map(|w| w.workflow_id.clone())
        .or_else(|| requested_wf_id.map(ToOwned::to_owned))
        .unwrap_or_else(|| "WF-CAPA-FIX".to_string());
    let lane = resolved_workflow
        .as_ref()
        .map(|w| w.lane.clone())
        .unwrap_or_else(|| "quality_capa_fix".to_string());

    let eco = EcoRecord {
        eco_id: eco_id.clone(),
        company: company.clone(),
        part_id: part_id.clone(),
        from_rev,
        to_rev,
        title,
        reason: Some("quality_defect".to_string()),
        status: "draft".to_string(),
        process_kind: Some("subtractive_cnc".to_string()),
        before_file_id: None,
        after_file_id: None,
        affected_op_seq: req.affected_op_seq,
        held_work_orders: Vec::new(),
        stale_nc_programs: Vec::new(),
        bom_changes: req.bom_changes,
        effective_date: None,
        routing_changes: req.routing_changes,
        sales_order_id: None,
        customer_id: None,
        wbs_id,
        source_ncr_id: source_ncr_id.clone(),
        source_capa_id: source_capa_id.clone(),
        workflow_id: Some(workflow_id),
        lane: Some(lane),
        priority: req
            .priority
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| Some("high".to_string())),
        assignee: req
            .assignee
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        due_date: None,
        external_issue_key: None,
        drafted_by: Some(caller.user_id.clone()),
        rejected_reason: None,
        changes_requested_note: None,
        created_at: Some(Utc::now().to_rfc3339()),
    };

    db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))?;

    let ev = EventEnvelope::new(
        company.clone(),
        Some(plant.clone()),
        &caller.actor.id,
        QUALITY_WRITER_ID,
        "eco",
        &eco_id,
        "eco.created",
        serde_json::to_value(&eco)
            .map_err(|e| QualityError::Internal(format!("serializing eco.created: {e}")))?,
    );
    db.append(&[ev])?;

    let workflow_version = if let Some(ref wf) = resolved_workflow {
        let snap = capture_eco_workflow_snapshot(db, company, &caller.actor.id, &eco_id, wf)?;
        Some(snap.version)
    } else {
        None
    };

    if let Some(ref nid) = source_ncr_id {
        let mut ncr_meta = load_ncr_meta(db, company)?.remove(nid).unwrap_or_default();
        ncr_meta.ncr_id = nid.clone();
        ncr_meta.linked_eco_id = Some(eco_id.clone());
        let ncr_meta_env = EventEnvelope::new(
            company.clone(),
            Some(plant.clone()),
            &caller.actor.id,
            QUALITY_WRITER_ID,
            "ncr",
            nid,
            EVENT_NCR_META,
            serde_json::to_value(&ncr_meta)
                .map_err(|e| QualityError::Internal(format!("serializing NCR meta: {e}")))?,
        );
        db.append(&[ncr_meta_env])?;
    }

    if let Some(ref cid) = source_capa_id {
        let prev_capa_meta = load_capa_meta(db, company)?.remove(cid);
        let meta = CapaMetaRecord {
            capa_id: cid.clone(),
            linked_eco_id: Some(eco_id.clone()),
            action_types: prev_capa_meta.map(|m| m.action_types).unwrap_or_default(),
        };
        let meta_env = EventEnvelope::new(
            company.clone(),
            Some(plant.clone()),
            &caller.actor.id,
            QUALITY_WRITER_ID,
            "capa",
            cid,
            EVENT_CAPA_META,
            serde_json::to_value(&meta)
                .map_err(|e| QualityError::Internal(format!("serializing CAPA meta: {e}")))?,
        );
        db.append(&[meta_env])?;
    }

    let event = json!({
        "kind": "eco.created",
        "company": company.as_str(),
        "eco_id": eco.eco_id,
        "part_id": part_id.as_str(),
        "source_ncr_id": source_ncr_id,
        "source_capa_id": source_capa_id,
        "workflow_version": workflow_version,
        "actor": caller.user_id,
    });

    Ok((eco, workflow_version, event))
}

pub fn spawn_eco_from_ncr(
    db: &TenantDb,
    caller: &QualityCaller,
    members: &[QualityMember],
    id: &str,
    req: SpawnQualityEcoBody,
) -> QualityResult<QualityOutcome> {
    enforce_quality_write_role(caller)?;
    let company = resolve_company_code(db, &caller.actor, req.company.as_deref())?;

    let qe = hydrate_quality_engine(db, &company, QUALITY_WRITER_ID)?;
    let ncr_id = NcrId::new(id.trim());
    let ncr = qe
        .ncr(&ncr_id)
        .cloned()
        .ok_or_else(|| QualityError::NotFound(format!("NCR '{}' not found", ncr_id.as_str())))?;
    let _ = enforce_quality_or_eng_write(caller, &company, Some(&ncr.plant))?;

    let default_title = format!(
        "Quality Fix for {} ({}): {}",
        ncr.id.as_str(),
        ncr.part_id.as_str(),
        ncr.description
    );
    let source_capa_id = ncr.capa_id.as_ref().map(|c| c.as_str().to_string());
    let (eco, workflow_version, event) = spawn_eco_from_quality(
        db,
        &company,
        &ncr.plant,
        caller,
        req,
        ncr.part_id.clone(),
        ncr.revision.clone(),
        default_title,
        Some(ncr.id.as_str().to_string()),
        source_capa_id,
        ncr.wbs_id.clone(),
    )?;

    let ncr_meta = load_ncr_meta(db, &company)?;
    let member_names = build_member_display_name_map(members, caller);
    let opened_by_name = resolve_quality_actor_name(&member_names, &ncr.opened_by);
    Ok(QualityOutcome {
        data: json!({
            "eco_id": eco.eco_id,
            "eco": eco,
            "workflow_version": workflow_version,
            "linked_eco_id": eco.eco_id,
            "ncr": serialize_ncr(&ncr, ncr_meta.get(ncr.id.as_str()), opened_by_name),
        }),
        events: vec![event],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_erp_core::{Currency, Role};
    use bomcad_ledger::LedgerPolicy;
    use bomcad_master::{PlantRecord, PostalAddress};
    use chrono::NaiveDate;

    fn seed_two_plants(db: &TenantDb, company: &CompanyCode) {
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
    }

    fn receive_unrestricted(
        db: &TenantDb,
        company: &CompanyCode,
        plant: &str,
        sloc: &str,
        part_id: &str,
        lot_id: Option<&str>,
        qty: i64,
        unit_cost: Decimal,
    ) {
        let admin = Actor::system_admin("seed-admin");
        let policy = LedgerPolicy::new(Currency::USD);
        let date = NaiveDate::from_ymd_opt(2026, 6, 1).expect("posting date");
        let mut mvt = MovementRequest::goods_receipt_po(
            company.clone(),
            PlantId::new(plant),
            sloc,
            PartId::new(part_id),
            Qty::new(Decimal::from(qty), Unit::Ea),
            unit_cost,
            date,
            format!("PO-{plant}-{part_id}"),
        );
        mvt.lot_id = lot_id.map(LotId::new);
        LedgerService::post_movement(db, &admin, &policy, mvt).expect("post stock receipt");
    }

    fn make_ncr_body(part_id: &str, lot_id: Option<&str>, qty: i64) -> CreateNcrBody {
        CreateNcrBody {
            company: Some("US01".to_string()),
            plant: None,
            ncr_id: None,
            work_order_id: None,
            inspection_record_id: None,
            part_id: part_id.to_string(),
            revision: Some("A".to_string()),
            lot_id: lot_id.map(ToOwned::to_owned),
            serial_no: None,
            affected_qty: Some(FlexDecimal::Int(qty)),
            unit: Some("ea".to_string()),
            unit_cost: None,
            source_inventory_account: None,
            severity: "major".to_string(),
            description: "Surface finish out of tolerance".to_string(),
            defect_codes: vec!["FINISH".to_string()],
            defect_code: None,
            storage_location: None,
            opened_at: Some("2026-06-15".to_string()),
            wbs_id: None,
        }
    }

    #[test]
    fn default_plant_picks_p100_even_when_p200_updated_later() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let company = CompanyCode::new("US01");
        seed_two_plants(&db, &company);

        let resolved = default_plant(&db, &company, None).expect("default plant");
        assert_eq!(resolved, PlantId::new("P100"));
    }

    #[test]
    fn open_ncr_omitted_plant_resolves_stock_plant_and_posts_quarantine_gl_1340() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let company = CompanyCode::new("US01");
        seed_two_plants(&db, &company);

        receive_unrestricted(
            &db,
            &company,
            "P200",
            "RAW",
            "VALVE-BODY",
            Some("LOT-P200"),
            10,
            Decimal::new(2500, 2),
        );

        let qa_actor = Actor {
            id: "qa-1".to_string(),
            display_name: "Quinn Quality".to_string(),
            roles: vec![Role::QualityInspector],
            allowed_companies: vec![company.clone()],
            allowed_plants: Vec::new(),
        };
        let qa_caller = QualityCaller {
            actor: qa_actor,
            user_id: "qa-1".to_string(),
            display_name: "Quinn Quality".to_string(),
            is_agent: false,
        };

        let out = open_ncr(
            &db,
            &qa_caller,
            &[],
            make_ncr_body("VALVE-BODY", Some("LOT-P200"), 4),
        )
        .expect("open ncr with stock in P200");

        assert_eq!(out.data["ncr"]["plant"], "P200");
        assert_eq!(out.data["quarantined_in_stock_ledger"], true);
        assert_eq!(out.data["quarantine_status"], "quarantined");

        let lines = out.data["journal_entry"]["lines"]
            .as_array()
            .expect("quarantine journal entry lines");
        assert!(
            lines.iter().any(|l| {
                l["account"] == accounts::INVENTORY_QUARANTINE
                    && l["debit"]
                        .as_str()
                        .and_then(|s| s.parse::<Decimal>().ok())
                        == Some(Decimal::from(100))
            }),
            "expected GL 1340 debit in quarantine journal entry: {lines:?}"
        );

        let ledger = StockLedger::project(&db, &company).expect("project stock ledger");
        let q_pos = ledger
            .positions()
            .find(|p| {
                p.key.plant == PlantId::new("P200")
                    && p.key.part_id == PartId::new("VALVE-BODY")
                    && matches!(p.key.bucket, StockBucket::Quarantine)
            })
            .expect("quarantine stock position in P200");
        assert_eq!(q_pos.on_hand, Decimal::from(4));
    }

    #[test]
    fn open_ncr_omitted_plant_prefers_lot_match_orders_asc_and_enforces_plant_rbac() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let company = CompanyCode::new("US01");
        seed_two_plants(&db, &company);

        receive_unrestricted(
            &db,
            &company,
            "P100",
            "RAW",
            "SHAFT-10",
            Some("LOT-A"),
            8,
            Decimal::new(1500, 2),
        );
        receive_unrestricted(
            &db,
            &company,
            "P200",
            "RAW",
            "SHAFT-10",
            Some("LOT-B"),
            8,
            Decimal::new(1500, 2),
        );

        let qa_all = QualityCaller {
            actor: Actor {
                id: "qa-all".to_string(),
                display_name: "Quinn All".to_string(),
                roles: vec![Role::QualityInspector],
                allowed_companies: vec![company.clone()],
                allowed_plants: Vec::new(),
            },
            user_id: "qa-all".to_string(),
            display_name: "Quinn All".to_string(),
            is_agent: false,
        };

        let lot_out = open_ncr(
            &db,
            &qa_all,
            &[],
            make_ncr_body("SHAFT-10", Some("LOT-B"), 2),
        )
        .expect("exact lot match resolves P200");
        assert_eq!(lot_out.data["ncr"]["plant"], "P200");
        assert_eq!(lot_out.data["quarantined_in_stock_ledger"], true);

        let asc_out = open_ncr(&db, &qa_all, &[], make_ncr_body("SHAFT-10", None, 2))
            .expect("unqualified part picks P100 before P200");
        assert_eq!(asc_out.data["ncr"]["plant"], "P100");
        assert_eq!(asc_out.data["quarantined_in_stock_ledger"], true);

        let qa_p100_only = QualityCaller {
            actor: Actor {
                id: "qa-p100".to_string(),
                display_name: "Quinn P100".to_string(),
                roles: vec![Role::QualityInspector],
                allowed_companies: vec![company],
                allowed_plants: vec![PlantId::new("P100")],
            },
            user_id: "qa-p100".to_string(),
            display_name: "Quinn P100".to_string(),
            is_agent: false,
        };
        let err = open_ncr(
            &db,
            &qa_p100_only,
            &[],
            make_ncr_body("SHAFT-10", Some("LOT-B"), 1),
        )
        .expect_err("P100-scoped inspector rejected on P200 lot");
        assert!(matches!(err, QualityError::Forbidden(_)));
    }

    #[test]
    fn open_and_disposition_ncr_emit_sequential_voucher_journal_ids() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let company = CompanyCode::new("US01");
        seed_two_plants(&db, &company);

        receive_unrestricted(
            &db,
            &company,
            "P100",
            "RAW",
            "SPOOL-VOUCHER",
            Some("LOT-V1"),
            10,
            Decimal::new(4500, 2),
        );

        let qa_caller = QualityCaller {
            actor: Actor {
                id: "qa-voucher".to_string(),
                display_name: "Quinn Voucher".to_string(),
                roles: vec![Role::QualityInspector],
                allowed_companies: vec![company.clone()],
                allowed_plants: Vec::new(),
            },
            user_id: "qa-voucher".to_string(),
            display_name: "Quinn Voucher".to_string(),
            is_agent: false,
        };

        let opened = open_ncr(
            &db,
            &qa_caller,
            &[],
            make_ncr_body("SPOOL-VOUCHER", Some("LOT-V1"), 3),
        )
        .expect("open ncr with shelf stock");

        let ncr_id = opened.data["ncr"]["id"].as_str().expect("ncr id").to_string();
        let quarantine_je_id = opened.data["gl_journal_entry_id"]
            .as_str()
            .expect("quarantine journal entry id");
        assert_eq!(quarantine_je_id, "JE-2026-0002");
        assert_eq!(opened.data["journal_entry"]["id"], "JE-2026-0002");
        assert_eq!(opened.data["ncr"]["gl_journal_entry_id"], "JE-2026-0002");
        assert_eq!(quarantine_je_id.len(), 12);

        let disp = disposition_ncr(
            &db,
            &qa_caller,
            &[],
            &ncr_id,
            DispositionNcrBody {
                company: Some("US01".to_string()),
                disposition: "use_as_is".to_string(),
                rationale: Some("Accepted under engineering concession.".to_string()),
                concession_approver: Some("Dr. Alan Brooks".to_string()),
                rework_routing_id: None,
                vendor_rma_ref: None,
                decided_at: Some("2026-06-16".to_string()),
            },
        )
        .expect("disposition ncr");

        let disp_je_id = disp.data["ncr"]["disposition_journal_entry_id"]
            .as_str()
            .expect("disposition journal entry id");
        assert_eq!(disp_je_id, "JE-2026-0003");
        assert_eq!(disp.data["journal_entry"]["id"], "JE-2026-0003");
        assert_eq!(disp.data["ncr"]["gl_journal_entry_id"], "JE-2026-0002");

        let ledger = StockLedger::project(&db, &company).expect("project stock ledger");
        let persisted_ids: Vec<&str> = ledger
            .journal_entries()
            .iter()
            .map(|j| j.id.as_str())
            .collect();
        assert_eq!(
            persisted_ids,
            vec!["JE-2026-0001", "JE-2026-0002", "JE-2026-0003"]
        );
    }
}
