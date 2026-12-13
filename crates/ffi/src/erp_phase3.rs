//! Wave 10 SAP-veteran native Mac FFI operations (`erp.part_360`, `erp.journal`,
//! `erp.copilot_decide`).
//!
//! All three endpoints execute live Rust domain engines (`bomcad-ledger`, `bomcad-finance`,
//! `bomcad-mrp`, `bomcad-sap-bridge`, `bomcad-copilots`, `bomcad-erp-core`) directly against
//! the workspace's `EventStore`, `state/erp_state.json`, `parts.json`, `sap/`, and `cad/`
//! artifacts with exact `Decimal` arithmetic and strict human-in-the-loop RBAC.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use bomcad_copilots::queue::has_human_decision_role;
use bomcad_copilots::{ApprovalProposal, ApprovalQueue, is_agent_only_actor};
use bomcad_erp_core::{
    Actor, CompanyCode, Currency, ErpError, EventEnvelope, EventFilter, EventStore, FiscalPeriod,
    InMemoryEventStore, JournalEntry, PartId, PeriodStatus, PlantId, Role,
};
use bomcad_finance::{
    BomComponent, ChartOfAccounts, CostingCatalog, PartCostInput, rollup_standard_cost_with_fx,
};
use bomcad_ledger::{InventoryClass, StockBucket, StockEventPayload, StockLedger, ValuationMethod};
use bomcad_mrp::{DemandSource, LotSizingRule, MakeOrBuy, MrpInput, SupplySource, run_mrp};
use bomcad_procure::{PoStatus, PurchaseOrder};
use bomcad_sap_bridge::{SapLandscapeSnapshot, ShadowAnomaly};
use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    Answer, Erp, WorkspaceContext, allow, anomaly_category_label, format_currency_amount,
    load_live_sap_snapshot, load_sap_audit, md04_kind_label, mrp_exception_label, optional_text,
    project_company_ledger, proposal_to_json, required_text, required_workspace,
    run_aps_if_configured,
};

// ============================================================================
// Parts Catalog & BOM Graph Helpers for `erp.part_360`
// ============================================================================

