//! SAP HANA Finance & Controlling (FI/CO) views: parallel ledgers `0L`/`2L`, group
//! consolidation, GR/IR aging & MIRO invoice blocks, controlling P&L, dual-book fixed assets,
//! material ledger PUP, treasury, and PII-masked `CDHDR`/`CDPOS` change audit.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{AccountCode, AccountType, Actor, CompanyCode, FxTable, PartId};
use bomcad_finance::{
    FinanceEngine, UnrealizedIcInventoryPosition,
    sap_hana::{
        ControllingPnlFilter, SapAnlaAsset, SapAnlcValue, SapCkmlcrRecord, SapCkmlhdRecord,
        SapRbkpHeader, SapRsegLine, analyze_miro_blocks, build_controlling_pnl,
        build_dual_book_assets, build_material_ledger_pup, build_open_items_fbl1n,
        build_open_items_fbl1n_with_recon, build_open_items_fbl5n,
        build_open_items_fbl5n_with_recon, build_wrx_gr_ir_aging,
        compare_ledgers_0l_vs_2l_in_currency,
        consolidate_group_for_ledger_with_ic_inventory_in_currency,
    },
};
use bomcad_platform_db::TenantDb;
use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::hana::service::{
    HanaServiceResult, build_fx_table_from_basis, build_hana_finance_engine,
    build_recon_filter_for_company, enforce_company_read, fiscal_year_start_date, load_latest_run,
    load_projection, parse_optional_date, resolve_default_company, resolve_hana_company,
    statutory_corporate_tax_rate_for_country,
};
use crate::hana::{
    HanaBasisOrgProjection, HanaChangeAuditProjection, HanaFinanceProjection,
    HanaInventoryMmbeProjection, HanaMaterialLedgerView, HanaSandboxStore, HanaTreasuryProjection,
    PiiMasker, domain_keys, is_pii_field_name, normalize_sap_table_name, strip_alpha_zeros,
};

