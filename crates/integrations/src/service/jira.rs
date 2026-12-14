//! Jira issue payload export and external key stamping for Engineering Change Orders.

use bomcad_erp_core::{CompanyCode, EventEnvelope, EventStore};
use bomcad_master::{EcoRecord, MasterStore};
use bomcad_platform_db::TenantDb;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::service::{IntegrationError, IntegrationResult, ensure_master_schema};

fn default_true_stamp_issue_key() -> bool {
    true
}

/// Request payload for formatting an ECO into a Jira-compatible issue document.
#[derive(Debug, Deserialize)]
pub struct JiraExportEcoInput {
    #[serde(default)]
    pub company: Option<String>,
    pub eco_id: String,
    #[serde(default)]
    pub project_key: Option<String>,
    #[serde(default)]
    pub issue_type: Option<String>,
    #[serde(default)]
    pub webhook_url: Option<String>,
    #[serde(default, alias = "issue_key", alias = "jira_key")]
    pub external_issue_key: Option<String>,
    #[serde(default = "default_true_stamp_issue_key")]
    pub stamp_issue_key: bool,
    #[serde(default)]
    pub base_url: Option<String>,
}

fn jira_priority_name(priority: Option<&str>) -> &'static str {
    match priority
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "critical" | "urgent" | "highest" | "p0" => "Highest",
        "high" | "p1" => "High",
        "low" | "p3" => "Low",
        "lowest" | "p4" => "Lowest",
        _ => "Medium",
    }
}

