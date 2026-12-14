use bomcad_erp_core::{ErpError, ErpResult};
use chrono::Utc;
use rusqlite::types::Value as SqlValue;

use crate::model::{IssueFilter, IssueType, LinkedEntityKind, Priority, StatusCategory};

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 500;

/// Parameterized SQL WHERE / ORDER BY fragments generated from an [`IssueFilter`].
pub struct CompiledIssueQuery {
    pub where_sql: String,
    pub order_by_sql: String,
    pub params: Vec<SqlValue>,
    pub limit: usize,
    pub offset: usize,
}

/// Compiles structured filters and an optional Jira-style `query` string into safe parameterized SQL.
///
/// Supported query clauses (joined by `AND`, case-insensitive keywords):
/// - `project = ENG`, `project != ENG`
/// - `status = in_progress`, `status != done`
/// - `category = in_progress` (`todo`, `in_progress`, `done`)
/// - `type = bug` (`epic`, `story`, `task`, `bug`, `subtask`, `change_request`)
/// - `priority = high`, `priority >= high`, `priority <= medium`, `priority != lowest`
/// - `assignee = alice`, `assignee = unassigned`, `assignee != unassigned`
/// - `reporter = bob`
/// - `sprint = <id>`, `sprint = backlog`
/// - `label = eco-blocker`
/// - `component = hydraulics`
/// - `parent = ENG-1`
/// - `text ~ "valve housing"`
/// - Optional trailing `ORDER BY <field> [ASC|DESC], ...` where field is one of
///   `priority`, `rank`, `created`, `updated`, `due`, `key`.
pub fn compile_filter(
    filter: &IssueFilter,
    allowed_companies: &[String],
) -> ErpResult<CompiledIssueQuery> {
    let mut clauses: Vec<String> = Vec::new();
    let mut params: Vec<SqlValue> = Vec::new();

    if !allowed_companies.is_empty() {
        let placeholders = vec!["?"; allowed_companies.len()].join(", ");
        clauses.push(format!("i.company IN ({placeholders})"));
        for co in allowed_companies {
            params.push(SqlValue::Text(co.clone()));
        }
    }

    if let Some(project) = filter.project_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("i.project_key = ?".into());
        params.push(SqlValue::Text(project.to_ascii_uppercase()));
    }
    if let Some(status) = filter.status.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("i.status = ?".into());
        params.push(SqlValue::Text(status.to_ascii_lowercase()));
    }
    if let Some(cat) = filter.status_category {
        clauses.push("i.status_category = ?".into());
        params.push(SqlValue::Text(cat.as_str().to_string()));
    }
    if let Some(kind) = filter.issue_type {
        clauses.push("i.issue_type = ?".into());
        params.push(SqlValue::Text(kind.as_str().to_string()));
    }
    if let Some(priority) = filter.priority {
        clauses.push("i.priority = ?".into());
        params.push(SqlValue::Text(priority.as_str().to_string()));
    }
    if filter.unassigned_only {
        clauses.push("i.assignee_id IS NULL".into());
    } else if let Some(assignee) = filter.assignee_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("i.assignee_id = ?".into());
        params.push(SqlValue::Text(assignee.to_string()));
    }
    if let Some(reporter) = filter.reporter_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("i.reporter_id = ?".into());
        params.push(SqlValue::Text(reporter.to_string()));
    }
    if filter.backlog_only {
        clauses.push("i.sprint_id IS NULL".into());
    } else if let Some(sprint_id) = filter.sprint_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("i.sprint_id = ?".into());
        params.push(SqlValue::Text(sprint_id.to_string()));
    }
    if let Some(parent) = filter.parent_key.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("i.parent_key = ?".into());
        params.push(SqlValue::Text(parent.to_ascii_uppercase()));
    }
    if let Some(label) = filter.label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("EXISTS (SELECT 1 FROM json_each(i.labels_json) WHERE value = ?)".into());
        params.push(SqlValue::Text(label.to_ascii_lowercase()));
    }
    if let Some(comp) = filter.component.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("EXISTS (SELECT 1 FROM json_each(i.components_json) WHERE value = ?)".into());
        params.push(SqlValue::Text(comp.to_ascii_lowercase()));
    }
    if let (Some(ek), Some(eid)) = (
        filter.linked_entity_kind,
        filter.linked_entity_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    ) {
        clauses.push(
            "EXISTS (SELECT 1 FROM issues_links l WHERE l.issue_key = i.issue_key AND l.target_kind = 'domain_entity' AND l.entity_kind = ? AND l.entity_id = ?)".into(),
        );
        params.push(SqlValue::Text(ek.as_str().to_string()));
        params.push(SqlValue::Text(eid.to_string()));
    } else if let Some(ek) = filter.linked_entity_kind {
        clauses.push(
            "EXISTS (SELECT 1 FROM issues_links l WHERE l.issue_key = i.issue_key AND l.target_kind = 'domain_entity' AND l.entity_kind = ?)".into(),
        );
        params.push(SqlValue::Text(ek.as_str().to_string()));
    }
    if filter.overdue_only {
        let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();
        clauses.push("i.due_date IS NOT NULL AND i.due_date < ? AND i.status_category != 'done'".into());
        params.push(SqlValue::Text(today));
    }
    if let Some(text) = filter.text.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        clauses.push("i.search_text LIKE ?".into());
        params.push(SqlValue::Text(format!("%{}%", text.to_ascii_lowercase())));
    }

    let mut order_by_sql = "i.rank ASC, i.created_at DESC".to_string();
    if let Some(raw_q) = filter.query.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && let Some(custom_order) = parse_query_language(raw_q, &mut clauses, &mut params)?
    {
        order_by_sql = custom_order;
    }

    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", clauses.join(" AND "))
    };
    let limit = filter.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);

    Ok(CompiledIssueQuery {
        where_sql,
        order_by_sql,
        params,
        limit,
        offset: filter.offset,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(String),
    Quoted(String),
    Op(String),
    Comma,
}

fn tokenize(input: &str) -> ErpResult<Vec<Token>> {
    let mut out = Vec::new();
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == ',' {
            out.push(Token::Comma);
            i += 1;
            continue;
        }
        if c == '"' || c == '\'' {
            let quote = c;
            i += 1;
            let mut buf = String::new();
            let mut closed = false;
            while i < chars.len() {
                if chars[i] == '\\' && i + 1 < chars.len() {
                    buf.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    closed = true;
                    i += 1;
                    break;
                }
                buf.push(chars[i]);
                i += 1;
            }
            if !closed {
                return Err(ErpError::Validation("unterminated quoted string in query".into()));
            }
            out.push(Token::Quoted(buf));
            continue;
        }
        if matches!(c, '=' | '!' | '>' | '<' | '~') {
            let mut op = String::new();
            op.push(c);
            if i + 1 < chars.len() && chars[i + 1] == '=' {
                op.push('=');
                i += 2;
            } else {
                i += 1;
            }
            out.push(Token::Op(op));
            continue;
        }
        let start = i;
        while i < chars.len()
            && !chars[i].is_whitespace()
            && !matches!(chars[i], '=' | '!' | '>' | '<' | '~' | ',' | '"' | '\'')
        {
            i += 1;
        }
        out.push(Token::Word(chars[start..i].iter().collect()));
    }
    Ok(out)
}