#[derive(Debug, Default, Clone, Deserialize)]
pub struct FinanceLedgersQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub ledger: Option<String>,
    #[serde(default)]
    pub as_of: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct FinanceGrIrQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub as_of: Option<String>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct FinanceControllingQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub ledger: Option<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Option<String>,
    #[serde(default)]
    pub as_of: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub profit_center: Option<String>,
    #[serde(default)]
    pub wbs: Option<String>,
    #[serde(default)]
    pub product_line: Option<String>,
    #[serde(default)]
    pub segment: Option<String>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct TreasuryQuery {
    #[serde(default)]
    pub company: Option<String>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct ChangeAuditQuery {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub table: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Derives unsold intercompany ending inventory positions from imported `ACDOCA`,
/// `CKMLHD`/`CKMLCR` standard costs, and buyer `MARD`/`MBEW` ending stock so group consolidation
/// eliminates unrealized intercompany profit across any chart of accounts.
fn derive_unrealized_ic_positions(
    engine: &FinanceEngine,
    fin: &HanaFinanceProjection,
    inv: &HanaInventoryMmbeProjection,
    basis: &HanaBasisOrgProjection,
    fx_table: &FxTable,
    as_of: NaiveDate,
) -> Vec<UnrealizedIcInventoryPosition> {
    let mut ic_pairs: BTreeSet<(String, String)> = BTreeSet::new();
    for line in &fin.acdoca_lines {
        if line.rldnr != "0L" {
            continue;
        }
        let Some(ref partner) = line.rassc else {
            continue;
        };
        if partner.trim().is_empty() || partner == &line.rbukrs {
            continue;
        }
        let acct = AccountCode::from(line.racct.as_str());
        let acct_type = engine.coa().classify(&acct);
        let is_ic_pnl = matches!(acct_type, AccountType::Revenue | AccountType::Expense)
            || engine.coa().get(&acct).is_some_and(|d| d.is_intercompany);
        if is_ic_pnl {
            ic_pairs.insert((line.rbukrs.clone(), partner.clone()));
        }
    }

    let mut positions = Vec::new();
    let mut seen_positions: BTreeSet<(String, String, String)> = BTreeSet::new();
    for (seller_str, buyer_str) in ic_pairs {
        let seller = CompanyCode::new(&seller_str);
        let buyer = CompanyCode::new(&buyer_str);
        let seller_ccy = basis.topology.currency_for_company(&seller);

        // Deduplicate multi-CURTP CKMLCR records per (bwkey, matnr), preferring CURTP='10'.
        let mut ml_by_mat: BTreeMap<(String, String), &HanaMaterialLedgerView> = BTreeMap::new();
        for ml in &fin.material_ledger {
            let ml_co = basis.topology.company_for_plant(&ml.bwkey);
            if ml_co.as_ref() != Some(&seller) || ml.standard_price_stprs <= Decimal::ZERO {
                continue;
            }
            let key = (ml.bwkey.clone(), ml.matnr.clone());
            let prefer = ml.curtp.is_empty() || ml.curtp == "10" || ml.currency == seller_ccy;
            match ml_by_mat.get(&key) {
                None => {
                    ml_by_mat.insert(key, ml);
                }
                Some(prev) => {
                    let prev_prefer = prev.curtp.is_empty()
                        || prev.curtp == "10"
                        || prev.currency == seller_ccy;
                    if (prefer && !prev_prefer)
                        || (prefer == prev_prefer
                            && (ml.year, ml.period) > (prev.year, prev.period))
                    {
                        ml_by_mat.insert(key, ml);
                    }
                }
            }
        }

        for ml in ml_by_mat.into_values() {
            if !seen_positions.insert((seller_str.clone(), buyer_str.clone(), ml.matnr.clone())) {
                continue;
            }
            let buyer_stock: Vec<_> = inv
                .stock_rows
                .iter()
                .filter(|r| {
                    r.company_code == buyer_str
                        && r.matnr == ml.matnr
                        && r.sap_table.eq_ignore_ascii_case("MARD")
                        && r.qty > Decimal::ZERO
                        && r.gl_value > Decimal::ZERO
                })
                .collect();
            let total_unsold_qty: Decimal = buyer_stock.iter().map(|r| r.qty).sum();
            let total_buyer_val: Decimal = buyer_stock.iter().map(|r| r.gl_value).sum();
            if total_unsold_qty <= Decimal::ZERO || total_buyer_val <= Decimal::ZERO {
                continue;
            }
            let buyer_ccy = buyer_stock[0].currency;
            let buyer_unit_in_buyer_ccy = total_buyer_val / total_unsold_qty;
            let ml_ccy = ml.currency;
            let transfer_unit_in_ml_ccy = if buyer_ccy == ml_ccy {
                buyer_unit_in_buyer_ccy
            } else if let Ok(rate_s_to_b) = fx_table.rate(ml_ccy, buyer_ccy, as_of)
                && rate_s_to_b > Decimal::ZERO
            {
                (buyer_unit_in_buyer_ccy / rate_s_to_b).round_dp(ml_ccy.minor_units())
            } else {
                continue;
            };
            if transfer_unit_in_ml_ccy > ml.standard_price_stprs {
                positions.push(UnrealizedIcInventoryPosition {
                    seller: seller.clone(),
                    buyer: buyer.clone(),
                    part_id: Some(PartId::from(ml.matnr.as_str())),
                    unsold_qty: total_unsold_qty,
                    transfer_unit_price: transfer_unit_in_ml_ccy,
                    seller_unit_cost: ml.standard_price_stprs,
                    seller_currency: ml_ccy,
                });
            }
        }
    }
    positions
}

/// Computes trial balance, income statement, balance sheet, `0L` vs `2L` ledger comparison,
/// `FBL1N`/`FBL5N` open items, and group consolidation with unrealized IC elimination.
pub fn get_finance_ledgers(
    db: &TenantDb,
    actor: &Actor,
    query: &FinanceLedgersQuery,
) -> HanaServiceResult<Value> {
    let fallback_co = resolve_default_company(db, actor, query.company.as_deref())?;
    enforce_company_read(actor, &fallback_co)?;

    let run = load_latest_run(db)?;
    let basis: HanaBasisOrgProjection = load_projection(db, domain_keys::BASIS_ORG)?;
    let fin: HanaFinanceProjection = load_projection(db, domain_keys::FINANCE_FI)?;
    let inv: HanaInventoryMmbeProjection = load_projection(db, domain_keys::INVENTORY_MMBE)?;

    let co = resolve_hana_company(&basis, query.company.as_deref(), &fallback_co);
    enforce_company_read(actor, &co)?;

    let as_of = parse_optional_date(query.as_of.as_deref(), run.as_of_date)?;
    let from = parse_optional_date(
        query.from.as_deref(),
        fiscal_year_start_date(&basis, &co, as_of),
    )?;
    let requested_ledger = query
        .ledger
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("compare");
    let active_ledger = if requested_ledger.eq_ignore_ascii_case("2L") {
        "2L"
    } else {
        "0L"
    };

    let engine = build_hana_finance_engine(db, &basis, &co)?;
    let fx_table = build_fx_table_from_basis(&basis);
    let group_currency = basis.group_currency;
    let fyv_code = basis
        .topology
        .companies
        .get(&co)
        .map(|c| c.fiscal_year_variant.as_str())
        .unwrap_or("K4");

    let trial_balance = engine.trial_balance_for_ledger(db, &co, as_of, active_ledger)?;
    let income_statement = engine.income_statement_for_ledger(db, &co, from, as_of, active_ledger)?;
    let balance_sheet = engine.balance_sheet_for_ledger(db, &co, as_of, active_ledger)?;

    let ledger_comparison = compare_ledgers_0l_vs_2l_in_currency(
        &engine,
        db,
        &co,
        as_of,
        group_currency,
        Some(&fx_table),
    )?;

    let recon_filter = build_recon_filter_for_company(db, &fin, &co);
    let open_items_fbl1n = if !recon_filter.ap_accounts.is_empty() {
        build_open_items_fbl1n_with_recon(&engine, db, &co, as_of, "0L", &recon_filter)?
    } else {
        build_open_items_fbl1n(&engine, db, &co, as_of, "0L")?
    };
    let open_items_fbl5n = if !recon_filter.ar_accounts.is_empty() {
        build_open_items_fbl5n_with_recon(&engine, db, &co, as_of, "0L", &recon_filter)?
    } else {
        build_open_items_fbl5n(&engine, db, &co, as_of, "0L")?
    };

    let group_companies: Vec<CompanyCode> = basis.topology.companies.keys().cloned().collect();
    let ic_positions = derive_unrealized_ic_positions(&engine, &fin, &inv, &basis, &fx_table, as_of);
    let consolidation = if !group_companies.is_empty() {
        Some(consolidate_group_for_ledger_with_ic_inventory_in_currency(
            &engine,
            db,
            &group_companies,
            group_currency,
            &fx_table,
            from,
            as_of,
            "0L",
            &ic_positions,
        )?)
    } else {
        None
    };

    let mut doc_ref_by_acct: BTreeMap<String, String> = BTreeMap::new();
    let mut acct_ledger_docs: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> =
        BTreeMap::new();
    for line in &fin.acdoca_lines {
        if line.rbukrs != co.as_str() || line.budat > as_of {
            continue;
        }
        let acct_disp = strip_alpha_zeros(&line.racct);
        acct_ledger_docs
            .entry(acct_disp)
            .or_default()
            .entry(line.belnr.clone())
            .or_default()
            .insert(line.rldnr.clone());
    }
    for (acct_disp, by_doc) in &acct_ledger_docs {
        let picked = by_doc
            .iter()
            .find(|(_, ledgers)| ledgers.len() == 1)
            .or_else(|| by_doc.iter().next())
            .map(|(belnr, _)| belnr.clone());
        if let Some(doc) = picked {
            doc_ref_by_acct.insert(acct_disp.clone(), doc);
        }
    }

    let comparison: Vec<Value> = ledger_comparison
        .accounts
        .iter()
        .map(|row| {
            let doc_ref = if row.has_difference {
                doc_ref_by_acct
                    .get(&row.account_display)
                    .map(String::as_str)
                    .unwrap_or("")
            } else {
                ""
            };
            json!({
                "racct": row.account.as_str(),
                "account_display": row.account_display,
                "name": row.name,
                "account_type": row.account_type,
                "ledger_0l_hsl": row.leading_hsl.to_string(),
                "ledger_2l_hsl": row.parallel_hsl.to_string(),
                "delta_hsl": row.delta_hsl.to_string(),
                "ledger_0l_ksl": row.leading_ksl.to_string(),
                "ledger_2l_ksl": row.parallel_ksl.to_string(),
                "delta_ksl": row.delta_ksl.to_string(),
                "has_difference": row.has_difference,
                "doc_ref": doc_ref,
                "note": if row.has_difference {
                    "0L leading vs 2L parallel ledger treatment delta"
                } else {
                    "Matched across 0L and 2L"
                },
            })
        })
        .collect();

    let mut coa_classifications = BTreeMap::new();
    let active_ktopl = basis
        .topology
        .companies
        .get(&co)
        .map(|c| c.chart_of_accounts.trim())
        .filter(|s| !s.is_empty());
    let ska1_recs = HanaSandboxStore::list_lineage_for_table(db, "SKA1").unwrap_or_default();
    for rec in &ska1_recs {
        if let Some(ktopl) = active_ktopl {
            let row_ktopl = rec.raw_columns.get("KTOPL").map(|s| s.trim()).unwrap_or("");
            if !row_ktopl.is_empty() && !row_ktopl.eq_ignore_ascii_case(ktopl) {
                continue;
            }
        }
        if let Some(raw_saknr) = rec
            .raw_columns
            .get("SAKNR")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            let acct = AccountCode::from(raw_saknr);
            let entry = json!({
                "account": raw_saknr,
                "account_display": strip_alpha_zeros(raw_saknr),
                "account_type": engine.coa().classify(&acct),
                "name": engine.coa().name_or_code(&acct),
            });
            coa_classifications.insert(raw_saknr.to_string(), entry.clone());
            let stripped = strip_alpha_zeros(raw_saknr);
            coa_classifications.entry(stripped).or_insert(entry);
        }
    }
    for row in &ledger_comparison.accounts {
        let entry = json!({
            "account": row.account.as_str(),
            "account_display": row.account_display,
            "account_type": row.account_type,
            "name": row.name,
        });
        coa_classifications
            .entry(row.account.as_str().to_string())
            .or_insert_with(|| entry.clone());
        coa_classifications
            .entry(row.account_display.clone())
            .or_insert(entry);
    }

    Ok(json!({
        "company": co.as_str(),
        "requested_ledger": requested_ledger,
        "ledger": active_ledger,
        "as_of": as_of,
        "from": from,
        "functional_currency": trial_balance.functional_currency,
        "group_currency": group_currency,
        "fiscal_year_variant": fyv_code,
        "trial_balance": trial_balance,
        "income_statement": income_statement,
        "balance_sheet": balance_sheet,
        "ledger_comparison": ledger_comparison,
        "comparison": comparison,
        "open_items_fbl1n": open_items_fbl1n,
        "open_items_fbl5n": open_items_fbl5n,
        "consolidation": consolidation,
        "unrealized_ic_positions": ic_positions,
        "coa_classifications": coa_classifications,
    }))
}

/// Computes `WRX` GR/IR aging and `RBKP`/`RSEG` MIRO blocked-invoice diagnostics.
pub fn get_finance_gr_ir(
    db: &TenantDb,
    actor: &Actor,
    query: &FinanceGrIrQuery,
) -> HanaServiceResult<Value> {
    let fallback_co = resolve_default_company(db, actor, query.company.as_deref())?;
    enforce_company_read(actor, &fallback_co)?;

    let run = load_latest_run(db)?;
    let basis: HanaBasisOrgProjection = load_projection(db, domain_keys::BASIS_ORG)?;
    let fin: HanaFinanceProjection = load_projection(db, domain_keys::FINANCE_FI)?;

    let co = resolve_hana_company(&basis, query.company.as_deref(), &fallback_co);
    enforce_company_read(actor, &co)?;

    let as_of = parse_optional_date(query.as_of.as_deref(), run.as_of_date)?;
    let engine = build_hana_finance_engine(db, &basis, &co)?;

    let mut rbkp_headers = Vec::new();
    let mut rseg_lines = Vec::new();
    for inv in &fin.miro_invoices {
        if inv.bukrs != co.as_str() {
            continue;
        }
        let post_dt = inv.posting_date.unwrap_or(as_of);
        rbkp_headers.push(SapRbkpHeader {
            belnr: inv.belnr.clone(),
            gjahr: inv.gjahr,
            bukrs: CompanyCode::new(&inv.bukrs),
            lifnr: inv.lifnr.clone(),
            vendor_name: inv.vendor_name.clone(),
            budat: post_dt,
            bldat: post_dt,
            waers: inv.currency,
            rmwwr: inv.gross_amount,
            rbstat: inv.rbstat.clone(),
            zlspr: inv.zlspr.clone(),
            xblnr: format!("MIRO-{}", inv.belnr),
        });
        for line in &inv.lines {
            rseg_lines.push(SapRsegLine {
                belnr: inv.belnr.clone(),
                gjahr: inv.gjahr,
                buzei: line.buzei.clone(),
                ebeln: line.ebeln.clone(),
                ebelp: line.ebelp.clone(),
                matnr: line.matnr.clone(),
                werks: String::new(),
                invoiced_qty: line.invoiced_qty,
                invoiced_amount: line.invoiced_amount,
                po_unit_price: line.po_unit_price,
                gr_received_qty: line.gr_qty,
                spgrp: line.spgrp_price_block,
                spgrm: line.spgrm_qty_block,
                spgrt: false,
                spgrq: false,
                spgr_manual: false,
            });
        }
    }

    let miro_blocked_invoices = analyze_miro_blocks(&rbkp_headers, &rseg_lines);
    let gr_ir_aging = build_wrx_gr_ir_aging(&engine, db, &co, as_of, "0L")?;

    Ok(json!({
        "company": co.as_str(),
        "ledger": "0L",
        "as_of": as_of,
        "wrx_total": format!("{} {}", gr_ir_aging.total_net_balance, gr_ir_aging.functional_currency),
        "miro_blocked_invoices": miro_blocked_invoices,
        "gr_ir_aging": gr_ir_aging,
    }))
}

/// Computes multi-dimensional controlling P&L, dual-book fixed assets (`ANLA`/`ANLC`), and
/// Material Ledger actual costing / periodic unit price (`CKMLHD`/`CKMLCR`).
pub fn get_finance_controlling(
    db: &TenantDb,
    actor: &Actor,
    query: &FinanceControllingQuery,
) -> HanaServiceResult<Value> {
    let fallback_co = resolve_default_company(db, actor, query.company.as_deref())?;
    enforce_company_read(actor, &fallback_co)?;

    let run = load_latest_run(db)?;
    let basis: HanaBasisOrgProjection = load_projection(db, domain_keys::BASIS_ORG)?;
    let fin: HanaFinanceProjection = load_projection(db, domain_keys::FINANCE_FI)?;

    let co = resolve_hana_company(&basis, query.company.as_deref(), &fallback_co);
    enforce_company_read(actor, &co)?;

    let to = parse_optional_date(
        query.to.as_deref().or(query.as_of.as_deref()),
        run.as_of_date,
    )?;
    let from = parse_optional_date(
        query.from.as_deref(),
        fiscal_year_start_date(&basis, &co, to),
    )?;
    let ledger = query
        .ledger
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("0L");

    let filter = ControllingPnlFilter {
        cost_center: query.cost_center.clone().filter(|s| !s.trim().is_empty()),
        profit_center: query.profit_center.clone().filter(|s| !s.trim().is_empty()),
        wbs: query.wbs.clone().filter(|s| !s.trim().is_empty()),
        product_line: query.product_line.clone().filter(|s| !s.trim().is_empty()),
        segment: query.segment.clone().filter(|s| !s.trim().is_empty()),
    };

    let engine = build_hana_finance_engine(db, &basis, &co)?;
    let controlling_report = build_controlling_pnl(&engine, db, &co, from, to, ledger, &filter)?;

    // Resolve dual-book fixed asset areas from T093 mappings and ANLA/ANLC records.
    let mut anla_assets = Vec::new();
    let mut anlc_values = Vec::new();
    let mut resolved_book_area: Option<String> = None;
    let mut resolved_tax_area: Option<String> = None;
    let mut asset_fy: Option<i32> = None;

    for mapping in basis.topology.asset_area_ledgers.values() {
        let matches_co = mapping.chart_or_bukrs.is_empty()
            || mapping.chart_or_bukrs.eq_ignore_ascii_case(co.as_str())
            || basis
                .topology
                .companies
                .get(&co)
                .is_some_and(|c| mapping.chart_or_bukrs.eq_ignore_ascii_case(&c.country_iso2));
        if !matches_co
            && !basis
                .topology
                .asset_area_ledgers
                .values()
                .all(|m| !m.chart_or_bukrs.eq_ignore_ascii_case(co.as_str()))
        {
            continue;
        }
        if mapping.ledger.eq_ignore_ascii_case("0L") && resolved_book_area.is_none() {
            resolved_book_area = Some(mapping.afabe.clone());
        } else if mapping.ledger.eq_ignore_ascii_case("2L") && resolved_tax_area.is_none() {
            resolved_tax_area = Some(mapping.afabe.clone());
        }
    }

    for fa in &fin.fixed_assets {
        if fa.bukrs != co.as_str() {
            continue;
        }
        for area in &fa.areas {
            if let Some(g) = area.gjahr {
                asset_fy = Some(asset_fy.map_or(g, |prev| prev.max(g)));
            }
            if area.ledger.eq_ignore_ascii_case("0L") && resolved_book_area.is_none() {
                resolved_book_area = Some(area.afabe.clone());
            } else if (area.ledger.eq_ignore_ascii_case("2L")
                || resolved_book_area
                    .as_deref()
                    .is_some_and(|b| b != area.afabe.as_str()))
                && resolved_tax_area.is_none()
            {
                resolved_tax_area = Some(area.afabe.clone());
            }
        }
    }
    let book_area = resolved_book_area.unwrap_or_else(|| "01".to_string());
    let tax_area = resolved_tax_area.unwrap_or_else(|| "30".to_string());
    let effective_asset_fy = asset_fy.unwrap_or_else(|| to.year());

    for fa in &fin.fixed_assets {
        if fa.bukrs != co.as_str() {
            continue;
        }
        anla_assets.push(SapAnlaAsset {
            bukrs: CompanyCode::new(&fa.bukrs),
            anln1: fa.anln1.clone(),
            anln2: fa.anln2.clone(),
            anlkl: fa.asset_class.clone(),
            txt50: fa.description.clone(),
            aktiv: fa.cap_date.unwrap_or(from),
            kostl: fa.cost_center.clone(),
            currency: fa.currency,
        });
        for area in &fa.areas {
            anlc_values.push(SapAnlcValue {
                bukrs: CompanyCode::new(&fa.bukrs),
                anln1: fa.anln1.clone(),
                anln2: fa.anln2.clone(),
                gjahr: area.gjahr.unwrap_or(effective_asset_fy),
                afabe: area.afabe.clone(),
                ledger: area.ledger.clone(),
                depreciation_key: area
                    .afasl
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| area.method_label.clone()),
                useful_life_years: area.useful_life_years.unwrap_or(0),
                kansw: area.acquisition_cost,
                answl: Decimal::ZERO,
                knafa: area.accum_depreciation,
                nafap: Decimal::ZERO,
            });
        }
    }
    let co_country = basis
        .topology
        .companies
        .get(&co)
        .map(|c| c.country_iso2.as_str())
        .unwrap_or("");
    let statutory_tax_rate = statutory_corporate_tax_rate_for_country(co_country);
    let dual_book_assets = build_dual_book_assets(
        &co,
        effective_asset_fy,
        &book_area,
        &tax_area,
        &anla_assets,
        &anlc_values,
        Some(statutory_tax_rate),
    )?;

    // Material Ledger actual costing / PUP (CKMLHD / CKMLCR).
    let plant = query
        .plant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            basis
                .topology
                .plants
                .values()
                .find(|p| p.company_code == co)
                .map(|p| p.plant_id.0.clone())
        })
        .or_else(|| {
            fin.material_ledger
                .iter()
                .find(|ml| basis.topology.company_for_plant(&ml.bwkey).as_ref() == Some(&co))
                .map(|ml| ml.bwkey.clone())
        })
        .or_else(|| fin.material_ledger.first().map(|ml| ml.bwkey.clone()))
        .unwrap_or_default();

    let mbew_recs = HanaSandboxStore::list_lineage_for_table(db, "MBEW").unwrap_or_default();
    let mut mbew_qty_map: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    for rec in &mbew_recs {
        if let (Some(mat), Some(bwkey), Some(lbkum)) = (
            rec.raw_columns.get("MATNR"),
            rec.raw_columns.get("BWKEY"),
            rec.raw_columns.get("LBKUM"),
        ) && let Ok(qty) = lbkum.trim().parse::<Decimal>()
        {
            mbew_qty_map.insert((strip_alpha_zeros(mat), bwkey.trim().to_string()), qty);
        }
    }

    let plant_ml_rows: Vec<_> = fin
        .material_ledger
        .iter()
        .filter(|ml| ml.bwkey == plant)
        .collect();
    let (ml_year, ml_period) = plant_ml_rows
        .iter()
        .map(|ml| (ml.year, ml.period))
        .max()
        .unwrap_or((to.year(), to.month() as u8));

    let mut chosen_ml_by_kalnr: BTreeMap<String, &HanaMaterialLedgerView> = BTreeMap::new();
    for ml in &plant_ml_rows {
        if ml.year != ml_year || ml.period != ml_period {
            continue;
        }
        let is_co_curtp = ml.curtp.is_empty() || ml.curtp == "10";
        match chosen_ml_by_kalnr.get(&ml.kalnr) {
            None => {
                chosen_ml_by_kalnr.insert(ml.kalnr.clone(), *ml);
            }
            Some(prev) => {
                let prev_is_co = prev.curtp.is_empty() || prev.curtp == "10";
                if is_co_curtp && !prev_is_co {
                    chosen_ml_by_kalnr.insert(ml.kalnr.clone(), *ml);
                }
            }
        }
    }

    let mut ckmlhd = Vec::new();
    let mut ckmlcr = Vec::new();
    for ml in chosen_ml_by_kalnr.into_values() {
        let ending_qty = mbew_qty_map
            .get(&(ml.matnr.clone(), ml.bwkey.clone()))
            .copied()
            .filter(|q| *q > Decimal::ZERO)
            .unwrap_or(Decimal::ONE);
        ckmlhd.push(SapCkmlhdRecord {
            kalnr: ml.kalnr.clone(),
            matnr: ml.matnr.clone(),
            bwkey: ml.bwkey.clone(),
            description: ml.matnr.clone(),
        });
        ckmlcr.push(SapCkmlcrRecord {
            kalnr: ml.kalnr.clone(),
            bdatj: ml.year,
            poper: ml.period,
            curtp: if ml.curtp.is_empty() {
                "10".to_string()
            } else {
                ml.curtp.clone()
            },
            waers: ml.currency,
            vprsv: ml.vprsv.clone(),
            peinh: Decimal::ONE,
            stprs: ml.standard_price_stprs,
            // Scale per-unit PRD by ending_qty with cumulative_qty = ending_qty so
            // periodic_unit_price equals STPRS + PRD and total ending actual value ties out.
            prd_single_level: ml.price_diff_prd * ending_qty,
            pry_multi_level: Decimal::ZERO,
            kdm_fx_diff: Decimal::ZERO,
            ending_inventory_qty: ending_qty,
            cumulative_qty: ending_qty,
            reported_pvprs: Some(ml.actual_pup_pvprs),
        });
    }
    let material_ledger =
        build_material_ledger_pup(&plant, ml_year, ml_period, &ckmlhd, &ckmlcr, None)?;

    // Multi-dimensional controlling P&L grouped by (rcntr, prctr, wbs, zz_product_line, segment).
    #[derive(Default)]
    struct DimBucket {
        revenue: Decimal,
        cogs: Decimal,
        opex: Decimal,
    }
    let mut dim_buckets: BTreeMap<(String, String, String, String, String), DimBucket> =
        BTreeMap::new();
    for line in &fin.acdoca_lines {
        if line.rbukrs != co.as_str()
            || !line.rldnr.eq_ignore_ascii_case(ledger)
            || line.is_carryforward
            || line.budat < from
            || line.budat > to
        {
            continue;
        }
        let rcntr = line.rcntr.as_deref().map(str::trim).unwrap_or("");
        let prctr = line.prctr.as_deref().map(str::trim).unwrap_or("");
        let wbs = line.ps_posid.as_deref().map(str::trim).unwrap_or("");
        let prod_line = line.zz_product_line.as_deref().map(str::trim).unwrap_or("");
        let seg = line.segment.as_deref().map(str::trim).unwrap_or("");

        if let Some(ref f) = filter.cost_center
            && !rcntr.eq_ignore_ascii_case(f)
        {
            continue;
        }
        if let Some(ref f) = filter.profit_center
            && !prctr.eq_ignore_ascii_case(f)
        {
            continue;
        }
        if let Some(ref f) = filter.wbs
            && !wbs.eq_ignore_ascii_case(f)
        {
            continue;
        }
        if let Some(ref f) = filter.product_line
            && !prod_line.eq_ignore_ascii_case(f)
        {
            continue;
        }
        if let Some(ref f) = filter.segment
            && !seg.eq_ignore_ascii_case(f)
        {
            continue;
        }
        if rcntr.is_empty()
            && prctr.is_empty()
            && wbs.is_empty()
            && prod_line.is_empty()
            && seg.is_empty()
        {
            continue;
        }

        let acct = AccountCode::from(line.racct.as_str());
        let acct_type = engine.coa().classify(&acct);
        match acct_type {
            AccountType::Revenue => {
                let b = dim_buckets
                    .entry((
                        rcntr.to_string(),
                        prctr.to_string(),
                        wbs.to_string(),
                        prod_line.to_string(),
                        seg.to_string(),
                    ))
                    .or_default();
                b.revenue += -line.hsl;
            }
            AccountType::Expense => {
                let fsv = engine.coa().fsv_node(&acct).map(str::to_ascii_lowercase);
                let stripped = strip_alpha_zeros(&line.racct);
                let is_cogs = matches!(fsv.as_deref(), Some("cogs" | "variance"))
                    || stripped.starts_with('5');
                let b = dim_buckets
                    .entry((
                        rcntr.to_string(),
                        prctr.to_string(),
                        wbs.to_string(),
                        prod_line.to_string(),
                        seg.to_string(),
                    ))
                    .or_default();
                if is_cogs {
                    b.cogs += line.hsl;
                } else {
                    b.opex += line.hsl;
                }
            }
            _ => {}
        }
    }

    let controlling_pnl: Vec<Value> = dim_buckets
        .into_iter()
        .map(|((rcntr, prctr, wbs, zz_product_line, segment), b)| {
            let total_exp = b.cogs + b.opex;
            let margin = b.revenue - total_exp;
            let margin_pct = if b.revenue > Decimal::ZERO {
                format!(
                    "{}%",
                    ((margin * Decimal::from(100)) / b.revenue).round_dp(2)
                )
            } else {
                "—".to_string()
            };
            let dimension = if !rcntr.is_empty() {
                "cost_center"
            } else if !prctr.is_empty() {
                "profit_center"
            } else if !wbs.is_empty() {
                "wbs"
            } else if !zz_product_line.is_empty() {
                "product_line"
            } else {
                "segment"
            };
            json!({
                "dimension": dimension,
                "rcntr": rcntr,
                "prctr": prctr,
                "wbs": wbs,
                "zz_product_line": zz_product_line,
                "segment": segment,
                "revenue": b.revenue.normalize().to_string(),
                "cogs": b.cogs.normalize().to_string(),
                "opex": b.opex.normalize().to_string(),
                "margin": margin.normalize().to_string(),
                "margin_pct": margin_pct,
            })
        })
        .collect();

    let company_cost_centers: Vec<_> = basis
        .cost_centers
        .iter()
        .filter(|cc| cc.bukrs.is_empty() || cc.bukrs == co.as_str())
        .cloned()
        .collect();
    let company_wbs: Vec<_> = basis
        .wbs_elements
        .iter()
        .filter(|w| w.pbukr.is_empty() || w.pbukr == co.as_str())
        .cloned()
        .collect();

    Ok(json!({
        "company": co.as_str(),
        "ledger": ledger,
        "from": from,
        "to": to,
        "plant": plant,
        "controlling_pnl": controlling_pnl,
        "controlling_report": controlling_report,
        "dual_book_assets": dual_book_assets,
        "material_ledger": material_ledger,
        "material_ledger_all_currencies": plant_ml_rows,
        "cost_centers": company_cost_centers,
        "profit_centers": basis.profit_centers,
        "wbs_elements": company_wbs,
    }))
}

