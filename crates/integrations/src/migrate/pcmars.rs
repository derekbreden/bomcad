#![forbid(unsafe_code)]
//! PcMars Farm Accounting CSV Importer (Iowa Farm Business Association / Schedule F).
//!
//! Supports a strict 2-step dry-run (`commit: false`) -> `$0.00` Trial Balance tie-out ->
//! idempotent commit (`commit: true`) workflow:
//! - Parses real-world PcMars CSV exports (`Date`, `Account`/`Code`, `Description`/`Payee`,
//!   `Enterprise`, `Quantity`, `Unit`, and either signed/unsigned `Amount` OR `Debit`/`Credit`).
//! - Maps farm Schedule F revenue & expense categories onto canonical `ag_farm` COA accounts
//!   while reusing any existing accounts in the tenant's `MasterStore`.
//! - Preserves `enterprise`, `field_tract`, `tax_line_hint`, `payee`, `quantity`, and `unit`
//!   in `DimensionTags` so Dimension P&L immediately computes physical unit economics (`$/bu`, `$/head`).
//! - Fails closed on `commit: true` if ANY entry is unbalanced or tie-out fails, writing 0 rows.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    AccountCode, AccountType, CompanyCode, Currency, DimensionTags, ErpError, ErpResult,
    EventEnvelope, EventFilter, EventId, EventStore, FiscalPeriod, JournalEntry, JournalLine,
    accounts,
};
use bomcad_master::{
    MasterStore, UpsertAccountInput, ag_farm_schedule_f_line_hint, ag_farm_template_account,
};
use bomcad_platform_db::TenantDb;
use chrono::{NaiveDate, TimeZone, Utc};
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::quickbooks::{AccountTieOutLine, ExpectedTrialBalance};

const PCMARS_WRITER_ID: &str = "pcmars-migrator";

/// Configuration for [`PcMarsImporter`].
#[derive(Debug, Clone)]
pub struct PcMarsImportOptions {
    pub company: CompanyCode,
    pub currency: Currency,
    /// When `false` (default), parses, maps, and verifies `$0.00` tie-out with 0 DB mutations.
    pub commit: bool,
    pub actor_id: String,
    /// Offset cash/checking account used when balancing single-entry PcMars transaction exports.
    pub default_cash_account: String,
    /// Optional explicit source Trial Balance totals / per-account net balances to tie out to `$0.00`.
    pub expected_tb: Option<ExpectedTrialBalance>,
}

impl Default for PcMarsImportOptions {
    fn default() -> Self {
        Self {
            company: CompanyCode::new("US01"),
            currency: Currency::USD,
            commit: false,
            actor_id: "migration".to_string(),
            default_cash_account: accounts::CASH.to_string(),
            expected_tb: None,
        }
    }
}

/// Preview line returned in dry-run & commit reports for human inspection before posting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcMarsPreviewEntry {
    pub entry_id: String,
    pub already_posted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub bank_change: Option<Decimal>,
    pub date: NaiveDate,
    pub reference: String,
    pub description: String,
    pub account_code: String,
    pub account_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_f_line: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub quantity: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_debit: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_credit: Decimal,
}

/// Structured dry-run preview & commit verification report for PcMars CSV imports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcMarsImportReport {
    pub source_format: String,
    pub company: CompanyCode,
    pub commit_requested: bool,
    pub committed: bool,
    pub rows_parsed: usize,
    pub rows_skipped: usize,
    pub accounts_mapped: usize,
    pub enterprises_discovered: Vec<String>,
    pub physical_quantity_rows: usize,
    pub transactions: usize,
    pub journal_lines: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub trial_balance_debits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub trial_balance_credits: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub trial_balance_variance: Decimal,
    pub balanced: bool,
    pub tied_out_to_source: bool,
    pub accounts_persisted: usize,
    pub journals_persisted: usize,
    pub schedule_f_summary: BTreeMap<String, String>,
    pub trial_balance_lines: Vec<AccountTieOutLine>,
    pub preview_entries: Vec<PcMarsPreviewEntry>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone)]
struct MappedFarmAccount {
    code: String,
    name: String,
    account_type: AccountType,
    role: String,
    tax_line_hint: Option<String>,
    is_control: bool,
}

#[derive(Debug, Clone)]
struct ParsedPcMarsRow {
    row_no: usize,
    date: NaiveDate,
    reference: String,
    account_raw: String,
    account_name_raw: Option<String>,
    payee: Option<String>,
    description: String,
    enterprise: Option<String>,
    field_tract: Option<String>,
    quantity: Option<Decimal>,
    unit: Option<String>,
    bank_account_raw: Option<String>,
    tx_type: Option<String>,
    amount: Option<Decimal>,
    debit: Decimal,
    credit: Decimal,
}

/// Two-step PcMars farm accounting CSV importer.
pub struct PcMarsImporter;

