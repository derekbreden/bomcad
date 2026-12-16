use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{Actor, ErpError, ErpResult};
use bomcad_platform_db::TenantDb;
use chrono::{DateTime, Local, NaiveDate, Utc};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::engine::{IssueEngine, ensure_company_scope, is_agent_actor, validate_non_empty};
use crate::model::Resolution;
use crate::release::{ReleaseDecision, ReleaseReview, ReleaseTicket, read};
use crate::schema::ensure_issues_schema;
use crate::store::load_project;

#[derive(Debug, Serialize, Deserialize)]
pub struct Deployment {
    pub decision: u64,
    pub actor_id: String,
    pub by: String,
    pub at: DateTime<Utc>,
    pub date: NaiveDate,
    pub version: String,
    pub outcome: String,
    pub scope: String,
    pub evidence: String,
    pub reports: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordDeploymentRequest {
    pub stamp: String,
    pub date: NaiveDate,
    pub version: String,
    pub outcome: String,
    pub scope: String,
    pub evidence: String,
    pub reports: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReportReply {
    pub actor_id: String,
    pub by: String,
    pub at: DateTime<Utc>,
    pub date: NaiveDate,
    pub deployment: u64,
    pub report: String,
    pub fix: String,
    pub correction: bool,
    pub channel: String,
    pub note: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordReplyRequest {
    pub stamp: String,
    pub report: String,
    pub channel: String,
    pub date: NaiveDate,
    pub note: String,
    pub confirmed: bool,
}

#[derive(Serialize, Deserialize)]
enum Event {
    Deployment(Deployment),
    Reply(ReportReply),
}

#[derive(Debug, Serialize)]
pub struct ReportFollowUp {
    pub report: String,
    pub fix: String,
    pub eligible: bool,
    pub state: String,
}

#[derive(Debug, Serialize)]
pub struct ReleaseDelivery {
    pub can_record: bool,
    pub can_reply: bool,
    pub deployments: Vec<Deployment>,
    pub replies: Vec<ReportReply>,
    pub reports: Vec<ReportFollowUp>,
}

#[derive(Debug, Serialize)]
pub struct ReleaseFollowUps {
    pub sprint_id: String,
    pub ready: u32,
    pub corrections: u32,
    pub waiting: u32,
}

fn invalid(message: &str) -> ErpError {
    ErpError::Validation(message.into())
}

fn has_history(conn: &Connection) -> ErpResult<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'issues_release_delivery')",
        [],
        |r| r.get(0),
    )?)
}

fn tracked(tickets: &[ReleaseTicket]) -> BTreeMap<String, (String, bool)> {
    let mut linked = BTreeMap::new();
    for fix in tickets
        .iter()
        .filter(|t| t.in_scope && !t.check && t.parent.is_none() && t.duplicate_of.is_empty())
    {
        let fixed = fix.resolution == Some(Resolution::Fixed);
        if fix.support {
            linked.insert(fix.key.clone(), (fix.key.clone(), fixed));
        }
        for d in tickets
            .iter()
            .filter(|d| !d.check && d.duplicate_of.as_slice() == std::slice::from_ref(&fix.key))
        {
            linked.insert(fix.key.clone(), (fix.key.clone(), fixed));
            linked.insert(
                d.key.clone(),
                (
                    fix.key.clone(),
                    fixed && d.resolution == Some(Resolution::Duplicate),
                ),
            );
        }
    }
    linked
}

