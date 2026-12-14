//! NACHA ACH file generation, 50-state economic nexus evaluation, and 1099 IRIS exports.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use bomcad_books::{BooksWorkspace, build_1099_iris_export, list_customer_invoices};
use bomcad_compliance::us_tax::ALL_STATE_ECONOMIC_NEXUS_THRESHOLDS;
use bomcad_erp_core::CompanyCode;
use bomcad_master::{CustomerRecord, ListQuery, MasterStore};
use bomcad_platform_db::TenantDb;
use chrono::{Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::adapters::payments::{NachaFileOutput, NachaFileRequest, generate_nacha_file};
use crate::adapters::payroll_taxforms::{
    IrisExportRequest, IrisPayerInfo, IrisRecipientInput, export_iris_1099_csv,
    export_iris_1099_xml,
};
use crate::adapters::tax::{
    EconomicNexusReport, EconomicNexusTracker, NexusMeasurementWindow, StateSaleRecord,
};
use crate::adapters::{sha256_hex as adapter_sha256_hex, xml_escape};
use crate::service::{IntegrationError, IntegrationResult, open_tenant_books_workspace};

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

fn default_csv_format() -> String {
    "csv".to_string()
}

/// Request payload for 1099 IRIS CSV/XML export (manual recipients or live Books workspace).
#[derive(Debug, Default, Deserialize)]
pub struct Iris1099ExportInput {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default = "default_csv_format")]
    pub format: String,
    #[serde(default, alias = "year")]
    pub tax_year: Option<i32>,
    #[serde(default)]
    pub payer: Option<IrisPayerInfo>,
    #[serde(default, alias = "vendors")]
    pub recipients: Option<Vec<IrisRecipientInput>>,
    #[serde(default)]
    pub is_correction: bool,
}

/// Export payload returned by [`export_1099_iris`] for either JSON or direct file download.
pub struct Iris1099ExportOutput {
    pub json_body: Value,
    pub content_type: &'static str,
    pub filename: String,
    pub sha256_hex: String,
    pub bytes: Vec<u8>,
}

fn payer_from_workspace(ws: &BooksWorkspace) -> IrisPayerInfo {
    let meta = ws.meta();
    IrisPayerInfo {
        legal_name: meta.legal_name.clone(),
        tin: meta.tax_id.clone().unwrap_or_default(),
        street: meta.street.clone().unwrap_or_default(),
        city: meta.city.clone().unwrap_or_default(),
        state: meta.state.clone().unwrap_or_default(),
        postal_code: meta.postal_code.clone().unwrap_or_default(),
        email: String::new(),
        phone: String::new(),
    }
}

fn render_books_iris_xml(
    payer: &IrisPayerInfo,
    books_iris: &bomcad_books::Form1099IrisExport,
    is_correction: bool,
) -> String {
    let corr_bool = if is_correction { "true" } else { "false" };
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<IRSubmission xmlns=\"urn:us:gov:treasury:irs:ir\" version=\"1.0\">\n");
    xml.push_str(&format!("  <TaxYr>{}</TaxYr>\n", books_iris.tax_year));
    xml.push_str(&format!("  <CorrectedInd>{corr_bool}</CorrectedInd>\n"));
    xml.push_str("  <PayerGrp>\n");
    xml.push_str(&format!(
        "    <PayerTIN>{}</PayerTIN>\n",
        xml_escape(if payer.tin.trim().is_empty() {
            books_iris.payer_tin.trim()
        } else {
            payer.tin.trim()
        })
    ));
    xml.push_str(&format!(
        "    <PayerName>{}</PayerName>\n",
        xml_escape(if payer.legal_name.trim().is_empty() {
            books_iris.payer_legal_name.trim()
        } else {
            payer.legal_name.trim()
        })
    ));
    xml.push_str("    <USAddress>\n");
    xml.push_str(&format!(
        "      <AddressLine1Txt>{}</AddressLine1Txt>\n",
        xml_escape(payer.street.trim())
    ));
    xml.push_str(&format!(
        "      <CityNm>{}</CityNm>\n",
        xml_escape(payer.city.trim())
    ));
    xml.push_str(&format!(
        "      <StateAbbreviationCd>{}</StateAbbreviationCd>\n",
        xml_escape(&payer.state.trim().to_ascii_uppercase())
    ));
    xml.push_str(&format!(
        "      <ZIPCd>{}</ZIPCd>\n",
        xml_escape(payer.postal_code.trim())
    ));
    xml.push_str("    </USAddress>\n");
    xml.push_str("  </PayerGrp>\n");
    xml.push_str("  <FormDetails>\n");

    for row in &books_iris.rows {
        let is_misc = row.form_type.to_ascii_uppercase().contains("MISC");
        let tag = if is_misc {
            "Form1099MISCDetail"
        } else {
            "Form1099NECDetail"
        };
        let amt_tag = if is_misc {
            "RentsAmt"
        } else {
            "NonemployeeCompAmt"
        };
        xml.push_str(&format!("    <{tag}>\n"));
        xml.push_str(&format!("      <TaxYr>{}</TaxYr>\n", row.tax_year));
        xml.push_str(&format!(
            "      <RecipientTIN>{}</RecipientTIN>\n",
            xml_escape(row.recipient_tin.trim())
        ));
        xml.push_str(&format!(
            "      <RecipientName>{}</RecipientName>\n",
            xml_escape(row.recipient_legal_name.trim())
        ));
        xml.push_str(&format!(
            "      <RecipientAddressTxt>{}</RecipientAddressTxt>\n",
            xml_escape(row.recipient_address.trim())
        ));
        xml.push_str(&format!(
            "      <AccountNum>{}</AccountNum>\n",
            xml_escape(row.recipient_vendor_id.trim())
        ));
        xml.push_str(&format!(
            "      <{amt_tag}>{}</{amt_tag}>\n",
            xml_escape(row.box_1_amount.trim())
        ));
        xml.push_str(&format!("    </{tag}>\n"));
    }

    xml.push_str("  </FormDetails>\n");
    xml.push_str("</IRSubmission>\n");
    xml
}

