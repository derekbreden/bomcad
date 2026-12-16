use std::collections::BTreeMap;

use bomcad_erp_core::{Actor, CompanyCode, ErpError, ErpResult, Role};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::engine::{IssueEngine, ensure_company_scope, is_agent_actor, validate_non_empty};
use crate::model::{Issue, WorkflowPreset};
use crate::purchase::MAX_CENTS;
use crate::schema::ensure_issues_schema;
use crate::store::load_project;

#[derive(Debug, Serialize)]
pub struct PurchaseBudget {
    pub account: String,
    pub currency: String,
    pub limit_cents: Option<i64>,
    pub committed_cents: i64,
    pub available_cents: Option<i64>,
    pub elsewhere_cents: i64,
    pub requests: Vec<BudgetPurchase>,
    pub history: Vec<BudgetEntry>,
    pub stamp: String,
    pub can_adjust: bool,
}

#[derive(Debug, Serialize)]
pub struct BudgetPurchase {
    pub key: String,
    pub title: String,
    pub quote: String,
    pub amount_cents: i64,
    pub status: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BudgetEntry {
    pub action: String,
    pub key: String,
    pub quote: String,
    pub revision: u64,
    pub amount_cents: i64,
    pub by: String,
    pub actor_id: String,
    pub at: DateTime<Utc>,
    pub reason: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdjustPurchaseBudgetRequest {
    pub stamp: String,
    pub limit_cents: i64,
    pub reason: String,
}

fn invalid(message: &str) -> ErpError {
    ErpError::Validation(message.into())
}

fn normalized(account: &str) -> String {
    account
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

type Identity = (String, String);

fn id(offer: &Value) -> ErpResult<Identity> {
    let account = offer["account"]
        .as_str()
        .ok_or_else(|| invalid("Missing budget."))?;
    let currency = offer["currency"]
        .as_str()
        .ok_or_else(|| invalid("Missing currency."))?;
    Ok((normalized(account), currency.into()))
}

fn amount(offer: &Value) -> ErpResult<i64> {
    offer["price_cents"]
        .as_i64()
        .and_then(|p| p.checked_add(offer["extras_cents"].as_i64()?))
        .filter(|c| (1..=MAX_CENTS).contains(c))
        .ok_or_else(|| invalid("Check the purchase price."))
}

#[derive(Default)]
struct Fund {
    name: Option<String>,
    opening: Option<BudgetEntry>,
    adjustments: Vec<(i64, BudgetEntry)>,
    committed: i64,
    elsewhere: i64,
    requests: Vec<BudgetPurchase>,
    history: Vec<BudgetEntry>,
}

impl Fund {
    fn limit(&self) -> Option<i64> {
        self.adjustments
            .last()
            .map(|(_, e)| e.amount_cents)
            .or_else(|| self.opening.as_ref().map(|e| e.amount_cents))
    }

    fn available(&self) -> Option<i64> {
        self.limit().map(|n| n - self.committed)
    }
}

// A signature remains attached to its exact offer, including while a project is archived.
// A withdrawal ends the commitment. The next request starts with no money set aside.
fn funds(
    conn: &Connection,
    company: &CompanyCode,
    project: &str,
) -> ErpResult<BTreeMap<Identity, Fund>> {
    let mut map = BTreeMap::<Identity, Fund>::new();
    let mut stmt = conn.prepare(
        "SELECT issue_key, project_key, title, status, custom_fields_json FROM issues_items
         WHERE company=?1 AND json_type(custom_fields_json, '$.purchase')='object' ORDER BY issue_key"
    )?;
    let mut rows = stmt.query([company.as_str()])?;
    while let Some(row) = rows.next()? {
        let key: String = row.get(0)?;
        let local = row.get::<_, String>(1)? == project;
        let status: String = row.get(3)?;
        let fields: Value = serde_json::from_str(&row.get::<_, String>(4)?)?;
        let mut committed = None;
        for entry in fields["purchase_log"].as_array().into_iter().flatten() {
            let action = entry["action"].as_str().unwrap_or_default();
            let offer = &entry["offer"];
            let fund = map.entry(id(offer)?).or_default();
            let at: DateTime<Utc> = serde_json::from_value(entry["at"].clone())?;
            if local {
                fund.name
                    .get_or_insert_with(|| offer["account"].as_str().unwrap().trim().into());
            }
            let movement = |action: &str, amount_cents: i64| BudgetEntry {
                action: action.into(),
                key: if local { key.clone() } else { String::new() },
                quote: if local {
                    offer["quote"].as_str().unwrap_or_default().into()
                } else {
                    String::new()
                },
                revision: if local {
                    entry["revision"].as_u64().unwrap_or_default()
                } else {
                    0
                },
                amount_cents,
                at,
                by: if local {
                    entry["by"].as_str().unwrap_or_default().into()
                } else {
                    String::new()
                },
                actor_id: if local {
                    entry["actorId"].as_str().unwrap_or_default().into()
                } else {
                    String::new()
                },
                reason: String::new(),
            };
            match action {
                "Verify budget" if fund.opening.as_ref().is_none_or(|e| at < e.at) => {
                    let value = entry["balance"]
                        .as_i64()
                        .ok_or_else(|| invalid("Missing verified amount."))?;
                    fund.opening = Some(movement("opening", value));
                }
                "Approve purchase" => {
                    committed = Some(offer);
                    if local {
                        fund.history.push(movement("commit", amount(offer)?));
                    }
                }
                "Reopen" => {
                    if let Some(original) = committed.take()
                        && local
                    {
                        fund.history.push(movement("release", amount(original)?));
                    }
                }
                _ => {}
            }
        }
        let offer = committed.unwrap_or(&fields["purchase"]);
        let fund = map.entry(id(offer)?).or_default();
        let amount_cents = amount(offer)?;
        if committed.is_some() {
            fund.committed = fund
                .committed
                .checked_add(amount_cents)
                .ok_or_else(|| invalid("Commitments exceed the supported range."))?;
            if !local {
                fund.elsewhere += amount_cents;
            }
        }
        if local {
            fund.name
                .get_or_insert_with(|| offer["account"].as_str().unwrap().trim().into());
            if committed.is_some() || matches!(status.as_str(), "review" | "decision") {
                fund.requests.push(BudgetPurchase {
                    key,
                    title: row.get(2)?,
                    quote: offer["quote"].as_str().unwrap_or_default().into(),
                    amount_cents,
                    status: if committed.is_some() {
                        "committed".into()
                    } else {
                        status
                    },
                });
            }
        }
    }
    if conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='issues_purchase_limits')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        let mut stmt = conn.prepare(
            "SELECT id, project_key, account, currency, entry FROM issues_purchase_limits WHERE company=?1 ORDER BY id"
        )?;
        let mut rows = stmt.query([company.as_str()])?;
        while let Some(row) = rows.next()? {
            let fund = map.entry((row.get(2)?, row.get(3)?)).or_default();
            let mut entry: BudgetEntry = serde_json::from_str(&row.get::<_, String>(4)?)?;
            if row.get::<_, String>(1)? != project {
                entry.by.clear();
                entry.actor_id.clear();
                entry.reason.clear();
            }
            fund.adjustments.push((row.get(0)?, entry));
        }
    }
    Ok(map)
}

pub(crate) fn verify(
    conn: &Connection,
    issue: &Issue,
    offer: &Value,
    action: &str,
    observed: Option<i64>,
) -> ErpResult<Option<i64>> {
    if !matches!(action, "Verify budget" | "Approve purchase") {
        return Ok(None);
    }
    let current = funds(conn, &issue.company, &issue.project_key)?
        .remove(&id(offer)?)
        .ok_or_else(|| invalid("Check the budget for this request."))?;
    let available = current.available();
    if action == "Verify budget" && available.is_none() {
        return Ok(observed);
    }
    if !available.is_some_and(|n| amount(offer).is_ok_and(|cost| n >= cost)) {
        return Err(invalid(
            "There is no longer enough available in this budget. Review the commitments.",
        ));
    }
    if observed.is_some() && observed != available {
        return Err(invalid(
            "The available amount changed. Review the budget before signing.",
        ));
    }
    Ok(available)
}

fn book(conn: &Connection, actor: &Actor, project_key: &str) -> ErpResult<Vec<PurchaseBudget>> {
    let p = load_project(conn, project_key)?;
    ensure_company_scope(actor, &p.company, "purchase_budgets")?;
    if !p.workflow.follows(WorkflowPreset::Capex) {
        return Err(invalid("Choose a capital purchases board."));
    }
    let mut budgets = vec![];
    for ((account, currency), mut fund) in funds(conn, &p.company, project_key)? {
        let Some(name) = fund.name.take() else {
            continue;
        };
        let limit_cents = fund.limit();
        let available_cents = fund.available();
        if let Some(entry) = fund.opening.take()
            && fund
                .adjustments
                .first()
                .is_none_or(|(_, e)| e.at > entry.at)
        {
            fund.history.push(entry);
        }
        let sequence = fund.adjustments.last().map(|(id, _)| *id);
        let stamp = hex::encode(Sha256::digest(serde_json::to_vec(&(
            p.company.as_str(),
            project_key,
            &account,
            &currency,
            limit_cents,
            sequence,
            fund.committed,
            &fund.requests,
            &fund.history,
        ))?));
        fund.history
            .extend(fund.adjustments.into_iter().map(|(_, entry)| entry));
        fund.history.sort_by(|a, b| b.at.cmp(&a.at));
        budgets.push(PurchaseBudget {
            account: name,
            currency,
            limit_cents,
            committed_cents: fund.committed,
            available_cents,
            elsewhere_cents: fund.elsewhere,
            requests: fund.requests,
            history: fund.history,
            stamp,
            can_adjust: !p.archived && !is_agent_actor(actor) && actor.roles.contains(&Role::Admin),
        });
    }
    Ok(budgets)
}

impl IssueEngine {
    pub fn purchase_budgets(
        db: &TenantDb,
        actor: &Actor,
        project: &str,
    ) -> ErpResult<Vec<PurchaseBudget>> {
        db.with_reader(|conn| {
            let tx = conn.unchecked_transaction()?;
            let result = book(&tx, actor, project)?;
            tx.commit()?;
            Ok(result)
        })
    }