/// Returns treasury bank statements, payment runs, cash flows, VAT codes, OB52 posting periods,
/// and fiscal year variant rules.
pub fn get_finance_treasury(
    db: &TenantDb,
    actor: &Actor,
    query: &TreasuryQuery,
) -> HanaServiceResult<Value> {
    let fallback_co = resolve_default_company(db, actor, query.company.as_deref())?;
    enforce_company_read(actor, &fallback_co)?;

    let _run = load_latest_run(db)?;
    let basis: Option<HanaBasisOrgProjection> =
        HanaSandboxStore::load_domain_projection(db, domain_keys::BASIS_ORG)
            .ok()
            .flatten();
    let treasury: HanaTreasuryProjection =
        HanaSandboxStore::load_domain_projection(db, domain_keys::TREASURY_FI)?
            .unwrap_or_default();

    let company_filter = query
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(co_str) = company_filter {
        enforce_company_read(actor, &CompanyCode::new(co_str))?;
    }

    let bank_statements: Vec<_> = treasury
        .bank_statements
        .iter()
        .filter(|s| company_filter.is_none_or(|c| s.bukrs.eq_ignore_ascii_case(c)))
        .cloned()
        .collect();
    let payment_runs: Vec<_> = treasury
        .payment_runs
        .iter()
        .filter(|p| company_filter.is_none_or(|c| p.bukrs.eq_ignore_ascii_case(c)))
        .cloned()
        .collect();
    let cash_flows: Vec<_> = treasury
        .cash_flows
        .iter()
        .filter(|f| company_filter.is_none_or(|c| f.bukrs.eq_ignore_ascii_case(c)))
        .cloned()
        .collect();

    let ob52_periods: Vec<_> = if let Some(co_str) = company_filter {
        let opvar = basis
            .as_ref()
            .and_then(|b| b.topology.companies.get(&CompanyCode::new(co_str)))
            .map(|c| c.posting_period_variant.as_str())
            .filter(|s| !s.is_empty());
        let matched: Vec<_> = treasury
            .ob52_periods
            .iter()
            .filter(|p| {
                p.variant_or_bukrs.eq_ignore_ascii_case(co_str)
                    || opvar.is_some_and(|v| p.variant_or_bukrs.eq_ignore_ascii_case(v))
                    || p.variant_or_bukrs == "*"
            })
            .cloned()
            .collect();
        if matched.is_empty() {
            treasury.ob52_periods.clone()
        } else {
            matched
        }
    } else {
        treasury.ob52_periods.clone()
    };

    let fyv_rules: Vec<_> = if let Some(co_str) = company_filter {
        let periv = basis
            .as_ref()
            .and_then(|b| b.topology.companies.get(&CompanyCode::new(co_str)))
            .map(|c| c.fiscal_year_variant.as_str())
            .filter(|s| !s.is_empty());
        let matched: Vec<_> = treasury
            .fyv_rules
            .iter()
            .filter(|f| periv.is_some_and(|v| f.periv.eq_ignore_ascii_case(v)))
            .cloned()
            .collect();
        if matched.is_empty() {
            treasury.fyv_rules.clone()
        } else {
            matched
        }
    } else {
        treasury.fyv_rules.clone()
    };

    Ok(json!({
        "company": company_filter,
        "bank_statements": bank_statements,
        "payment_runs": payment_runs,
        "cash_flows": cash_flows,
        "vat_codes": treasury.vat_codes,
        "ob52_periods": ob52_periods,
        "fyv_rules": fyv_rules,
    }))
}