fn parse_query_language(
    input: &str,
    clauses: &mut Vec<String>,
    params: &mut Vec<SqlValue>,
) -> ErpResult<Option<String>> {
    let tokens = tokenize(input)?;
    if tokens.is_empty() {
        return Ok(None);
    }

    let mut i = 0;
    let mut custom_order: Option<String> = None;

    while i < tokens.len() {
        if is_word(&tokens[i], "ORDER") {
            if i + 1 >= tokens.len() || !is_word(&tokens[i + 1], "BY") {
                return Err(ErpError::Validation("expected 'BY' after 'ORDER' in query".into()));
            }
            i += 2;
            custom_order = Some(parse_order_by(&tokens[i..])?);
            break;
        }

        let field = expect_word(&tokens, i, "field name")?.to_ascii_lowercase();
        let op = match tokens.get(i + 1) {
            Some(Token::Op(o)) => o.as_str(),
            _ => {
                return Err(ErpError::Validation(format!(
                    "expected comparison operator after field '{field}'"
                )));
            }
        };
        let value = match tokens.get(i + 2) {
            Some(Token::Word(w)) | Some(Token::Quoted(w)) => w.as_str(),
            _ => {
                return Err(ErpError::Validation(format!(
                    "expected value after '{field} {op}'"
                )));
            }
        };

        compile_clause(&field, op, value, clauses, params)?;
        i += 3;

        if i < tokens.len() {
            if is_word(&tokens[i], "AND") {
                i += 1;
                if i >= tokens.len() {
                    return Err(ErpError::Validation("trailing 'AND' in query".into()));
                }
            } else if is_word(&tokens[i], "ORDER") {
                continue;
            } else {
                return Err(ErpError::Validation(
                    "expected 'AND' or 'ORDER BY' between query clauses".into(),
                ));
            }
        }
    }

    Ok(custom_order)
}