impl PcMarsImporter {
    /// Parses a PcMars CSV payload, maps farm Schedule F categories into balanced double-entry
    /// journals, verifies `$0.00` Trial Balance tie-out, and persists atomically ONLY when
    /// `options.commit == true` and zero validation/tie-out errors exist.
    pub fn import_csv(
        csv_text: &str,
        db: &TenantDb,
        options: &PcMarsImportOptions,
    ) -> ErpResult<PcMarsImportReport> {
        let cleaned_lines: Vec<&str> = csv_text
            .lines()
            .filter(|line| {
                let t = line.trim().trim_start_matches('\u{feff}');
                !t.is_empty() && !t.starts_with('#')
            })
            .collect();

        if cleaned_lines.is_empty() {
            return Err(ErpError::Validation("PcMars CSV payload is empty".into()));
        }

        // Load existing tenant COA so PcMars rows reuse live account codes/names whenever present.
        let existing_master = db
            .with_reader(|conn| MasterStore::list_accounts(conn, options.company.as_str(), true))
            .unwrap_or_default();
        let mut existing_by_code: BTreeMap<String, MappedFarmAccount> = BTreeMap::new();
        let mut existing_by_name: BTreeMap<String, String> = BTreeMap::new();
        for a in &existing_master {
            let mapped = MappedFarmAccount {
                code: a.code.as_str().to_string(),
                name: a.name.clone(),
                account_type: a.account_type,
                role: a.role.clone().unwrap_or_else(|| default_role_for_type(a.account_type).to_string()),
                tax_line_hint: a.tax_line_hint.clone(),
                is_control: a.is_control,
            };
            existing_by_name.insert(normalize_text_key(&a.name), mapped.code.clone());
            existing_by_code.insert(mapped.code.clone(), mapped);
        }

        let cleaned_csv = cleaned_lines.join("\n");
        let mut rdr = csv::ReaderBuilder::new()
            .trim(csv::Trim::All)
            .flexible(true)
            .from_reader(cleaned_csv.as_bytes());

        let headers = rdr
            .headers()
            .map_err(|e| ErpError::Validation(format!("invalid PcMars CSV header: {e}")))?
            .clone();

        let col_idx = |candidates: &[&str]| -> Option<usize> {
            headers.iter().position(|h| {
                let norm = normalize_header(h);
                candidates.iter().any(|c| norm == *c)
            })
        };

        let idx_date = col_idx(&[
            "date",
            "transdate",
            "transactiondate",
            "postdate",
            "postingdate",
        ])
        .ok_or_else(|| {
            ErpError::Validation("PcMars CSV missing required 'Date' column".into())
        })?;
        let idx_acct = col_idx(&[
            "account",
            "accountcode",
            "code",
            "pcmarscode",
            "acct",
            "acctcode",
            "category",
            "farmcategory",
            "accountname",
        ])
        .ok_or_else(|| {
            ErpError::Validation(
                "PcMars CSV missing required 'Account' / 'Code' / 'Category' column".into(),
            )
        })?;
        let idx_acct_name = col_idx(&["accountname", "accountdescription", "categoryname"])
            .filter(|&i| i != idx_acct);
        let idx_ref = col_idx(&[
            "ref",
            "reference",
            "entryref",
            "entryid",
            "transno",
            "transnumber",
            "checkno",
            "checknumber",
            "check",
            "docno",
            "docnumber",
        ]);
        let idx_payee = col_idx(&["payee", "vendor", "customer", "name", "counterparty", "payeename"]);
        let idx_desc = col_idx(&["description", "memo", "notes", "detail", "remarks"]);
        let idx_ent = col_idx(&[
            "enterprise",
            "enterprisecode",
            "class",
            "classenterprise",
            "crop",
            "livestock",
        ]);
        let idx_tract = col_idx(&["field", "tract", "fieldtract"]);
        let idx_qty = col_idx(&[
            "quantity",
            "qty",
            "bushels",
            "netbushels",
            "head",
            "headcount",
            "gallons",
        ]);
        let idx_unit = col_idx(&["unit", "uom", "unitofmeasure", "units"]);
        let idx_bank = col_idx(&["bankaccount", "cashaccount", "paymentaccount", "offsetaccount"]);
        let idx_type = col_idx(&["type", "transtype", "transactiontype", "kind"]);
        let idx_amount = col_idx(&["amount", "netamount", "total", "value"]);
        let idx_debit = col_idx(&["debit", "dr", "outflow", "expense", "withdrawal"]);
        let idx_credit = col_idx(&["credit", "cr", "inflow", "income", "deposit"]);

        if idx_amount.is_none() && idx_debit.is_none() && idx_credit.is_none() {
            return Err(ErpError::Validation(
                "PcMars CSV requires either an 'Amount' column or 'Debit'/'Credit' columns".into(),
            ));
        }

        let default_unit_from_header = idx_qty.and_then(|i| {
            let norm = normalize_header(headers.get(i).unwrap_or(""));
            match norm.as_str() {
                "bushels" | "netbushels" => Some("bu".to_string()),
                "head" | "headcount" => Some("head".to_string()),
                "gallons" => Some("gal".to_string()),
                _ => None,
            }
        });

        let ccy = options.currency;
        let mut parsed_rows: Vec<ParsedPcMarsRow> = Vec::new();
        let mut rows_skipped = 0usize;
        let mut warnings: Vec<String> = Vec::new();
        let mut errors: Vec<String> = Vec::new();

        for (idx, rec_res) in rdr.records().enumerate() {
            let row_no = idx + 2;
            let rec = match rec_res {
                Ok(r) => r,
                Err(e) => {
                    errors.push(format!("Row {row_no}: CSV parse error: {e}"));
                    continue;
                }
            };
            if rec.iter().all(|f| f.trim().is_empty()) {
                rows_skipped += 1;
                continue;
            }

            let raw_date = rec.get(idx_date).unwrap_or("").trim();
            // Skip PcMars report total/summary footer lines cleanly.
            let date_low = raw_date.to_ascii_lowercase();
            if date_low.starts_with("total") || date_low == "subtotal" || date_low == "summary" {
                rows_skipped += 1;
                continue;
            }
            let date = match parse_pcmars_date(raw_date) {
                Some(d) => d,
                None => {
                    errors.push(format!(
                        "Row {row_no}: invalid date '{raw_date}' (expected YYYY-MM-DD or MM/DD/YYYY)"
                    ));
                    continue;
                }
            };

            let account_raw = rec.get(idx_acct).unwrap_or("").trim().to_string();
            let account_name_raw = idx_acct_name
                .and_then(|i| rec.get(i))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            if account_raw.is_empty() && account_name_raw.is_none() {
                errors.push(format!("Row {row_no}: missing Account/Code value"));
                continue;
            }

            let reference = idx_ref
                .and_then(|i| rec.get(i))
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let payee = idx_payee
                .and_then(|i| rec.get(i))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let desc_raw = idx_desc
                .and_then(|i| rec.get(i))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let description = match (&payee, &desc_raw) {
                (Some(p), Some(d)) if !d.to_ascii_lowercase().contains(&p.to_ascii_lowercase()) => {
                    format!("{p} — {d}")
                }
                (_, Some(d)) => d.clone(),
                (Some(p), None) => p.clone(),
                (None, None) => account_name_raw
                    .clone()
                    .unwrap_or_else(|| account_raw.clone()),
            };

            let enterprise = idx_ent
                .and_then(|i| rec.get(i))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let field_tract = idx_tract
                .and_then(|i| rec.get(i))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);

            let quantity = match idx_qty
                .and_then(|i| rec.get(i))
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw_q) => match parse_pcmars_decimal(raw_q) {
                    Ok(q) if !q.is_zero() => Some(q.abs().normalize()),
                    Ok(_) => None,
                    Err(e) => {
                        warnings.push(format!("Row {row_no}: ignoring invalid Quantity '{raw_q}' ({e})"));
                        None
                    }
                },
                None => None,
            };
            let unit = idx_unit
                .and_then(|i| rec.get(i))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| {
                    if quantity.is_some() {
                        default_unit_from_header.clone()
                    } else {
                        None
                    }
                });

            let bank_account_raw = idx_bank
                .and_then(|i| rec.get(i))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let tx_type = idx_type
                .and_then(|i| rec.get(i))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);

            let mut debit = Decimal::ZERO;
            let mut credit = Decimal::ZERO;
            let mut amount = None;

            if let Some(ia) = idx_amount {
                let raw_amt = rec.get(ia).unwrap_or("").trim();
                if !raw_amt.is_empty() {
                    match parse_pcmars_decimal(raw_amt) {
                        Ok(v) => {
                            let rounded = round_money(v, ccy);
                            if rounded.is_zero() {
                                rows_skipped += 1;
                                continue;
                            }
                            amount = Some(rounded);
                        }
                        Err(e) => {
                            errors.push(format!("Row {row_no}: invalid Amount '{raw_amt}': {e}"));
                            continue;
                        }
                    }
                }
            }
            if let Some(id) = idx_debit {
                let raw_dr = rec.get(id).unwrap_or("").trim();
                if !raw_dr.is_empty() {
                    match parse_pcmars_decimal(raw_dr) {
                        Ok(v) => debit = round_money(v, ccy),
                        Err(e) => {
                            errors.push(format!("Row {row_no}: invalid Debit '{raw_dr}': {e}"));
                            continue;
                        }
                    }
                }
            }
            if let Some(ic) = idx_credit {
                let raw_cr = rec.get(ic).unwrap_or("").trim();
                if !raw_cr.is_empty() {
                    match parse_pcmars_decimal(raw_cr) {
                        Ok(v) => credit = round_money(v, ccy),
                        Err(e) => {
                            errors.push(format!("Row {row_no}: invalid Credit '{raw_cr}': {e}"));
                            continue;
                        }
                    }
                }
            }

            if amount.is_none() && debit.is_zero() && credit.is_zero() {
                rows_skipped += 1;
                continue;
            }
            if debit < Decimal::ZERO || credit < Decimal::ZERO {
                errors.push(format!(
                    "Row {row_no}: Debit and Credit columns cannot be negative (Dr={debit}, Cr={credit})"
                ));
                continue;
            }
            if debit > Decimal::ZERO && credit > Decimal::ZERO {
                errors.push(format!(
                    "Row {row_no}: row cannot have both positive Debit ({debit}) and positive Credit ({credit})"
                ));
                continue;
            }

            parsed_rows.push(ParsedPcMarsRow {
                row_no,
                date,
                reference,
                account_raw,
                account_name_raw,
                payee,
                description,
                enterprise,
                field_tract,
                quantity,
                unit,
                bank_account_raw,
                tx_type,
                amount,
                debit,
                credit,
            });
        }

        if parsed_rows.is_empty() && errors.is_empty() {
            return Err(ErpError::Validation(
                "PcMars CSV contained no importable transaction rows".into(),
            ));
        }

        let has_negative_amounts = parsed_rows
            .iter()
            .any(|r| r.amount.is_some_and(|a| a < Decimal::ZERO));
        let default_cash_code = options.default_cash_account.trim();
        let default_cash_code = if default_cash_code.is_empty() {
            accounts::CASH
        } else {
            default_cash_code
        };

        let mut mapped_accounts: BTreeMap<String, MappedFarmAccount> = BTreeMap::new();
        let mut resolve_acct = |raw_code_or_name: &str,
                                name_hint: Option<&str>|
         -> MappedFarmAccount {
            let mapped = resolve_pcmars_account(
                raw_code_or_name,
                name_hint,
                &existing_by_code,
                &existing_by_name,
            );
            mapped_accounts
                .entry(mapped.code.clone())
                .or_insert_with(|| mapped.clone());
            mapped
        };

        let cash_default_acct = resolve_acct(default_cash_code, Some("Operating Checking"));

        // Identify explicit multi-line double-entry groups (same non-empty Reference on Debit/Credit rows).
        let mut ref_counts: BTreeMap<(NaiveDate, String), usize> = BTreeMap::new();
        for row in &parsed_rows {
            if row.amount.is_none() && !row.reference.is_empty() {
                *ref_counts
                    .entry((row.date, row.reference.clone()))
                    .or_insert(0) += 1;
            }
        }

        let mut grouped_de: BTreeMap<(NaiveDate, String), Vec<&ParsedPcMarsRow>> = BTreeMap::new();
        let mut grouped_de_order: Vec<(NaiveDate, String)> = Vec::new();
        let mut single_rows: Vec<&ParsedPcMarsRow> = Vec::new();

        for row in &parsed_rows {
            let key = (row.date, row.reference.clone());
            if row.amount.is_none()
                && !row.reference.is_empty()
                && ref_counts.get(&key).copied().unwrap_or(0) >= 2
            {
                if !grouped_de.contains_key(&key) {
                    grouped_de_order.push(key.clone());
                }
                grouped_de.entry(key).or_default().push(row);
            } else {
                single_rows.push(row);
            }
        }

        let mut staged_journals: Vec<JournalEntry> = Vec::new();
        let existing_je_ids: BTreeSet<String> = db
            .query(&EventFilter {
                company: Some(options.company.clone()),
                aggregate_type: Some("journal".to_string()),
                event_type: Some("journal.posted".to_string()),
                ..Default::default()
            })?
            .into_iter()
            .map(|ev| ev.aggregate_id)
            .collect();

        let mut preview_entries: Vec<PcMarsPreviewEntry> = Vec::new();
        let mut enterprises_set: BTreeSet<String> = BTreeSet::new();
        let mut physical_quantity_rows = 0usize;
        let mut schedule_f_totals: BTreeMap<String, Decimal> = BTreeMap::new();

        // 1. Build multi-line double-entry journals (strict Dr == Cr check per Reference group!).
        for key in grouped_de_order {
            let rows = &grouped_de[&key];
            let (date, ref_str) = &key;
            let mut sum_dr = Decimal::ZERO;
            let mut sum_cr = Decimal::ZERO;
            let mut jl_vec = Vec::with_capacity(rows.len());
            let mut first_acct: Option<MappedFarmAccount> = None;
            let mut first_ent: Option<String> = None;
            let mut first_qty: Option<Decimal> = None;
            let mut first_unit: Option<String> = None;

            for r in rows {
                let acct = resolve_acct(&r.account_raw, r.account_name_raw.as_deref());
                if first_acct.is_none() {
                    first_acct = Some(acct.clone());
                }
                let dims = build_pcmars_dims(r, &acct);
                if let Some(ref ent) = r.enterprise {
                    enterprises_set.insert(ent.clone());
                    if first_ent.is_none() {
                        first_ent = Some(ent.clone());
                    }
                }
                if let Some(q) = r.quantity {
                    physical_quantity_rows += 1;
                    if first_qty.is_none() {
                        first_qty = Some(q);
                        first_unit = r.unit.clone();
                    }
                }
                if let Some(ref hint) = acct.tax_line_hint {
                    let signed_hint_amt = match acct.account_type {
                        AccountType::Revenue => r.credit - r.debit,
                        AccountType::Expense => r.debit - r.credit,
                        _ => Decimal::ZERO,
                    };
                    if !signed_hint_amt.is_zero() {
                        *schedule_f_totals.entry(hint.clone()).or_insert(Decimal::ZERO) +=
                            signed_hint_amt;
                    }
                }
                sum_dr += r.debit;
                sum_cr += r.credit;
                let mut jl = if r.debit > Decimal::ZERO {
                    JournalLine::debit(
                        AccountCode::new(&acct.code),
                        r.debit,
                        ccy,
                        r.description.clone(),
                    )
                } else {
                    JournalLine::credit(
                        AccountCode::new(&acct.code),
                        r.credit,
                        ccy,
                        r.description.clone(),
                    )
                };
                if !dims.is_empty() {
                    jl = jl.with_dimensions(dims);
                }
                jl_vec.push(jl);
            }

            if sum_dr != sum_cr {
                errors.push(format!(
                    "PcMars entry '{}' ({date}) is out of balance: debits {} != credits {}",
                    ref_str,
                    fmt_2(sum_dr),
                    fmt_2(sum_cr)
                ));
                continue;
            }

            let je_id = deterministic_pcmars_je_id(
                options.company.as_str(),
                *date,
                ref_str,
                rows[0].row_no,
                sum_dr,
            );
            let entry = JournalEntry {
                id: je_id.clone(),
                company: options.company.clone(),
                posting_date: *date,
                document_date: *date,
                period: FiscalPeriod::from_date(*date),
                reference: format!("PCMARS:{ref_str}"),
                source_event_id: None,
                reverses_entry_id: None,
                lines: jl_vec,
                posted_by: options.actor_id.clone(),
            };
            if let Err(e) = entry.validate_balanced() {
                errors.push(format!("PcMars entry '{}' validation failed: {e}", ref_str));
                continue;
            }
            let fa = first_acct.unwrap_or_else(|| cash_default_acct.clone());
            preview_entries.push(PcMarsPreviewEntry {
                already_posted: existing_je_ids.contains(&je_id),
                bank_change: bank_change(&entry, &cash_default_acct.code),
                entry_id: je_id,
                date: *date,
                reference: ref_str.clone(),
                description: rows[0].description.clone(),
                account_code: fa.code,
                account_name: fa.name,
                schedule_f_line: fa.tax_line_hint,
                enterprise: first_ent,
                quantity: first_qty,
                unit: first_unit,
                total_debit: sum_dr,
                total_credit: sum_cr,
            });
            staged_journals.push(entry);
        }

        // 2. Build balanced double-entry journals for single-entry PcMars rows (offsetting against Cash/Bank).
        for r in single_rows {
            let acct = resolve_acct(&r.account_raw, r.account_name_raw.as_deref());
            let offset_acct = match r.bank_account_raw.as_deref() {
                Some(b) => resolve_acct(b, None),
                None => cash_default_acct.clone(),
            };

            if acct.code == offset_acct.code {
                warnings.push(format!(
                    "Row {}: account '{}' matches cash offset '{}'; skipped self-offsetting line",
                    r.row_no, acct.code, offset_acct.code
                ));
                rows_skipped += 1;
                continue;
            }

            // Determine (debit_acct, credit_acct, abs_amt, is_cash_inflow)
            let (acct_is_debit, abs_amt) = if let Some(amt) = r.amount {
                let abs_val = amt.abs();
                let explicit_type = r
                    .tx_type
                    .as_deref()
                    .map(|s| s.trim().to_ascii_lowercase());
                let is_outflow = match explicit_type.as_deref() {
                    Some(t)
                        if t.contains("expense")
                            || t.contains("check")
                            || t.contains("payment")
                            || t.contains("outflow")
                            || t.contains("purchase")
                            || t.contains("draw") =>
                    {
                        amt >= Decimal::ZERO
                    }
                    Some(t)
                        if t.contains("income")
                            || t.contains("receipt")
                            || t.contains("deposit")
                            || t.contains("sale")
                            || t.contains("inflow")
                            || t.contains("revenue") =>
                    {
                        amt < Decimal::ZERO
                    }
                    _ if has_negative_amounts => amt < Decimal::ZERO,
                    _ => !matches!(
                        acct.account_type,
                        AccountType::Revenue | AccountType::Liability
                    ),
                };
                (is_outflow, abs_val)
            } else if r.debit > Decimal::ZERO {
                (true, r.debit)
            } else {
                (false, r.credit)
            };

            if abs_amt <= Decimal::ZERO {
                rows_skipped += 1;
                continue;
            }

            if let Some(ref ent) = r.enterprise {
                enterprises_set.insert(ent.clone());
            }
            if r.quantity.is_some() {
                physical_quantity_rows += 1;
            }

            let dims = build_pcmars_dims(r, &acct);
            if let Some(ref hint) = acct.tax_line_hint {
                let signed_hint_amt = match acct.account_type {
                    AccountType::Revenue => {
                        if acct_is_debit {
                            -abs_amt
                        } else {
                            abs_amt
                        }
                    }
                    AccountType::Expense => {
                        if acct_is_debit {
                            abs_amt
                        } else {
                            -abs_amt
                        }
                    }
                    _ => Decimal::ZERO,
                };
                if !signed_hint_amt.is_zero() {
                    *schedule_f_totals.entry(hint.clone()).or_insert(Decimal::ZERO) +=
                        signed_hint_amt;
                }
            }

            let mut primary_line = if acct_is_debit {
                JournalLine::debit(
                    AccountCode::new(&acct.code),
                    abs_amt,
                    ccy,
                    r.description.clone(),
                )
            } else {
                JournalLine::credit(
                    AccountCode::new(&acct.code),
                    abs_amt,
                    ccy,
                    r.description.clone(),
                )
            };
            if !dims.is_empty() {
                primary_line = primary_line.with_dimensions(dims);
            }

            let offset_line = if acct_is_debit {
                JournalLine::credit(
                    AccountCode::new(&offset_acct.code),
                    abs_amt,
                    ccy,
                    r.description.clone(),
                )
            } else {
                JournalLine::debit(
                    AccountCode::new(&offset_acct.code),
                    abs_amt,
                    ccy,
                    r.description.clone(),
                )
            };

            let ref_label = if r.reference.is_empty() {
                format!("ROW-{}", r.row_no)
            } else {
                r.reference.clone()
            };
            let je_id = deterministic_pcmars_je_id(
                options.company.as_str(),
                r.date,
                &ref_label,
                r.row_no,
                abs_amt,
            );
            let entry = JournalEntry {
                id: je_id.clone(),
                company: options.company.clone(),
                posting_date: r.date,
                document_date: r.date,
                period: FiscalPeriod::from_date(r.date),
                reference: format!("PCMARS:{}", r.reference),
                source_event_id: None,
                reverses_entry_id: None,
                lines: if acct_is_debit {
                    vec![primary_line, offset_line]
                } else {
                    vec![offset_line, primary_line]
                },
                posted_by: options.actor_id.clone(),
            };
            if let Err(e) = entry.validate_balanced() {
                errors.push(format!("Row {}: journal validation error: {e}", r.row_no));
                continue;
            }

            preview_entries.push(PcMarsPreviewEntry {
                already_posted: existing_je_ids.contains(&je_id),
                bank_change: bank_change(&entry, &offset_acct.code),
                entry_id: je_id,
                date: r.date,
                reference: r.reference.clone(),
                description: r.description.clone(),
                account_code: acct.code.clone(),
                account_name: acct.name.clone(),
                schedule_f_line: acct.tax_line_hint.clone(),
                enterprise: r.enterprise.clone(),
                quantity: r.quantity,
                unit: r.unit.clone(),
                total_debit: abs_amt,
                total_credit: abs_amt,
            });
            staged_journals.push(entry);
        }

        // 3. Compute aggregate Trial Balance tie-out (`DR == CR` to `$0.00`).
        let mut total_debits = Decimal::ZERO;
        let mut total_credits = Decimal::ZERO;
        let mut per_acct_dr: BTreeMap<String, Decimal> = BTreeMap::new();
        let mut per_acct_cr: BTreeMap<String, Decimal> = BTreeMap::new();
        let mut journal_lines_count = 0usize;

        for je in &staged_journals {
            for l in &je.lines {
                journal_lines_count += 1;
                total_debits += l.functional_debit;
                total_credits += l.functional_credit;
                *per_acct_dr
                    .entry(l.account.as_str().to_string())
                    .or_insert(Decimal::ZERO) += l.functional_debit;
                *per_acct_cr
                    .entry(l.account.as_str().to_string())
                    .or_insert(Decimal::ZERO) += l.functional_credit;
            }
        }
        total_debits = round_money(total_debits, ccy);
        total_credits = round_money(total_credits, ccy);
        let variance = (total_debits - total_credits).abs();
        let balanced = variance.is_zero() && !staged_journals.is_empty() && errors.is_empty();

        let mut tied_out_to_source = balanced;
        let mut tb_lines = Vec::new();
        let all_used_codes: BTreeSet<String> = per_acct_dr
            .keys()
            .chain(per_acct_cr.keys())
            .cloned()
            .collect();

        for code in all_used_codes {
            let dr = round_money(per_acct_dr.get(&code).copied().unwrap_or(Decimal::ZERO), ccy);
            let cr = round_money(per_acct_cr.get(&code).copied().unwrap_or(Decimal::ZERO), ccy);
            let net = round_money(dr - cr, ccy);
            let acct_info = mapped_accounts
                .get(&code)
                .or_else(|| existing_by_code.get(&code));
            let name = acct_info
                .map(|a| a.name.clone())
                .unwrap_or_else(|| code.clone());
            let acct_type = acct_info
                .map(|a| a.account_type)
                .unwrap_or(AccountType::Expense);

            let expected_net = options.expected_tb.as_ref().and_then(|exp| {
                exp.account_net_balances
                    .get(&code)
                    .or_else(|| exp.account_net_balances.get(&name))
                    .copied()
            });
            let acct_var = expected_net
                .map(|exp| round_money((net - exp).abs(), ccy))
                .unwrap_or(Decimal::ZERO);
            if !acct_var.is_zero() {
                tied_out_to_source = false;
                errors.push(format!(
                    "Account '{code}' ({name}) tie-out variance {}: computed net {} vs expected {}",
                    fmt_2(acct_var),
                    fmt_2(net),
                    fmt_2(expected_net.unwrap_or(Decimal::ZERO))
                ));
            }
            tb_lines.push(AccountTieOutLine {
                account_code: code,
                account_name: name,
                account_type: acct_type,
                total_debits: dr,
                total_credits: cr,
                net_debit_minus_credit: net,
                source_expected_net: expected_net,
                variance: acct_var,
            });
        }

        if let Some(ref exp) = options.expected_tb {
            if let Some(exp_dr) = exp.total_debits
                && round_money(exp_dr, ccy) != total_debits
            {
                tied_out_to_source = false;
                errors.push(format!(
                    "Total Debits tie-out mismatch: computed {} vs expected {}",
                    fmt_2(total_debits),
                    fmt_2(exp_dr)
                ));
            }
            if let Some(exp_cr) = exp.total_credits
                && round_money(exp_cr, ccy) != total_credits
            {
                tied_out_to_source = false;
                errors.push(format!(
                    "Total Credits tie-out mismatch: computed {} vs expected {}",
                    fmt_2(total_credits),
                    fmt_2(exp_cr)
                ));
            }
        }

        let schedule_f_summary: BTreeMap<String, String> = schedule_f_totals
            .into_iter()
            .filter(|(_, v)| !v.is_zero())
            .map(|(k, v)| (k, fmt_2(v)))
            .collect();

        let mut report = PcMarsImportReport {
            source_format: "pcmars_csv".to_string(),
            company: options.company.clone(),
            commit_requested: options.commit,
            committed: false,
            rows_parsed: parsed_rows.len(),
            rows_skipped,
            accounts_mapped: mapped_accounts.len(),
            enterprises_discovered: enterprises_set.into_iter().collect(),
            physical_quantity_rows,
            transactions: staged_journals.len(),
            journal_lines: journal_lines_count,
            trial_balance_debits: total_debits,
            trial_balance_credits: total_credits,
            trial_balance_variance: variance,
            balanced,
            tied_out_to_source,
            accounts_persisted: 0,
            journals_persisted: 0,
            schedule_f_summary,
            trial_balance_lines: tb_lines,
            preview_entries,
            warnings,
            errors,
        };

        // Fail closed: NEVER persist a single record unless commit == true AND tie-out is $0.00!
        if !options.commit
            || !report.balanced
            || !report.tied_out_to_source
            || !report.errors.is_empty()
        {
            return Ok(report);
        }

        // 4. Persist any newly mapped farm accounts into MasterStore atomically.
        let accounts_persisted = db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            let mut count = 0usize;
            for acct in mapped_accounts.values() {
                if existing_by_code.contains_key(&acct.code) {
                    continue;
                }
                let input = UpsertAccountInput {
                    code: AccountCode::new(&acct.code),
                    company: options.company.clone(),
                    name: acct.name.clone(),
                    account_type: acct.account_type,
                    parent_code: None,
                    role: Some(acct.role.clone()),
                    tax_line_hint: acct.tax_line_hint.clone(),
                    is_control: acct.is_control,
                    is_active: true,
                };
                MasterStore::upsert_account(tx, &input)?;
                count += 1;
            }
            Ok(count)
        })?;

        // 5. Append balanced JournalEntry events atomically (idempotent via deterministic EventId).
        let mut envelopes = Vec::new();
        for je in &staged_journals {
            if existing_je_ids.contains(&je.id) {
                continue;
            }
            je.validate_balanced()?;
            let mut ev = EventEnvelope::new(
                options.company.clone(),
                None,
                &options.actor_id,
                PCMARS_WRITER_ID,
                "journal",
                je.id.clone(),
                "journal.posted",
                serde_json::to_value(je)?,
            );
            ev.id = deterministic_event_id("pcmars-journal", options.company.as_str(), &je.id);
            ev.occurred_at = Utc.from_utc_datetime(
                &je.posting_date
                    .and_hms_opt(12, 0, 0)
                    .expect("noon is valid time"),
            );
            envelopes.push(ev);
        }

        let journals_persisted = if envelopes.is_empty() {
            0
        } else {
            db.append(&envelopes)?.len()
        };

        report.committed = true;
        report.accounts_persisted = accounts_persisted;
        report.journals_persisted = journals_persisted;
        Ok(report)
    }
}