    pub fn adjust_purchase_budget(
        db: &TenantDb,
        actor: &Actor,
        project: &str,
        request: AdjustPurchaseBudgetRequest,
    ) -> ErpResult<Vec<PurchaseBudget>> {
        db.with_writer_tx(|tx| {
            ensure_issues_schema(tx)?;
            let budget = book(tx, actor, project)?
                .into_iter()
                .find(|b| b.stamp == request.stamp)
                .ok_or_else(|| invalid("The budget changed. Review its commitments first."))?;
            if !budget.can_adjust {
                return Err(invalid(
                    "An administrator must sign a change to the shared budget.",
                ));
            }
            if !(budget.committed_cents..=MAX_CENTS).contains(&request.limit_cents)
                || Some(request.limit_cents) == budget.limit_cents
            {
                return Err(invalid(
                    "Enter a different total that covers the committed amount.",
                ));
            }
            let entry = BudgetEntry {
                action: "limit".into(),
                key: String::new(),
                quote: String::new(),
                revision: 0,
                amount_cents: request.limit_cents,
                by: actor.display_name.clone(),
                actor_id: actor.id.clone(),
                at: Utc::now(),
                reason: validate_non_empty(&request.reason, "Reason", 2000)?,
            };
            let p = load_project(tx, project)?;
            tx.execute(
                "INSERT INTO issues_purchase_limits(company,project_key,account,currency,entry)
                 VALUES (?1,?2,?3,?4,?5)",
                params![
                    p.company.as_str(),
                    project,
                    normalized(&budget.account),
                    budget.currency,
                    serde_json::to_string(&entry)?,
                ],
            )?;
            book(tx, actor, project)
        })
    }
}