#[derive(Debug, Clone, Default, Deserialize)]
struct PartsCatalogFile {
    #[serde(default)]
    parts: Vec<PartsCatalogEntry>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PartsCatalogEntry {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    unit: String,
    #[serde(default)]
    models: Vec<PartsCatalogModel>,
    #[serde(default)]
    bom: Vec<PartsCatalogBomLine>,
    #[serde(default)]
    buy: Vec<PartsCatalogBuySource>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PartsCatalogModel {
    #[serde(default)]
    file: String,
    #[serde(default)]
    solids: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PartsCatalogBomLine {
    #[serde(default)]
    part: String,
    #[serde(default)]
    quantity: Option<Value>,
    #[serde(default)]
    unit: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct PartsCatalogBuySource {
    #[serde(default)]
    from: String,
    #[serde(default)]
    number: String,
    #[serde(default)]
    price: Option<Value>,
    #[serde(default)]
    lead_days: Option<u32>,
}

#[derive(Debug, Clone)]
struct BomEdgeRecord {
    parent: String,
    child: String,
    qty_per: Decimal,
    unit: String,
    scrap_rate: Decimal,
    source: &'static str,
}

impl Erp {
    // ------------------------------------------------------------------------
    // erp.part_360 — SAP Material Master 360° (MM03 + CS03 + CS15 + MATDOC + MD04)
    // ------------------------------------------------------------------------

    pub(super) fn part_360(&self, fields: &Map<String, Value>) -> Answer {
        allow(
            "erp.part_360",
            fields,
            &["workspace", "part_id", "company", "plant"],
        )?;
        let ws_path = required_workspace(fields, "erp.part_360")?;
        let requested_part = required_text(fields, "part_id", "erp.part_360")?.trim();
        let company_filter = optional_text(fields, "company")?.map(str::trim);
        let plant_filter = optional_text(fields, "plant")?.map(str::trim);

        let ctx = self.open_workspace(&ws_path, false, false)?;
        let events = ctx
            .store
            .query(&EventFilter::default())
            .map_err(|e| ("internal", format!("failed to query event store: {e}")))?;

        let scope = resolve_part_scope(&ctx, &events, company_filter, plant_filter)?;

        let parts_catalog = load_parts_catalog(&ws_path);
        let sap_snapshot = load_live_sap_snapshot(&ws_path, &ctx);
        let sap_audit = load_sap_audit(&ws_path, &ctx);

        // Merge state POs with full 6-event PO lifecycle replay via
        // `PurchaseOrder::replay_from_store_for_company` keyed by `(CompanyCode, po_id)`,
        // then apply company/plant scoping.
        let all_pos: Vec<PurchaseOrder> =
            merge_live_purchase_orders(ctx.store.as_ref(), &ctx.purchase_orders, &events)
                .into_iter()
                .filter(|po| scope.allows_company_and_plant(po.company.as_str(), po.plant.as_str()))
                .collect();

        // Project stock ledgers across scoped workspace companies.
        let company_codes = ctx.resolved_companies(
            &events,
            scope.company.as_ref().map(|c| c.as_str()),
        );
        let mut company_ledgers: Vec<(CompanyCode, StockLedger)> =
            Vec::with_capacity(company_codes.len());
        for code in &company_codes {
            let ledger = project_company_ledger(code, &events).map_err(|e| {
                (
                    "internal",
                    format!("failed to project stock ledger for {code}: {e}"),
                )
            })?;
            company_ledgers.push((code.clone(), ledger));
        }

        // Canonicalize `part_id` case-insensitively across all scoped authoritative workspace sources.
        let canonical_part = resolve_canonical_part_id(
            requested_part,
            &parts_catalog,
            &ctx,
            &all_pos,
            &company_ledgers,
            sap_snapshot.as_ref(),
            &events,
            &scope,
        );
        let Some(part_id_str) = canonical_part else {
            return Err((
                "not_found",
                format!(
                    "part '{requested_part}' not found in workspace {}",
                    ws_path.display()
                ),
            ));
        };

        // Collect all scoped B1 item aliases mapped to this canonical corporate MATNR.
        let mut part_aliases: BTreeSet<String> = BTreeSet::new();
        part_aliases.insert(part_id_str.clone());
        let mut sap_b1_mappings: Vec<Value> = Vec::new();
        if let Some(snap) = sap_snapshot.as_ref() {
            for b1 in &snap.b1_extracts {
                if !scope.allows_company_and_plant(
                    b1.company_code.as_str(),
                    b1.plant_id.as_str(),
                ) {
                    continue;
                }
                let b1_ccy = ctx
                    .company_profile(&b1.company_code)
                    .map(|c| c.functional_currency)
                    .unwrap_or(ctx.reporting_currency);
                for item in &b1.oitm {
                    if item.u_corp_matnr.trim().eq_ignore_ascii_case(&part_id_str)
                        || item.item_code.trim().eq_ignore_ascii_case(&part_id_str)
                    {
                        if !item.item_code.trim().is_empty() {
                            part_aliases.insert(item.item_code.trim().to_string());
                        }
                        if !item.u_corp_matnr.trim().is_empty() {
                            part_aliases.insert(item.u_corp_matnr.trim().to_string());
                        }
                        sap_b1_mappings.push(json!({
                            "company": b1.company_code.as_str(),
                            "plant": b1.plant_id.as_str(),
                            "item_code": item.item_code,
                            "item_name": item.item_name,
                            "corp_matnr": item.u_corp_matnr,
                            "inventory_uom": item.invntry_uom,
                            "buy_uom": item.buy_unit_msr,
                            "avg_price": format_currency_amount(item.avg_price, b1_ccy),
                            "currency": b1_ccy.as_str(),
                            "b1_on_hand": item.on_hand.normalize().to_string(),
                        }));
                    }
                }
            }
        }

        // Build unified BOM graph across MRP, parts.json, and live SAP S/4 + B1 extracts.
        let bom_edges = collect_unified_bom_edges(&ctx, &parts_catalog, sap_snapshot.as_ref());

        // Description, unit, unit_cost & paired currency lookup helper across scoped parts.
        let part_meta_map = build_part_metadata_map(
            &ctx,
            &parts_catalog,
            sap_snapshot.as_ref(),
            &company_ledgers,
            &events,
            &scope,
        );

        // ---- 1. MATDOC Stock Positions, FIFO Layers & Recent Movements ----
        let stock_json = build_part_stock_section(
            &part_id_str,
            &ctx,
            &company_ledgers,
            &events,
            &scope,
        );

        // Build quick stock lookup across all parts for CS03 BOM component availability.
        let mut stock_totals_by_part: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
        for (_, ledger) in &company_ledgers {
            for pos in ledger.non_zero_positions() {
                if !scope.allows_plant_direct(pos.key.plant.as_str()) {
                    continue;
                }
                let entry = stock_totals_by_part
                    .entry(pos.key.part_id.as_str().to_ascii_uppercase())
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                entry.0 += pos.on_hand;
                entry.1 += pos.available();
            }
        }

        // ---- 2. MM03 Material Master ----
        let (material_master, master_currency) = build_material_master_section(
            &part_id_str,
            &ctx,
            &parts_catalog,
            sap_snapshot.as_ref(),
            &company_ledgers,
            &all_pos,
            sap_b1_mappings,
            &events,
            &scope,
        );

        // ---- 3. CS03 Multi-Level FX BOM Rollup via `bomcad_finance::rollup_standard_cost_with_fx` ----
        let bom_json = build_cs03_bom_section(
            &part_id_str,
            master_currency,
            &ctx,
            &bom_edges,
            &part_meta_map,
            &stock_totals_by_part,
        );

        // ---- 4. CS15 Multi-Level Where-Used ----
        let where_used_json = build_cs15_where_used(&part_id_str, &bom_edges, &part_meta_map);

        // ---- 5. Open & Linked POs, WOs, SOs ----
        let (open_pos, total_po_count, open_po_qty) =
            build_part_purchase_orders(&part_id_str, &all_pos, &ctx, &events, &scope);
        let (open_wos, total_wo_count, open_wo_qty) =
            build_part_work_orders(&part_id_str, &ctx, &events, &scope);
        let (open_sos, total_so_count, open_so_qty) =
            build_part_sales_orders(&part_id_str, &ctx, &events, &scope);

        // ---- 6. Live MD04 Stock/Requirements (overlaid with live StockLedger unrestricted stock) ----
        let md04_json =
            build_part_md04_section(&part_id_str, &ctx, &company_ledgers, &events, &scope)?;

        // ---- 7. Live SAP Anomalies Touching `part_id` (or B1 Aliases) ----
        let sap_anomalies: Vec<Value> = match sap_audit {
            Some((_, _, anomalies, _)) => anomalies
                .iter()
                .filter(|a| anomaly_in_scope(a, &scope) && anomaly_touches_part(a, &part_aliases))
                .map(sap_anomaly_to_json)
                .collect(),
            None => Vec::new(),
        };

        // ---- 8. Confined Local `.mesh` Resolution inside `<workspace>/cad/` ----
        let mesh_resolution = resolve_part_mesh(
            &ws_path,
            &part_id_str,
            &parts_catalog,
            &ctx,
            &where_used_json,
        );

        Ok(json!({
            "workspace": ws_path.to_string_lossy(),
            "part_id": part_id_str,
            "filters": {
                "company": scope.company.as_ref().map(|c| c.as_str()),
                "plant": scope.plant.as_ref().map(|p| p.as_str()),
            },
            "mesh_path": mesh_resolution.mesh_path,
            "mesh_source": mesh_resolution.mesh_source,
            "parent_mesh_path": mesh_resolution.parent_mesh_path,
            "parent_mesh_part_id": mesh_resolution.parent_mesh_part_id,
            "cad_solids": mesh_resolution.cad_solids,
            "material_master": material_master,
            "bom": bom_json,
            "where_used": where_used_json,
            "stock": stock_json,
            "open_purchase_orders": open_pos,
            "open_work_orders": open_wos,
            "open_sales_orders": open_sos,
            "documents_summary": {
                "open_po_count": open_pos.len(),
                "total_po_count": total_po_count,
                "open_po_qty": open_po_qty.normalize().to_string(),
                "open_wo_count": open_wos.len(),
                "total_wo_count": total_wo_count,
                "open_wo_qty": open_wo_qty.normalize().to_string(),
                "open_so_count": open_sos.len(),
                "total_so_count": total_so_count,
                "open_so_qty": open_so_qty.normalize().to_string(),
            },
            "md04": md04_json,
            "sap_anomalies": sap_anomalies,
            "sap_anomalies_count": sap_anomalies.len(),
        }))
    }

    // ------------------------------------------------------------------------
    // erp.journal — Live ACDOCA Universal Journal Browser + OB52 Period Matrix
    // ------------------------------------------------------------------------

    pub(super) fn journal(&self, fields: &Map<String, Value>) -> Answer {
        allow(
            "erp.journal",
            fields,
            &["workspace", "company", "account", "period", "q", "limit"],
        )?;
        let ws_path = required_workspace(fields, "erp.journal")?;
        let company_filter = optional_text(fields, "company")?.map(str::trim);
        let account_filter = optional_text(fields, "account")?.map(str::trim);
        let period_filter_raw = optional_text(fields, "period")?.map(str::trim);
        let query_filter = optional_text(fields, "q")?.map(|s| s.trim().to_ascii_lowercase());
        let limit = optional_positive_usize(fields, "limit")?.unwrap_or(200).min(2000);

        let parsed_period_filter = match period_filter_raw {
            Some(raw) => Some(parse_period_filter(raw)?),
            None => None,
        };

        let ctx = self.open_workspace(&ws_path, false, false)?;
        let events = ctx
            .store
            .query(&EventFilter::default())
            .map_err(|e| ("internal", format!("failed to query event store: {e}")))?;

        let coa = ChartOfAccounts::standard();

        // Collect all live JournalEntry records from EventStore and count entries per (company, period).
        struct JournalRow {
            seq: u64,
            event_id: String,
            event_type: String,
            entry: JournalEntry,
        }

        let mut all_entries: Vec<JournalRow> = Vec::new();
        let mut period_entry_counts: BTreeMap<(String, String), usize> = BTreeMap::new();

        for ev in &events {
            if ev.aggregate_type == "journal"
                && (ev.event_type == "journal.posted" || ev.event_type == "journal.reversed")
                && let Ok(entry) = serde_json::from_value::<JournalEntry>(ev.payload.clone())
            {
                *period_entry_counts
                    .entry((
                        entry.company.as_str().to_ascii_uppercase(),
                        entry.period.key(),
                    ))
                    .or_insert(0) += 1;
                all_entries.push(JournalRow {
                    seq: ev.seq.unwrap_or(0),
                    event_id: ev.id.to_string(),
                    event_type: ev.event_type.clone(),
                    entry,
                });
            }
        }

        let total_entries_in_store = all_entries.len();

        // Sort newest-first deterministically: posting_date DESC, seq DESC, id DESC.
        all_entries.sort_by(|a, b| {
            b.entry
                .posting_date
                .cmp(&a.entry.posting_date)
                .then_with(|| b.seq.cmp(&a.seq))
                .then_with(|| b.entry.id.cmp(&a.entry.id))
        });

        // Apply filters and compute exact Decimal summary totals per functional currency across ALL matching entries.
        let mut matched_entries: Vec<&JournalRow> = Vec::new();
        let mut total_lines = 0usize;
        let mut unbalanced_entries = 0usize;
        let mut totals_by_currency: BTreeMap<Currency, (Decimal, Decimal)> = BTreeMap::new();

        for row in &all_entries {
            let e = &row.entry;
            if let Some(co) = company_filter
                && !e.company.as_str().eq_ignore_ascii_case(co)
            {
                continue;
            }
            if let Some(pf) = parsed_period_filter
                && !pf.matches(e.period)
            {
                continue;
            }
            if let Some(acct) = account_filter
                && !e
                    .lines
                    .iter()
                    .any(|l| l.account.as_str().eq_ignore_ascii_case(acct))
            {
                continue;
            }
            if let Some(q) = query_filter.as_deref()
                && !journal_matches_query(e, &coa, q)
            {
                continue;
            }

            if e.validate_balanced().is_err() {
                unbalanced_entries += 1;
            }
            total_lines += e.lines.len();
            for l in &e.lines {
                let ccy_bucket = totals_by_currency
                    .entry(l.functional_currency)
                    .or_insert((Decimal::ZERO, Decimal::ZERO));
                ccy_bucket.0 += l.functional_debit;
                ccy_bucket.1 += l.functional_credit;
            }
            matched_entries.push(row);
        }

        let matched_count = matched_entries.len();
        let truncated = matched_count > limit;

        let entries_json: Vec<Value> = matched_entries
            .iter()
            .take(limit)
            .map(|row| {
                let e = &row.entry;
                let mut tx_debit = Decimal::ZERO;
                let mut tx_credit = Decimal::ZERO;
                let mut fn_debit = Decimal::ZERO;
                let mut fn_credit = Decimal::ZERO;
                let primary_ccy = e
                    .lines
                    .first()
                    .map(|l| l.currency)
                    .unwrap_or(Currency::USD);
                let primary_fn_ccy = e
                    .lines
                    .first()
                    .map(|l| l.functional_currency)
                    .unwrap_or(primary_ccy);
                let mut distinct_tx_ccys: BTreeSet<Currency> = BTreeSet::new();
                let mut distinct_fn_ccys: BTreeSet<Currency> = BTreeSet::new();

                let lines_json: Vec<Value> = e
                    .lines
                    .iter()
                    .enumerate()
                    .map(|(idx, l)| {
                        distinct_tx_ccys.insert(l.currency);
                        distinct_fn_ccys.insert(l.functional_currency);
                        tx_debit += l.debit;
                        tx_credit += l.credit;
                        fn_debit += l.functional_debit;
                        fn_credit += l.functional_credit;
                        let side = if l.debit > l.credit
                            || (l.debit == l.credit && l.functional_debit >= l.functional_credit)
                        {
                            "debit"
                        } else {
                            "credit"
                        };
                        let acct_name = coa.name_or_code(&l.account);
                        let acct_type = format!("{:?}", coa.classify(&l.account)).to_ascii_lowercase();
                        json!({
                            "line_no": idx + 1,
                            "account": l.account.as_str(),
                            "account_name": acct_name,
                            "account_type": acct_type,
                            "side": side,
                            "debit": format_currency_amount(l.debit, l.currency),
                            "credit": format_currency_amount(l.credit, l.currency),
                            "currency": l.currency.as_str(),
                            "functional_debit": format_currency_amount(l.functional_debit, l.functional_currency),
                            "functional_credit": format_currency_amount(l.functional_credit, l.functional_currency),
                            "functional_currency": l.functional_currency.as_str(),
                            "cost_center": l.cost_center.as_ref().map(|c| c.as_str()),
                            "wbs": l.wbs.as_ref().map(|w| w.as_str()),
                            "partner_company": l.partner_company.as_ref().map(|p| p.as_str()),
                            "part_id": l.part_id.as_ref().map(|p| p.as_str()),
                            "lot_id": l.lot_id.as_ref().map(|lot| lot.as_str()),
                            "memo": l.memo,
                        })
                    })
                    .collect();

                let is_mixed_tx = distinct_tx_ccys.len() > 1;
                let is_mixed_fn = distinct_fn_ccys.len() > 1;
                let (entry_ccy, total_debit_val, total_credit_val) = if is_mixed_tx {
                    ("MIXED", Value::Null, Value::Null)
                } else {
                    (
                        primary_ccy.as_str(),
                        json!(format_currency_amount(tx_debit, primary_ccy)),
                        json!(format_currency_amount(tx_credit, primary_ccy)),
                    )
                };
                let (entry_fn_ccy, total_fn_debit_val, total_fn_credit_val) = if is_mixed_fn {
                    ("MIXED", Value::Null, Value::Null)
                } else {
                    (
                        primary_fn_ccy.as_str(),
                        json!(format_currency_amount(fn_debit, primary_fn_ccy)),
                        json!(format_currency_amount(fn_credit, primary_fn_ccy)),
                    )
                };

                let entry_balanced = e.validate_balanced().is_ok();
                json!({
                    "id": e.id,
                    "event_seq": row.seq,
                    "event_id": row.event_id,
                    "event_type": row.event_type,
                    "company": e.company.as_str(),
                    "posting_date": e.posting_date.to_string(),
                    "document_date": e.document_date.to_string(),
                    "period": e.period.key(),
                    "fiscal_year": e.period.year,
                    "period_no": e.period.period,
                    "reference": e.reference,
                    "posted_by": e.posted_by,
                    "source_event_id": e.source_event_id.map(|id| id.to_string()),
                    "reverses_entry_id": e.reverses_entry_id,
                    "is_reversal": e.reverses_entry_id.is_some() || row.event_type == "journal.reversed",
                    "currency": entry_ccy,
                    "functional_currency": entry_fn_ccy,
                    "total_debit": total_debit_val,
                    "total_credit": total_credit_val,
                    "total_functional_debit": total_fn_debit_val,
                    "total_functional_credit": total_fn_credit_val,
                    "is_balanced": entry_balanced,
                    "line_count": lines_json.len(),
                    "lines": lines_json,
                })
            })
            .collect();

        let totals_by_currency_json: BTreeMap<String, Value> = totals_by_currency
            .iter()
            .map(|(ccy, (d, c))| {
                let diff = *d - *c;
                (
                    ccy.as_str().to_string(),
                    json!({
                        "debits": format_currency_amount(*d, *ccy),
                        "credits": format_currency_amount(*c, *ccy),
                        "difference": format_currency_amount(diff, *ccy),
                        "balanced": diff.is_zero(),
                    }),
                )
            })
            .collect();

        let all_currency_buckets_balanced = totals_by_currency
            .values()
            .all(|(d, c)| (*d - *c).is_zero());

        // Never sum mixed currencies into scalar totals; only emit scalar totals when single-currency.
        let mut summary_map = Map::new();
        summary_map.insert("total_entries_in_store".into(), json!(total_entries_in_store));
        summary_map.insert("matched_entries".into(), json!(matched_count));
        summary_map.insert("returned_entries".into(), json!(entries_json.len()));
        summary_map.insert("truncated".into(), json!(truncated));
        summary_map.insert("total_lines".into(), json!(total_lines));
        summary_map.insert(
            "all_balanced".into(),
            json!(unbalanced_entries == 0 && all_currency_buckets_balanced),
        );
        summary_map.insert("unbalanced_entries".into(), json!(unbalanced_entries));
        summary_map.insert("totals_by_currency".into(), json!(totals_by_currency_json));
        if totals_by_currency.len() == 1
            && let Some((ccy, (debits, credits))) = totals_by_currency.iter().next()
        {
            summary_map.insert("functional_currency".into(), json!(ccy.as_str()));
            summary_map.insert(
                "total_functional_debits".into(),
                json!(format_currency_amount(*debits, *ccy)),
            );
            summary_map.insert(
                "total_functional_credits".into(),
                json!(format_currency_amount(*credits, *ccy)),
            );
            summary_map.insert(
                "difference".into(),
                json!(format_currency_amount(*debits - *credits, *ccy)),
            );
        }

        // Build live OB52 13-period FY (P01..P12 + P13 year-end adjustment) + Next FY P01 matrix
        // across ALL workspace companies.
        let ob52 = build_ob52_matrix(&ctx, &events, &period_entry_counts);

        Ok(json!({
            "workspace": ws_path.to_string_lossy(),
            "mode": ctx.mode,
            "fiscal_year": ctx.fiscal_year,
            "filters": {
                "company": company_filter,
                "account": account_filter,
                "period": period_filter_raw,
                "q": query_filter,
                "limit": limit,
            },
            "summary": Value::Object(summary_map),
            "entries": entries_json,
            "ob52": ob52,
        }))
    }

    // ------------------------------------------------------------------------
    // erp.copilot_decide — Strict RBAC Human-in-the-Loop Copilot Queue Decision
    // ------------------------------------------------------------------------

    pub(super) fn copilot_decide(&self, fields: &Map<String, Value>) -> Answer {
        allow(
            "erp.copilot_decide",
            fields,
            &[
                "workspace",
                "proposal_id",
                "decision",
                "role",
                "actor",
                "reason",
                "companies",
                "plants",
            ],
        )?;
        let ws_path = required_workspace(fields, "erp.copilot_decide")?;
        let proposal_id = required_text(fields, "proposal_id", "erp.copilot_decide")?.trim();
        let raw_decision = required_text(fields, "decision", "erp.copilot_decide")?
            .trim()
            .to_ascii_lowercase();
        let raw_role = required_text(fields, "role", "erp.copilot_decide")?.trim();
        let actor_opt = optional_text(fields, "actor")?.map(str::trim);
        let reason_opt = optional_text(fields, "reason")?.map(|s| s.trim().to_string());
        let companies_raw = optional_scope_list(fields, "companies")?;
        let plants_raw = optional_scope_list(fields, "plants")?;

        let decision = match raw_decision.as_str() {
            "approve" | "reject" | "execute" => raw_decision.as_str(),
            other => {
                return Err((
                    "bad_request",
                    format!(
                        "invalid decision {other:?}; expected \"approve\", \"reject\", or \"execute\""
                    ),
                ));
            }
        };

        let parsed_roles = parse_roles_csv(raw_role)?;
        let canonical_role_label = parsed_roles
            .iter()
            .map(role_canonical_label)
            .collect::<Vec<_>>()
            .join(",");
        let actor_id = actor_opt
            .map(str::to_owned)
            .unwrap_or_else(|| format!("bomcad-native-{}", role_canonical_label(&parsed_roles[0])));

        let mut actor = Actor {
            id: actor_id.clone(),
            display_name: actor_id.clone(),
            roles: parsed_roles,
            allowed_companies: companies_raw.into_iter().map(CompanyCode::new).collect(),
            allowed_plants: plants_raw.into_iter().map(PlantId::new).collect(),
        };

        // Fail closed immediately BEFORE looking up `proposal_id` for any actor lacking a
        // non-Agent WriteDraft-capable human role (e.g., Role::Agent-only or Role::Auditor-only),
        // eliminating proposal-ID existence oracles.
        if is_agent_only_actor(&actor) {
            return Err((
                "forbidden",
                format!(
                    "unauthorized: actor '{}' with Role::Agent cannot {decision} copilot proposals; human approval is required",
                    actor.id
                ),
            ));
        }
        if !has_human_decision_role(&actor) {
            return Err((
                "forbidden",
                format!(
                    "unauthorized: actor '{}' lacks a human decision role with WriteDraft permission to {decision} copilot proposals",
                    actor.id
                ),
            ));
        }

        let _perm_guard = PrivateWorkspacePermissionGuard::new(ws_path.clone());
        let ctx = self.open_workspace(&ws_path, false, false)?;
        preserve_private_workspace_permissions(&ws_path);
        let store = ctx.store.as_ref();

        // Fail-closed plant-to-company resolution: never allow plant-only scope to leave
        // `allowed_companies` as an unrestricted wildcard, and reject unknown/conflicting plants.
        if !actor.allowed_plants.is_empty() {
            let events = store
                .query(&EventFilter::default())
                .map_err(|e| ("internal", format!("failed to query event store: {e}")))?;
            let mut derived_companies: Vec<CompanyCode> = Vec::new();
            let mut unresolved_plants: Vec<String> = Vec::new();
            for plant in &actor.allowed_plants {
                match ctx.resolve_plant_company(plant, &events) {
                    Some(co) => {
                        if !derived_companies.contains(&co) {
                            derived_companies.push(co);
                        }
                    }
                    None => unresolved_plants.push(plant.to_string()),
                }
            }
            if !unresolved_plants.is_empty() {
                return Err((
                    "forbidden",
                    format!(
                        "unauthorized: actor '{}' plant scope [{}] could not be mapped to a known owning company",
                        actor.id,
                        unresolved_plants.join(", ")
                    ),
                ));
            }
            if actor.allowed_companies.is_empty() {
                actor.allowed_companies = derived_companies;
            } else {
                actor.allowed_companies.retain(|co| {
                    derived_companies
                        .iter()
                        .any(|d| d.as_str().eq_ignore_ascii_case(co.as_str()))
                });
                if actor.allowed_companies.is_empty() {
                    return Err((
                        "forbidden",
                        format!(
                            "unauthorized: actor '{}' companies scope does not overlap with owning companies of plants scope",
                            actor.id
                        ),
                    ));
                }
            }
        }

        let before_seq = store.latest_seq().unwrap_or(0);

        let mut queue = ApprovalQueue::replay(store).map_err(map_copilot_erp_error)?;

        let updated: ApprovalProposal = match decision {
            "approve" => queue
                .approve(store, proposal_id, &actor, reason_opt)
                .map_err(map_copilot_erp_error)?,
            "reject" => {
                let reason = reason_opt.unwrap_or_else(|| "Rejected by human reviewer".into());
                queue
                    .reject(store, proposal_id, &actor, reason)
                    .map_err(map_copilot_erp_error)?
            }
            "execute" => queue
                .execute(store, proposal_id, &actor)
                .map_err(map_copilot_erp_error)?,
            _ => unreachable!("validated above"),
        };

        let after_seq = store.latest_seq().unwrap_or(before_seq);
        let events_emitted = after_seq.saturating_sub(before_seq);
        let summary = queue.summary_for_actor(&actor);
        preserve_private_workspace_permissions(&ws_path);

        Ok(json!({
            "workspace": ws_path.to_string_lossy(),
            "decision": decision,
            "actor": actor.id,
            "role": canonical_role_label,
            "events_emitted": events_emitted,
            "proposal": proposal_to_json(&updated),
            "summary": {
                "total": summary.total,
                "pending_approval": summary.pending_approval,
                "approved": summary.approved,
                "executed": summary.executed,
                "rejected": summary.rejected,
            },
        }))
    }
}

// ============================================================================
// Private Workspace Unix Permission Preservation (Owner-Only Workspaces)
// ============================================================================

pub(super) struct PrivateWorkspacePermissionGuard {
    ws_path: PathBuf,
    extra_confined_paths: Vec<PathBuf>,
}

impl PrivateWorkspacePermissionGuard {
    pub(super) fn new(ws_path: PathBuf) -> Self {
        Self {
            ws_path,
            extra_confined_paths: Vec::new(),
        }
    }

    pub(super) fn track_confined_path(&mut self, path: PathBuf) {
        self.extra_confined_paths.push(path);
    }
}

impl Drop for PrivateWorkspacePermissionGuard {
    fn drop(&mut self) {
        preserve_private_workspace_permissions(&self.ws_path);
        for extra in &self.extra_confined_paths {
            preserve_private_workspace_confined_path(&self.ws_path, extra);
        }
    }
}

#[cfg(unix)]
fn is_owner_only_path(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::symlink_metadata(path)
        .ok()
        .is_some_and(|m| !m.file_type().is_symlink() && (m.permissions().mode() & 0o077) == 0)
}

#[cfg(unix)]
fn verify_confined_real_dir(dir: &Path, canon_ws: &Path) -> bool {
    let Ok(rel) = dir.strip_prefix(canon_ws) else {
        return false;
    };
    if !fs::symlink_metadata(canon_ws)
        .is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
    {
        return false;
    }
    let mut cur = canon_ws.to_path_buf();
    for comp in rel.components() {
        match comp {
            std::path::Component::Normal(seg) => cur.push(seg),
            std::path::Component::CurDir => continue,
            _ => return false,
        }
        let Ok(meta) = fs::symlink_metadata(&cur) else {
            return false;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return false;
        }
    }
    fs::canonicalize(&cur).is_ok_and(|canon| canon.starts_with(canon_ws))
}

#[cfg(unix)]
fn verify_confined_real_file(path: &Path, canon_ws: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(canon_ws) else {
        return false;
    };
    let Some(parent) = path.parent() else {
        return false;
    };
    if !verify_confined_real_dir(parent, canon_ws) {
        return false;
    }
    if rel.components().any(|c| {
        !matches!(
            c,
            std::path::Component::Normal(_) | std::path::Component::CurDir
        )
    }) {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    fs::canonicalize(path).is_ok_and(|canon| canon.starts_with(canon_ws))
}

#[cfg(unix)]
fn is_private_workspace_root(canon_ws: &Path) -> bool {
    if !fs::symlink_metadata(canon_ws)
        .is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
    {
        return false;
    }
    let db_path = canon_ws.join("server.sqlite");
    let dot_bomcad = canon_ws.join(".bomcad");
    let tier1_db = dot_bomcad.join("ledger.sqlite");
    is_owner_only_path(canon_ws)
        || (verify_confined_real_file(&db_path, canon_ws) && is_owner_only_path(&db_path))
        || (verify_confined_real_dir(&dot_bomcad, canon_ws)
            && verify_confined_real_file(&tier1_db, canon_ws)
            && is_owner_only_path(&tier1_db))
}

#[cfg(unix)]
fn strip_group_other_bits_if_regular(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() || (!meta.is_dir() && !meta.is_file()) {
        return;
    }
    let cur = meta.permissions().mode() & 0o7777;
    let target = cur & !0o077;
    if cur != target {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(target));
    }
}

#[cfg(unix)]
fn tighten_sqlite_and_sidecars(db_path: &Path, canon_ws: &Path) {
    if verify_confined_real_file(db_path, canon_ws) {
        strip_group_other_bits_if_regular(db_path);
    }
    if let Some(name) = db_path.file_name().and_then(|n| n.to_str())
        && let Some(parent) = db_path.parent()
        && verify_confined_real_dir(parent, canon_ws)
    {
        for suffix in ["-wal", "-shm", "-journal"] {
            let sidecar = parent.join(format!("{name}{suffix}"));
            if verify_confined_real_file(&sidecar, canon_ws) {
                strip_group_other_bits_if_regular(&sidecar);
            }
        }
    }
}

#[cfg(unix)]
fn tighten_confined_dir_tree(dir: &Path, canon_ws: &Path, max_depth: usize) {
    if !verify_confined_real_dir(dir, canon_ws) {
        return;
    }
    strip_group_other_bits_if_regular(dir);
    if max_depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if verify_confined_real_dir(&p, canon_ws) {
            tighten_confined_dir_tree(&p, canon_ws, max_depth - 1);
        } else if verify_confined_real_file(&p, canon_ws) {
            strip_group_other_bits_if_regular(&p);
        }
    }
}

pub(super) fn preserve_private_workspace_permissions(workspace: &Path) {
    #[cfg(unix)]
    {
        let Ok(canon_ws) = fs::canonicalize(workspace) else {
            return;
        };
        if !is_private_workspace_root(&canon_ws) {
            return;
        }

        let db_path = canon_ws.join("server.sqlite");
        tighten_sqlite_and_sidecars(&db_path, &canon_ws);

        let dot_bomcad = canon_ws.join(".bomcad");
        if verify_confined_real_dir(&dot_bomcad, &canon_ws) {
            strip_group_other_bits_if_regular(&dot_bomcad);
            tighten_sqlite_and_sidecars(&dot_bomcad.join("ledger.sqlite"), &canon_ws);
            let cpq_cache = dot_bomcad.join("cpq-cache");
            if verify_confined_real_dir(&cpq_cache, &canon_ws) {
                tighten_confined_dir_tree(&cpq_cache, &canon_ws, 2);
            }
        }

        let ledger_dir = canon_ws.join("ledger");
        if verify_confined_real_dir(&ledger_dir, &canon_ws) {
            strip_group_other_bits_if_regular(&ledger_dir);
            for sub in ["events", "checkpoints"] {
                let sub_dir = ledger_dir.join(sub);
                if verify_confined_real_dir(&sub_dir, &canon_ws) {
                    tighten_confined_dir_tree(&sub_dir, &canon_ws, 3);
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = workspace;
    }
}

pub(super) fn preserve_private_workspace_confined_path(workspace: &Path, target: &Path) {
    #[cfg(unix)]
    {
        let Ok(canon_ws) = fs::canonicalize(workspace) else {
            return;
        };
        if !is_private_workspace_root(&canon_ws) {
            return;
        }
        let Ok(rel) = target.strip_prefix(&canon_ws) else {
            return;
        };
        let mut cur = canon_ws.clone();
        let comps: Vec<_> = rel.components().collect();
        for (idx, comp) in comps.iter().enumerate() {
            match comp {
                std::path::Component::Normal(seg) => cur.push(seg),
                std::path::Component::CurDir => continue,
                _ => return,
            }
            let is_last = idx + 1 == comps.len();
            if is_last {
                if verify_confined_real_file(&cur, &canon_ws)
                    || verify_confined_real_dir(&cur, &canon_ws)
                {
                    strip_group_other_bits_if_regular(&cur);
                }
            } else if verify_confined_real_dir(&cur, &canon_ws) {
                strip_group_other_bits_if_regular(&cur);
            } else {
                return;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (workspace, target);
    }
}

// ============================================================================
// Copilot RBAC & Error Mapping Helpers
// ============================================================================

fn optional_scope_list(
    fields: &Map<String, Value>,
    key: &str,
) -> Result<Vec<String>, (&'static str, String)> {
    match fields.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(s)) => {
            let items: Vec<String> = s
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
                .collect();
            if items.is_empty() {
                return Err((
                    "bad_request",
                    format!("{key} cannot be empty; omit or pass null for unrestricted scope"),
                ));
            }
            Ok(items)
        }
        Some(Value::Array(arr)) => {
            if arr.is_empty() {
                return Err((
                    "bad_request",
                    format!("{key} cannot be an empty array; omit or pass null for unrestricted scope"),
                ));
            }
            let mut items = Vec::with_capacity(arr.len());
            for el in arr {
                let Some(s) = el.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    return Err((
                        "bad_request",
                        format!("{key} entries must be non-empty strings"),
                    ));
                };
                items.push(s.to_owned());
            }
            Ok(items)
        }
        Some(_) => Err((
            "bad_request",
            format!("{key} must be a non-empty string, string array, or null"),
        )),
    }
}

fn parse_single_role(raw: &str) -> Result<Role, (&'static str, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "admin" | "administrator" => Ok(Role::Admin),
        "engineer" | "eng" => Ok(Role::Engineer),
        "buyer" | "purchasing" | "procurement" => Ok(Role::Buyer),
        "planner" | "mrp" => Ok(Role::Planner),
        "warehouse" | "warehouse_operator" => Ok(Role::WarehouseOperator),
        "shop_floor" | "shop_floor_operator" | "operator" => Ok(Role::ShopFloorOperator),
        "sales" | "sales_rep" => Ok(Role::SalesRep),
        "accountant" | "finance" | "controller" => Ok(Role::Accountant),
        "quality" | "quality_inspector" | "qm" => Ok(Role::QualityInspector),
        "auditor" | "audit" => Ok(Role::Auditor),
        "agent" | "ai" | "mcp_agent" => Ok(Role::Agent),
        other => Err((
            "bad_request",
            format!(
                "unknown role {other:?}; expected one of admin, engineer, buyer, planner, warehouse_operator, shop_floor_operator, sales_rep, accountant, quality_inspector, auditor, agent"
            ),
        )),
    }
}

fn parse_roles_csv(raw: &str) -> Result<Vec<Role>, (&'static str, String)> {
    let mut roles = Vec::new();
    for tok in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        roles.push(parse_single_role(tok)?);
    }
    if roles.is_empty() {
        return Err((
            "bad_request",
            "role must specify at least one valid RBAC role".into(),
        ));
    }
    Ok(roles)
}

fn role_canonical_label(role: &Role) -> &'static str {
    match role {
        Role::Admin => "admin",
        Role::Engineer => "engineer",
        Role::Buyer => "buyer",
        Role::Planner => "planner",
        Role::WarehouseOperator => "warehouse_operator",
        Role::ShopFloorOperator => "shop_floor_operator",
        Role::SalesRep => "sales_rep",
        Role::Accountant => "accountant",
        Role::QualityInspector => "quality_inspector",
        Role::Auditor => "auditor",
        Role::Agent => "agent",
    }
}

fn map_copilot_erp_error(err: ErpError) -> (&'static str, String) {
    match &err {
        ErpError::Unauthorized { .. } => ("forbidden", err.to_string()),
        ErpError::NotFound(_) => ("not_found", err.to_string()),
        ErpError::ConcurrencyConflict { .. } => ("conflict", err.to_string()),
        ErpError::Validation(msg) if msg.contains("already executed") => {
            ("conflict", err.to_string())
        }
        ErpError::Validation(_)
        | ErpError::InvalidCurrency(_)
        | ErpError::CurrencyMismatch { .. }
        | ErpError::DimensionMismatch { .. }
        | ErpError::UnknownUnit(_)
        | ErpError::UnbalancedJournal { .. }
        | ErpError::ClosedPeriod { .. }
        | ErpError::MissingFxRate { .. } => ("bad_request", err.to_string()),
        ErpError::Io(_)
        | ErpError::Serialization(_)
        | ErpError::Storage(_)
        | ErpError::Sqlite(_) => ("internal", err.to_string()),
    }
}

// ============================================================================
// `erp.journal` Helpers — Period Parsing, Query Matching & OB52 Matrix
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct PeriodFilter {
    year: Option<i32>,
    period: Option<u8>,
}

impl PeriodFilter {
    fn matches(self, fp: FiscalPeriod) -> bool {
        self.year.is_none_or(|y| y == fp.year) && self.period.is_none_or(|p| p == fp.period)
    }
}

fn parse_period_filter(raw: &str) -> Result<PeriodFilter, (&'static str, String)> {
    let trimmed = raw.trim().to_ascii_uppercase();
    if trimmed.is_empty() {
        return Err(("bad_request", "period filter cannot be empty".into()));
    }

    // e.g. "FY2026-P03", "2026-P03", "2026-03", "2026-3"
    if let Some((left, right)) = trimmed.split_once('-') {
        let y_str = left.strip_prefix("FY").unwrap_or(left);
        let p_str = right.strip_prefix('P').unwrap_or(right);
        let year = y_str.parse::<i32>().map_err(|_| {
            (
                "bad_request",
                format!("invalid period filter {raw:?}; expected YYYY-MM, FY2026-P01, or P01..P13"),
            )
        })?;
        let period = p_str.parse::<u8>().map_err(|_| {
            (
                "bad_request",
                format!("invalid period filter {raw:?}; expected period 01..13"),
            )
        })?;
        if !(1..=13).contains(&period) {
            return Err((
                "bad_request",
                format!("invalid period {period} in {raw:?}; must be 1..=13"),
            ));
        }
        return Ok(PeriodFilter {
            year: Some(year),
            period: Some(period),
        });
    }

    // e.g. "P03" / "P12"
    if let Some(p_str) = trimmed.strip_prefix('P') {
        let period = p_str.parse::<u8>().map_err(|_| {
            (
                "bad_request",
                format!("invalid period filter {raw:?}; expected P01..P13"),
            )
        })?;
        if !(1..=13).contains(&period) {
            return Err((
                "bad_request",
                format!("invalid period {period} in {raw:?}; must be 1..=13"),
            ));
        }
        return Ok(PeriodFilter {
            year: None,
            period: Some(period),
        });
    }

    // e.g. "FY2026" or "2026"
    let y_candidate = trimmed.strip_prefix("FY").unwrap_or(&trimmed);
    if y_candidate.len() == 4
        && let Ok(year) = y_candidate.parse::<i32>()
    {
        return Ok(PeriodFilter {
            year: Some(year),
            period: None,
        });
    }

    // e.g. "03" or "3"
    if let Ok(period) = trimmed.parse::<u8>()
        && (1..=13).contains(&period)
    {
        return Ok(PeriodFilter {
            year: None,
            period: Some(period),
        });
    }

    Err((
        "bad_request",
        format!("invalid period filter {raw:?}; expected YYYY-MM, FY2026-P01, P01..P13, or YYYY"),
    ))
}

fn journal_matches_query(entry: &JournalEntry, coa: &ChartOfAccounts, q_lower: &str) -> bool {
    let contains = |s: &str| s.to_ascii_lowercase().contains(q_lower);
    if contains(&entry.id)
        || contains(&entry.reference)
        || contains(entry.company.as_str())
        || contains(&entry.posted_by)
        || contains(&entry.period.key())
        || contains(&entry.posting_date.to_string())
    {
        return true;
    }
    entry.lines.iter().any(|l| {
        contains(l.account.as_str())
            || contains(&coa.name_or_code(&l.account))
            || contains(&l.memo)
            || l.part_id.as_ref().is_some_and(|p| contains(p.as_str()))
            || l.lot_id.as_ref().is_some_and(|lot| contains(lot.as_str()))
            || l.wbs.as_ref().is_some_and(|w| contains(w.as_str()))
            || l.cost_center.as_ref().is_some_and(|c| contains(c.as_str()))
            || l.partner_company
                .as_ref()
                .is_some_and(|p| contains(p.as_str()))
    })
}

fn optional_positive_usize(
    fields: &Map<String, Value>,
    key: &str,
) -> Result<Option<usize>, (&'static str, String)> {
    match fields.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => {
            let Some(v) = n.as_u64() else {
                return Err((
                    "bad_request",
                    format!("{key} must be a positive integer"),
                ));
            };
            if v == 0 {
                return Err((
                    "bad_request",
                    format!("{key} must be >= 1"),
                ));
            }
            Ok(Some(v as usize))
        }
        Some(_) => Err(("bad_request", format!("{key} must be a positive integer or null"))),
    }
}

#[derive(Debug, Clone)]
struct PeriodCellState {
    status: PeriodStatus,
    closed_by: Option<String>,
    closed_at: Option<String>,
}

impl Default for PeriodCellState {
    fn default() -> Self {
        Self {
            status: PeriodStatus::Open,
            closed_by: None,
            closed_at: None,
        }
    }
}

fn build_ob52_matrix(
    ctx: &WorkspaceContext,
    events: &[EventEnvelope],
    period_entry_counts: &BTreeMap<(String, String), usize>,
) -> Value {
    let fy = if (1970..=2100).contains(&ctx.fiscal_year) {
        ctx.fiscal_year
    } else {
        2026
    };
    let next_fy = fy + 1;

    // 14 columns: FY P01..P12 + FY P13 (year-end adjustment period) + Next-FY P01.
    let mut period_cols: Vec<FiscalPeriod> = Vec::with_capacity(14);
    for m in 1..=13u8 {
        if let Ok(fp) = FiscalPeriod::new(fy, m) {
            period_cols.push(fp);
        }
    }
    if let Ok(fp) = FiscalPeriod::new(next_fy, 1) {
        period_cols.push(fp);
    }

    // Replay sticky period status transitions per (COMPANY_UPPER, PERIOD_KEY) in canonical
    // `(occurred_at, id)` order matching `FinanceEngine::period_status` and `EventStore::query`.
    let mut ordered_period_events: Vec<&EventEnvelope> = events
        .iter()
        .filter(|ev| ev.aggregate_type == "period")
        .collect();
    ordered_period_events.sort_by(|a, b| {
        a.occurred_at
            .cmp(&b.occurred_at)
            .then_with(|| a.id.cmp(&b.id))
            .then_with(|| a.seq.cmp(&b.seq))
    });

    let mut period_states: BTreeMap<(String, String), PeriodCellState> = BTreeMap::new();
    for ev in ordered_period_events {
        let co_key = ev.company.as_str().to_ascii_uppercase();
        let per_key = ev.aggregate_id.trim().to_string();
        let cell = period_states.entry((co_key, per_key)).or_default();
        // Sticky PeriodStatus::Closed matches FinanceEngine::period_status exactly.
        if cell.status == PeriodStatus::Closed {
            continue;
        }
        match ev.event_type.as_str() {
            "period.opened" => {
                cell.status = PeriodStatus::Open;
            }
            "period.soft_closed" => {
                cell.status = PeriodStatus::SoftClosed;
            }
            "period.closed" => {
                cell.status = PeriodStatus::Closed;
                cell.closed_by = Some(ev.actor_id.clone());
                cell.closed_at = Some(ev.occurred_at.to_rfc3339());
            }
            _ => {
                if let Some(st) = ev
                    .payload
                    .get("status")
                    .and_then(|v| serde_json::from_value::<PeriodStatus>(v.clone()).ok())
                {
                    cell.status = st;
                    if st == PeriodStatus::Closed {
                        cell.closed_by = Some(ev.actor_id.clone());
                        cell.closed_at = Some(ev.occurred_at.to_rfc3339());
                    }
                }
            }
        }
    }

    // Preserve workspace company ordering (e.g. US01, DE01, MX01) then append any extra event companies.
    let mut companies_ordered: Vec<CompanyCode> = Vec::new();
    let mut seen_companies: BTreeSet<String> = BTreeSet::new();
    for prof in &ctx.companies {
        let key = prof.code.as_str().to_ascii_uppercase();
        if seen_companies.insert(key) {
            companies_ordered.push(prof.code.clone());
        }
    }
    for code in ctx.resolved_companies(events, None) {
        let key = code.as_str().to_ascii_uppercase();
        if seen_companies.insert(key) {
            companies_ordered.push(code);
        }
    }

    let mut company_rows: Vec<Value> = Vec::with_capacity(companies_ordered.len());
    for code in &companies_ordered {
        let profile = ctx.company_profile(code);
        let co_upper = code.as_str().to_ascii_uppercase();
        let mut fy_closed_count = 0usize;
        let mut fy_soft_closed_count = 0usize;
        let mut fy_open_count = 0usize;
        let mut fy_p13_status = "open";
        let mut next_fy_p01_status = "open";
        let mut cells: Vec<Value> = Vec::with_capacity(period_cols.len());

        for fp in &period_cols {
            let pkey = fp.key();
            let state = period_states
                .get(&(co_upper.clone(), pkey.clone()))
                .cloned()
                .unwrap_or_default();
            let status_str = period_status_label(state.status);
            // Match `FinanceEngine::validate_entry_period_writable`: closing/soft-closing
            // year-end adjustment period `YYYY-13` also locks regular Period 12 (`YYYY-12`).
            let locked_by_p13 = fp.period == 12
                && FiscalPeriod::new(fp.year, 13).ok().is_some_and(|p13| {
                    period_states
                        .get(&(co_upper.clone(), p13.key()))
                        .is_some_and(|s| s.status != PeriodStatus::Open)
                });
            let posting_allowed = state.status == PeriodStatus::Open && !locked_by_p13;
            let entry_count = period_entry_counts
                .get(&(co_upper.clone(), pkey.clone()))
                .copied()
                .unwrap_or(0);

            if fp.year == fy {
                if fp.period <= 12 {
                    match state.status {
                        PeriodStatus::Closed => fy_closed_count += 1,
                        PeriodStatus::SoftClosed => fy_soft_closed_count += 1,
                        PeriodStatus::Open => fy_open_count += 1,
                    }
                } else if fp.period == 13 {
                    fy_p13_status = status_str;
                }
            } else if fp.year == next_fy && fp.period == 1 {
                next_fy_p01_status = status_str;
            }

            let label = if fp.year == fy {
                format!("P{:02}", fp.period)
            } else {
                format!("FY{}-P{:02}", fp.year % 100, fp.period)
            };

            cells.push(json!({
                "period": pkey,
                "fiscal_year": fp.year,
                "period_no": fp.period,
                "label": label,
                "status": status_str,
                "posting_allowed": posting_allowed,
                "locked_by_p13": locked_by_p13,
                "entry_count": entry_count,
                "closed_by": state.closed_by,
                "closed_at": state.closed_at,
            }));
        }

        company_rows.push(json!({
            "company": code.as_str(),
            "legal_name": profile.map(|p| p.legal_name.as_str()).unwrap_or(code.as_str()),
            "functional_currency": profile
                .map(|p| p.functional_currency.as_str())
                .unwrap_or("USD"),
            "fy_closed_count": fy_closed_count,
            "fy_soft_closed_count": fy_soft_closed_count,
            "fy_open_count": fy_open_count,
            "fy_p13_status": fy_p13_status,
            "next_fy_p01_status": next_fy_p01_status,
            "periods": cells,
        }));
    }

    let period_keys: Vec<String> = period_cols.iter().map(FiscalPeriod::key).collect();

    json!({
        "fiscal_year": fy,
        "next_fiscal_year": next_fy,
        "periods": period_keys,
        "companies": company_rows,
    })
}

fn period_status_label(status: PeriodStatus) -> &'static str {
    match status {
        PeriodStatus::Open => "open",
        PeriodStatus::SoftClosed => "soft_closed",
        PeriodStatus::Closed => "closed",
    }
}