/// Builds a 1099 IRIS CSV or XML submission from either supplied recipients or live Books data.
pub fn export_1099_iris(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    company: &CompanyCode,
    format_override: Option<&str>,
    req: Iris1099ExportInput,
) -> IntegrationResult<Iris1099ExportOutput> {
    let fmt = format_override
        .unwrap_or(req.format.as_str())
        .trim()
        .to_ascii_lowercase();
    let tax_year = req
        .tax_year
        .unwrap_or_else(|| Utc::now().date_naive().year());
    let ws = open_tenant_books_workspace(db, tenant_dir, company)?;

    if let Some(recipients) = req.recipients
        && !recipients.is_empty()
    {
        let export_req = IrisExportRequest {
            tax_year,
            payer: req.payer.unwrap_or_else(|| payer_from_workspace(&ws)),
            recipients,
            is_correction: req.is_correction,
        };
        let (result, content_type, ext) = match fmt.as_str() {
            "csv" => (
                export_iris_1099_csv(&export_req)?,
                "text/csv; charset=utf-8",
                "csv",
            ),
            "xml" => (
                export_iris_1099_xml(&export_req)?,
                "application/xml; charset=utf-8",
                "xml",
            ),
            other => {
                return Err(IntegrationError::Validation(format!(
                    "unsupported IRIS 1099 export format '{other}'; expected 'csv' or 'xml'"
                )));
            }
        };
        let filename = format!("iris-1099-{}.{ext}", result.tax_year);
        let sha256_hex = result.sha256_hex.clone();
        let bytes = result.content.clone().into_bytes();
        let json_body = serde_json::to_value(result)
            .map_err(|e| IntegrationError::Internal(e.to_string()))?;
        return Ok(Iris1099ExportOutput {
            json_body,
            content_type,
            filename,
            sha256_hex,
            bytes,
        });
    }

    let books_iris = build_1099_iris_export(&ws, tax_year)?;
    let payer = req.payer.unwrap_or_else(|| payer_from_workspace(&ws));
    let (content, content_type, ext) = match fmt.as_str() {
        "csv" => (books_iris.csv_content.clone(), "text/csv; charset=utf-8", "csv"),
        "xml" => (
            render_books_iris_xml(&payer, &books_iris, req.is_correction),
            "application/xml; charset=utf-8",
            "xml",
        ),
        other => {
            return Err(IntegrationError::Validation(format!(
                "unsupported IRIS 1099 export format '{other}'; expected 'csv' or 'xml'"
            )));
        }
    };
    let sha256_hex = adapter_sha256_hex(content.as_bytes());
    let filename = format!("iris-1099-{tax_year}.{ext}");
    let bytes = content.clone().into_bytes();
    let json_body = json!({
        "format": fmt,
        "source": "books_workspace",
        "tax_year": books_iris.tax_year,
        "payer_legal_name": books_iris.payer_legal_name,
        "payer_tin": books_iris.payer_tin,
        "reportable_count": books_iris.rows.len(),
        "nec_count": books_iris.nec_count,
        "misc_count": books_iris.misc_count,
        "total_1099_nec": books_iris.total_1099_nec.to_string(),
        "total_1099_misc": books_iris.total_1099_misc_rent.to_string(),
        "missing_w9_vendor_ids": books_iris.missing_w9_vendor_ids,
        "rows": books_iris.rows,
        "content": content,
        "sha256_hex": sha256_hex,
    });

    Ok(Iris1099ExportOutput {
        json_body,
        content_type,
        filename,
        sha256_hex,
        bytes,
    })
}