fn bank_change(entry: &JournalEntry, account: &str) -> Option<Decimal> {
    entry.lines.iter()
        .filter(|line| line.account.as_str() == account)
        .map(|line| line.functional_debit - line.functional_credit)
        .reduce(|sum, amount| sum + amount)
}

fn build_pcmars_dims(r: &ParsedPcMarsRow, acct: &MappedFarmAccount) -> DimensionTags {
    let mut dims = DimensionTags::new().with_custom("import_source", "pcmars");
    if let Some(ref ent) = r.enterprise {
        dims = dims.with_enterprise(ent.clone());
    }
    if let Some(ref ft) = r.field_tract {
        dims = dims.with_field_tract(ft.clone());
    }
    if let Some(ref hint) = acct.tax_line_hint {
        dims = dims.with_tax_line_hint(hint.clone());
    }
    if let Some(ref p) = r.payee {
        dims = dims.with_custom("payee", p.clone());
    }
    if let Some(q) = r.quantity {
        dims = dims.with_custom("quantity", q.normalize().to_string());
    }
    if let Some(ref u) = r.unit {
        dims = dims.with_custom("unit", u.clone());
    }
    dims
}

fn resolve_pcmars_account(
    raw_code_or_name: &str,
    name_hint: Option<&str>,
    existing_by_code: &BTreeMap<String, MappedFarmAccount>,
    existing_by_name: &BTreeMap<String, String>,
) -> MappedFarmAccount {
    let raw_trim = raw_code_or_name.trim();

    // Split PcMars combined labels like `"4010 - Corn Sales"` or `"0100: Corn Sales"`.
    let (maybe_code, label_part) = if let Some((left, right)) = raw_trim
        .split_once(" - ")
        .or_else(|| raw_trim.split_once(": "))
        .or_else(|| raw_trim.split_once(" – "))
    {
        let l = left.trim();
        let r = right.trim();
        if !l.is_empty() && l.chars().all(|c| c.is_ascii_digit()) {
            (Some(l), if !r.is_empty() { r } else { l })
        } else {
            (None, raw_trim)
        }
    } else if !raw_trim.is_empty() && raw_trim.chars().all(|c| c.is_ascii_digit()) {
        (Some(raw_trim), name_hint.unwrap_or(raw_trim))
    } else {
        (None, name_hint.unwrap_or(raw_trim))
    };

    // 1. Exact code match in existing tenant COA.
    if let Some(code) = maybe_code
        && let Some(found) = existing_by_code.get(code)
    {
        return found.clone();
    }

    // 2. Exact name match in existing tenant COA.
    let norm_label = normalize_text_key(label_part);
    if let Some(code) = existing_by_name.get(&norm_label)
        && let Some(found) = existing_by_code.get(code)
    {
        return found.clone();
    }
    if let Some(hint) = name_hint {
        let norm_hint = normalize_text_key(hint);
        if let Some(code) = existing_by_name.get(&norm_hint)
            && let Some(found) = existing_by_code.get(code)
        {
            return found.clone();
        }
    }

    // 3. Semantic Schedule F farm category mapping (reusing tenant code if that Schedule F code exists!).
    let combined = format!(
        "{} {}",
        label_part.to_ascii_lowercase(),
        name_hint.unwrap_or("").to_ascii_lowercase()
    );

    let has_word = |needle: &str| -> bool {
        combined
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|tok| tok == needle)
    };

    // Keyword classification resolves ONLY to a canonical `ag_farm` GL code; all account names,
    // types, semantic roles, and IRS Schedule F / Form 4797 line hints come exclusively from the
    // tenant's live `master_accounts` or `bomcad_master::ag_farm_template_account(code)`.
    let canonical_code: Option<&'static str> =
        if combined.contains("checking") || combined.contains("bank") || (combined.contains("cash") && !combined.contains("cash rent")) {
            Some("1100")
        } else if combined.contains("saving") {
            Some("1110")
        } else if (combined.contains("credit card") || combined.contains("visa") || combined.contains("mastercard"))
            && !combined.contains("interest")
        {
            Some("2050")
        } else if (combined.contains("line of credit") || combined.contains("operating loc") || has_word("loc"))
            && !combined.contains("interest")
        {
            Some("2510")
        } else if ((combined.contains("loan") && !has_word("ccc")) || combined.contains("note payable") || combined.contains("mortgage payable"))
            && !combined.contains("interest")
        {
            Some("2500")
        } else if (combined.contains("equipment")
            || combined.contains("tractor")
            || combined.contains("combine")
            || combined.contains("machinery"))
            && !combined.contains("rent")
            && !combined.contains("lease")
            && !combined.contains("repair")
            && !combined.contains("hire")
            && !combined.contains("maint")
            && !combined.contains("parts")
            && !combined.contains("fuel")
            && !combined.contains("depreciation")
            && !combined.contains("insurance")
            && !combined.contains("interest")
        {
            Some("1500")
        } else if combined.contains("owner draw") || combined.contains("owner's draw") || combined.contains("family living") || combined.contains("personal draw") {
            Some("3300")
        } else if combined.contains("opening balance") || combined.contains("equity") {
            Some("3000")
        } else if combined.contains("breeding")
            && (combined.contains("sale") || combined.contains("sold") || combined.contains("disposal"))
            && !combined.contains("vet")
            && !combined.contains("medicine")
        {
            Some("4900")
        } else if (combined.contains("corn")
            || combined.contains("soybean")
            || combined.contains("bean")
            || combined.contains("wheat")
            || combined.contains("oats")
            || combined.contains("alfalfa")
            || combined.contains("barley")
            || combined.contains("sorghum")
            || combined.contains("milo")
            || combined.contains("grain sale")
            || combined.contains("crop sale")
            || combined.contains("grain income")
            || combined.contains("crop income")
            || (has_word("hay") && (combined.contains("sale") || combined.contains("income") || combined.contains("revenue"))))
            && (combined.contains("sale")
                || combined.contains("grain")
                || combined.contains("crop")
                || combined.contains("income")
                || combined.contains("revenue")
                || combined.contains("bushel")
                || matches!(combined.trim(), "corn" | "soybeans" | "soybean" | "wheat" | "oats" | "alfalfa"))
            && !combined.contains("seed")
            && !combined.contains("dry")
            && !combined.contains("stor")
            && !combined.contains("fert")
            && !combined.contains("chem")
            && !combined.contains("insur")
            && !combined.contains("checkoff")
            && !combined.contains("freight")
            && !combined.contains("haul")
            && !combined.contains("rent")
            && !combined.contains("lease")
            && !combined.contains("feed")
        {
            Some("4120")
        } else if (combined.contains("cattle")
            || combined.contains("livestock")
            || combined.contains("calf")
            || combined.contains("calves")
            || combined.contains("steer")
            || combined.contains("heifer")
            || combined.contains("hog")
            || combined.contains("swine")
            || combined.contains("feeder"))
            && !combined.contains("rent")
            && !combined.contains("lease")
            && !combined.contains("pasture")
        {
            if combined.contains("veterin") || has_word("vet") || combined.contains("medicine") || combined.contains("vaccine") {
                Some("6310")
            } else if combined.contains("feed") || has_word("hay") || combined.contains("mineral") || combined.contains("silage") {
                Some("6160")
            } else if (combined.contains("resale") && (combined.contains("cost") || combined.contains("purchase") || combined.contains("bought")) && !combined.contains("sale"))
                || (combined.contains("purchase") && !combined.contains("sale"))
            {
                Some("5000")
            } else if combined.contains("resale") {
                Some("4110")
            } else {
                Some("4125")
            }
        } else if combined.contains("patronage") || combined.contains("1099-patr") || combined.contains("coop dist") || combined.contains("cooperative dist") {
            Some("4130")
        } else if combined.contains("usda")
            || has_word("fsa")
            || has_word("arc")
            || has_word("plc")
            || has_word("crp")
            || has_word("ldp")
            || combined.contains("program payment")
            || combined.contains("ag program")
        {
            Some("4140")
        } else if has_word("ccc") {
            Some("4150")
        } else if combined.contains("crop insurance")
            && (combined.contains("proceed")
                || combined.contains("indemnity")
                || combined.contains("payout")
                || combined.contains("disaster")
                || combined.contains("claim")
                || combined.contains("income"))
        {
            Some("4160")
        } else if combined.contains("custom hire") && (combined.contains("income") || combined.contains("revenue")) {
            Some("4170")
        } else if (combined.contains("car & truck")
            || combined.contains("car and truck")
            || combined.contains("truck expense")
            || combined.contains("vehicle expense")
            || combined.contains("auto expense"))
            && !combined.contains("rent")
            && !combined.contains("repair")
            && !combined.contains("fuel")
        {
            Some("6100")
        } else if combined.contains("chemical") || combined.contains("herbicide") || combined.contains("pesticide") || combined.contains("fungicide") || combined.contains("insecticide") || combined.contains("spray") {
            Some("6110")
        } else if combined.contains("conservation") {
            Some("6120")
        } else if combined.contains("custom hire") || combined.contains("machine hire") || combined.contains("combining") || combined.contains("contractor") {
            Some("6130")
        } else if combined.contains("depreciation") || combined.contains("sec 179") || combined.contains("section 179") {
            Some("6140")
        } else if combined.contains("employee benefit") || combined.contains("benefit program") || combined.contains("health insurance") {
            Some("6150")
        } else if combined.contains("feed") || has_word("hay") || combined.contains("mineral") || combined.contains("silage") {
            Some("6160")
        } else if combined.contains("fertilizer") || combined.contains("lime") || combined.contains("anhydrous") || combined.contains("nitrogen") || combined.contains("potash") || combined.contains("phosphate") || combined.contains("urea") {
            Some("6170")
        } else if combined.contains("freight") || combined.contains("trucking") || combined.contains("hauling") {
            Some("6180")
        } else if combined.contains("fuel") || combined.contains("diesel") || combined.contains("gasoline") || has_word("oil") || combined.contains("propane") {
            Some("6190")
        } else if combined.contains("insurance") {
            Some("6200")
        } else if combined.contains("mortgage") && combined.contains("interest") {
            Some("6210")
        } else if combined.contains("interest") {
            Some("6215")
        } else if combined.contains("labor") || combined.contains("wage") || combined.contains("payroll") {
            Some("6220")
        } else if combined.contains("pension") || combined.contains("profit-sharing") || combined.contains("profit sharing") || combined.contains("401k") || combined.contains("sep ira") {
            Some("6230")
        } else if combined.contains("rent") || combined.contains("lease") || combined.contains("pasture") {
            if combined.contains("machine") || combined.contains("equip") || combined.contains("vehicle") || combined.contains("tractor") || combined.contains("combine") {
                Some("6240")
            } else {
                Some("6245")
            }
        } else if combined.contains("repair") || combined.contains("maint") || combined.contains("parts") || combined.contains("weld") {
            Some("6250")
        } else if combined.contains("seed") || combined.contains("plant") {
            Some("6260")
        } else if combined.contains("storage") || combined.contains("warehous") {
            Some("6270")
        } else if combined.contains("suppl") || combined.contains("twine") || combined.contains("fence") || combined.contains("fencing") || combined.contains("shop") {
            Some("6280")
        } else if combined.contains("tax") {
            Some("6290")
        } else if combined.contains("utilit") || combined.contains("electric") || combined.contains("water") || combined.contains("irrigation") {
            Some("6300")
        } else if combined.contains("veterin") || has_word("vet") || combined.contains("breeding") || combined.contains("medicine") || combined.contains("vaccine") {
            Some("6310")
        } else if combined.contains("checkoff") {
            Some("6320")
        } else if combined.contains("drying") || combined.contains("conditioning") {
            Some("6325")
        } else if combined.contains("income") || combined.contains("sale") || combined.contains("revenue") {
            Some("4180")
        } else {
            None
        };

    if let Some(canon_code) = canonical_code {
        if let Some(existing) = existing_by_code.get(canon_code) {
            return existing.clone();
        }
        if let Some(tmpl) = ag_farm_template_account(canon_code) {
            return MappedFarmAccount {
                code: tmpl.code.to_string(),
                name: tmpl.name.to_string(),
                account_type: tmpl.account_type,
                role: tmpl
                    .role
                    .unwrap_or_else(|| default_role_for_type(tmpl.account_type))
                    .to_string(),
                tax_line_hint: tmpl.tax_line_hint.map(ToOwned::to_owned),
                is_control: tmpl.is_control,
            };
        }
    }

    // 4. Fallback for explicit 4-digit numeric codes or uncategorized custom farm categories.
    if let Some(code) = maybe_code {
        if let Some(tmpl) = ag_farm_template_account(code) {
            return MappedFarmAccount {
                code: tmpl.code.to_string(),
                name: if label_part.is_empty() {
                    tmpl.name.to_string()
                } else {
                    label_part.to_string()
                },
                account_type: tmpl.account_type,
                role: tmpl
                    .role
                    .unwrap_or_else(|| default_role_for_type(tmpl.account_type))
                    .to_string(),
                tax_line_hint: ag_farm_schedule_f_line_hint(code).map(ToOwned::to_owned),
                is_control: tmpl.is_control,
            };
        }
        let (acct_type, role, default_hint) = match code.chars().next() {
            Some('1') => (AccountType::Asset, "other", None),
            Some('2') => (AccountType::Liability, "other", None),
            Some('3') => (AccountType::Equity, "equity", None),
            Some('4') => (AccountType::Revenue, "revenue", Some("Schedule F Line 8")),
            _ => (AccountType::Expense, "expense", Some("Schedule F Line 32")),
        };
        let hint = ag_farm_schedule_f_line_hint(code).or(default_hint);
        return MappedFarmAccount {
            code: code.to_string(),
            name: if label_part.is_empty() {
                format!("PcMars Account {code}")
            } else {
                label_part.to_string()
            },
            account_type: acct_type,
            role: role.to_string(),
            tax_line_hint: hint.map(ToOwned::to_owned),
            is_control: false,
        };
    }

    // Default custom Schedule F Line 32 Other Farm Expense (reusing live 6329 or SSOT template 6329).
    if let Some(existing) = existing_by_code.get("6329") {
        return existing.clone();
    }
    if let Some(tmpl) = ag_farm_template_account("6329") {
        return MappedFarmAccount {
            code: tmpl.code.to_string(),
            name: tmpl.name.to_string(),
            account_type: tmpl.account_type,
            role: tmpl.role.unwrap_or("expense").to_string(),
            tax_line_hint: tmpl.tax_line_hint.map(ToOwned::to_owned),
            is_control: tmpl.is_control,
        };
    }
    MappedFarmAccount {
        code: "6329".to_string(),
        name: "Other Farm Expenses".to_string(),
        account_type: AccountType::Expense,
        role: "expense".to_string(),
        tax_line_hint: ag_farm_schedule_f_line_hint("6329")
            .or(Some("Schedule F Line 32"))
            .map(ToOwned::to_owned),
        is_control: false,
    }
}