// ============================================================================
// `erp.part_360` Domain Builders
// ============================================================================

#[derive(Debug, Clone, Default)]
struct PartScope {
    company: Option<CompanyCode>,
    plant: Option<PlantId>,
}

impl PartScope {
    fn allows_company(&self, co: &str) -> bool {
        self.company
            .as_ref()
            .is_none_or(|c| c.as_str().eq_ignore_ascii_case(co))
    }

    fn allows_plant_direct(&self, pl: &str) -> bool {
        self.plant
            .as_ref()
            .is_none_or(|p| p.as_str().eq_ignore_ascii_case(pl))
    }

    fn allows_company_and_plant(&self, co: &str, pl: &str) -> bool {
        self.allows_company(co) && self.allows_plant_direct(pl)
    }

    fn allows_plant_resolved(
        &self,
        ctx: &WorkspaceContext,
        events: &[EventEnvelope],
        pl: &PlantId,
    ) -> bool {
        if !self.allows_plant_direct(pl.as_str()) {
            return false;
        }
        if let Some(target_co) = self.company.as_ref() {
            ctx.resolve_plant_company(pl, events)
                .is_some_and(|owner| owner.as_str().eq_ignore_ascii_case(target_co.as_str()))
        } else {
            true
        }
    }
}

fn resolve_part_scope(
    ctx: &WorkspaceContext,
    events: &[EventEnvelope],
    company_filter: Option<&str>,
    plant_filter: Option<&str>,
) -> Result<PartScope, (&'static str, String)> {
    if let Some(pl_str) = plant_filter {
        let plant_id = PlantId::new(pl_str);
        let Some(owner_co) = ctx.resolve_plant_company(&plant_id, events) else {
            return Err((
                "bad_request",
                format!(
                    "plant '{pl_str}' cannot be uniquely resolved to an owning company in workspace"
                ),
            ));
        };
        if let Some(co_str) = company_filter
            && !owner_co.as_str().eq_ignore_ascii_case(co_str)
        {
            return Err((
                "bad_request",
                format!(
                    "plant '{pl_str}' belongs to company '{owner_co}', which conflicts with company filter '{co_str}'"
                ),
            ));
        }
        return Ok(PartScope {
            company: Some(owner_co),
            plant: Some(plant_id),
        });
    }

    if let Some(co_str) = company_filter {
        return Ok(PartScope {
            company: Some(CompanyCode::new(co_str)),
            plant: None,
        });
    }

    Ok(PartScope::default())
}