pub(crate) fn delivery(
    conn: &Connection,
    sprint: &str,
    tickets: &[ReleaseTicket],
    decisions: &[ReleaseDecision],
    approved: bool,
    can_record: bool,
    can_reply: bool,
) -> ErpResult<ReleaseDelivery> {
    let mut deployments = vec![];
    let mut replies = vec![];
    let mut linked = tracked(tickets);
    if has_history(conn)? {
        let mut stmt = conn.prepare(
            "SELECT event FROM issues_release_delivery WHERE sprint_id = ?1 ORDER BY id",
        )?;
        for row in stmt.query_map([sprint], |r| r.get::<_, String>(0))? {
            match serde_json::from_str::<Event>(&row?)? {
                Event::Deployment(value) => deployments.push(value),
                Event::Reply(value) => {
                    linked
                        .entry(value.report.clone())
                        .or_insert((value.fix.clone(), false));
                    replies.push(value);
                }
            }
        }
    }
    let mut reports = vec![];
    for (report, (fix, eligible)) in linked {
        let previous = replies.iter().rev().find(|r| r.report == report);
        let covers =
            |d: &Deployment| d.decision == decisions.len() as u64 && d.reports.contains(&report);
        let covered = eligible && approved && deployments.last().is_some_and(covers);
        let state = if covered {
            // Widening the same rollout must not put an answered pilot back in the queue.
            let answered = previous.is_some_and(|reply| {
                let history = &deployments[reply.deployment as usize - 1..];
                !reply.correction
                    && reply.fix == fix
                    && history
                        .iter()
                        .all(|d| covers(d) && d.version == history[0].version)
            });
            if answered { "answered" } else { "ready" }
        } else if let Some(reply) = previous {
            if reply.correction {
                "corrected"
            } else {
                "correction"
            }
        } else {
            "waiting"
        };
        reports.push(ReportFollowUp {
            report,
            fix,
            eligible,
            state: state.into(),
        });
    }
    Ok(ReleaseDelivery {
        can_record,
        can_reply,
        deployments,
        replies,
        reports,
    })
}

fn validate_date(date: NaiveDate, earliest: NaiveDate) -> ErpResult<()> {
    if date < earliest || date > Local::now().date_naive() {
        return Err(invalid(
            "Choose a date from the last recorded event through today.",
        ));
    }
    Ok(())
}

impl ReleaseReview {
    fn deploy(&self, actor: &Actor, req: RecordDeploymentRequest) -> ErpResult<Event> {
        if !self.delivery.can_record {
            return Err(invalid(
                "The lead or an administrator can record a deployment against a current Go.",
            ));
        }
        let version = validate_non_empty(&req.version, "Public version", 48)?;
        let digits = version.strip_prefix('v').unwrap_or(&version);
        if !digits
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(invalid("Enter a public version such as 2.4.8."));
        }
        let mut earliest = self.decisions[0].at.with_timezone(&Local).date_naive();
        for date in self
            .delivery
            .deployments
            .last()
            .map(|d| d.date)
            .into_iter()
            .chain(self.delivery.replies.iter().map(|r| r.date))
        {
            earliest = earliest.max(date);
        }
        validate_date(req.date, earliest)?;
        let eligible: BTreeSet<_> = self
            .delivery
            .reports
            .iter()
            .filter(|r| r.eligible)
            .map(|r| &r.report)
            .collect();
        let covered: BTreeSet<_> = req.reports.iter().collect();
        let valid = covered.len() == req.reports.len()
            && match req.outcome.as_str() {
                "full" => eligible == covered,
                "partial" => covered.is_subset(&eligible),
                "failed" | "withdrawn" => covered.is_empty(),
                _ => false,
            };
        if !valid {
            return Err(invalid(
                "Match the covered reports to this rollout and its verified fixes.",
            ));
        }
        Ok(Event::Deployment(Deployment {
            decision: self.decisions.len() as u64,
            at: Utc::now(),
            by: actor.display_name.clone(),
            actor_id: actor.id.clone(),
            date: req.date,
            version,
            outcome: req.outcome,
            scope: validate_non_empty(&req.scope, "Deployment scope", 500)?,
            evidence: validate_non_empty(&req.evidence, "Deployment evidence", 2000)?,
            reports: req.reports,
        }))
    }

    fn reply(&self, actor: &Actor, req: RecordReplyRequest) -> ErpResult<Event> {
        let report =
            self.delivery.reports.iter().find(|r| {
                r.report == req.report && matches!(r.state.as_str(), "ready" | "correction")
            });
        let Some(report) = report.filter(|_| self.delivery.can_reply && req.confirmed) else {
            return Err(invalid(
                "Confirm a reply you already made for a report that still needs one.",
            ));
        };
        if !matches!(
            req.channel.as_str(),
            "email" | "phone" | "ticket" | "chat" | "other"
        ) {
            return Err(invalid("Choose how you replied."));
        }
        let mut earliest = self.delivery.deployments.last().unwrap().date;
        if let Some(old) = self
            .delivery
            .replies
            .iter()
            .rev()
            .find(|r| r.report == req.report)
        {
            earliest = earliest.max(old.date);
        }
        validate_date(req.date, earliest)?;
        Ok(Event::Reply(ReportReply {
            at: Utc::now(),
            by: actor.display_name.clone(),
            actor_id: actor.id.clone(),
            date: req.date,
            deployment: self.delivery.deployments.len() as u64,
            report: req.report,
            fix: report.fix.clone(),
            correction: report.state == "correction",
            channel: req.channel,
            note: validate_non_empty(&req.note, "Reply record", 2000)?,
        }))
    }
}