fn compile_clause(
    field: &str,
    op: &str,
    raw_value: &str,
    clauses: &mut Vec<String>,
    params: &mut Vec<SqlValue>,
) -> ErpResult<()> {
    match field {
        "project" => {
            let sql_op = eq_or_ne(field, op)?;
            clauses.push(format!("i.project_key {sql_op} ?"));
            params.push(SqlValue::Text(raw_value.to_ascii_uppercase()));
        }
        "status" => {
            let sql_op = eq_or_ne(field, op)?;
            clauses.push(format!("i.status {sql_op} ?"));
            params.push(SqlValue::Text(raw_value.to_ascii_lowercase()));
        }
        "category" | "status_category" => {
            let sql_op = eq_or_ne(field, op)?;
            let cat = StatusCategory::from_db(&raw_value.to_ascii_lowercase()).ok_or_else(|| {
                ErpError::Validation(format!("unknown status category '{raw_value}'"))
            })?;
            clauses.push(format!("i.status_category {sql_op} ?"));
            params.push(SqlValue::Text(cat.as_str().to_string()));
        }
        "type" | "issue_type" => {
            let sql_op = eq_or_ne(field, op)?;
            let kind = IssueType::from_db(&raw_value.to_ascii_lowercase()).ok_or_else(|| {
                ErpError::Validation(format!("unknown issue type '{raw_value}'"))
            })?;
            clauses.push(format!("i.issue_type {sql_op} ?"));
            params.push(SqlValue::Text(kind.as_str().to_string()));
        }
        "priority" => {
            let sql_op = match op {
                "=" => "=",
                "!=" => "!=",
                ">" => ">",
                ">=" => ">=",
                "<" => "<",
                "<=" => "<=",
                _ => {
                    return Err(ErpError::Validation(format!(
                        "unsupported operator '{op}' for priority"
                    )));
                }
            };
            let priority = Priority::from_db(&raw_value.to_ascii_lowercase()).ok_or_else(|| {
                ErpError::Validation(format!("unknown priority '{raw_value}'"))
            })?;
            clauses.push(format!("i.priority_weight {sql_op} ?"));
            params.push(SqlValue::Integer(i64::from(priority.weight())));
        }
        "assignee" => {
            let sql_op = eq_or_ne(field, op)?;
            if raw_value.eq_ignore_ascii_case("unassigned")
                || raw_value.eq_ignore_ascii_case("empty")
            {
                if sql_op == "=" {
                    clauses.push("i.assignee_id IS NULL".into());
                } else {
                    clauses.push("i.assignee_id IS NOT NULL".into());
                }
            } else {
                clauses.push(format!("i.assignee_id {sql_op} ?"));
                params.push(SqlValue::Text(raw_value.to_string()));
            }
        }
        "reporter" => {
            let sql_op = eq_or_ne(field, op)?;
            clauses.push(format!("i.reporter_id {sql_op} ?"));
            params.push(SqlValue::Text(raw_value.to_string()));
        }
        "sprint" => {
            let sql_op = eq_or_ne(field, op)?;
            if raw_value.eq_ignore_ascii_case("backlog") || raw_value.eq_ignore_ascii_case("empty") {
                if sql_op == "=" {
                    clauses.push("i.sprint_id IS NULL".into());
                } else {
                    clauses.push("i.sprint_id IS NOT NULL".into());
                }
            } else {
                clauses.push(format!("i.sprint_id {sql_op} ?"));
                params.push(SqlValue::Text(raw_value.to_string()));
            }
        }
        "parent" => {
            let sql_op = eq_or_ne(field, op)?;
            clauses.push(format!("i.parent_key {sql_op} ?"));
            params.push(SqlValue::Text(raw_value.to_ascii_uppercase()));
        }
        "label" => {
            let sql_op = eq_or_ne(field, op)?;
            let prefix = if sql_op == "=" { "EXISTS" } else { "NOT EXISTS" };
            clauses.push(format!(
                "{prefix} (SELECT 1 FROM json_each(i.labels_json) WHERE value = ?)"
            ));
            params.push(SqlValue::Text(raw_value.to_ascii_lowercase()));
        }
        "component" => {
            let sql_op = eq_or_ne(field, op)?;
            let prefix = if sql_op == "=" { "EXISTS" } else { "NOT EXISTS" };
            clauses.push(format!(
                "{prefix} (SELECT 1 FROM json_each(i.components_json) WHERE value = ?)"
            ));
            params.push(SqlValue::Text(raw_value.to_ascii_lowercase()));
        }
        "linked_entity" => {
            let sql_op = eq_or_ne(field, op)?;
            let (kind_raw, id_raw) = raw_value.split_once(':').ok_or_else(|| {
                ErpError::Validation("linked_entity value must use 'kind:id' format".into())
            })?;
            let kind = LinkedEntityKind::from_db(&kind_raw.to_ascii_lowercase()).ok_or_else(|| {
                ErpError::Validation(format!("unknown linked entity kind '{kind_raw}'"))
            })?;
            let prefix = if sql_op == "=" { "EXISTS" } else { "NOT EXISTS" };
            clauses.push(format!(
                "{prefix} (SELECT 1 FROM issues_links l WHERE l.issue_key = i.issue_key AND l.target_kind = 'domain_entity' AND l.entity_kind = ? AND l.entity_id = ?)"
            ));
            params.push(SqlValue::Text(kind.as_str().to_string()));
            params.push(SqlValue::Text(id_raw.to_string()));
        }
        "text" => {
            if op != "~" && op != "=" {
                return Err(ErpError::Validation(
                    "field 'text' only supports '~' or '='".into(),
                ));
            }
            clauses.push("i.search_text LIKE ?".into());
            params.push(SqlValue::Text(format!("%{}%", raw_value.to_ascii_lowercase())));
        }
        other => {
            return Err(ErpError::Validation(format!(
                "unsupported query field '{other}'"
            )));
        }
    }
    Ok(())
}