fn default_role_for_type(t: AccountType) -> &'static str {
    match t {
        AccountType::Asset => "other",
        AccountType::ContraAsset => "contra_asset",
        AccountType::Liability => "other",
        AccountType::Clearing => "receipt_clearing",
        AccountType::Equity => "equity",
        AccountType::Revenue => "revenue",
        AccountType::Expense => "expense",
    }
}

fn normalize_header(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('\u{feff}')
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

fn normalize_text_key(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_pcmars_date(raw: &str) -> Option<NaiveDate> {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return None;
    }
    let date_part = trimmed.split(['T', ' ']).next().unwrap_or(trimmed).trim();
    for sep in ['-', '/'] {
        let parts: Vec<&str> = date_part.split(sep).collect();
        if parts.len() == 3
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        {
            let fmt = if parts[0].len() == 4 {
                if sep == '-' { "%Y-%m-%d" } else { "%Y/%m/%d" }
            } else if parts[2].len() == 4 {
                if sep == '-' { "%m-%d-%Y" } else { "%m/%d/%Y" }
            } else if parts[2].len() == 2 {
                if sep == '-' { "%m-%d-%y" } else { "%m/%d/%y" }
            } else {
                continue;
            };
            if let Ok(d) = NaiveDate::parse_from_str(date_part, fmt) {
                return Some(d);
            }
        }
    }
    None
}

fn parse_pcmars_decimal(raw: &str) -> ErpResult<Decimal> {
    let mut s = raw.trim().trim_matches('"').trim().to_string();
    if s.is_empty() {
        return Ok(Decimal::ZERO);
    }
    let mut neg = false;
    if s.starts_with('(') && s.ends_with(')') && s.len() >= 2 {
        neg = true;
        s = s[1..s.len() - 1].trim().to_string();
    }
    if s.ends_with('-') {
        neg = !neg;
        s.pop();
        s = s.trim().to_string();
    }
    let cleaned = s
        .replace("USD", "")
        .replace("usd", "")
        .replace(['$', ',', ' ', '\u{00a0}'], "");
    let val = cleaned
        .parse::<Decimal>()
        .map_err(|e| ErpError::Validation(format!("invalid numeric value '{raw}': {e}")))?;
    Ok(if neg { -val.abs() } else { val })
}

fn round_money(amount: Decimal, ccy: Currency) -> Decimal {
    let r = amount.round_dp_with_strategy(ccy.minor_units(), RoundingStrategy::MidpointNearestEven);
    if r.is_zero() { Decimal::ZERO } else { r }
}

fn fmt_2(amount: Decimal) -> String {
    format!("{:.2}", round_money(amount, Currency::USD))
}

fn deterministic_pcmars_je_id(
    company: &str,
    date: NaiveDate,
    reference: &str,
    row_no: usize,
    amount: Decimal,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"pcmars:");
    hasher.update(company.as_bytes());
    hasher.update(b":");
    hasher.update(date.to_string().as_bytes());
    hasher.update(b":");
    hasher.update(reference.as_bytes());
    hasher.update(b":");
    hasher.update(row_no.to_string().as_bytes());
    hasher.update(b":");
    hasher.update(amount.to_string().as_bytes());
    let digest = hasher.finalize();
    let hex_prefix: String = digest[..6].iter().map(|b| format!("{b:02x}")).collect();
    format!("PCMARS-{}-{hex_prefix}", date.format("%Y%m%d"))
}