fn anomaly_in_scope(a: &ShadowAnomaly, scope: &PartScope) -> bool {
    let Some(co) = scope.company.as_ref() else {
        return true;
    };
    !a.entities.is_empty()
        && a.entities
            .iter()
            .all(|e| e.as_str().eq_ignore_ascii_case(co.as_str()))
}

fn load_parts_catalog(ws_path: &Path) -> PartsCatalogFile {
    let path = ws_path.join("parts.json");
    if !path.is_file() {
        return PartsCatalogFile::default();
    }
    fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<PartsCatalogFile>(&raw).ok())
        .unwrap_or_default()
}

fn merge_live_purchase_orders(
    store: &dyn EventStore,
    state_pos: &[PurchaseOrder],
    events: &[EventEnvelope],
) -> Vec<PurchaseOrder> {
    // Key strictly by `(CompanyCode, po_id)` so identical PO IDs across distinct legal entities
    // never overwrite or collide with each other.
    let mut by_key: BTreeMap<(CompanyCode, String), PurchaseOrder> = BTreeMap::new();
    for po in state_pos {
        by_key.insert((po.company.clone(), po.id.clone()), po.clone());
    }

    let mut store_po_keys: BTreeSet<(CompanyCode, String)> = BTreeSet::new();
    for ev in events {
        if ev.aggregate_type == "po" {
            store_po_keys.insert((ev.company.clone(), ev.aggregate_id.clone()));
        }
    }

    for (co, po_id) in store_po_keys {
        if let Ok(replayed) = PurchaseOrder::replay_from_store_for_company(store, &co, &po_id) {
            by_key.insert((replayed.company.clone(), replayed.id.clone()), replayed);
            continue;
        }
        // Fallback when baseline PO exists only in `state/erp_state.json` (no `po.drafted`
        // event in store) and subsequent lifecycle events (`po.approved`, `po.received`,
        // `po.invoice_matched`, `po.closed`, `po.cancelled`) exist in store: seed a temporary
        // `InMemoryEventStore` with the baseline + store events and delegate to
        // `PurchaseOrder::replay_from_store_for_company` so ALL 6 lifecycle events apply cleanly.
        if let Some(base_po) = by_key.get(&(co.clone(), po_id.clone())).cloned()
            && let Ok(payload) = serde_json::to_value(&base_po)
        {
            let tmp = InMemoryEventStore::new();
            let seed = EventEnvelope::new(
                base_po.company.clone(),
                Some(base_po.plant.clone()),
                &base_po.created_by,
                "ffi-po-replay",
                "po",
                &base_po.id,
                "po.drafted",
                payload,
            );
            let mut followup: Vec<EventEnvelope> = events
                .iter()
                .filter(|ev| {
                    ev.aggregate_type == "po"
                        && ev.company == co
                        && ev.aggregate_id == po_id
                        && ev.event_type != "po.drafted"
                })
                .cloned()
                .collect();
            followup.sort_by_key(|ev| ev.seq.unwrap_or(0));
            let mut batch = Vec::with_capacity(1 + followup.len());
            batch.push(seed);
            batch.extend(followup);
            if tmp.append(&batch).is_ok()
                && let Ok(replayed) =
                    PurchaseOrder::replay_from_store_for_company(&tmp, &co, &po_id)
            {
                by_key.insert((replayed.company.clone(), replayed.id.clone()), replayed);
            }
        }
    }

    by_key.into_values().collect()
}

#[allow(clippy::too_many_arguments)]
fn resolve_canonical_part_id(
    requested: &str,
    catalog: &PartsCatalogFile,
    ctx: &WorkspaceContext,
    all_pos: &[PurchaseOrder],
    company_ledgers: &[(CompanyCode, StockLedger)],
    sap_snapshot: Option<&SapLandscapeSnapshot>,
    events: &[EventEnvelope],
    scope: &PartScope,
) -> Option<String> {
    let eq = |cand: &str| cand.trim().eq_ignore_ascii_case(requested);

    for p in &catalog.parts {
        if eq(&p.id) {
            return Some(p.id.clone());
        }
        for b in &p.bom {
            if eq(&b.part) {
                return Some(b.part.clone());
            }
        }
    }
    if let Some(mrp) = &ctx.mrp_input {
        for p in &mrp.parts {
            if scope.allows_plant_resolved(ctx, events, &p.plant) && eq(p.part_id.as_str()) {
                return Some(p.part_id.as_str().to_string());
            }
        }
        if scope.company.is_none() && scope.plant.is_none() {
            for e in &mrp.bom_edges {
                if eq(e.parent.as_str()) {
                    return Some(e.parent.as_str().to_string());
                }
                if eq(e.child.as_str()) {
                    return Some(e.child.as_str().to_string());
                }
            }
        }
        for r in &mrp.scheduled_receipts {
            if scope.allows_plant_resolved(ctx, events, &r.plant) && eq(r.part_id.as_str()) {
                return Some(r.part_id.as_str().to_string());
            }
        }
        for d in &mrp.independent_demands {
            if scope.allows_plant_resolved(ctx, events, &d.plant) && eq(d.part_id.as_str()) {
                return Some(d.part_id.as_str().to_string());
            }
        }
    }
    for (_, ledger) in company_ledgers {
        for pos in ledger.positions() {
            if scope.allows_plant_direct(pos.key.plant.as_str())
                && eq(pos.key.part_id.as_str())
            {
                return Some(pos.key.part_id.as_str().to_string());
            }
        }
    }
    for po in all_pos {
        for line in &po.lines {
            if eq(line.part_id.as_str()) {
                return Some(line.part_id.as_str().to_string());
            }
        }
    }
    for wo in &ctx.work_orders {
        if !scope.allows_company_and_plant(wo.company.as_str(), wo.plant.as_str()) {
            continue;
        }
        if eq(wo.part_id.as_str()) {
            return Some(wo.part_id.as_str().to_string());
        }
        for r in &wo.reservations {
            if eq(r.part_id.as_str()) {
                return Some(r.part_id.as_str().to_string());
            }
        }
    }
    for so in &ctx.sales_orders_json {
        if !sales_order_in_scope(so, scope) {
            continue;
        }
        if let Some(lines) = so.get("lines").and_then(Value::as_array) {
            for line in lines {
                if let Some(pid) = line.get("part_id").and_then(Value::as_str)
                    && eq(pid)
                {
                    return Some(pid.to_string());
                }
            }
        }
    }
    for r in &ctx.routings {
        if scope.allows_plant_resolved(ctx, events, &r.plant) && eq(r.part_id.as_str()) {
            return Some(r.part_id.as_str().to_string());
        }
    }
    for eco in &ctx.ecos {
        if scope.allows_company_and_plant(eco.company.as_str(), eco.plant.as_str())
            && eq(eco.part_id.as_str())
        {
            return Some(eco.part_id.as_str().to_string());
        }
    }
    if let Some(snap) = sap_snapshot {
        for s4 in &snap.s4_extracts {
            if !s4_extract_touches_scope(s4, scope) {
                continue;
            }
            if scope.plant.is_none() {
                for m in &s4.mara {
                    if eq(&m.matnr) {
                        return Some(m.matnr.clone());
                    }
                }
            }
            for c in &s4.marc {
                if s4_plant_in_scope(s4, &c.werks, ctx, events, scope) && eq(&c.matnr) {
                    return Some(c.matnr.clone());
                }
            }
        }
        for b1 in &snap.b1_extracts {
            if !scope.allows_company_and_plant(b1.company_code.as_str(), b1.plant_id.as_str()) {
                continue;
            }
            for item in &b1.oitm {
                if eq(&item.u_corp_matnr) && !item.u_corp_matnr.trim().is_empty() {
                    return Some(item.u_corp_matnr.trim().to_string());
                }
                if eq(&item.item_code) {
                    return Some(if !item.u_corp_matnr.trim().is_empty() {
                        item.u_corp_matnr.trim().to_string()
                    } else {
                        item.item_code.clone()
                    });
                }
            }
        }
    }
    for ev in events {
        if ev.aggregate_type == "stock"
            && scope.allows_company(ev.company.as_str())
            && scope.plant.as_ref().is_none_or(|pf| {
                ev.plant
                    .as_ref()
                    .is_some_and(|ep| ep.as_str().eq_ignore_ascii_case(pf.as_str()))
            })
            && let Some(pid) = ev.payload.get("part_id").and_then(Value::as_str)
            && eq(pid)
        {
            return Some(pid.to_string());
        }
    }
    None
}

fn s4_extract_touches_scope(s4: &bomcad_sap_bridge::S4Extract, scope: &PartScope) -> bool {
    let Some(co) = scope.company.as_ref() else {
        return true;
    };
    s4.companies
        .keys()
        .any(|c| c.as_str().eq_ignore_ascii_case(co.as_str()))
}

fn s4_plant_in_scope(
    s4: &bomcad_sap_bridge::S4Extract,
    werks: &str,
    ctx: &WorkspaceContext,
    events: &[EventEnvelope],
    scope: &PartScope,
) -> bool {
    if !scope.allows_plant_direct(werks) {
        return false;
    }
    let Some(target_co) = scope.company.as_ref() else {
        return true;
    };
    if let Some((_, co)) = s4
        .plant_to_company
        .iter()
        .find(|(pl, _)| pl.as_str().eq_ignore_ascii_case(werks))
    {
        return co.as_str().eq_ignore_ascii_case(target_co.as_str());
    }
    ctx.resolve_plant_company(&PlantId::new(werks), events)
        .is_some_and(|co| co.as_str().eq_ignore_ascii_case(target_co.as_str()))
}

fn s4_valuation_area_currency(
    s4: &bomcad_sap_bridge::S4Extract,
    bwkey: &str,
    ctx: &WorkspaceContext,
    default_ccy: Currency,
) -> Currency {
    if let Some((_, co)) = s4
        .plant_to_company
        .iter()
        .find(|(pl, _)| pl.as_str().eq_ignore_ascii_case(bwkey))
    {
        if let Some(ccy) = s4.companies.get(co) {
            return *ccy;
        }
        if let Some(prof) = ctx.company_profile(co) {
            return prof.functional_currency;
        }
    }
    if let Some(pl) = ctx
        .plants
        .iter()
        .find(|p| p.id.as_str().eq_ignore_ascii_case(bwkey))
        && let Some(prof) = ctx.company_profile(&pl.company)
    {
        return prof.functional_currency;
    }
    s4.companies.values().next().copied().unwrap_or(default_ccy)
}

fn sales_order_in_scope(so: &Value, scope: &PartScope) -> bool {
    if let Some(co) = scope.company.as_ref()
        && !so
            .get("company")
            .and_then(Value::as_str)
            .is_some_and(|c| c.eq_ignore_ascii_case(co.as_str()))
    {
        return false;
    }
    if let Some(pl) = scope.plant.as_ref()
        && !so
            .get("plant")
            .and_then(Value::as_str)
            .is_some_and(|p| p.eq_ignore_ascii_case(pl.as_str()))
    {
        return false;
    }
    true
}

#[derive(Debug, Clone, Default)]
struct PartMetaHint {
    description: Option<String>,
    unit: Option<String>,
    make_or_buy: Option<&'static str>,
    unit_cost: Option<Decimal>,
    currency: Option<Currency>,
}

fn scope_default_currency(ctx: &WorkspaceContext, scope: &PartScope) -> Currency {
    scope
        .plant
        .as_ref()
        .map(|p| ctx.plant_currency(p))
        .or_else(|| {
            scope.company.as_ref().and_then(|co| {
                ctx.companies
                    .iter()
                    .find(|c| c.code.as_str().eq_ignore_ascii_case(co.as_str()))
                    .map(|c| c.functional_currency)
            })
        })
        .or_else(|| ctx.companies.first().map(|c| c.functional_currency))
        .unwrap_or(ctx.reporting_currency)
}

fn build_part_metadata_map(
    ctx: &WorkspaceContext,
    catalog: &PartsCatalogFile,
    sap_snapshot: Option<&SapLandscapeSnapshot>,
    company_ledgers: &[(CompanyCode, StockLedger)],
    events: &[EventEnvelope],
    scope: &PartScope,
) -> BTreeMap<String, PartMetaHint> {
    let mut map: BTreeMap<String, PartMetaHint> = BTreeMap::new();
    let default_ccy = scope_default_currency(ctx, scope);

    // Lowest cost precedence: engineering catalog buy price (paired with default currency).
    for p in &catalog.parts {
        let entry = map.entry(p.id.to_ascii_uppercase()).or_default();
        if !p.name.trim().is_empty() {
            entry.description = Some(p.name.clone());
        }
        if !p.unit.trim().is_empty() {
            entry.unit = Some(p.unit.to_ascii_uppercase());
        }
        match p.kind.to_ascii_lowercase().as_str() {
            "assembly" | "made" => entry.make_or_buy = Some("make"),
            "bought" | "purchased" => entry.make_or_buy = Some("buy"),
            _ => {}
        }
        if let Some(price) = p.buy.first().and_then(|b| decimal_from_value(b.price.as_ref())) {
            entry.unit_cost = Some(price);
            entry.currency = Some(default_ccy);
        }
    }

    // Next precedence: scoped SAP S/4 MARA + MBEW (paired with valuation-area company currency).
    if let Some(snap) = sap_snapshot {
        for s4 in &snap.s4_extracts {
            if !s4_extract_touches_scope(s4, scope) {
                continue;
            }
            for m in &s4.mara {
                let entry = map.entry(m.matnr.to_ascii_uppercase()).or_default();
                if entry.description.is_none() && !m.maktx.trim().is_empty() {
                    entry.description = Some(m.maktx.clone());
                }
                if entry.unit.is_none() && !m.meins.trim().is_empty() {
                    entry.unit = Some(m.meins.to_ascii_uppercase());
                }
            }
            for mb in &s4.mbew {
                if !s4_plant_in_scope(s4, &mb.bwkey, ctx, events, scope) {
                    continue;
                }
                let cost = if !mb.stprs.is_zero() {
                    Some(mb.stprs)
                } else if !mb.verpr.is_zero() {
                    Some(mb.verpr)
                } else {
                    None
                };
                if let Some(c) = cost {
                    let mb_ccy = s4_valuation_area_currency(s4, &mb.bwkey, ctx, default_ccy);
                    let entry = map.entry(mb.matnr.to_ascii_uppercase()).or_default();
                    entry.unit_cost = Some(c);
                    entry.currency = Some(mb_ccy);
                }
            }
        }
    }

    // Next precedence: scoped live StockLedger position average unit cost & position currency.
    for (_, ledger) in company_ledgers {
        for pos in ledger.positions() {
            if !scope.allows_plant_direct(pos.key.plant.as_str()) {
                continue;
            }
            if let Some(avg) = pos.average_unit_cost() {
                let entry = map
                    .entry(pos.key.part_id.as_str().to_ascii_uppercase())
                    .or_default();
                entry.unit_cost = Some(avg);
                entry.currency = Some(pos.currency);
            }
        }
    }

    // Highest precedence: scoped MRP part master (unit_cost paired with its plant's company currency).
    if let Some(mrp) = &ctx.mrp_input {
        for p in &mrp.parts {
            if !scope.allows_plant_resolved(ctx, events, &p.plant) {
                continue;
            }
            let entry = map
                .entry(p.part_id.as_str().to_ascii_uppercase())
                .or_default();
            entry.make_or_buy = Some(match p.make_or_buy {
                MakeOrBuy::Make => "make",
                MakeOrBuy::Buy => "buy",
                MakeOrBuy::Transfer { .. } => "transfer",
            });
            entry.unit_cost = Some(p.unit_cost);
            entry.currency = Some(ctx.plant_currency(&p.plant));
        }
    }

    map
}