fn eq_or_ne(field: &str, op: &str) -> ErpResult<&'static str> {
    match op {
        "=" => Ok("="),
        "!=" => Ok("!="),
        _ => Err(ErpError::Validation(format!(
            "unsupported operator '{op}' for field '{field}'"
        ))),
    }
}

fn parse_order_by(tokens: &[Token]) -> ErpResult<String> {
    if tokens.is_empty() {
        return Err(ErpError::Validation("empty ORDER BY clause in query".into()));
    }
    let mut parts = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let field = expect_word(tokens, i, "ORDER BY field")?.to_ascii_lowercase();
        let column = match field.as_str() {
            "priority" => "i.priority_weight",
            "rank" => "i.rank",
            "created" | "created_at" => "i.created_at",
            "updated" | "updated_at" => "i.updated_at",
            "due" | "due_date" => "i.due_date",
            "key" => "i.issue_key",
            other => {
                return Err(ErpError::Validation(format!(
                    "unsupported ORDER BY field '{other}'"
                )));
            }
        };
        i += 1;
        let dir = if i < tokens.len() && is_word(&tokens[i], "ASC") {
            i += 1;
            "ASC"
        } else if i < tokens.len() && is_word(&tokens[i], "DESC") {
            i += 1;
            "DESC"
        } else {
            "ASC"
        };
        parts.push(format!("{column} {dir}"));
        if i < tokens.len() {
            if tokens[i] == Token::Comma {
                i += 1;
                if i >= tokens.len() {
                    return Err(ErpError::Validation("trailing comma in ORDER BY".into()));
                }
            } else {
                return Err(ErpError::Validation("expected comma between ORDER BY terms".into()));
            }
        }
    }
    Ok(parts.join(", "))
}

fn is_word(tok: &Token, expected: &str) -> bool {
    matches!(tok, Token::Word(w) if w.eq_ignore_ascii_case(expected))
}

fn expect_word<'a>(tokens: &'a [Token], idx: usize, what: &str) -> ErpResult<&'a str> {
    match tokens.get(idx) {
        Some(Token::Word(w)) => Ok(w.as_str()),
        _ => Err(ErpError::Validation(format!("expected {what} in query"))),
    }
}
