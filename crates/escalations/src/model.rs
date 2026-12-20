use bomcad_erp_core::{CompanyCode, ErpError, ErpResult, Role};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

/// Maximum binary file attachment size (10 MiB).
pub const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;

/// Active or inactive workspace member info supplied by the caller for display and assignee checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberDirectoryEntry {
    pub user_id: String,
    pub display_name: String,
    pub email: String,
    pub roles: Vec<Role>,
    pub is_active: bool,
}

/// Summary of an eligible assignee emitted on ticket detail views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssigneeOption {
    pub user_id: String,
    pub display_name: String,
    pub email: String,
    pub roles: Vec<Role>,
    pub role_labels: Vec<String>,
}

/// Hydrated comment displayed on an escalation ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscalationComment {
    pub id: String,
    pub escalation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_comment_id: Option<String>,
    pub body: String,
    pub internal_only: bool,
    pub author_user_id: String,
    pub author_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_email: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Hydrated attachment metadata displayed on an escalation ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscalationAttachment {
    pub id: String,
    pub escalation_id: String,
    pub file_id: String,
    pub filename: String,
    pub mime_type: String,
    pub byte_size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub uploaded_by: String,
    pub uploaded_by_name: String,
    pub uploaded_at: DateTime<Utc>,
    pub download_url: String,
}

/// Hydrated escalation ticket view returned by list and detail calls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EscalationView {
    pub id: String,
    pub company: String,
    pub department: String,
    pub title: String,
    pub summary: String,
    pub status: String,
    pub priority: String,
    pub pre_order: bool,
    pub entity_kind: String,
    pub entity_id: Option<String>,
    pub customer_id: Option<String>,
    pub customer_name: Option<String>,
    pub quote_id: Option<String>,
    pub assignee_user_id: Option<String>,
    pub assignee_user_name: Option<String>,
    pub assignee_user_email: Option<String>,
    pub assignee_role: Option<String>,
    pub created_by: String,
    pub created_by_name: String,
    pub created_by_email: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub sla_hours: u32,
    pub sla_due_at: DateTime<Utc>,
    pub is_overdue: bool,
    pub hours_remaining: f64,
    pub comment_count: usize,
    pub attachment_count: usize,
    pub resolved_at: Option<DateTime<Utc>>,
    pub resolved_by: Option<String>,
    pub resolved_by_name: Option<String>,
    pub resolution_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comments: Option<Vec<EscalationComment>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<EscalationAttachment>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available_assignees: Option<Vec<AssigneeOption>>,
}

/// Department ticket counts included in [`EscalationListResponse`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepartmentCounts {
    pub finance: usize,
    pub engineering: usize,
    pub operations: usize,
    pub quality: usize,
    pub sales: usize,
}

/// Response returned by listing escalations for a company.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EscalationListResponse {
    pub company: String,
    pub total: usize,
    pub overdue_count: usize,
    pub pre_order_count: usize,
    pub department_counts: DepartmentCounts,
    pub escalations: Vec<EscalationView>,
}

/// Response returned after adding a comment to an escalation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddCommentResponse {
    pub comment: EscalationComment,
    pub escalation: EscalationView,
}

/// Response returned after attaching a file to an escalation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddAttachmentResponse {
    pub attachment: EscalationAttachment,
    pub escalation: EscalationView,
}

// ---------------------------------------------------------------- Request DTOs

#[derive(Debug, Clone, Default, Deserialize)]
pub struct EscalationListFilter {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub assignee_user_id: Option<String>,
    #[serde(default)]
    pub assignee_role: Option<String>,
    #[serde(default)]
    pub entity_kind: Option<String>,
    #[serde(default)]
    pub entity_id: Option<String>,
    #[serde(default)]
    pub overdue_only: bool,
    #[serde(default)]
    pub pre_order_only: bool,
    #[serde(default)]
    pub mine: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateEscalationRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub department: String,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub sla_hours: Option<u32>,
    #[serde(default)]
    pub sla_due_at: Option<String>,
    #[serde(default)]
    pub pre_order: bool,
    #[serde(default)]
    pub entity_kind: Option<String>,
    #[serde(default)]
    pub entity_id: Option<String>,
    #[serde(default)]
    pub customer_id: Option<String>,
    #[serde(default)]
    pub customer_name: Option<String>,
    #[serde(default)]
    pub quote_id: Option<String>,
    #[serde(default)]
    pub assignee_user_id: Option<String>,
    #[serde(default)]
    pub assignee_role: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateEscalationRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub department: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub pre_order: Option<bool>,
    #[serde(default)]
    pub entity_kind: Option<String>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    pub entity_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    pub customer_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    pub customer_name: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    pub quote_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "de_double_option_string")]
    pub assignee_user_id: Option<Option<String>>,
    #[serde(default)]
    pub assignee_role: Option<String>,
    #[serde(default)]
    pub sla_hours: Option<u32>,
    #[serde(default)]
    pub sla_due_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AddCommentRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub body: String,
    #[serde(default)]
    pub parent_comment_id: Option<String>,
    #[serde(default)]
    pub internal_only: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AddAttachmentRequest {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub file_id: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResolveEscalationRequest {
    #[serde(default)]
    pub company: Option<String>,
    pub resolution_note: String,
    #[serde(default)]
    pub status: Option<String>,
}

fn de_double_option_string<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

// ---------------------------------------------------------------- Vocabulary & Parsing

pub fn format_role_label(role: Role) -> &'static str {
    match role {
        Role::Admin => "admin",
        Role::Engineer => "engineer",
        Role::QualityInspector => "quality",
        Role::Planner => "planner",
        Role::Buyer => "buyer",
        Role::Accountant => "accountant",
        Role::SalesRep => "sales_rep",
        Role::Cashier => "cashier",
        Role::ShopFloorOperator => "operator",
        Role::WarehouseOperator => "warehouse_operator",
        Role::Auditor => "viewer",
        Role::Agent => "agent",
    }
}