fn collect_unified_bom_edges(
    ctx: &WorkspaceContext,
    catalog: &PartsCatalogFile,
    sap_snapshot: Option<&SapLandscapeSnapshot>,
) -> Vec<BomEdgeRecord> {
    let mut edges: Vec<BomEdgeRecord> = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();

    // 1. Live MRP BOM edges (authoritative planning BOM with scrap rates).
    if let Some(mrp) = &ctx.mrp_input {
        for e in &mrp.bom_edges {
            let key = (
                e.parent.as_str().to_ascii_uppercase(),
                e.child.as_str().to_ascii_uppercase(),
            );
            if seen.insert(key) {
                let unit = catalog
                    .parts
                    .iter()
                    .find(|p| p.id.eq_ignore_ascii_case(e.child.as_str()))
                    .map(|p| p.unit.to_ascii_uppercase())
                    .filter(|u| !u.is_empty())
                    .unwrap_or_else(|| "EA".into());
                edges.push(BomEdgeRecord {
                    parent: e.parent.as_str().to_string(),
                    child: e.child.as_str().to_string(),
                    qty_per: e.qty_per,
                    unit,
                    scrap_rate: e.scrap_rate,
                    source: "mrp_bom",
                });
            }
        }
    }

    // 2. Engineering BOM from `<workspace>/parts.json`.
    for p in &catalog.parts {
        for b in &p.bom {
            if b.part.trim().is_empty() {
                continue;
            }
            let key = (p.id.to_ascii_uppercase(), b.part.to_ascii_uppercase());
            if seen.insert(key) {
                let qty = decimal_from_value(b.quantity.as_ref()).unwrap_or(Decimal::ONE);
                let unit = if b.unit.trim().is_empty() {
                    "EA".to_string()
                } else {
                    b.unit.to_ascii_uppercase()
                };
                edges.push(BomEdgeRecord {
                    parent: p.id.clone(),
                    child: b.part.clone(),
                    qty_per: qty,
                    unit,
                    scrap_rate: Decimal::ZERO,
                    source: "parts_json",
                });
            }
        }
    }

    // 3. SAP S/4 STPO + B1 ITT1 BOM edges if not already covered.
    if let Some(snap) = sap_snapshot {
        for s4 in &snap.s4_extracts {
            for row in &s4.stpo {
                let parent = row.matnr.trim();
                let child = row.idnrk.trim();
                if parent.is_empty() || child.is_empty() {
                    continue;
                }
                let key = (parent.to_ascii_uppercase(), child.to_ascii_uppercase());
                if seen.insert(key) {
                    edges.push(BomEdgeRecord {
                        parent: parent.to_string(),
                        child: child.to_string(),
                        qty_per: row.menge,
                        unit: if row.meins.trim().is_empty() {
                            "EA".into()
                        } else {
                            row.meins.trim().to_ascii_uppercase()
                        },
                        scrap_rate: Decimal::ZERO,
                        source: "sap_stpo",
                    });
                }
            }
        }
        for b1 in &snap.b1_extracts {
            let alias_map: BTreeMap<String, String> = b1
                .oitm
                .iter()
                .filter(|i| !i.u_corp_matnr.trim().is_empty())
                .map(|i| {
                    (
                        i.item_code.trim().to_ascii_uppercase(),
                        i.u_corp_matnr.trim().to_string(),
                    )
                })
                .collect();
            for row in &b1.itt1 {
                let parent = alias_map
                    .get(&row.father.trim().to_ascii_uppercase())
                    .cloned()
                    .unwrap_or_else(|| row.father.trim().to_string());
                let child = alias_map
                    .get(&row.code.trim().to_ascii_uppercase())
                    .cloned()
                    .unwrap_or_else(|| row.code.trim().to_string());
                if parent.is_empty() || child.is_empty() {
                    continue;
                }
                let key = (parent.to_ascii_uppercase(), child.to_ascii_uppercase());
                if seen.insert(key) {
                    edges.push(BomEdgeRecord {
                        parent,
                        child,
                        qty_per: row.quantity,
                        unit: "EA".into(),
                        scrap_rate: Decimal::ZERO,
                        source: "sap_b1_itt1",
                    });
                }
            }
        }
    }

    edges
}