fn deterministic_event_id(namespace: &str, company: &str, key: &str) -> EventId {
    let mut hasher = Sha256::new();
    hasher.update(namespace.as_bytes());
    hasher.update(b":");
    hasher.update(company.as_bytes());
    hasher.update(b":");
    hasher.update(key.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    EventId::from_uuid(Uuid::from_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_master::BusinessProfile;

    #[test]
    fn preview_and_register_agree_on_check_numbers_deposits_and_repeated_imports() {
        let db = TenantDb::open_in_memory().unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::seed_coa_for_profile(tx, "US01", BusinessProfile::AgFarm)
        }).unwrap();
        let csv = "Date,Check Number,Payee,Account,Description,Amount,Enterprise,Bushels\n\
11/13/2025,211,West Branch Co-op,6190,Field diesel,-225.75,corn-2025,\n\
11/21/2025,DEP003,Bent Creek Elevator,4120,Grain sale,1200.00,corn-2025,300\n";
        let mut opts = PcMarsImportOptions::default();
        let preview = PcMarsImporter::import_csv(csv, &db, &opts).unwrap();
        assert_eq!((preview.transactions, preview.journals_persisted), (2, 0));
        let rows = &preview.preview_entries;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].reference, "211");
        assert_eq!(rows[0].bank_change, Some(Decimal::new(-22575, 2)));
        assert_eq!(rows[1].reference, "DEP003");
        assert_eq!(rows[1].bank_change, Some(Decimal::from(1200)));
        assert_eq!(rows[1].quantity, Some(Decimal::from(300)));
        assert!(rows.iter().all(|row| !row.already_posted));
        opts.commit = true;
        let saved = PcMarsImporter::import_csv(csv, &db, &opts).unwrap();
        assert_eq!(saved.journals_persisted, preview.transactions);
        assert_eq!(saved.preview_entries, preview.preview_entries);
        let journals = db.query(&EventFilter {
            company: Some(opts.company.clone()),
            event_type: Some("journal.posted".into()),
            ..Default::default()
        }).unwrap();
        assert_eq!(journals.len(), 2);
        for row in rows {
            let posted = journals.iter().find(|e| e.aggregate_id == row.entry_id).unwrap();
            assert_eq!(posted.payload["reference"], format!("PCMARS:{}", row.reference));
        }
        opts.commit = false;
        let repeated = PcMarsImporter::import_csv(csv, &db, &opts).unwrap();
        assert!(repeated.preview_entries.iter().all(|r| r.already_posted));

        let mut many = String::from("Date,Check Number,Account,Amount\n");
        for n in 0..56 {
            many.push_str(&format!("12/01/2025,00{n},6190,-12.25\n"));
        }
        let full = PcMarsImporter::import_csv(&many, &db, &opts).unwrap();
        assert_eq!(full.transactions, 56);
        assert_eq!(full.preview_entries.len(), 56);
        assert_eq!(full.preview_entries[55].reference, "0055");
    }

    #[test]
    fn pcmars_dry_run_and_commit_tie_out_and_preserve_physical_quantities() {
        let dir = tempfile::tempdir().unwrap();
        let db = TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::seed_coa_for_profile(tx, "CALLAHAN", BusinessProfile::AgFarm)?;
            Ok(())
        })
        .unwrap();

        let csv = "\
Date,Ref,Account,Description,Payee,Enterprise,Quantity,Unit,Amount
03/15/2026,CHK-2001,Seeds & Plants,Hybrid corn seed 80 bags,Pioneer Seed,Corn,80,bag,-24800.00
04/10/2026,CHK-2002,Gasoline Fuel & Oil,Off-road dyed diesel,York Co-op,Corn,1200,gal,-4200.00
10/22/2026,TKT-901,Corn Sales,Elevator scale ticket #901,Cargill Grain,Corn,10000,bu,46500.00
11/05/2026,SAL-14,Livestock Sales,Cull cows sold at barn,York Livestock Auction,Cattle,14,head,21000.00
";

        // Step 1: Dry-run (`commit: false`) -> balanced $0.00 tie-out, 0 DB writes!
        let dry = PcMarsImporter::import_csv(
            csv,
            &db,
            &PcMarsImportOptions {
                company: CompanyCode::new("CALLAHAN"),
                currency: Currency::USD,
                commit: false,
                actor_id: "tom.callahan".into(),
                default_cash_account: "1100".into(),
                expected_tb: None,
            },
        )
        .unwrap();
        assert!(!dry.committed);
        assert!(dry.balanced);
        assert!(dry.tied_out_to_source);
        assert_eq!(dry.rows_parsed, 4);
        assert_eq!(dry.transactions, 4);
        assert_eq!(dry.physical_quantity_rows, 4);
        assert_eq!(dry.trial_balance_debits, dry.trial_balance_credits);
        assert_eq!(dry.trial_balance_variance, Decimal::ZERO);
        assert_eq!(dry.journals_persisted, 0);
        assert!(dry.enterprises_discovered.contains(&"Corn".to_string()));
        assert!(dry.enterprises_discovered.contains(&"Cattle".to_string()));

        // Step 2: Commit (`commit: true`) -> persists 4 balanced journals cleanly!
        let committed = PcMarsImporter::import_csv(
            csv,
            &db,
            &PcMarsImportOptions {
                company: CompanyCode::new("CALLAHAN"),
                currency: Currency::USD,
                commit: true,
                actor_id: "tom.callahan".into(),
                default_cash_account: "1100".into(),
                expected_tb: None,
            },
        )
        .unwrap();
        assert!(committed.committed);
        assert_eq!(committed.journals_persisted, 4);

        // Step 3: Re-importing is strictly idempotent (0 duplicate journals)!
        let replay = PcMarsImporter::import_csv(
            csv,
            &db,
            &PcMarsImportOptions {
                company: CompanyCode::new("CALLAHAN"),
                currency: Currency::USD,
                commit: true,
                actor_id: "tom.callahan".into(),
                default_cash_account: "1100".into(),
                expected_tb: None,
            },
        )
        .unwrap();
        assert!(replay.committed);
        assert_eq!(replay.journals_persisted, 0);
    }

    #[test]
    fn pcmars_unbalanced_double_entry_fails_closed_with_zero_commits() {
        let dir = tempfile::tempdir().unwrap();
        let db = TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap();
        let bad_csv = "\
Date,Ref,Account,Description,Debit,Credit
2026-06-01,JE-BAD,6150,Seed purchase,1000.00,
2026-06-01,JE-BAD,1100,Checking outflow,,900.00
";
        let res = PcMarsImporter::import_csv(
            bad_csv,
            &db,
            &PcMarsImportOptions {
                company: CompanyCode::new("CALLAHAN"),
                currency: Currency::USD,
                commit: true,
                actor_id: "tom".into(),
                default_cash_account: "1100".into(),
                expected_tb: None,
            },
        )
        .unwrap();
        assert!(!res.committed);
        assert!(!res.balanced);
        assert!(!res.errors.is_empty());
        assert_eq!(res.journals_persisted, 0);
    }

    #[test]
    fn pcmars_schedule_f_accounts_match_ag_farm_template_with_zero_swaps() {
        let dir = tempfile::tempdir().unwrap();
        let db = TenantDb::open(&dir.path().join("workspace.sqlite")).unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::seed_coa_for_profile(tx, "CALLAHAN", BusinessProfile::AgFarm)?;
            Ok(())
        })
        .unwrap();

        let csv = "\
Date,Ref,Account,Description,Payee,Enterprise,Amount
03/01/2026,R-SEED,Seed,Hybrid corn seed,Pioneer Seed,Corn,-12400.00
03/05/2026,R-FERT,Fertilizer,Anhydrous ammonia & lime,Central Co-op,Corn,-9800.00
03/10/2026,R-FEED,Cattle Feed,Winter supplement & silage,Midwest Feed,Cattle,-4600.00
03/15/2026,R-PAST,Pasture Rent,Cash rent south pasture,E. Miller,Cattle,-3200.00
03/18/2026,R-MACH,Machinery Rent,Planter lease,Ag Equip Rental,Corn,-1800.00
03/20/2026,R-TAX,Farm Taxes,County real estate property tax,York County,,-5100.00
03/25/2026,R-VET,Vet & Medicine,Spring herd vaccinations,Prairie Vet Clinic,Cattle,-1150.00
03/28/2026,R-SUPP,Fencing Supplies,Barbed wire & posts,Farm & Fleet,Cattle,-875.00
04/01/2026,R-UTIL,Electric Utility,Irrigation & barn power,OPPD,Corn,-640.00
04/05/2026,R-FUEL,Diesel Fuel,Dyed off-road diesel,York Co-op,Corn,-2950.00
04/10/2026,R-EMP,Employee Benefits,Crew health plan,Farm Bureau,Corn,-750.00
04/15/2026,R-FRT,Freight & Trucking,Grain hauling to elevator,Plains Trucking,Corn,-920.00
04/20/2026,R-STOR,Grain Storage,Elevator storage fee,Cargill Grain,Corn,-410.00
04/22/2026,R-DRY,Grain Drying,Corn drying charges,Cargill Grain,Corn,-630.00
04/24/2026,R-CHK,Commodity Checkoff,Corn checkoff assessment,NE Corn Board,Corn,-185.00
04/28/2026,R-MISC,Farm Office Dues,Ag association dues,County Farm Bureau,Corn,-225.00
05/01/2026,R-OLI,Operating Loan Interest,Spring operating line interest,Farm Credit Services,Corn,-1450.00
05/03/2026,R-FLI,Farm Loan Interest,Machinery term note interest,First National Bank,Corn,-1120.00
05/05/2026,R-LOCI,LOC Interest,Revolving LOC monthly interest,Farm Credit Services,Corn,-680.00
05/10/2026,R-EINS,Equipment Insurance,Tractor & combine casualty policy,Farm Bureau Insurance,Corn,-1680.00
05/15/2026,R-MDEP,Machinery Depreciation,Annual combine & planter MACRS,Internal Schedule,Corn,-8400.00
10/15/2026,R-GRN,Grain Sales,Elevator scale ticket #101,Cargill Grain,Corn,48000.00
10/20/2026,R-LIV,Livestock Sales,Raised feeder steers,York Auction,Cattle,19500.00
10/25/2026,R-PATR,Patronage Dividend,Annual co-op distribution,York Co-op,Corn,2400.00
10/28/2026,R-ARC,USDA ARC Payment,USDA ARC-CO payment,USDA FSA,Corn,3100.00
10/30/2026,R-CHI,Custom Hire Income,Custom combining for neighbor,B. Jensen,Corn,1600.00
";

        let report = PcMarsImporter::import_csv(
            csv,
            &db,
            &PcMarsImportOptions {
                company: CompanyCode::new("CALLAHAN"),
                currency: Currency::USD,
                commit: true,
                actor_id: "jerry".into(),
                default_cash_account: "1100".into(),
                expected_tb: None,
            },
        )
        .unwrap();

        assert!(report.committed, "errors={:?}", report.errors);
        assert!(report.balanced);
        assert_eq!(report.rows_parsed, 26);
        assert_eq!(report.journals_persisted, 26);

        let expected: &[(&str, &str, &str)] = &[
            ("R-SEED", "6260", "Schedule F Line 26"),
            ("R-FERT", "6170", "Schedule F Line 17"),
            ("R-FEED", "6160", "Schedule F Line 16"),
            ("R-PAST", "6245", "Schedule F Line 24b"),
            ("R-MACH", "6240", "Schedule F Line 24a"),
            ("R-TAX", "6290", "Schedule F Line 29"),
            ("R-VET", "6310", "Schedule F Line 31"),
            ("R-SUPP", "6280", "Schedule F Line 28"),
            ("R-UTIL", "6300", "Schedule F Line 30"),
            ("R-FUEL", "6190", "Schedule F Line 19"),
            ("R-EMP", "6150", "Schedule F Line 15"),
            ("R-FRT", "6180", "Schedule F Line 18"),
            ("R-STOR", "6270", "Schedule F Line 27"),
            ("R-DRY", "6325", "Schedule F Line 32"),
            ("R-CHK", "6320", "Schedule F Line 32"),
            ("R-MISC", "6329", "Schedule F Line 32"),
            ("R-OLI", "6215", "Schedule F Line 21b"),
            ("R-FLI", "6215", "Schedule F Line 21b"),
            ("R-LOCI", "6215", "Schedule F Line 21b"),
            ("R-EINS", "6200", "Schedule F Line 20"),
            ("R-MDEP", "6140", "Schedule F Line 14"),
            ("R-GRN", "4120", "Schedule F Line 2"),
            ("R-LIV", "4125", "Schedule F Line 2"),
            ("R-PATR", "4130", "Schedule F Line 3a"),
            ("R-ARC", "4140", "Schedule F Line 4a"),
            ("R-CHI", "4170", "Schedule F Line 7"),
        ];

        for &(ref_code, exp_acct, exp_hint) in expected {
            let entry = report
                .preview_entries
                .iter()
                .find(|e| e.reference == ref_code)
                .unwrap_or_else(|| panic!("missing preview entry for ref {ref_code}"));
            assert_eq!(
                entry.account_code, exp_acct,
                "ref {ref_code} posted to wrong account '{}' ({}), expected '{exp_acct}'",
                entry.account_code, entry.account_name
            );
            assert_eq!(
                entry.schedule_f_line.as_deref(),
                Some(exp_hint),
                "ref {ref_code} had wrong Schedule F tax_line_hint {:?}, expected {exp_hint}",
                entry.schedule_f_line
            );
        }
    }
}