pub fn parse_role_label(raw: &str) -> ErpResult<Role> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "admin" | "administrator" | "owner" => Ok(Role::Admin),
        "engineer" | "engineering" => Ok(Role::Engineer),
        "quality" | "quality_inspector" | "qa" => Ok(Role::QualityInspector),
        "manufacturing" | "mfg" | "planner" => Ok(Role::Planner),
        "buyer" | "purchasing" | "procurement" => Ok(Role::Buyer),
        "accountant" | "finance" => Ok(Role::Accountant),
        "sales_rep" | "sales" => Ok(Role::SalesRep),
        "cashier" | "counter_clerk" | "clerk" => Ok(Role::Cashier),
        "operator" | "shop_floor_operator" | "shop_floor" => Ok(Role::ShopFloorOperator),
        "warehouse" | "warehouse_operator" => Ok(Role::WarehouseOperator),
        "viewer" | "auditor" | "read_only" => Ok(Role::Auditor),
        "agent" => Err(ErpError::Validation(
            "human team memberships cannot use the agent role".into(),
        )),
        other => Err(ErpError::Validation(format!(
            "unsupported role '{other}'"
        ))),
    }
}

pub fn parse_department(raw: &str) -> ErpResult<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "finance" => Ok("finance"),
        "engineering" => Ok("engineering"),
        "operations" => Ok("operations"),
        "quality" => Ok("quality"),
        "sales" => Ok("sales"),
        other => Err(ErpError::Validation(format!(
            "unsupported department '{other}': choose finance, engineering, operations, quality, or sales"
        ))),
    }
}

pub fn default_role_for_department(department: &str) -> &'static str {
    match department {
        "finance" => format_role_label(Role::Accountant),
        "engineering" => format_role_label(Role::Engineer),
        "operations" => format_role_label(Role::Planner),
        "quality" => format_role_label(Role::QualityInspector),
        "sales" => format_role_label(Role::SalesRep),
        _ => format_role_label(Role::Planner),
    }
}

pub fn parse_status(raw: &str) -> ErpResult<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "open" => Ok("open"),
        "in_progress" => Ok("in_progress"),
        "waiting_on_requester" => Ok("waiting_on_requester"),
        "resolved" => Ok("resolved"),
        "closed" => Ok("closed"),
        other => Err(ErpError::Validation(format!(
            "unsupported escalation status '{other}'"
        ))),
    }
}

pub fn parse_priority(raw: &str) -> ErpResult<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "low" => Ok("low"),
        "normal" => Ok("normal"),
        "high" => Ok("high"),
        "urgent" => Ok("urgent"),
        other => Err(ErpError::Validation(format!(
            "unsupported priority '{other}'"
        ))),
    }
}

pub fn default_sla_hours(priority: &str) -> u32 {
    match priority {
        "urgent" => 4,
        "high" => 8,
        "low" => 72,
        _ => 24,
    }
}

pub fn priority_sort_rank(priority: &str) -> u8 {
    match priority {
        "urgent" => 0,
        "high" => 1,
        "normal" => 2,
        "low" => 3,
        _ => 4,
    }
}

pub fn parse_entity_kind(raw: &str) -> ErpResult<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pre_order" => Ok("pre_order"),
        "sales_order" => Ok("sales_order"),
        "quote" => Ok("quote"),
        "customer" => Ok("customer"),
        "purchase_order" => Ok("purchase_order"),
        "work_order" => Ok("work_order"),
        "eco" => Ok("eco"),
        "ncr" => Ok("ncr"),
        "general" => Ok("general"),
        other => Err(ErpError::Validation(format!(
            "unsupported entity kind '{other}'"
        ))),
    }
}

pub fn parse_sla_due_at(raw: &str) -> ErpResult<DateTime<Utc>> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.with_timezone(&Utc));
    }
    if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
        && let Some(ndt) = date.and_hms_opt(23, 59, 59)
    {
        return Ok(DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc));
    }
    Err(ErpError::Validation(format!(
        "invalid due date '{trimmed}': supply an ISO-8601 timestamp or YYYY-MM-DD date"
    )))
}

pub(crate) fn trim_opt(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub(crate) fn resolve_company(
    known_companies: &[CompanyCode],
    allowed_companies: &[CompanyCode],
    requested: Option<&str>,
) -> ErpResult<CompanyCode> {
    if let Some(code) = trim_opt(requested) {
        return Ok(CompanyCode::new(code));
    }
    if let Some(first_known) = known_companies
        .iter()
        .find(|c| allowed_companies.is_empty() || allowed_companies.contains(c))
    {
        return Ok(first_known.clone());
    }
    if let Some(first_allowed) = allowed_companies.first() {
        return Ok(first_allowed.clone());
    }
    Ok(CompanyCode::new("US01"))
}