/// Formats a Jira issue payload for an ECO, links an explicit `external_issue_key`, or
/// delivers the payload to an HTTP(S) `webhook_url` and reports the delivery result.
pub async fn export_eco_to_jira(
    db: &TenantDb,
    tenant: &str,
    company: &CompanyCode,
    actor_id: &str,
    req: JiraExportEcoInput,
) -> IntegrationResult<Value> {
    ensure_master_schema(db)?;

    let eco_id = req.eco_id.trim();
    if eco_id.is_empty() {
        return Err(IntegrationError::Validation(
            "eco_id must not be empty".into(),
        ));
    }

    let project_key_raw = req
        .project_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("ENG");
    let project_key: String = project_key_raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect::<String>()
        .to_ascii_uppercase();
    if project_key.is_empty() {
        return Err(IntegrationError::Validation(
            "project_key must contain alphanumeric characters (e.g. ENG)".into(),
        ));
    }

    let issue_type = req
        .issue_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Task")
        .to_string();

    let webhook_url = req
        .webhook_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref url) = webhook_url {
        let lower = url.to_ascii_lowercase();
        if !(lower.starts_with("https://") || lower.starts_with("http://")) {
            return Err(IntegrationError::Validation(
                "Webhook URL must start with https:// or http://".into(),
            ));
        }
    }

    let eco_row = db
        .list_ecos(company, None, None)?
        .into_iter()
        .find(|r| r.eco_id == eco_id)
        .ok_or_else(|| IntegrationError::NotFound(format!("ECO '{eco_id}' not found")))?;

    let mut eco: EcoRecord = serde_json::from_str(&eco_row.payload_json).map_err(|e| {
        IntegrationError::Internal(format!("decoding persisted ECO '{eco_id}' record: {e}"))
    })?;
    eco.eco_id = eco_row.eco_id;
    if !eco_row.status.trim().is_empty() {
        eco.status = eco_row.status;
    }

    let deep_link_path = format!("/t/{tenant}/engineering/ecos/{}", eco.eco_id);
    let deep_link = match req
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(base) => format!("{}{}", base.trim_end_matches('/'), deep_link_path),
        None => deep_link_path,
    };

    let mut desc_lines: Vec<String> = vec![
        format!("*Bomcad ECO:* {} ({})", eco.eco_id, eco.status),
        format!(
            "*Part:* {} | *Revision:* {} -> {}",
            eco.part_id.as_str(),
            eco.from_rev.as_str(),
            eco.to_rev.as_str()
        ),
        format!("*Bomcad Link:* {}", deep_link),
    ];
    if let Some(ref reason) = eco.reason {
        desc_lines.push(format!("*Reason:* {reason}"));
    }
    if let Some(eff) = eco.effective_date {
        desc_lines.push(format!("*Effectivity Date (DATUV):* {eff}"));
    }
    if let Some(ref lane) = eco.lane {
        desc_lines.push(format!("*Lane:* {lane}"));
    }
    if let Some(ref wf) = eco.workflow_id {
        desc_lines.push(format!("*Workflow:* {wf}"));
    }
    if let Some(ref so) = eco.sales_order_id {
        desc_lines.push(format!("*Sales Order:* {so}"));
    }
    if let Some(ref ncr) = eco.source_ncr_id {
        desc_lines.push(format!("*Source NCR:* {ncr}"));
    }
    if let Some(ref capa) = eco.source_capa_id {
        desc_lines.push(format!("*Source CAPA:* {capa}"));
    }

    if !eco.bom_changes.is_empty() {
        desc_lines.push(String::new());
        desc_lines.push("h3. BOM Redlines".to_string());
        for ch in &eco.bom_changes {
            let mut line = format!("- [{}] {}", ch.action, ch.part_id.as_str());
            if let Some(ref repl) = ch.replacement_part_id {
                line.push_str(&format!(" -> {}", repl.as_str()));
            }
            if let Some(q) = ch.qty_per {
                line.push_str(&format!(" (qty: {q}"));
                if let Some(u) = ch.unit {
                    line.push_str(&format!(" {u}"));
                }
                line.push(')');
            }
            if let Some(ref note) = ch.note {
                line.push_str(&format!(" — {note}"));
            }
            desc_lines.push(line);
        }
    }

    if !eco.routing_changes.is_empty() {
        desc_lines.push(String::new());
        desc_lines.push("h3. Routing Redlines".to_string());
        for ch in &eco.routing_changes {
            let mut line = format!("- [{}] Op {}", ch.action, ch.seq);
            if let Some(ref name) = ch.op_name {
                line.push_str(&format!(" ({name})"));
            }
            if let Some(ref wc) = ch.work_center {
                line.push_str(&format!(" @ {wc}"));
            }
            if let Some(setup) = ch.setup_min {
                line.push_str(&format!(" setup={setup}m"));
            }
            if let Some(run) = ch.run_min_per_unit {
                line.push_str(&format!(" run={run}m/ea"));
            }
            if let Some(ref note) = ch.note {
                line.push_str(&format!(" — {note}"));
            }
            desc_lines.push(line);
        }
    }

    if !eco.held_work_orders.is_empty() {
        desc_lines.push(String::new());
        desc_lines.push(format!(
            "*Held Work Orders:* {}",
            eco.held_work_orders.join(", ")
        ));
    }
    if !eco.stale_nc_programs.is_empty() {
        desc_lines.push(format!(
            "*Stale NC Programs:* {}",
            eco.stale_nc_programs.join(", ")
        ));
    }

    let mut labels = vec!["bomcad".to_string(), "eco".to_string()];
    if let Some(ref lane) = eco.lane {
        labels.push(lane.replace(' ', "-"));
    }
    if let Some(ref pk) = eco.process_kind {
        labels.push(pk.replace(' ', "-"));
    }
    if eco.source_ncr_id.is_some() || eco.source_capa_id.is_some() {
        labels.push("quality-capa".to_string());
    }

    let summary = format!(
        "[{}] {} ({} Rev {} -> {})",
        eco.eco_id,
        eco.title,
        eco.part_id.as_str(),
        eco.from_rev.as_str(),
        eco.to_rev.as_str()
    );
    let priority_name = jira_priority_name(eco.priority.as_deref());

    let mut fields = serde_json::Map::new();
    fields.insert("project".to_string(), json!({ "key": project_key }));
    fields.insert("issuetype".to_string(), json!({ "name": issue_type }));
    fields.insert("summary".to_string(), json!(summary));
    fields.insert("description".to_string(), json!(desc_lines.join("\n")));
    fields.insert("priority".to_string(), json!({ "name": priority_name }));
    fields.insert("labels".to_string(), json!(labels));
    if let Some(due) = eco.due_date {
        fields.insert("duedate".to_string(), json!(due.to_string()));
    }

    let supplied_issue_key = req
        .external_issue_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let mut resolved_issue_key = supplied_issue_key
        .clone()
        .or_else(|| eco.external_issue_key.clone());

    let mut jira_payload = json!({
        "fields": Value::Object(fields),
        "bomcad": {
            "tenant": tenant,
            "company": company.as_str(),
            "eco_id": eco.eco_id,
            "part_id": eco.part_id.as_str(),
            "from_rev": eco.from_rev.as_str(),
            "to_rev": eco.to_rev.as_str(),
            "status": eco.status,
            "deep_link": deep_link,
            "external_issue_key": resolved_issue_key,
        }
    });

    let mut webhook_delivered = false;
    let mut webhook_http_status: Option<u16> = None;
    let mut webhook_error: Option<String> = None;
    let mut webhook_returned_key = false;

    if let Some(ref url) = webhook_url {
        match crate::adapters::build_http_client(5) {
            Ok(client) => match client.post(url.as_str()).json(&jira_payload).send().await {
                Ok(resp) => {
                    let status = resp.status();
                    webhook_http_status = Some(status.as_u16());
                    let body_text = resp.text().await.unwrap_or_default();
                    if status.is_success() {
                        webhook_delivered = true;
                        if supplied_issue_key.is_none()
                            && let Ok(parsed) = serde_json::from_str::<Value>(&body_text)
                            && let Some(returned_key) = parsed
                                .get("key")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        {
                            resolved_issue_key = Some(returned_key.to_string());
                            webhook_returned_key = true;
                            if let Some(bomcad_obj) =
                                jira_payload.get_mut("bomcad").and_then(Value::as_object_mut)
                            {
                                bomcad_obj.insert(
                                    "external_issue_key".to_string(),
                                    Value::String(returned_key.to_string()),
                                );
                            }
                        }
                    } else {
                        let preview: String = body_text.trim().chars().take(240).collect();
                        webhook_error = Some(if preview.is_empty() {
                            format!("Webhook receiver returned HTTP {}", status.as_u16())
                        } else {
                            format!(
                                "Webhook receiver returned HTTP {}: {}",
                                status.as_u16(),
                                preview
                            )
                        });
                    }
                }
                Err(err) => {
                    webhook_error = Some(format!("Webhook delivery failed: {err}"));
                }
            },
            Err(err) => {
                webhook_error = Some(format!("Unable to initialize HTTP client: {err}"));
            }
        }
    }

    let should_persist_key =
        supplied_issue_key.is_some() || (webhook_returned_key && req.stamp_issue_key);
    let mut stamped = false;
    if should_persist_key && let Some(ref key) = resolved_issue_key {
        if eco.external_issue_key.as_deref() != Some(key.as_str()) {
            eco.external_issue_key = Some(key.clone());
            db.with_writer_tx(|tx| MasterStore::upsert_eco(tx, &eco))?;
        }
        stamped = true;
    }

    let mode = if webhook_url.is_some() {
        if webhook_delivered {
            "webhook_sent"
        } else {
            "webhook_failed"
        }
    } else if supplied_issue_key.is_some() {
        "linked"
    } else {
        "payload_generated"
    };
    let export_status = mode;
    let message = match mode {
        "linked" => format!(
            "Linked Jira issue {} to ECO {}.",
            resolved_issue_key.as_deref().unwrap_or_default(),
            eco.eco_id
        ),
        "webhook_sent" => {
            if let Some(ref key) = resolved_issue_key {
                format!(
                    "Delivered ECO {} payload to Jira webhook (HTTP {}) and linked issue {}.",
                    eco.eco_id,
                    webhook_http_status.unwrap_or(200),
                    key
                )
            } else {
                format!(
                    "Delivered ECO {} payload to Jira webhook (HTTP {}).",
                    eco.eco_id,
                    webhook_http_status.unwrap_or(200)
                )
            }
        }
        "webhook_failed" => webhook_error
            .clone()
            .unwrap_or_else(|| "Webhook delivery did not succeed.".to_string()),
        _ => "Prepared Jira issue payload; supply an external issue key to link an existing ticket or configure a webhook URL to deliver.".to_string(),
    };

    let ev = EventEnvelope::new(
        company.clone(),
        None,
        actor_id,
        "bomcad-integrations",
        "eco",
        &eco.eco_id,
        "eco.jira_exported",
        json!({
            "eco_id": eco.eco_id,
            "project_key": project_key,
            "mode": mode,
            "export_status": export_status,
            "external_issue_key": resolved_issue_key,
            "webhook_url": webhook_url,
            "webhook_delivered": webhook_delivered,
            "webhook_http_status": webhook_http_status,
            "webhook_error": webhook_error,
            "stamped": stamped,
        }),
    );
    db.append(&[ev])?;

    Ok(json!({
        "company": company.as_str(),
        "eco_id": eco.eco_id,
        "project_key": project_key,
        "issue_type": issue_type,
        "mode": mode,
        "export_status": export_status,
        "external_issue_key": resolved_issue_key,
        "stamped": stamped,
        "webhook_delivered": webhook_delivered,
        "webhook_http_status": webhook_http_status,
        "webhook_error": webhook_error,
        "message": message,
        "deep_link": deep_link,
        "webhook_url": webhook_url,
        "payload": jira_payload,
        "eco": eco,
    }))
}