#[allow(clippy::too_many_arguments)]
fn build_material_master_section(
    part_id: &str,
    ctx: &WorkspaceContext,
    catalog: &PartsCatalogFile,
    sap_snapshot: Option<&SapLandscapeSnapshot>,
    company_ledgers: &[(CompanyCode, StockLedger)],
    all_pos: &[PurchaseOrder],
    sap_b1_mappings: Vec<Value>,
    events: &[EventEnvelope],
    scope: &PartScope,
) -> (Value, Currency) {
    let default_ccy = scope_default_currency(ctx, scope);

    let cat_entry = catalog
        .parts
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(part_id));

    let mrp_parts: Vec<&bomcad_mrp::MrpPart> = ctx
        .mrp_input
        .as_ref()
        .map(|m| {
            m.parts
                .iter()
                .filter(|p| {
                    p.part_id.as_str().eq_ignore_ascii_case(part_id)
                        && scope.allows_plant_resolved(ctx, events, &p.plant)
                })
                .collect()
        })
        .unwrap_or_default();

    let s4_mara = sap_snapshot.and_then(|snap| {
        snap.s4_extracts
            .iter()
            .filter(|s| s4_extract_touches_scope(s, scope))
            .flat_map(|s| s.mara.iter())
            .find(|m| m.matnr.eq_ignore_ascii_case(part_id))
    });
    let s4_marcs: Vec<&bomcad_sap_bridge::MarcRow> = sap_snapshot
        .map(|snap| {
            snap.s4_extracts
                .iter()
                .filter(|s| s4_extract_touches_scope(s, scope))
                .flat_map(|s| {
                    s.marc
                        .iter()
                        .filter(move |c| {
                            c.matnr.eq_ignore_ascii_case(part_id)
                                && s4_plant_in_scope(s, &c.werks, ctx, events, scope)
                        })
                })
                .collect()
        })
        .unwrap_or_default();
    let s4_mbew_with_ccy: Option<(&bomcad_sap_bridge::MbewRow, Currency)> =
        sap_snapshot.and_then(|snap| {
            snap.s4_extracts
                .iter()
                .filter(|s| s4_extract_touches_scope(s, scope))
                .find_map(|s| {
                    s.mbew
                        .iter()
                        .find(|m| {
                            m.matnr.eq_ignore_ascii_case(part_id)
                                && s4_plant_in_scope(s, &m.bwkey, ctx, events, scope)
                        })
                        .map(|m| {
                            let ccy = s4_valuation_area_currency(s, &m.bwkey, ctx, default_ccy);
                            (m, ccy)
                        })
                })
        });
    let s4_mbew = s4_mbew_with_ccy.map(|(m, _)| m);

    // Derive inventory class / valuation method / currency from scoped live StockLedger positions.
    let first_pos = company_ledgers
        .iter()
        .flat_map(|(_, l)| l.positions())
        .find(|pos| {
            pos.key.part_id.as_str().eq_ignore_ascii_case(part_id)
                && scope.allows_plant_direct(pos.key.plant.as_str())
        });

    let description = cat_entry
        .map(|c| c.name.clone())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            s4_mara
                .map(|m| m.maktx.clone())
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| {
            all_pos
                .iter()
                .flat_map(|po| po.lines.iter())
                .find(|l| l.part_id.as_str().eq_ignore_ascii_case(part_id) && !l.description.trim().is_empty())
                .map(|l| l.description.clone())
        })
        .unwrap_or_else(|| format!("Material {part_id}"));

    let make_or_buy = mrp_parts
        .first()
        .map(|p| match p.make_or_buy {
            MakeOrBuy::Make => "make",
            MakeOrBuy::Buy => "buy",
            MakeOrBuy::Transfer { .. } => "transfer",
        })
        .or_else(|| {
            cat_entry.and_then(|c| match c.kind.to_ascii_lowercase().as_str() {
                "assembly" | "made" => Some("make"),
                "bought" | "purchased" => Some("buy"),
                _ => None,
            })
        })
        .or_else(|| {
            s4_marcs.first().and_then(|c| match c.beskz.trim().to_ascii_uppercase().as_str() {
                "E" => Some("make"),
                "F" => Some("buy"),
                _ => None,
            })
        })
        .unwrap_or("unknown");

    let kind = cat_entry
        .map(|c| c.kind.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| match make_or_buy {
            "make" => "made".into(),
            "buy" => "bought".into(),
            _ => "material".into(),
        });

    let inventory_class = first_pos.map(|p| match p.inventory_class {
        InventoryClass::Raw => "raw",
        InventoryClass::Wip => "wip",
        InventoryClass::FinishedGoods => "finished_goods",
    });

    let valuation_method = first_pos
        .map(|p| match p.valuation_method {
            ValuationMethod::Fifo => "fifo",
            ValuationMethod::MovingAverage => "moving_average",
            ValuationMethod::StandardCost { .. } => "standard_cost",
        })
        .or_else(|| {
            s4_mbew.map(|m| match m.vprsv.trim().to_ascii_uppercase().as_str() {
                "S" => "standard_cost",
                "V" => "moving_average",
                _ => "fifo",
            })
        });

    let material_type = s4_mara
        .map(|m| m.mtart.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| match (inventory_class, kind.as_str(), make_or_buy) {
            (Some("finished_goods"), _, _) | (_, "assembly", _) => "FERT".into(),
            (_, "made", _) | (_, _, "make") => "HALB".into(),
            _ => "ROH".into(),
        });

    let base_unit = first_pos
        .map(|p| p.base_unit.to_string().to_ascii_uppercase())
        .or_else(|| {
            cat_entry
                .map(|c| c.unit.to_ascii_uppercase())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            s4_mara
                .map(|m| m.meins.to_ascii_uppercase())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "EA".into());

    // Resolve `(unit_cost, currency)` atomically from the SAME authoritative source so
    // `material_master.currency` can never diverge from `material_master.unit_cost`.
    let primary_mrp = mrp_parts.first().copied();
    let (unit_cost, currency) = if let Some(mp) = primary_mrp {
        (Some(mp.unit_cost), ctx.plant_currency(&mp.plant))
    } else if let Some((avg_cost, pos_ccy)) =
        first_pos.and_then(|p| p.average_unit_cost().map(|c| (c, p.currency)))
    {
        (Some(avg_cost), pos_ccy)
    } else if let Some((mbew_cost, mbew_ccy)) = s4_mbew_with_ccy.and_then(|(m, ccy)| {
        if !m.stprs.is_zero() {
            Some((m.stprs, ccy))
        } else if !m.verpr.is_zero() {
            Some((m.verpr, ccy))
        } else {
            None
        }
    }) {
        (Some(mbew_cost), mbew_ccy)
    } else if let Some(price) = cat_entry
        .and_then(|c| c.buy.first())
        .and_then(|b| decimal_from_value(b.price.as_ref()))
    {
        (Some(price), default_ccy)
    } else {
        let fallback_ccy = first_pos
            .map(|p| p.currency)
            .or_else(|| {
                s4_marcs.first().and_then(|c| {
                    ctx.plants
                        .iter()
                        .find(|pl| pl.id.as_str().eq_ignore_ascii_case(&c.werks))
                        .and_then(|pl| ctx.company_profile(&pl.company))
                        .map(|co| co.functional_currency)
                })
            })
            .unwrap_or(default_ccy);
        (None, fallback_ccy)
    };

    // Per-plant MRP + MARC profiles.
    let mut plants_map: BTreeMap<String, Value> = BTreeMap::new();
    for mp in &mrp_parts {
        let co = ctx
            .plants
            .iter()
            .find(|pl| pl.id == mp.plant)
            .map(|pl| pl.company.as_str().to_string());
        let mp_ccy = ctx.plant_currency(&mp.plant);
        let marc = s4_marcs
            .iter()
            .find(|c| c.werks.eq_ignore_ascii_case(mp.plant.as_str()));
        plants_map.insert(
            mp.plant.as_str().to_ascii_uppercase(),
            json!({
                "plant": mp.plant.as_str(),
                "company": co,
                "mrp_type": marc.map(|c| c.dismm.as_str()).filter(|s| !s.is_empty()).unwrap_or("PD"),
                "procurement_type": marc
                    .map(|c| c.beskz.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(match mp.make_or_buy {
                        MakeOrBuy::Make => "E",
                        MakeOrBuy::Buy | MakeOrBuy::Transfer { .. } => "F",
                    }),
                "make_or_buy": match mp.make_or_buy {
                    MakeOrBuy::Make => "make",
                    MakeOrBuy::Buy => "buy",
                    MakeOrBuy::Transfer { .. } => "transfer",
                },
                "lead_days": mp.lead_days,
                "safety_stock": mp.safety_stock.normalize().to_string(),
                "lot_sizing": lot_sizing_label(&mp.lot_sizing),
                "unit_cost": format_currency_amount(mp.unit_cost, mp_ccy),
                "currency": mp_ccy.as_str(),
                "source": if marc.is_some() { "mrp_and_sap_marc" } else { "mrp" },
            }),
        );
    }
    for marc in &s4_marcs {
        let key = marc.werks.to_ascii_uppercase();
        plants_map.entry(key).or_insert_with(|| {
            let co = ctx
                .plants
                .iter()
                .find(|pl| pl.id.as_str().eq_ignore_ascii_case(&marc.werks))
                .map(|pl| pl.company.as_str().to_string());
            let mob = match marc.beskz.trim().to_ascii_uppercase().as_str() {
                "E" => "make",
                "F" => "buy",
                _ => make_or_buy,
            };
            json!({
                "plant": marc.werks,
                "company": co,
                "mrp_type": marc.dismm,
                "procurement_type": marc.beskz,
                "make_or_buy": mob,
                "lead_days": marc.plifz,
                "safety_stock": marc.eisbe.normalize().to_string(),
                "lot_sizing": "lot_for_lot",
                "unit_cost": unit_cost.map(|c| format_currency_amount(c, currency)),
                "currency": currency.as_str(),
                "source": "sap_marc",
            })
        });
    }

    // Approved vendors from parts.json + scoped workspace POs touching this part.
    let mut approved_vendors: Vec<Value> = Vec::new();
    let mut seen_vendors: BTreeSet<String> = BTreeSet::new();
    if let Some(cat) = cat_entry {
        for b in &cat.buy {
            if seen_vendors.insert(b.from.to_ascii_uppercase()) {
                approved_vendors.push(json!({
                    "vendor_name": b.from,
                    "vendor_part_number": b.number,
                    "unit_price": decimal_from_value(b.price.as_ref())
                        .map(|p| format_currency_amount(p, default_ccy)),
                    "currency": default_ccy.as_str(),
                    "lead_days": b.lead_days,
                    "source": "parts_json",
                }));
            }
        }
    }
    for po in all_pos {
        if let Some(line) = po
            .lines
            .iter()
            .find(|l| l.part_id.as_str().eq_ignore_ascii_case(part_id))
        {
            let vendor_name = ctx
                .vendors
                .iter()
                .find(|v| v.id == po.vendor_id)
                .map(|v| v.name.clone())
                .unwrap_or_else(|| po.vendor_id.as_str().to_string());
            if seen_vendors.insert(po.vendor_id.as_str().to_ascii_uppercase()) {
                approved_vendors.push(json!({
                    "vendor_id": po.vendor_id.as_str(),
                    "vendor_name": vendor_name,
                    "unit_price": format_currency_amount(line.unit_price, po.currency),
                    "currency": po.currency.as_str(),
                    "po_reference": po.id,
                    "source": "purchase_order",
                }));
            }
        }
    }

    // Scoped routings for this part.
    let routings_json: Vec<Value> = ctx
        .routings
        .iter()
        .filter(|r| {
            r.part_id.as_str().eq_ignore_ascii_case(part_id)
                && scope.allows_plant_resolved(ctx, events, &r.plant)
        })
        .map(|r| {
            let ops: Vec<Value> = r
                .operations
                .iter()
                .map(|op| {
                    json!({
                        "seq": op.seq,
                        "work_center_id": op.work_center_id.as_str(),
                        "description": op.description,
                        "setup_minutes": op.setup_minutes.normalize().to_string(),
                        "run_minutes_per_unit": op.run_minutes_per_unit.normalize().to_string(),
                        "queue_minutes": op.queue_minutes.normalize().to_string(),
                    })
                })
                .collect();
            json!({
                "routing_id": r.id.as_str(),
                "plant": r.plant.as_str(),
                "revision": r.revision.as_str(),
                "operation_count": ops.len(),
                "operations": ops,
            })
        })
        .collect();

    // Scoped ECOs touching this part.
    let ecos_json: Vec<Value> = ctx
        .ecos
        .iter()
        .filter(|e| {
            scope.allows_company_and_plant(e.company.as_str(), e.plant.as_str())
                && (e.part_id.as_str().eq_ignore_ascii_case(part_id)
                    || e.before_bom
                        .iter()
                        .any(|b| b.component_part_id.as_str().eq_ignore_ascii_case(part_id))
                    || e.after_bom
                        .iter()
                        .any(|b| b.component_part_id.as_str().eq_ignore_ascii_case(part_id)))
        })
        .map(|e| {
            json!({
                "eco_id": e.id.as_str(),
                "company": e.company.as_str(),
                "plant": e.plant.as_str(),
                "part_id": e.part_id.as_str(),
                "from_rev": e.from_rev.as_str(),
                "to_rev": e.to_rev.as_str(),
                "title": e.title,
                "status": format!("{:?}", e.status).to_ascii_lowercase(),
                "effective_date": e.effective_date.to_string(),
            })
        })
        .collect();

    let mm_json = json!({
        "part_id": part_id,
        "description": description,
        "kind": kind,
        "material_type": material_type,
        "base_unit": base_unit,
        "make_or_buy": make_or_buy,
        "inventory_class": inventory_class,
        "valuation_method": valuation_method,
        "unit_cost": unit_cost.map(|c| format_currency_amount(c, currency)),
        "currency": currency.as_str(),
        "lead_days": primary_mrp.map(|p| p.lead_days).or_else(|| s4_marcs.first().map(|c| c.plifz)),
        "safety_stock": primary_mrp
            .map(|p| p.safety_stock.normalize().to_string())
            .or_else(|| s4_marcs.first().map(|c| c.eisbe.normalize().to_string())),
        "lot_sizing": primary_mrp.map(|p| lot_sizing_label(&p.lot_sizing)),
        "gross_weight": s4_mara
            .filter(|m| !m.brgew.is_zero())
            .map(|m| m.brgew.normalize().to_string()),
        "weight_unit": s4_mara
            .filter(|m| !m.gewei.trim().is_empty())
            .map(|m| m.gewei.clone()),
        "plants": plants_map.into_values().collect::<Vec<_>>(),
        "sap_b1_mappings": sap_b1_mappings,
        "approved_vendors": approved_vendors,
        "routings": routings_json,
        "ecos": ecos_json,
    });
    (mm_json, currency)
}

fn build_cs03_bom_section(
    part_id: &str,
    parent_currency: Currency,
    ctx: &WorkspaceContext,
    edges: &[BomEdgeRecord],
    part_meta: &BTreeMap<String, PartMetaHint>,
    stock_totals_by_part: &BTreeMap<String, (Decimal, Decimal)>,
) -> Value {
    let direct_edges: Vec<&BomEdgeRecord> = edges
        .iter()
        .filter(|e| e.parent.eq_ignore_ascii_case(part_id))
        .collect();

    if direct_edges.is_empty() {
        return json!({
            "parent_part_id": part_id,
            "currency": parent_currency.as_str(),
            "component_count": 0,
            "rolled_up_material_cost": format_currency_amount(Decimal::ZERO, parent_currency),
            "rollup_error": null,
            "components": [],
        });
    }

    // Build a multi-level `CostingCatalog` for all BOM nodes reachable from `part_id` and
    // execute `bomcad_finance::rollup_standard_cost_with_fx` using `ctx.fx_table`.
    let mut children_by_parent: BTreeMap<String, Vec<&BomEdgeRecord>> = BTreeMap::new();
    for e in edges {
        children_by_parent
            .entry(e.parent.to_ascii_uppercase())
            .or_default()
            .push(e);
    }

    let part_upper = part_id.to_ascii_uppercase();
    let mut reachable: BTreeSet<String> = BTreeSet::new();
    let mut bfs: VecDeque<String> = VecDeque::new();
    reachable.insert(part_upper.clone());
    bfs.push_back(part_upper.clone());
    while let Some(node) = bfs.pop_front() {
        if let Some(child_list) = children_by_parent.get(&node) {
            for ce in child_list {
                let child_u = ce.child.to_ascii_uppercase();
                if reachable.insert(child_u.clone()) {
                    bfs.push_back(child_u);
                }
            }
        }
    }

    let mut catalog = CostingCatalog::new();
    for node_u in &reachable {
        let meta = part_meta.get(node_u);
        let node_ccy = if node_u == &part_upper {
            parent_currency
        } else {
            meta.and_then(|m| m.currency).unwrap_or(parent_currency)
        };
        if let Some(child_edges) = children_by_parent.get(node_u)
            && !child_edges.is_empty()
        {
            let bom_comps: Vec<BomComponent> = child_edges
                .iter()
                .map(|ce| {
                    BomComponent::new(PartId::new(ce.child.to_ascii_uppercase()), ce.qty_per)
                        .with_scrap(ce.scrap_rate)
                })
                .collect();
            catalog.insert(PartCostInput::manufactured(
                PartId::new(node_u.clone()),
                node_ccy,
                Decimal::ONE,
                bom_comps,
                Vec::new(),
            ));
        } else {
            let leaf_cost = meta.and_then(|m| m.unit_cost).unwrap_or(Decimal::ZERO);
            catalog.insert(PartCostInput::purchased(
                PartId::new(node_u.clone()),
                node_ccy,
                leaf_cost,
                Decimal::ZERO,
            ));
        }
    }

    let as_of = ctx
        .mrp_input
        .as_ref()
        .map(|m| m.planning_date)
        .or_else(|| NaiveDate::from_ymd_opt(ctx.fiscal_year, 12, 31))
        .unwrap_or_else(|| Utc::now().date_naive());

    let rollup_res = rollup_standard_cost_with_fx(
        &catalog,
        &PartId::new(part_upper),
        as_of,
        Some(&ctx.fx_table),
    );

    let (rolled_up_cost_val, rollup_error, contrib_by_child) = match rollup_res {
        Ok(rollup) => {
            let mut by_child: BTreeMap<String, (Decimal, Currency, Decimal)> = BTreeMap::new();
            for ch in &rollup.children {
                by_child.insert(
                    ch.child_part.as_str().to_ascii_uppercase(),
                    (
                        ch.child_rollup.total_unit_cost,
                        ch.child_rollup.currency,
                        ch.extended_contribution.material,
                    ),
                );
            }
            (
                json!(format_currency_amount(
                    rollup.rolled_up.material,
                    parent_currency
                )),
                Value::Null,
                Some(by_child),
            )
        }
        Err(err) => {
            // Fail closed on BOM cycles or missing FX rates: never sum mixed currencies.
            (Value::Null, json!(err.to_string()), None)
        }
    };

    let mut components: Vec<Value> = Vec::with_capacity(direct_edges.len());
    for edge in direct_edges {
        let child_key = edge.child.to_ascii_uppercase();
        let meta = part_meta.get(&child_key);
        let (on_hand, available) = stock_totals_by_part
            .get(&child_key)
            .copied()
            .unwrap_or((Decimal::ZERO, Decimal::ZERO));
        let child_has_bom = children_by_parent
            .get(&child_key)
            .is_some_and(|v| !v.is_empty());

        let (unit_cost_str, child_ccy, extended_cost_str) =
            if let Some((rolled_unit, ch_ccy, ext_in_parent)) = contrib_by_child
                .as_ref()
                .and_then(|m| m.get(&child_key))
                .copied()
            {
                let uc_opt = if child_has_bom || meta.and_then(|m| m.unit_cost).is_some() {
                    Some(format_currency_amount(rolled_unit, ch_ccy))
                } else {
                    None
                };
                let ext_opt = if child_has_bom || meta.and_then(|m| m.unit_cost).is_some() {
                    Some(format_currency_amount(ext_in_parent, parent_currency))
                } else {
                    None
                };
                (uc_opt, ch_ccy, ext_opt)
            } else {
                let ch_ccy = meta.and_then(|m| m.currency).unwrap_or(parent_currency);
                let uc = meta.and_then(|m| m.unit_cost);
                let effective_qty = edge.qty_per * (Decimal::ONE + edge.scrap_rate);
                let ext_opt = uc.and_then(|c| {
                    let native_ext = c.checked_mul(effective_qty)?;
                    if ch_ccy == parent_currency {
                        Some(format_currency_amount(native_ext, parent_currency))
                    } else {
                        ctx.fx_table
                            .rate(ch_ccy, parent_currency, as_of)
                            .ok()
                            .and_then(|r| native_ext.checked_mul(r))
                            .map(|conv| format_currency_amount(conv, parent_currency))
                    }
                });
                (
                    uc.map(|c| format_currency_amount(c, ch_ccy)),
                    ch_ccy,
                    ext_opt,
                )
            };

        components.push(json!({
            "child_part_id": edge.child,
            "description": meta
                .and_then(|m| m.description.as_deref())
                .unwrap_or(&edge.child),
            "qty_per": edge.qty_per.normalize().to_string(),
            "unit": meta
                .and_then(|m| m.unit.as_deref())
                .unwrap_or(&edge.unit),
            "scrap_rate": edge.scrap_rate.normalize().to_string(),
            "make_or_buy": meta.and_then(|m| m.make_or_buy).unwrap_or("unknown"),
            "unit_cost": unit_cost_str,
            "currency": child_ccy.as_str(),
            "extended_cost": extended_cost_str,
            "extended_currency": parent_currency.as_str(),
            "on_hand_qty": on_hand.normalize().to_string(),
            "available_qty": available.normalize().to_string(),
            "source": edge.source,
        }));
    }

    json!({
        "parent_part_id": part_id,
        "currency": parent_currency.as_str(),
        "component_count": components.len(),
        "rolled_up_material_cost": rolled_up_cost_val,
        "rollup_error": rollup_error,
        "components": components,
    })
}

fn build_cs15_where_used(
    part_id: &str,
    edges: &[BomEdgeRecord],
    part_meta: &BTreeMap<String, PartMetaHint>,
) -> Vec<Value> {
    // Cycle-safe multi-level BFS from `part_id` up through every parent assembly.
    let mut results: Vec<Value> = Vec::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::new();
    let mut visited_edges: BTreeSet<(String, String)> = BTreeSet::new();
    let mut visited_nodes: BTreeSet<String> = BTreeSet::new();

    queue.push_back((part_id.to_string(), 1));
    visited_nodes.insert(part_id.to_ascii_uppercase());

    while let Some((child_id, level)) = queue.pop_front() {
        if level > 16 {
            continue;
        }
        for edge in edges
            .iter()
            .filter(|e| e.child.eq_ignore_ascii_case(&child_id))
        {
            let edge_key = (
                edge.parent.to_ascii_uppercase(),
                edge.child.to_ascii_uppercase(),
            );
            if !visited_edges.insert(edge_key) {
                continue;
            }
            let parent_upper = edge.parent.to_ascii_uppercase();
            let parent_desc = part_meta
                .get(&parent_upper)
                .and_then(|m| m.description.as_deref())
                .unwrap_or(&edge.parent);
            results.push(json!({
                "parent_part_id": edge.parent,
                "parent_description": parent_desc,
                "via_child_part_id": edge.child,
                "level": level,
                "qty_per": edge.qty_per.normalize().to_string(),
                "unit": edge.unit,
                "scrap_rate": edge.scrap_rate.normalize().to_string(),
                "source": edge.source,
            }));
            if visited_nodes.insert(parent_upper) {
                queue.push_back((edge.parent.clone(), level + 1));
            }
        }
    }

    results
}

fn build_part_stock_section(
    part_id_str: &str,
    ctx: &WorkspaceContext,
    company_ledgers: &[(CompanyCode, StockLedger)],
    events: &[EventEnvelope],
    scope: &PartScope,
) -> Value {
    let mut total_on_hand = Decimal::ZERO;
    let mut total_reserved = Decimal::ZERO;
    let mut total_available = Decimal::ZERO;
    let mut total_unrestricted = Decimal::ZERO;
    let mut total_q_stock = Decimal::ZERO;
    let mut total_quarantine = Decimal::ZERO;
    let mut total_in_transit = Decimal::ZERO;
    let mut total_blocked = Decimal::ZERO;
    let mut valuation_by_currency: BTreeMap<Currency, Decimal> = BTreeMap::new();
    let mut by_company: Vec<Value> = Vec::new();
    let mut positions_json: Vec<Value> = Vec::new();
    let mut all_fifo_layers: Vec<(chrono::DateTime<chrono::Utc>, String, Value)> = Vec::new();

    for (code, ledger) in company_ledgers {
        let matching_positions: Vec<&bomcad_ledger::StockPosition> = ledger
            .positions()
            .filter(|pos| {
                pos.key.part_id.as_str().eq_ignore_ascii_case(part_id_str)
                    && scope.allows_plant_direct(pos.key.plant.as_str())
                    && (pos.on_hand > Decimal::ZERO
                        || pos.reserved > Decimal::ZERO
                        || !pos.layers.is_empty())
            })
            .collect();

        if matching_positions.is_empty() {
            continue;
        }

        let mut co_unrestricted = Decimal::ZERO;
        let mut co_reserved = Decimal::ZERO;
        let mut co_available = Decimal::ZERO;
        let mut co_q_stock = Decimal::ZERO;
        let mut co_quarantine = Decimal::ZERO;
        let mut co_in_transit = Decimal::ZERO;
        let mut co_blocked = Decimal::ZERO;
        let mut co_on_hand = Decimal::ZERO;
        let mut co_fifo_value = Decimal::ZERO;
        let mut co_total_value = Decimal::ZERO;

        for pos in &matching_positions {
            co_reserved += pos.reserved;
            co_available += pos.available();
            co_on_hand += pos.on_hand;
            let val = pos.total_value();
            co_total_value += val;
            if matches!(pos.valuation_method, ValuationMethod::Fifo) {
                co_fifo_value += val;
            }
            match &pos.key.bucket {
                StockBucket::Unrestricted => co_unrestricted += pos.on_hand,
                StockBucket::ProjectQStock(_) => co_q_stock += pos.on_hand,
                StockBucket::Quarantine => co_quarantine += pos.on_hand,
                StockBucket::InTransit => co_in_transit += pos.on_hand,
                StockBucket::Blocked => co_blocked += pos.on_hand,
                StockBucket::AtSubcontractor { .. } => {}
            }
        }

        let profile = ctx.company_profile(code);
        let currency = matching_positions
            .first()
            .map(|p| p.currency)
            .or_else(|| profile.map(|p| p.functional_currency))
            .unwrap_or(Currency::USD);

        total_on_hand += co_on_hand;
        total_reserved += co_reserved;
        total_available += co_available;
        total_unrestricted += co_unrestricted;
        total_q_stock += co_q_stock;
        total_quarantine += co_quarantine;
        total_in_transit += co_in_transit;
        total_blocked += co_blocked;
        *valuation_by_currency
            .entry(currency)
            .or_insert(Decimal::ZERO) += co_total_value;

        by_company.push(json!({
            "company": code.as_str(),
            "legal_name": profile.map(|p| p.legal_name.as_str()).unwrap_or(code.as_str()),
            "currency": currency.as_str(),
            "unrestricted": co_unrestricted.normalize().to_string(),
            "reserved": co_reserved.normalize().to_string(),
            "available": co_available.normalize().to_string(),
            "q_stock": co_q_stock.normalize().to_string(),
            "quarantine": co_quarantine.normalize().to_string(),
            "in_transit": co_in_transit.normalize().to_string(),
            "blocked": co_blocked.normalize().to_string(),
            "total_on_hand": co_on_hand.normalize().to_string(),
            "fifo_layer_value": format_currency_amount(co_fifo_value, currency),
            "total_value": format_currency_amount(co_total_value, currency),
        }));

        for pos in matching_positions {
            let layers_json: Vec<Value> = pos
                .layers
                .iter()
                .map(|l| {
                    let layer_obj = json!({
                        "company": code.as_str(),
                        "plant": pos.key.plant.as_str(),
                        "storage_location": pos.key.storage_location.as_str(),
                        "bucket": pos.key.bucket.to_string(),
                        "layer_id": l.layer_id,
                        "received_at": l.received_at.to_rfc3339(),
                        "source_event_id": l.source_event_id.to_string(),
                        "lot_id": l.lot_id.as_ref().map(|x| x.as_str()),
                        "serial_no": l.serial_no.as_ref().map(|x| x.as_str()),
                        "unit_cost": format_currency_amount(l.unit_cost, l.currency),
                        "remaining_qty": l.remaining_qty.normalize().to_string(),
                        "remaining_value": format_currency_amount(l.remaining_value, l.currency),
                        "currency": l.currency.as_str(),
                    });
                    all_fifo_layers.push((l.received_at, l.layer_id.clone(), layer_obj.clone()));
                    layer_obj
                })
                .collect();

            positions_json.push(json!({
                "company": code.as_str(),
                "plant": pos.key.plant.as_str(),
                "storage_location": pos.key.storage_location.as_str(),
                "bucket": pos.key.bucket.to_string(),
                "wbs_id": pos.key.bucket.wbs_id().map(|w| w.as_str()),
                "lot_id": pos.key.lot_id.as_ref().map(|l| l.as_str()),
                "serial_no": pos.key.serial_no.as_ref().map(|s| s.as_str()),
                "on_hand": pos.on_hand.normalize().to_string(),
                "reserved": pos.reserved.normalize().to_string(),
                "available": pos.available().normalize().to_string(),
                "unit": pos.base_unit.to_string(),
                "inventory_class": format!("{:?}", pos.inventory_class).to_ascii_lowercase(),
                "valuation_method": match pos.valuation_method {
                    ValuationMethod::Fifo => "fifo",
                    ValuationMethod::MovingAverage => "moving_average",
                    ValuationMethod::StandardCost { .. } => "standard_cost",
                },
                "gl_account": pos.inventory_account().as_str(),
                "total_value": format_currency_amount(pos.total_value(), pos.currency),
                "average_unit_cost": pos
                    .average_unit_cost()
                    .map(|c| format_currency_amount(c, pos.currency)),
                "currency": pos.currency.as_str(),
                "fifo_layers_count": layers_json.len(),
                "fifo_layers": layers_json,
            }));
        }
    }

    // Order flat FIFO layers oldest-first by (received_at, layer_id).
    all_fifo_layers.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let fifo_layers_flat: Vec<Value> = all_fifo_layers.into_iter().map(|(_, _, v)| v).collect();

    // Recent scoped MATDOC / MB51 stock movements touching this part (newest first, up to 25).
    let reversed_ids: BTreeSet<bomcad_erp_core::EventId> = events
        .iter()
        .filter(|e| e.aggregate_type == "stock")
        .filter_map(|e| e.reverses)
        .collect();
    let mut movements: Vec<(u64, Value)> = Vec::new();
    for ev in events {
        if ev.aggregate_type == "stock"
            && ev.event_type.starts_with("stock.")
            && scope.allows_company(ev.company.as_str())
            && scope.plant.as_ref().is_none_or(|pf| {
                ev.plant
                    .as_ref()
                    .is_some_and(|ep| ep.as_str().eq_ignore_ascii_case(pf.as_str()))
            })
            && let Ok(payload) = serde_json::from_value::<StockEventPayload>(ev.payload.clone())
            && payload.part_id.as_str().eq_ignore_ascii_case(part_id_str)
        {
            movements.push((
                ev.seq.unwrap_or(0),
                json!({
                    "event_seq": ev.seq.unwrap_or(0),
                    "event_id": ev.id.to_string(),
                    "event_type": ev.event_type,
                    "company": ev.company.as_str(),
                    "plant": ev.plant.as_ref().map(|p| p.as_str()),
                    "posting_date": payload.posting_date.to_string(),
                    "movement_type": format!("{:?}", payload.movement_type).to_ascii_lowercase(),
                    "sap_code": payload.sap_code,
                    "qty": payload.base_qty.normalize().to_string(),
                    "unit": payload.base_unit.to_string(),
                    "total_value": format_currency_amount(payload.total_value, payload.currency),
                    "currency": payload.currency.as_str(),
                    "reference": payload.reference,
                    "order_id": payload.order_id,
                    "lot_id": payload.lot_id.as_ref().map(|l| l.as_str()),
                    "serial_no": payload.serial_no.as_ref().map(|s| s.as_str()),
                    "is_reversed": reversed_ids.contains(&ev.id),
                }),
            ));
        }
    }
    movements.sort_by(|a, b| b.0.cmp(&a.0));
    let recent_movements: Vec<Value> = movements.into_iter().take(25).map(|(_, v)| v).collect();

    let valuation_formatted: BTreeMap<String, String> = valuation_by_currency
        .into_iter()
        .map(|(ccy, v)| (ccy.as_str().to_string(), format_currency_amount(v, ccy)))
        .collect();

    json!({
        "total_on_hand": total_on_hand.normalize().to_string(),
        "total_reserved": total_reserved.normalize().to_string(),
        "total_available": total_available.normalize().to_string(),
        "total_unrestricted": total_unrestricted.normalize().to_string(),
        "total_q_stock": total_q_stock.normalize().to_string(),
        "total_quarantine": total_quarantine.normalize().to_string(),
        "total_in_transit": total_in_transit.normalize().to_string(),
        "total_blocked": total_blocked.normalize().to_string(),
        "fifo_layer_count": fifo_layers_flat.len(),
        "valuation_by_currency": valuation_formatted,
        "by_company": by_company,
        "positions": positions_json,
        "fifo_layers": fifo_layers_flat,
        "recent_movements": recent_movements,
    })
}

fn build_part_purchase_orders(
    part_id: &str,
    all_pos: &[PurchaseOrder],
    ctx: &WorkspaceContext,
    events: &[EventEnvelope],
    scope: &PartScope,
) -> (Vec<Value>, usize, Decimal) {
    let mut open_pos: Vec<Value> = Vec::new();
    let mut seen_po_keys: BTreeSet<(String, String)> = BTreeSet::new();
    let mut total_po_count = 0usize;
    let mut open_po_qty = Decimal::ZERO;

    for po in all_pos {
        let matching_lines: Vec<&bomcad_procure::PoLine> = po
            .lines
            .iter()
            .filter(|l| l.part_id.as_str().eq_ignore_ascii_case(part_id))
            .collect();
        if matching_lines.is_empty() {
            continue;
        }
        total_po_count += 1;
        seen_po_keys.insert((
            po.company.as_str().to_ascii_uppercase(),
            po.id.to_ascii_uppercase(),
        ));

        let vendor_name = ctx
            .vendors
            .iter()
            .find(|v| v.id == po.vendor_id)
            .map(|v| v.name.as_str())
            .unwrap_or(po.vendor_id.as_str());

        let status_open = matches!(
            po.status,
            PoStatus::Draft | PoStatus::Approved | PoStatus::PartiallyReceived
        );
        for line in matching_lines {
            let remaining = (line.ordered_qty - line.received_qty).max(Decimal::ZERO);
            let is_open = status_open
                || (remaining > Decimal::ZERO
                    && !matches!(po.status, PoStatus::Cancelled | PoStatus::Closed));
            if is_open {
                open_po_qty += remaining;
                open_pos.push(json!({
                    "po_id": po.id,
                    "company": po.company.as_str(),
                    "plant": po.plant.as_str(),
                    "vendor_id": po.vendor_id.as_str(),
                    "vendor_name": vendor_name,
                    "status": format!("{:?}", po.status).to_ascii_lowercase(),
                    "line_no": line.line_no,
                    "ordered_qty": line.ordered_qty.normalize().to_string(),
                    "received_qty": line.received_qty.normalize().to_string(),
                    "open_qty": remaining.normalize().to_string(),
                    "unit": line.unit.to_string(),
                    "unit_price": format_currency_amount(line.unit_price, po.currency),
                    "currency": po.currency.as_str(),
                    "expected_delivery": line.expected_delivery.map(|d| d.to_string()),
                    "wbs_id": line.wbs_id.as_ref().map(|w| w.as_str()),
                    "source": "purchase_order",
                }));
            }
        }
    }

    // Include scoped open MRP scheduled PO receipts not already covered by `all_pos`.
    if let Some(mrp) = &ctx.mrp_input {
        for rec in &mrp.scheduled_receipts {
            if rec.source == SupplySource::PurchaseOrder
                && rec.part_id.as_str().eq_ignore_ascii_case(part_id)
                && scope.allows_plant_resolved(ctx, events, &rec.plant)
            {
                let company = ctx
                    .resolve_plant_company(&rec.plant, events)
                    .map(|c| c.as_str().to_string());
                let co_key = company
                    .as_deref()
                    .unwrap_or("")
                    .to_ascii_uppercase();
                if seen_po_keys.insert((co_key, rec.id.to_ascii_uppercase())) {
                    total_po_count += 1;
                    open_po_qty += rec.qty;
                    open_pos.push(json!({
                        "po_id": rec.id,
                        "company": company,
                        "plant": rec.plant.as_str(),
                        "vendor_id": null,
                        "vendor_name": null,
                        "status": "scheduled_receipt",
                        "line_no": 1,
                        "ordered_qty": rec.qty.normalize().to_string(),
                        "received_qty": "0",
                        "open_qty": rec.qty.normalize().to_string(),
                        "unit": "EA",
                        "unit_price": null,
                        "currency": null,
                        "expected_delivery": rec.due_date.to_string(),
                        "wbs_id": null,
                        "source": "mrp_scheduled_receipt",
                    }));
                }
            }
        }
    }

    (open_pos, total_po_count, open_po_qty)
}

fn build_part_work_orders(
    part_id: &str,
    ctx: &WorkspaceContext,
    events: &[EventEnvelope],
    scope: &PartScope,
) -> (Vec<Value>, usize, Decimal) {
    let mut open_wos: Vec<Value> = Vec::new();
    let mut seen_wo_ids: BTreeSet<String> = BTreeSet::new();
    let mut total_wo_count = 0usize;
    let mut open_wo_qty = Decimal::ZERO;

    for wo in &ctx.work_orders {
        if !scope.allows_company_and_plant(wo.company.as_str(), wo.plant.as_str()) {
            continue;
        }
        let is_produced = wo.part_id.as_str().eq_ignore_ascii_case(part_id);
        let comp_res = wo
            .reservations
            .iter()
            .find(|r| r.part_id.as_str().eq_ignore_ascii_case(part_id));
        if !is_produced && comp_res.is_none() {
            continue;
        }
        total_wo_count += 1;
        seen_wo_ids.insert(wo.id.as_str().to_ascii_uppercase());

        if wo.status.is_open_for_scheduling() {
            let (role, planned, completed, open) = if is_produced {
                let rem = (wo.planned_qty.value - wo.completed_qty - wo.scrapped_qty)
                    .max(Decimal::ZERO);
                ("produced_assembly", wo.planned_qty.value, wo.completed_qty, rem)
            } else if let Some(res) = comp_res {
                (
                    "component_reservation",
                    res.required_qty.value,
                    res.issued_qty,
                    res.remaining_qty(),
                )
            } else {
                continue;
            };
            open_wo_qty += open;
            open_wos.push(json!({
                "wo_id": wo.id.as_str(),
                "company": wo.company.as_str(),
                "plant": wo.plant.as_str(),
                "assembly_part_id": wo.part_id.as_str(),
                "role": role,
                "status": format!("{:?}", wo.status).to_ascii_lowercase(),
                "planned_qty": planned.normalize().to_string(),
                "completed_or_issued_qty": completed.normalize().to_string(),
                "open_qty": open.normalize().to_string(),
                "unit": wo.planned_qty.unit.to_string(),
                "planned_start": wo.planned_start.to_string(),
                "planned_due": wo.planned_due.to_string(),
                "wbs_id": wo.wbs_id.as_ref().map(|w| w.as_str()),
                "source": "work_order",
            }));
        }
    }

    // Include scoped open MRP scheduled WO receipts not already present in `ctx.work_orders`.
    if let Some(mrp) = &ctx.mrp_input {
        for rec in &mrp.scheduled_receipts {
            if rec.source == SupplySource::WorkOrder
                && rec.part_id.as_str().eq_ignore_ascii_case(part_id)
                && scope.allows_plant_resolved(ctx, events, &rec.plant)
                && seen_wo_ids.insert(rec.id.to_ascii_uppercase())
            {
                total_wo_count += 1;
                open_wo_qty += rec.qty;
                let company = ctx
                    .resolve_plant_company(&rec.plant, events)
                    .map(|c| c.as_str().to_string());
                open_wos.push(json!({
                    "wo_id": rec.id,
                    "company": company,
                    "plant": rec.plant.as_str(),
                    "assembly_part_id": rec.part_id.as_str(),
                    "role": "produced_assembly",
                    "status": "scheduled_receipt",
                    "planned_qty": rec.qty.normalize().to_string(),
                    "completed_or_issued_qty": "0",
                    "open_qty": rec.qty.normalize().to_string(),
                    "unit": "EA",
                    "planned_start": null,
                    "planned_due": rec.due_date.to_string(),
                    "wbs_id": null,
                    "source": "mrp_scheduled_receipt",
                }));
            }
        }
    }

    (open_wos, total_wo_count, open_wo_qty)
}

fn build_part_sales_orders(
    part_id: &str,
    ctx: &WorkspaceContext,
    events: &[EventEnvelope],
    scope: &PartScope,
) -> (Vec<Value>, usize, Decimal) {
    let mut open_sos: Vec<Value> = Vec::new();
    let mut seen_so_ids: BTreeSet<String> = BTreeSet::new();
    let mut total_so_count = 0usize;
    let mut open_so_qty = Decimal::ZERO;

    for so in &ctx.sales_orders_json {
        if !sales_order_in_scope(so, scope) {
            continue;
        }
        let Some(lines) = so.get("lines").and_then(Value::as_array) else {
            continue;
        };
        let matching: Vec<&Value> = lines
            .iter()
            .filter(|l| {
                l.get("part_id")
                    .and_then(Value::as_str)
                    .is_some_and(|p| p.eq_ignore_ascii_case(part_id))
            })
            .collect();
        if matching.is_empty() {
            continue;
        }
        total_so_count += 1;
        let so_id = so.get("id").and_then(Value::as_str).unwrap_or("");
        seen_so_ids.insert(so_id.to_ascii_uppercase());

        let so_ccy = so
            .get("currency")
            .and_then(Value::as_str)
            .and_then(|s| Currency::new(s).ok())
            .unwrap_or(ctx.reporting_currency);

        let status = so
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("created")
            .to_ascii_lowercase();
        let status_open = matches!(status.as_str(), "created" | "allocated" | "partially_shipped");

        for line in matching {
            let ordered = decimal_from_value(
                line.get("ordered_qty").or_else(|| line.get("quantity")),
            )
            .unwrap_or(Decimal::ZERO);
            let shipped = decimal_from_value(line.get("shipped_qty")).unwrap_or(Decimal::ZERO);
            let open = (ordered - shipped).max(Decimal::ZERO);
            let is_open = status_open
                || (open > Decimal::ZERO && !matches!(status.as_str(), "cancelled" | "closed"));
            if is_open {
                open_so_qty += open;
                open_sos.push(json!({
                    "so_id": so_id,
                    "company": so.get("company").and_then(Value::as_str),
                    "plant": so.get("plant").and_then(Value::as_str),
                    "customer_id": so.get("customer_id").and_then(Value::as_str),
                    "status": status,
                    "line_no": line.get("line_no").and_then(Value::as_u64),
                    "ordered_qty": ordered.normalize().to_string(),
                    "shipped_qty": shipped.normalize().to_string(),
                    "open_qty": open.normalize().to_string(),
                    "unit": line.get("unit").and_then(Value::as_str).unwrap_or("ea"),
                    "net_unit_price": decimal_from_value(
                        line.get("net_unit_price").or_else(|| line.get("unit_price"))
                    ).map(|p| format_currency_amount(p, so_ccy)),
                    "currency": so.get("currency").and_then(Value::as_str),
                    "requested_delivery_date": so.get("requested_delivery_date").and_then(Value::as_str),
                    "wbs_id": line.get("wbs_id").and_then(Value::as_str),
                    "source": "sales_order",
                }));
            }
        }
    }

    // Include scoped open MRP independent sales/WBS demands not already covered by `sales_orders_json`.
    if let Some(mrp) = &ctx.mrp_input {
        for dem in &mrp.independent_demands {
            if !dem.part_id.as_str().eq_ignore_ascii_case(part_id) {
                continue;
            }
            if !scope.allows_plant_resolved(ctx, events, &dem.plant) {
                continue;
            }
            let (kind_label, wbs_opt) = match &dem.source {
                DemandSource::SalesOrder => ("sales_order", None),
                DemandSource::Wbs(w) => ("eto_wbs", Some(w.as_str())),
                DemandSource::Forecast => continue,
            };
            if seen_so_ids.insert(dem.id.to_ascii_uppercase()) {
                total_so_count += 1;
                open_so_qty += dem.qty;
                let company = ctx
                    .resolve_plant_company(&dem.plant, events)
                    .map(|c| c.as_str().to_string());
                open_sos.push(json!({
                    "so_id": dem.id,
                    "company": company,
                    "plant": dem.plant.as_str(),
                    "customer_id": null,
                    "status": "open_demand",
                    "line_no": 1,
                    "ordered_qty": dem.qty.normalize().to_string(),
                    "shipped_qty": "0",
                    "open_qty": dem.qty.normalize().to_string(),
                    "unit": "EA",
                    "net_unit_price": null,
                    "currency": null,
                    "requested_delivery_date": dem.due_date.to_string(),
                    "wbs_id": wbs_opt,
                    "source": format!("mrp_{kind_label}"),
                }));
            }
        }
    }

    (open_sos, total_so_count, open_so_qty)
}

fn build_part_md04_section(
    part_id: &str,
    ctx: &WorkspaceContext,
    company_ledgers: &[(CompanyCode, StockLedger)],
    events: &[EventEnvelope],
    scope: &PartScope,
) -> Answer {
    let empty_md04 = || {
        json!({
            "has_mrp_data": false,
            "planning_date": null,
            "plant": null,
            "llc": null,
            "safety_stock": "0",
            "starting_stock": "0",
            "projected_ending_available": "0",
            "min_available_qty": "0",
            "total_demand_qty": "0",
            "total_supply_qty": "0",
            "planned_orders_count": 0,
            "exceptions_count": 0,
            "planned_orders": [],
            "exceptions": [],
            "rows": [],
            "lists": [],
            "order_ctps": [],
        })
    };

    let Some(mrp_input) = &ctx.mrp_input else {
        return Ok(empty_md04());
    };

    // Scope MRP input to authorized company/plant when filters are present.
    let parts: Vec<bomcad_mrp::MrpPart> = mrp_input
        .parts
        .iter()
        .filter(|p| scope.allows_plant_resolved(ctx, events, &p.plant))
        .cloned()
        .collect();
    if parts.is_empty() {
        return Ok(empty_md04());
    }
    let kept_parts: BTreeSet<PartId> = parts.iter().map(|p| p.part_id.clone()).collect();
    let bom_edges = mrp_input
        .bom_edges
        .iter()
        .filter(|e| kept_parts.contains(&e.parent) && kept_parts.contains(&e.child))
        .cloned()
        .collect();
    let mut initial_stock: BTreeMap<PartId, Decimal> = mrp_input
        .initial_stock
        .iter()
        .filter(|(pid, _)| kept_parts.contains(*pid))
        .map(|(k, v)| (k.clone(), *v))
        .collect();
    let scheduled_receipts = mrp_input
        .scheduled_receipts
        .iter()
        .filter(|r| {
            scope.allows_plant_resolved(ctx, events, &r.plant) && kept_parts.contains(&r.part_id)
        })
        .cloned()
        .collect();
    let independent_demands = mrp_input
        .independent_demands
        .iter()
        .filter(|d| {
            scope.allows_plant_resolved(ctx, events, &d.plant) && kept_parts.contains(&d.part_id)
        })
        .cloned()
        .collect();

    // Overlay live `StockLedger` Unrestricted balances onto `initial_stock` per planned part/plant
    // BEFORE running `MD04`, so live receipts, issues, transfers, and reversals immediately update
    // MRP starting stock and planned orders.
    let mut mrp_plants_by_part: BTreeMap<String, (PartId, BTreeSet<String>)> = BTreeMap::new();
    for mp in &parts {
        let entry = mrp_plants_by_part
            .entry(mp.part_id.as_str().to_ascii_uppercase())
            .or_insert_with(|| (mp.part_id.clone(), BTreeSet::new()));
        entry.1.insert(mp.plant.as_str().to_ascii_uppercase());
    }
    let mut live_unrestricted_by_part: BTreeMap<String, (PartId, Decimal)> = BTreeMap::new();
    for (_, ledger) in company_ledgers {
        for pos in ledger.positions() {
            if !matches!(pos.key.bucket, StockBucket::Unrestricted) {
                continue;
            }
            if !scope.allows_plant_direct(pos.key.plant.as_str()) {
                continue;
            }
            let part_key = pos.key.part_id.as_str().to_ascii_uppercase();
            let plant_key = pos.key.plant.as_str().to_ascii_uppercase();
            if let Some((canonical_pid, allowed_plants)) = mrp_plants_by_part.get(&part_key)
                && allowed_plants.contains(&plant_key)
            {
                let slot = live_unrestricted_by_part
                    .entry(part_key)
                    .or_insert_with(|| (canonical_pid.clone(), Decimal::ZERO));
                slot.1 += pos.on_hand;
            }
        }
    }
    for (_, (canonical_pid, live_qty)) in live_unrestricted_by_part {
        initial_stock.insert(canonical_pid, live_qty);
    }

    let live_mrp = MrpInput {
        planning_date: mrp_input.planning_date,
        calendar: mrp_input.calendar.clone(),
        parts,
        bom_edges,
        initial_stock,
        scheduled_receipts,
        independent_demands,
    };

    let mrp_out =
        run_mrp(&live_mrp).map_err(|e| ("internal", format!("MRP engine failed: {e}")))?;

    let matching_lists: Vec<&bomcad_mrp::Md04List> = mrp_out
        .md04
        .values()
        .filter(|l| l.part_id.as_str().eq_ignore_ascii_case(part_id))
        .collect();

    let mut lists_json: Vec<Value> = Vec::with_capacity(matching_lists.len());
    let mut flat_rows: Vec<Value> = Vec::new();
    let mut starting_stock = Decimal::ZERO;
    let mut projected_ending_available = Decimal::ZERO;
    let mut min_available: Option<Decimal> = None;
    let mut total_demand = Decimal::ZERO;
    let mut total_supply = Decimal::ZERO;

    for list in &matching_lists {
        let mut list_rows: Vec<Value> = Vec::with_capacity(list.rows.len());
        for r in &list.rows {
            if matches!(r.kind, bomcad_mrp::Md04ElementKind::Stock) {
                starting_stock += r.change_qty;
            } else if r.change_qty < Decimal::ZERO {
                total_demand += r.change_qty.abs();
            } else if r.change_qty > Decimal::ZERO {
                total_supply += r.change_qty;
            }
            min_available = Some(match min_available {
                Some(cur) => cur.min(r.available_qty),
                None => r.available_qty,
            });
            let row_val = json!({
                "plant": list.plant.as_str(),
                "date": r.date.to_string(),
                "kind": md04_kind_label(&r.kind),
                "reference_id": r.reference_id,
                "change_qty": r.change_qty.normalize().to_string(),
                "available_qty": r.available_qty.normalize().to_string(),
                "exception_kinds": r
                    .exception_kinds
                    .iter()
                    .map(|k| mrp_exception_label(*k))
                    .collect::<Vec<_>>(),
            });
            list_rows.push(row_val.clone());
            flat_rows.push(row_val);
        }
        if let Some(last) = list.rows.last() {
            projected_ending_available += last.available_qty;
        }
        lists_json.push(json!({
            "part_id": list.part_id.as_str(),
            "plant": list.plant.as_str(),
            "llc": list.llc,
            "safety_stock": list.safety_stock.normalize().to_string(),
            "rows": list_rows,
        }));
    }

    let planned_orders: Vec<Value> = mrp_out
        .planned_orders
        .iter()
        .filter(|o| o.part_id.as_str().eq_ignore_ascii_case(part_id))
        .map(|o| {
            let (kind, source_plant) = match &o.kind {
                bomcad_mrp::PlannedOrderKind::Make => ("make", None),
                bomcad_mrp::PlannedOrderKind::Buy => ("buy", None),
                bomcad_mrp::PlannedOrderKind::Transfer { source_plant } => {
                    ("transfer", Some(source_plant.as_str()))
                }
            };
            let order_ccy = ctx.plant_currency(&o.plant);
            json!({
                "id": o.id,
                "part_id": o.part_id.as_str(),
                "plant": o.plant.as_str(),
                "kind": kind,
                "source_plant": source_plant,
                "llc": o.llc,
                "start_date": o.start_date.to_string(),
                "due_date": o.due_date.to_string(),
                "qty": o.qty.normalize().to_string(),
                "estimated_cost": format_currency_amount(o.estimated_cost, order_ccy),
                "currency": order_ccy.as_str(),
            })
        })
        .collect();

    let exceptions: Vec<Value> = mrp_out
        .exceptions
        .iter()
        .filter(|ex| ex.part_id.as_str().eq_ignore_ascii_case(part_id))
        .map(|ex| {
            json!({
                "part_id": ex.part_id.as_str(),
                "kind": mrp_exception_label(ex.kind),
                "reference_id": ex.reference_id,
                "date": ex.date.to_string(),
                "recommended_date": ex.recommended_date.map(|d| d.to_string()),
                "qty": ex.qty.normalize().to_string(),
                "message": ex.message,
            })
        })
        .collect();

    let scoped_work_centers: Vec<_> = ctx
        .work_centers
        .iter()
        .filter(|wc| scope.allows_plant_resolved(ctx, events, &wc.plant))
        .cloned()
        .collect();
    let scoped_routings: Vec<_> = ctx
        .routings
        .iter()
        .filter(|r| scope.allows_plant_resolved(ctx, events, &r.plant))
        .cloned()
        .collect();
    let scoped_work_orders: Vec<_> = ctx
        .work_orders
        .iter()
        .filter(|wo| scope.allows_company_and_plant(wo.company.as_str(), wo.plant.as_str()))
        .cloned()
        .collect();

    let aps = run_aps_if_configured(
        &mrp_out,
        &scoped_work_centers,
        &scoped_routings,
        &scoped_work_orders,
    );
    let order_ctps: Vec<Value> = aps
        .map(|schedule| {
            schedule
                .order_ctps
                .values()
                .filter(|c| c.part_id.as_str().eq_ignore_ascii_case(part_id))
                .map(|c| {
                    json!({
                        "order_id": c.order_id,
                        "is_firm_work_order": c.is_firm_work_order,
                        "part_id": c.part_id.as_str(),
                        "requested_due_date": c.requested_due_date.to_string(),
                        "finite_start_date": c.finite_start_date.to_string(),
                        "ctp_date": c.ctp_date.to_string(),
                        "on_time": c.on_time,
                        "delay_days": c.delay_days,
                        "bottleneck_work_center": c.bottleneck_work_center.as_ref().map(|w| w.as_str()),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let primary_list = matching_lists.first().copied();
    let has_part_md04 = !matching_lists.is_empty()
        || !planned_orders.is_empty()
        || !exceptions.is_empty();

    Ok(json!({
        "has_mrp_data": has_part_md04,
        "planning_date": mrp_out.planning_date.to_string(),
        "plant": primary_list.map(|l| l.plant.as_str()),
        "llc": primary_list.map(|l| l.llc),
        "safety_stock": primary_list
            .map(|l| l.safety_stock.normalize().to_string())
            .unwrap_or_else(|| "0".into()),
        "starting_stock": starting_stock.normalize().to_string(),
        "projected_ending_available": projected_ending_available.normalize().to_string(),
        "min_available_qty": min_available.unwrap_or(Decimal::ZERO).normalize().to_string(),
        "total_demand_qty": total_demand.normalize().to_string(),
        "total_supply_qty": total_supply.normalize().to_string(),
        "planned_orders_count": planned_orders.len(),
        "exceptions_count": exceptions.len(),
        "planned_orders": planned_orders,
        "exceptions": exceptions,
        "rows": flat_rows,
        "lists": lists_json,
        "order_ctps": order_ctps,
    }))
}

fn is_part_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

fn mentions_part(text: &str, needle_upper: &str) -> bool {
    if needle_upper.is_empty() {
        return false;
    }
    let hay = text.to_ascii_uppercase();
    let mut offset = 0usize;
    while let Some(rel) = hay[offset..].find(needle_upper) {
        let start = offset + rel;
        let end = start + needle_upper.len();
        let left_ok = hay[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_part_token_char(c));
        let right_ok = hay[end..]
            .chars()
            .next()
            .is_none_or(|c| !is_part_token_char(c));
        if left_ok && right_ok {
            return true;
        }
        let step = hay[start..].chars().next().map_or(1, char::len_utf8);
        offset = start + step;
    }
    false
}

fn anomaly_touches_part(a: &ShadowAnomaly, aliases: &BTreeSet<String>) -> bool {
    for alias in aliases {
        let needle = alias.trim().to_ascii_uppercase();
        if needle.is_empty() {
            continue;
        }
        if mentions_part(&a.record_id, &needle)
            || mentions_part(&a.description, &needle)
            || mentions_part(&a.remediation, &needle)
        {
            return true;
        }
        if let Some(plan) = &a.rescue_plan
            && (plan.canonical_part_id.as_str().eq_ignore_ascii_case(&needle)
                || plan.b1_item_code.eq_ignore_ascii_case(&needle))
        {
            return true;
        }
    }
    false
}

fn sap_anomaly_to_json(a: &ShadowAnomaly) -> Value {
    json!({
        "code": a.code,
        "severity": format!("{:?}", a.severity).to_ascii_lowercase(),
        "category": anomaly_category_label(a.category),
        "entities": a.entities.iter().map(|e| e.as_str()).collect::<Vec<_>>(),
        "record_id": a.record_id,
        "description": a.description,
        "remediation": a.remediation,
        "has_rescue_plan": a.rescue_plan.is_some(),
        "rescue_plan": a.rescue_plan,
    })
}

struct MeshResolution {
    mesh_path: Option<String>,
    mesh_source: Option<&'static str>,
    parent_mesh_path: Option<String>,
    parent_mesh_part_id: Option<String>,
    cad_solids: Vec<String>,
}

fn resolve_part_mesh(
    ws_path: &Path,
    part_id: &str,
    catalog: &PartsCatalogFile,
    ctx: &WorkspaceContext,
    where_used: &[Value],
) -> MeshResolution {
    let empty = MeshResolution {
        mesh_path: None,
        mesh_source: None,
        parent_mesh_path: None,
        parent_mesh_part_id: None,
        cad_solids: Vec::new(),
    };
    let Ok(canon_ws) = fs::canonicalize(ws_path) else {
        return empty;
    };
    let cad_dir = canon_ws.join("cad");
    // Reject symlinked `<workspace>/cad` via `symlink_metadata` BEFORE canonicalizing, and
    // enforce that the canonicalized `cad/` directory stays strictly inside `canon_ws`.
    let Ok(cad_meta) = fs::symlink_metadata(&cad_dir) else {
        return empty;
    };
    if cad_meta.file_type().is_symlink() || !cad_meta.file_type().is_dir() {
        return empty;
    }
    let Ok(canon_cad) = fs::canonicalize(&cad_dir) else {
        return empty;
    };
    if !canon_cad.starts_with(&canon_ws) {
        return empty;
    }

    if let Some((path, src, solids)) =
        find_direct_part_mesh(ws_path, &canon_ws, &canon_cad, part_id, catalog, ctx)
    {
        return MeshResolution {
            mesh_path: Some(path.to_string_lossy().into_owned()),
            mesh_source: Some(src),
            parent_mesh_path: None,
            parent_mesh_part_id: None,
            cad_solids: solids,
        };
    }

    // No standalone `.mesh` for this subcomponent; check direct/ancestor assemblies in `where_used`.
    for wu in where_used {
        if let Some(parent_id) = wu.get("parent_part_id").and_then(Value::as_str)
            && let Some((path, _, solids)) =
                find_direct_part_mesh(ws_path, &canon_ws, &canon_cad, parent_id, catalog, ctx)
        {
            return MeshResolution {
                mesh_path: None,
                mesh_source: None,
                parent_mesh_path: Some(path.to_string_lossy().into_owned()),
                parent_mesh_part_id: Some(parent_id.to_string()),
                cad_solids: solids,
            };
        }
    }

    empty
}

fn find_direct_part_mesh(
    ws_path: &Path,
    canon_ws: &Path,
    canon_cad: &Path,
    part_id: &str,
    catalog: &PartsCatalogFile,
    ctx: &WorkspaceContext,
) -> Option<(PathBuf, &'static str, Vec<String>)> {
    // 1. Direct `models` entry in `<workspace>/parts.json`.
    if let Some(entry) = catalog
        .parts
        .iter()
        .find(|p| p.id.eq_ignore_ascii_case(part_id))
    {
        for model in &entry.models {
            if let Some(resolved) =
                confine_cad_mesh_path(ws_path, canon_ws, canon_cad, &model.file)
            {
                return Some((resolved, "parts_json", model.solids.clone()));
            }
        }
    }

    // 2. Direct MES station / overlay mesh in `state/phase2_state.json`.
    if let Some(p2) = ctx.phase2_json.as_ref() {
        for ptr in ["/mes/station_overlays", "/mes/stations", "/mes/dispatched_items"] {
            if let Some(arr) = p2.pointer(ptr).and_then(Value::as_array) {
                for item in arr {
                    let matches_part = item
                        .get("part_id")
                        .and_then(Value::as_str)
                        .is_some_and(|p| p.eq_ignore_ascii_case(part_id));
                    if !matches_part {
                        continue;
                    }
                    if let Some(fname) = item
                        .get("scene_mesh_filename")
                        .or_else(|| item.get("mesh_path"))
                        .and_then(Value::as_str)
                        && let Some(resolved) =
                            confine_cad_mesh_path(ws_path, canon_ws, canon_cad, fname)
                    {
                        return Some((resolved, "mes_station", Vec::new()));
                    }
                }
            }
        }
    }

    // 3. Direct ECO mesh pair in `state/erp_state.json` when an ECO targets `part_id`.
    let matching_eco_ids: Vec<&str> = ctx
        .ecos
        .iter()
        .filter(|e| e.part_id.as_str().eq_ignore_ascii_case(part_id))
        .map(|e| e.id.as_str())
        .collect();
    if !matching_eco_ids.is_empty()
        && let Ok(raw_state) = fs::read_to_string(ws_path.join("state").join("erp_state.json"))
        && let Ok(val) = serde_json::from_str::<Value>(&raw_state)
        && let Some(eco_meshes) = val.get("eco_meshes").and_then(Value::as_object)
    {
        for eco_id in matching_eco_ids {
            if let Some(pair) = eco_meshes.get(eco_id) {
                for key in ["after_mesh", "before_mesh"] {
                    if let Some(rel) = pair.get(key).and_then(Value::as_str)
                        && let Some(resolved) =
                            confine_cad_mesh_path(ws_path, canon_ws, canon_cad, rel)
                    {
                        return Some((resolved, "eco_mesh", Vec::new()));
                    }
                }
            }
        }
    }

    // 4. Direct filename stem match inside `<workspace>/cad/` (e.g. `vt-motor-iec100.mesh`).
    let target_slug = normalize_part_slug(part_id);
    if !target_slug.is_empty()
        && let Ok(entries) = fs::read_dir(canon_cad)
    {
        let mut candidates: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                fs::symlink_metadata(p)
                    .is_ok_and(|m| !m.file_type().is_symlink() && m.file_type().is_file())
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("mesh"))
            })
            .collect();
        candidates.sort();
        for cand in candidates {
            if let Some(stem) = cand.file_stem().and_then(|s| s.to_str())
                && normalize_part_slug(stem) == target_slug
                && let Some(resolved) = confine_cad_mesh_path(
                    ws_path,
                    canon_ws,
                    canon_cad,
                    &cand.to_string_lossy(),
                )
            {
                return Some((resolved, "cad_dir", Vec::new()));
            }
        }
    }

    None
}

fn confine_cad_mesh_path(
    ws_path: &Path,
    canon_ws: &Path,
    canon_cad: &Path,
    raw: &str,
) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return None;
    }
    let req = Path::new(trimmed);
    for comp in req.components() {
        if matches!(comp, std::path::Component::ParentDir) {
            return None;
        }
    }
    let ext_ok = req
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mesh"));
    if !ext_ok {
        return None;
    }

    // Extract the relative path strictly under `canon_cad` so every intermediate directory and
    // final file component can be checked for symlinks via `symlink_metadata`.
    let rel_under_cad: PathBuf = if req.is_absolute() {
        if let Ok(rel) = req.strip_prefix(canon_cad) {
            rel.to_path_buf()
        } else if let Ok(rel) = req.strip_prefix(ws_path.join("cad")) {
            rel.to_path_buf()
        } else {
            return None;
        }
    } else if let Some(rest) = trimmed
        .strip_prefix("cad/")
        .or_else(|| trimmed.strip_prefix("cad\\"))
    {
        PathBuf::from(rest)
    } else {
        req.to_path_buf()
    };

    let mut cur = canon_cad.to_path_buf();
    let mut saw_component = false;
    for comp in rel_under_cad.components() {
        match comp {
            std::path::Component::CurDir => continue,
            std::path::Component::Normal(part) => {
                saw_component = true;
                cur.push(part);
                let meta = fs::symlink_metadata(&cur).ok()?;
                if meta.file_type().is_symlink() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if !saw_component {
        return None;
    }
    let final_meta = fs::symlink_metadata(&cur).ok()?;
    if final_meta.file_type().is_symlink() || !final_meta.file_type().is_file() {
        return None;
    }
    let canonical = fs::canonicalize(&cur).ok()?;
    if canonical.is_file() && canonical.starts_with(canon_cad) && canonical.starts_with(canon_ws) {
        Some(canonical)
    } else {
        None
    }
}

fn normalize_part_slug(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn decimal_from_value(val: Option<&Value>) -> Option<Decimal> {
    match val? {
        Value::String(s) => Decimal::from_str(s.trim()).ok(),
        Value::Number(n) => Decimal::from_str(&n.to_string()).ok(),
        _ => None,
    }
}

fn lot_sizing_label(rule: &LotSizingRule) -> String {
    match rule {
        LotSizingRule::LotForLot => "lot_for_lot".into(),
        LotSizingRule::FixedOrderQty(q) => format!("fixed_order_qty:{}", q.normalize()),
        LotSizingRule::PackMultiple(q) => format!("pack_multiple:{}", q.normalize()),
        LotSizingRule::PeriodOfSupply(days) => format!("period_of_supply:{days}d"),
    }
}