/// Collects known SAP object IDs (`LFB1`, `KNB1`, `ANLA`, `BKPF`, `ACDOCA`) scoped to
/// `company_code` so company filtering matches `CDHDR.OBJECTID` entries without embedded `BUKRS`.
fn collect_company_object_ids(db: &TenantDb, company_code: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let target = company_code.trim();
    if target.is_empty() {
        return ids;
    }
    ids.insert(target.to_string());
    let mut insert_key = |raw: &str| {
        let t = raw.trim();
        if !t.is_empty() {
            ids.insert(t.to_string());
            ids.insert(strip_alpha_zeros(t));
        }
    };
    for (table, co_col, key_cols) in [
        ("LFB1", "BUKRS", &["LIFNR"][..]),
        ("KNB1", "BUKRS", &["KUNNR"][..]),
        ("ANLA", "BUKRS", &["ANLN1"][..]),
        ("BKPF", "BUKRS", &["BELNR"][..]),
        ("ACDOCA", "RBUKRS", &["BELNR", "LIFNR", "KUNNR"][..]),
    ] {
        for rec in HanaSandboxStore::list_lineage_for_table(db, table).unwrap_or_default() {
            let row_co = rec.raw_columns.get(co_col).map(|s| s.trim()).unwrap_or("");
            if !row_co.eq_ignore_ascii_case(target) {
                continue;
            }
            for col in key_cols {
                if let Some(val) = rec.raw_columns.get(*col) {
                    insert_key(val);
                }
            }
        }
    }
    ids
}