fn record(
    db: &TenantDb,
    actor: &Actor,
    project_key: &str,
    sprint_id: &str,
    stamp: &str,
    event: impl FnOnce(&ReleaseReview) -> ErpResult<Event>,
) -> ErpResult<ReleaseReview> {
    db.with_writer_tx(|tx| {
        ensure_issues_schema(tx)?;
        let review = read(tx, actor, project_key, sprint_id)?;
        if review.stamp != stamp || is_agent_actor(actor) {
            return Err(invalid(
                "Review the current release and record the result in person.",
            ));
        }
        tx.execute(
            "INSERT INTO issues_release_delivery(sprint_id,event) VALUES (?1,?2)",
            params![sprint_id, serde_json::to_string(&event(&review)?)?],
        )?;
        read(tx, actor, project_key, sprint_id)
    })
}

impl IssueEngine {
    pub fn record_deployment(
        db: &TenantDb,
        actor: &Actor,
        project_key: &str,
        sprint_id: &str,
        req: RecordDeploymentRequest,
    ) -> ErpResult<ReleaseReview> {
        record(
            db,
            actor,
            project_key,
            sprint_id,
            &req.stamp.clone(),
            |review| review.deploy(actor, req),
        )
    }

    pub fn record_release_reply(
        db: &TenantDb,
        actor: &Actor,
        project_key: &str,
        sprint_id: &str,
        req: RecordReplyRequest,
    ) -> ErpResult<ReleaseReview> {
        record(
            db,
            actor,
            project_key,
            sprint_id,
            &req.stamp.clone(),
            |review| review.reply(actor, req),
        )
    }

    pub fn release_follow_ups(
        db: &TenantDb,
        actor: &Actor,
        project_key: &str,
    ) -> ErpResult<Vec<ReleaseFollowUps>> {
        db.with_reader(|conn| {
            let tx = conn.unchecked_transaction()?;
            let project = load_project(&tx,project_key)?;
            ensure_company_scope(actor,&project.company,"read_release")?;
            let mut pending = vec![];
            if has_history(&tx)? {
                let mut stmt = tx.prepare(
                    "SELECT id FROM issues_sprints s WHERE project_key=?1 AND EXISTS (
                    SELECT 1 FROM issues_release_delivery d WHERE d.sprint_id = s.id) ORDER BY created_at DESC"
                )?;
                for row in stmt.query_map([project_key], |r| r.get::<_, String>(0))? {
                    let sprint_id = row?;
                    let review = read(&tx,actor,project_key,&sprint_id)?;
                    let mut totals = ReleaseFollowUps {sprint_id,ready:0,corrections:0,waiting:0};
                    for report in review.delivery.reports {
                        match report.state.as_str() {
                            "ready" => totals.ready += 1,
                            "correction" => totals.corrections += 1,
                            "waiting" if report.eligible => totals.waiting += 1,
                            _ => {}
                        }
                    }
                    if totals.ready + totals.corrections + totals.waiting > 0 {
                        pending.push(totals);
                    }
                }
            }
            tx.commit()?;
            Ok(pending)
        })
    }
}
