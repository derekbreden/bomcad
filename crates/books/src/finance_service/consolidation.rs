//! Multi-LLC and multi-company balance sheet consolidation over read-only attached tenant vaults.

use std::collections::BTreeMap;

use bomcad_erp_core::{
    AccountCode, AccountType, CompanyCode, Currency, ErpError, ErpResult, EventEnvelope, EventId,
    EventStore, FxTable, PlantId, SqliteWalServerStore,
};
use bomcad_finance::{
    AccountDef, BalanceSheet, ChartOfAccounts, FinanceEngine, combine_balance_sheets,
};
use chrono::{DateTime, NaiveDate, Utc};
use rusqlite::Connection;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::accounts::default_books_accounts;

use super::{FinanceError, FinanceResult, parse_optional_date};

#[derive(Debug, Deserialize)]
pub struct ConsolidationFxRateInput {
    pub from: Currency,
    pub to: Currency,
    pub rate: String,
    #[serde(default)]
    pub as_of: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct FinanceConsolidationRequest {
    /// Authorized tenant slugs to consolidate (defaults to the path tenant when omitted or empty).
    #[serde(default, alias = "tenants")]
    pub tenant_slugs: Vec<String>,
    /// Optional explicit company codes to consolidate within a single tenant.
    #[serde(default)]
    pub companies: Vec<String>,
    /// As-of date (`YYYY-MM-DD`, defaults to today UTC).
    #[serde(default)]
    pub as_of: Option<String>,
    /// Target reporting currency (defaults to the primary entity's base currency).
    #[serde(default)]
    pub reporting_currency: Option<Currency>,
    /// Optional explicit FX rates for multi-currency entity translation.
    #[serde(default)]
    pub fx_rates: Vec<ConsolidationFxRateInput>,
    /// Optional company code overrides keyed by tenant slug.
    #[serde(default)]
    pub company_overrides: BTreeMap<String, String>,
}

fn parse_account_type_label(raw: &str) -> Option<AccountType> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "asset" => Some(AccountType::Asset),
        "contra_asset" | "contraasset" => Some(AccountType::ContraAsset),
        "liability" => Some(AccountType::Liability),
        "clearing" => Some(AccountType::Clearing),
        "equity" => Some(AccountType::Equity),
        "revenue" | "income" => Some(AccountType::Revenue),
        "expense" => Some(AccountType::Expense),
        _ => None,
    }
}

/// Parses caller-provided FX translation overrides into an [`FxTable`].
pub fn parse_fx_table(
    rates: &[ConsolidationFxRateInput],
    default_as_of: NaiveDate,
) -> FinanceResult<FxTable> {
    let mut fx = FxTable::new();
    for item in rates {
        let rate_dec = item.rate.trim().parse::<Decimal>().map_err(|_| {
            FinanceError::Validation(format!(
                "invalid FX rate '{}' for {}->{}",
                item.rate, item.from, item.to
            ))
        })?;
        let eff_date =
            parse_optional_date(item.as_of.as_deref(), "fx_rates.as_of")?.unwrap_or(default_as_of);
        fx.add_rate(item.from, item.to, rate_dec, eff_date, "request")?;
    }
    Ok(fx)
}