/// Returns filtered `CDHDR`/`CDPOS` change-audit entries with deterministic PII masking enforced
/// on sensitive fields before returning.
pub fn get_finance_change_audit(
    db: &TenantDb,
    actor: &Actor,
    query: &ChangeAuditQuery,
) -> HanaServiceResult<Value> {
    let fallback_co = resolve_default_company(db, actor, query.company.as_deref())?;
    enforce_company_read(actor, &fallback_co)?;

    let run = load_latest_run(db)?;
    let audit: HanaChangeAuditProjection =
        HanaSandboxStore::load_domain_projection(db, domain_keys::CHANGE_AUDIT)?
            .unwrap_or_default();

    let company_filter = query
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(co_str) = company_filter {
        enforce_company_read(actor, &CompanyCode::new(co_str))?;
    }
    let table_filter = query
        .table
        .as_deref()
        .map(normalize_sap_table_name)
        .filter(|s| !s.is_empty());
    let limit = query.limit.unwrap_or(100).clamp(1, 1000);

    let company_object_ids = company_filter.map(|c| collect_company_object_ids(db, c));
    let masker = PiiMasker::for_sandbox(&run.sandbox_id);

    let mut filtered = Vec::new();
    for entry in &audit.changes {
        if let Some(ref tbl) = table_filter
            && normalize_sap_table_name(&entry.tabname) != *tbl
        {
            continue;
        }
        if let (Some(co_str), Some(obj_ids)) = (company_filter, &company_object_ids) {
            let oid = entry.objectid.trim();
            let oid_stripped = strip_alpha_zeros(oid);
            let matches_company = obj_ids.contains(oid)
                || obj_ids.contains(&oid_stripped)
                || oid.starts_with(co_str)
                || oid.contains(co_str);
            if !matches_company {
                continue;
            }
        }
        let mut sanitized = entry.clone();
        let fname_upper = sanitized.fname.trim().to_ascii_uppercase();
        if is_pii_field_name(&fname_upper) && !sanitized.pii_masked {
            if let Some(m) = masker.mask_value_for_field(
                "CDPOS",
                &fname_upper,
                &sanitized.value_old,
                Some(&sanitized.objectid),
            ) {
                sanitized.value_old = m;
            }
            if let Some(m) = masker.mask_value_for_field(
                "CDPOS",
                &fname_upper,
                &sanitized.value_new,
                Some(&sanitized.objectid),
            ) {
                sanitized.value_new = m;
            }
            sanitized.pii_masked = true;
        }
        filtered.push(sanitized);
    }

    let total_count = filtered.len();
    filtered.truncate(limit);

    Ok(json!({
        "company": company_filter,
        "table": table_filter,
        "total_count": total_count,
        "limit": limit,
        "changes": filtered,
    }))
}
