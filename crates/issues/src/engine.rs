use std::collections::BTreeSet;

use bomcad_erp_core::{Actor, CompanyCode, ErpError, ErpResult, Role};
use bomcad_platform_db::TenantDb;

use crate::schema::ensure_issues_schema;
use crate::workflow::validate_slug;

/// Stateless domain engine for issue tracking backed by a tenant's [`TenantDb`].
pub struct IssueEngine;

impl IssueEngine {
    /// Initializes issue-tracking tables on `db` if they do not exist yet.
    pub fn ensure_schema(db: &TenantDb) -> ErpResult<()> {
        db.with_writer_tx(|tx| ensure_issues_schema(tx))
    }
}

pub(crate) fn ensure_company_scope(
    actor: &Actor,
    company: &CompanyCode,
    action: &str,
) -> ErpResult<()> {
    if !actor.can_access_scope(company, None) {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: action.to_string(),
            company: company.to_string(),
        });
    }
    Ok(())
}

pub(crate) fn is_agent_actor(actor: &Actor) -> bool {
    !actor.roles.is_empty() && actor.roles.iter().all(|r| *r == Role::Agent)
}

pub(crate) fn validate_project_key(raw: &str) -> ErpResult<String> {
    let key = raw.trim().to_ascii_uppercase();
    let bytes = key.as_bytes();
    if bytes.len() < 2 || bytes.len() > 10 {
        return Err(ErpError::Validation(
            "project key must be 2..=10 uppercase ASCII characters".into(),
        ));
    }
    if !bytes[0].is_ascii_uppercase() {
        return Err(ErpError::Validation(
            "project key must start with an uppercase ASCII letter".into(),
        ));
    }
    if !bytes.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) {
        return Err(ErpError::Validation(
            "project key may only contain uppercase ASCII letters and digits".into(),
        ));
    }
    Ok(key)
}

pub(crate) fn validate_non_empty(raw: &str, field: &str, max_len: usize) -> ErpResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ErpError::Validation(format!("{field} cannot be empty")));
    }
    if trimmed.len() > max_len {
        return Err(ErpError::Validation(format!(
            "{field} exceeds maximum length of {max_len} bytes"
        )));
    }
    Ok(trimmed.to_string())
}

pub(crate) fn validate_optional_points(points: Option<u32>) -> ErpResult<()> {
    if let Some(p) = points
        && p > 1_000
    {
        return Err(ErpError::Validation(
            "story_points must be between 0 and 1000".into(),
        ));
    }
    Ok(())
}

pub(crate) fn clean_optional(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

pub(crate) fn normalize_tags(values: &[String], label: &str) -> ErpResult<Vec<String>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw in values {
        let slug = raw.trim().to_ascii_lowercase();
        if slug.is_empty() {
            continue;
        }
        validate_slug(&slug, label)?;
        if seen.insert(slug.clone()) {
            out.push(slug);
        }
    }
    Ok(out)
}