/// Computes per-entity balance sheets across read-only attached SQLite tenant vaults.
pub fn read_attached_entity_balance_sheets(
    conn: &Connection,
    attached: &[(String, String)],
    targets: &[(String, CompanyCode)],
    as_of: NaiveDate,
) -> ErpResult<Vec<BalanceSheet>> {
    let alias_by_slug: BTreeMap<String, String> = attached.iter().cloned().collect();
    let mut sheets = Vec::with_capacity(targets.len());

    for (slug, company) in targets {
        let Some(alias) = alias_by_slug.get(slug) else {
            continue;
        };

        let mut coa = ChartOfAccounts::standard();
        for acct in default_books_accounts().into_values() {
            coa.register(AccountDef::new(acct.code, acct.name, acct.account_type));
        }

        let has_master_accounts: bool = conn
            .query_row(
                &format!(
                    "SELECT EXISTS(SELECT 1 FROM {alias}.sqlite_master WHERE type = 'table' AND name = 'master_accounts')"
                ),
                [],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v != 0)
            .unwrap_or(false);
        if has_master_accounts {
            let mut stmt = conn.prepare(&format!(
                "SELECT code, name, account_type FROM {alias}.master_accounts WHERE company = ?1"
            ))?;
            let rows = stmt.query_map([company.as_str()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (code, name, acct_type_str) = row?;
                if let Some(at) = parse_account_type_label(&acct_type_str) {
                    coa.register(AccountDef::new(
                        AccountCode::from(code.as_str()),
                        name,
                        at,
                    ));
                }
            }
        }

        if let Ok(mut acct_ev_stmt) = conn.prepare(&format!(
            "SELECT payload_json FROM {alias}.events \
             WHERE company = ?1 AND event_type = 'books.account_created' \
             ORDER BY seq ASC"
        )) && let Ok(acct_rows) =
            acct_ev_stmt.query_map([company.as_str()], |r| r.get::<_, String>(0))
        {
            for payload_str in acct_rows.flatten() {
                if let Ok(v) = serde_json::from_str::<Value>(&payload_str)
                    && let (Some(code), Some(name), Some(at_str)) = (
                        v.get("code").and_then(Value::as_str),
                        v.get("name").and_then(Value::as_str),
                        v.get("account_type").and_then(Value::as_str),
                    )
                    && let Some(at) = parse_account_type_label(at_str)
                {
                    coa.register(AccountDef::new(
                        AccountCode::from(code),
                        name.to_string(),
                        at,
                    ));
                }
            }
        }

        let mut ev_stmt = conn.prepare(&format!(
            "SELECT seq, event_id, schema_version, occurred_at, recorded_at, company, plant, \
                    actor_id, writer_id, aggregate_type, aggregate_id, correlation_id, \
                    causation_id, reverses, git_commit, event_type, payload_json \
             FROM {alias}.events \
             WHERE company = ?1 AND event_type IN ('journal.posted', 'journal.reversed') \
             ORDER BY occurred_at ASC, event_id ASC, seq ASC"
        ))?;
        let ev_rows = ev_stmt.query_map([company.as_str()], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u32>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, String>(10)?,
                r.get::<_, Option<String>>(11)?,
                r.get::<_, Option<String>>(12)?,
                r.get::<_, Option<String>>(13)?,
                r.get::<_, Option<String>>(14)?,
                r.get::<_, String>(15)?,
                r.get::<_, String>(16)?,
            ))
        })?;

        let mut envelopes = Vec::new();
        for row_res in ev_rows {
            let (
                seq,
                id_str,
                schema_version,
                occ_str,
                rec_str,
                co_str,
                plant_opt,
                actor_id,
                writer_id,
                aggregate_type,
                aggregate_id,
                correlation_id,
                causation_str,
                reverses_str,
                git_commit,
                event_type,
                payload_str,
            ) = row_res?;
            let id = Uuid::parse_str(&id_str)
                .map(EventId)
                .map_err(|e| ErpError::Storage(format!("invalid event UUID: {e}")))?;
            let occurred_at = DateTime::parse_from_rfc3339(&occ_str)
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|e| ErpError::Storage(format!("invalid occurred_at: {e}")))?;
            let recorded_at = DateTime::parse_from_rfc3339(&rec_str)
                .map(|dt| dt.with_timezone(&Utc))
                .map_err(|e| ErpError::Storage(format!("invalid recorded_at: {e}")))?;
            let causation_id = causation_str
                .as_deref()
                .and_then(|s| Uuid::parse_str(s).ok())
                .map(EventId);
            let reverses = reverses_str
                .as_deref()
                .and_then(|s| Uuid::parse_str(s).ok())
                .map(EventId);
            let payload: Value = serde_json::from_str(&payload_str)?;
            envelopes.push(EventEnvelope {
                id,
                seq: Some(seq as u64),
                schema_version,
                occurred_at,
                recorded_at,
                company: CompanyCode(co_str),
                plant: plant_opt.map(PlantId),
                actor_id,
                writer_id,
                aggregate_type,
                aggregate_id,
                correlation_id,
                causation_id,
                reverses,
                git_commit,
                event_type,
                payload,
            });
        }

        let mem_store = SqliteWalServerStore::open_in_memory()?;
        if !envelopes.is_empty() {
            mem_store.append(&envelopes)?;
        }

        let engine = FinanceEngine::with_coa("finance-consolidation", coa);
        let mut bs = engine.balance_sheet(&mem_store, company, as_of)?;
        if envelopes.is_empty() {
            let ccy_opt: Option<String> = conn
                .query_row(
                    &format!(
                        "SELECT currency FROM {alias}.proj_companies WHERE company_code = ?1"
                    ),
                    [company.as_str()],
                    |r| r.get(0),
                )
                .ok();
            if let Some(ccy_str) = ccy_opt
                && let Ok(ccy) = Currency::new(&ccy_str)
            {
                bs.functional_currency = ccy;
            }
        }
        sheets.push(bs);
    }

    Ok(sheets)
}

/// Combines per-entity balance sheets into a reporting-currency consolidated balance sheet with
/// automatic matched intercompany AR/AP elimination.
pub fn combine_entity_balance_sheets(
    ordered_slugs: &[&str],
    targets: &[(String, CompanyCode)],
    entity_sheets: &[BalanceSheet],
    as_of: NaiveDate,
    reporting_currency: Currency,
    fx: &FxTable,
) -> ErpResult<Value> {
    let combined = combine_balance_sheets(entity_sheets, as_of, reporting_currency, fx)?;
    Ok(json!({
        "tenant_slugs": ordered_slugs,
        "companies": targets.iter().map(|(_, co)| co.as_str()).collect::<Vec<_>>(),
        "combined_balance_sheet": combined,
    }))
}
