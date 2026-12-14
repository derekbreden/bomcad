//! NACHA ACH file generation and 50-state economic nexus evaluation.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bomcad_books::list_customer_invoices;
use bomcad_compliance::us_tax::ALL_STATE_ECONOMIC_NEXUS_THRESHOLDS;
use bomcad_erp_core::CompanyCode;
use bomcad_master::{CustomerRecord, ListQuery, MasterStore};
use bomcad_platform_db::TenantDb;
use chrono::{Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::adapters::payments::{NachaFileOutput, NachaFileRequest, generate_nacha_file};
use crate::adapters::tax::{
    EconomicNexusReport, EconomicNexusTracker, NexusMeasurementWindow, StateSaleRecord,
};
use crate::service::{IntegrationResult, open_tenant_books_workspace};

/// Generated NACHA batch together with its canonical attachment filename.
pub struct NachaBatchOutput {
    pub filename: String,
    pub output: NachaFileOutput,
}

/// Generates a validated NACHA ACH batch file.
pub fn generate_nacha_batch(req: &NachaFileRequest) -> IntegrationResult<NachaBatchOutput> {
    let output = generate_nacha_file(req)?;
    let date_stamp = req.file_creation_datetime.format("%Y%m%d");
    Ok(NachaBatchOutput {
        filename: format!("nacha-batch-{date_stamp}.ach"),
        output,
    })
}

/// Request payload for explicit economic nexus evaluation over supplied state sales records.
#[derive(Debug, Deserialize)]
pub struct NexusEvaluateInput {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub as_of: Option<NaiveDate>,
    #[serde(default)]
    pub window: Option<NexusMeasurementWindow>,
    pub sales: Vec<StateSaleRecord>,
}

/// Aggregates live customer invoices against all 50-state plus DC economic nexus thresholds.
pub fn compute_nexus_summary(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    company: &CompanyCode,
    year_opt: Option<i32>,
) -> IntegrationResult<Value> {
    let year = year_opt.unwrap_or_else(|| Utc::now().date_naive().year());
    let ws = open_tenant_books_workspace(db, tenant_dir, company)?;
    let ar_report = list_customer_invoices(&ws, NaiveDate::MAX)?;

    let customer_state_by_id: BTreeMap<String, String> = db
        .with_reader(|conn| {
            let page = MasterStore::list::<CustomerRecord>(
                conn,
                &ListQuery {
                    company: Some(company.as_str().to_string()),
                    include_archived: true,
                    limit: Some(2_000),
                    ..Default::default()
                },
            )?;
            let mut map = BTreeMap::new();
            for item in page.items {
                let st = item
                    .data
                    .shipping_address
                    .as_ref()
                    .or(item.data.billing_address.as_ref())
                    .map(|a| a.state.trim().to_ascii_uppercase())
                    .filter(|s| s.len() == 2);
                if let Some(code) = st {
                    map.insert(item.data.id.as_str().to_string(), code);
                }
            }
            Ok(map)
        })
        .unwrap_or_default();

    let mut sales_by_state: BTreeMap<String, (Decimal, u64)> = BTreeMap::new();
    let mut marketplace_excluded_sales = Decimal::ZERO;
    for inv in &ar_report.invoices {
        if inv.date.year() != year {
            continue;
        }
        let inv_amount = if inv.gross_revenue > Decimal::ZERO {
            inv.gross_revenue
        } else {
            inv.subtotal
        };
        if inv.marketplace_facilitator {
            marketplace_excluded_sales += inv_amount;
            continue;
        }
        let resolved_state = inv
            .ship_to_state
            .as_deref()
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| s.len() == 2)
            .or_else(|| customer_state_by_id.get(&inv.customer_id).cloned());
        let Some(state_code) = resolved_state else {
            continue;
        };
        let entry = sales_by_state
            .entry(state_code)
            .or_insert((Decimal::ZERO, 0));
        entry.0 += inv_amount;
        entry.1 = entry.1.saturating_add(1);
    }

    let eighty = Decimal::from(80);
    let hundred = Decimal::from(100);
    let mut states_out = Vec::with_capacity(ALL_STATE_ECONOMIC_NEXUS_THRESHOLDS.len());
    let mut triggered_states = Vec::new();
    let mut approaching_states = Vec::new();

    for rule in ALL_STATE_ECONOMIC_NEXUS_THRESHOLDS {
        let (gross_sales, tx_count) = sales_by_state
            .get(rule.state)
            .copied()
            .unwrap_or((Decimal::ZERO, 0));
        let threshold_sales = if rule.has_state_sales_tax && rule.sales_threshold_usd > 0 {
            Some(rule.sales_threshold_usd)
        } else {
            None
        };
        let threshold_tx = rule.transaction_threshold;
        let is_and_state = matches!(rule.state, "NY" | "CT");

        let sales_pct = match threshold_sales {
            Some(th) if th > 0 => ((gross_sales / Decimal::from(th)) * hundred).round_dp(2),
            _ => Decimal::ZERO,
        };
        let tx_pct = threshold_tx.map(|th| {
            if th == 0 {
                Decimal::ZERO
            } else {
                ((Decimal::from(tx_count) / Decimal::from(th)) * hundred).round_dp(2)
            }
        });

        let (nexus_triggered, approaching) = if !rule.has_state_sales_tax {
            (false, false)
        } else if is_and_state {
            let tp = tx_pct.unwrap_or(Decimal::ZERO);
            let trig = sales_pct >= hundred && tp >= hundred;
            let appr = !trig && sales_pct >= eighty && tp >= eighty;
            (trig, appr)
        } else if let Some(tp) = tx_pct {
            let eff = sales_pct.max(tp);
            let trig = eff >= hundred;
            let appr = !trig && eff >= eighty;
            (trig, appr)
        } else {
            let trig = sales_pct >= hundred;
            let appr = !trig && sales_pct >= eighty;
            (trig, appr)
        };

        if nexus_triggered {
            triggered_states.push(rule.state.to_string());
        } else if approaching {
            approaching_states.push(rule.state.to_string());
        }

        states_out.push(json!({
            "state": rule.state,
            "gross_sales": format!("{:.2}", gross_sales),
            "tx_count": tx_count,
            "threshold_sales": threshold_sales,
            "threshold_tx": threshold_tx,
            "has_state_sales_tax": rule.has_state_sales_tax,
            "nexus_triggered": nexus_triggered,
            "approaching": approaching,
            "sales_pct": sales_pct.to_string(),
            "notes": rule.notes,
        }));
    }

    Ok(json!({
        "year": year,
        "company": company.as_str(),
        "states_evaluated": states_out.len(),
        "triggered_states": triggered_states,
        "approaching_states": approaching_states,
        "marketplace_excluded_sales": format!("{:.2}", marketplace_excluded_sales),
        "states": states_out,
    }))
}

/// Evaluates supplied state sales records against 50-state economic nexus rules.
pub fn evaluate_nexus(req: &NexusEvaluateInput) -> IntegrationResult<EconomicNexusReport> {
    let as_of = req.as_of.unwrap_or_else(|| Utc::now().date_naive());
    let window = req
        .window
        .unwrap_or(NexusMeasurementWindow::Trailing12Months);
    Ok(EconomicNexusTracker::evaluate(&req.sales, as_of, window)?)
}
