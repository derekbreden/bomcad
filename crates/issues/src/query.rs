use bomcad_erp_core::{ErpError, ErpResult};
use rusqlite::types::Value as SqlValue;

use crate::engine::{report_day, trimmed};
use crate::model::{IssueFilter, IssueType, LinkedEntityKind, Priority, StatusCategory};
use crate::store::{OPEN_BLOCKERS, format_date};

const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 500;

/// Parameterized SQL WHERE / ORDER BY fragments generated from an [`IssueFilter`].
pub struct CompiledIssueQuery {
    pub where_sql: String,
    pub match_sql: String,
    pub order_by_sql: String,
    pub params: Vec<SqlValue>,
    pub limit: usize,
    pub offset: usize,
}

/// Compiles structured filters and an optional Jira-style `query` string into parameterized SQL.
///
/// Supported query clauses (joined by `AND`, case-insensitive keywords):
/// - `project = ENG`, `project != ENG`
/// - `blocked = true` or `blocked = false`
/// - `status = in_progress`, `status != done`
/// - `category = in_progress` or `status_category = in_progress` (`todo`, `in_progress`, `done`)
/// - `type = bug` or `issue_type = bug` (`epic`, `story`, `task`, `bug`, `subtask`, `change_request`)
/// - `priority = high`, `priority >= high`, `priority <= medium`, `priority != lowest`
/// - `assignee = alice`, `assignee = unassigned` (or `empty`), `assignee != unassigned`
/// - `reporter = bob`
/// - `sprint = "Friday release"`, `sprint = <id>`, `sprint = backlog` (or `empty`), `sprint != backlog`
/// - `label = eco-blocker`, `label != eco-blocker`
/// - `component = hydraulics`, `component != hydraulics`
/// - `parent = ENG-1`, `parent != ENG-1`
/// - `linked_entity = eco:ECO-2026-004`, `linked_entity != part:PN-100`
/// - `text ~ "valve housing"`, `text = "valve housing"`
/// - Optional trailing `ORDER BY <field> [ASC|DESC], ...` where field is one of
///   `priority`, `rank`, `created` (`created_at`), `updated` (`updated_at`), `due` (`due_date`),
///   or `key`.
pub fn compile_filter(
    filter: &IssueFilter,
    allowed_companies: &[String],
) -> ErpResult<CompiledIssueQuery> {
    let mut clauses: Vec<String> = Vec::new();
    let mut params: Vec<SqlValue> = Vec::new();
    let mut order_by_sql = "i.rank ASC, i.created_at DESC".to_string();
    // The SELECT and WHERE both refer to the same first parameter.
    let match_sql = if let Some(text) = trimmed(filter.text.as_deref()) {
        let source = text_match(text, &mut params);
        clauses.push(format!("({source}) IS NOT NULL"));
        order_by_sql = format!(
            "lower(i.issue_key) = ?1 DESC, instr(lower(i.title), ?1) > 0 DESC, {order_by_sql}"
        );
        source
    } else {
        "NULL".to_string()
    };

    if !allowed_companies.is_empty() {
        let placeholders = vec!["?"; allowed_companies.len()].join(", ");
        clauses.push(format!("i.company IN ({placeholders})"));
        for co in allowed_companies {
            params.push(SqlValue::Text(co.clone()));
        }
    }

    if let Some(project) = trimmed(filter.project_key.as_deref()) {
        push_text_cmp("i.project_key", "=", project.to_ascii_uppercase(), &mut clauses, &mut params);
    }
    if let Some(status) = trimmed(filter.status.as_deref()) {
        push_text_cmp("i.status", "=", status.to_ascii_lowercase(), &mut clauses, &mut params);
    }
    if let Some(cat) = filter.status_category {
        push_text_cmp("i.status_category", "=", cat.as_str().to_string(), &mut clauses, &mut params);
    }
    if let Some(kind) = filter.issue_type {
        push_text_cmp("i.issue_type", "=", kind.as_str().to_string(), &mut clauses, &mut params);
    }
    if let Some(priority) = filter.priority {
        push_text_cmp("i.priority", "=", priority.as_str().to_string(), &mut clauses, &mut params);
    }
    if filter.unassigned_only {
        clauses.push("i.assignee_id IS NULL".into());
    } else if let Some(assignee) = trimmed(filter.assignee_id.as_deref()) {
        push_text_cmp("i.assignee_id", "=", assignee.to_string(), &mut clauses, &mut params);
    }
    if let Some(reporter) = trimmed(filter.reporter_id.as_deref()) {
        push_text_cmp("i.reporter_id", "=", reporter.to_string(), &mut clauses, &mut params);
    }
    if filter.backlog_only {
        clauses.push("i.sprint_id IS NULL".into());
    } else if let Some(sprint_id) = trimmed(filter.sprint_id.as_deref()) {
        push_text_cmp("i.sprint_id", "=", sprint_id.to_string(), &mut clauses, &mut params);
    }
    if let Some(parent) = trimmed(filter.parent_key.as_deref()) {
        push_text_cmp("i.parent_key", "=", parent.to_ascii_uppercase(), &mut clauses, &mut params);
    }
    if let Some(label) = trimmed(filter.label.as_deref()) {
        push_json_tag_clause("i.labels_json", "=", label, &mut clauses, &mut params);
    }
    if let Some(comp) = trimmed(filter.component.as_deref()) {
        push_json_tag_clause("i.components_json", "=", comp, &mut clauses, &mut params);
    }
    if let Some(ek) = filter.linked_entity_kind {
        let eid = trimmed(filter.linked_entity_id.as_deref());
        push_linked_entity_clause("=", ek, eid, &mut clauses, &mut params);
    }
    if filter.overdue_only {
        let today = format_date(report_day(filter.as_of));
        clauses.push("i.due_date IS NOT NULL AND i.due_date < ? AND i.status_category != 'done'".into());
        params.push(SqlValue::Text(today));
    }
    if let Some(raw_q) = trimmed(filter.query.as_deref())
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
        match_sql,
        order_by_sql,
        params,
        limit,
        offset: filter.offset,
    })
}

fn push_text_cmp(
    col: &str,
    sql_op: &str,
    val: String,
    clauses: &mut Vec<String>,
    params: &mut Vec<SqlValue>,
) {
    clauses.push(format!("{col} {sql_op} ?"));
    params.push(SqlValue::Text(val));
}

fn push_json_tag_clause(
    json_col: &str,
    sql_op: &str,
    raw_value: &str,
    clauses: &mut Vec<String>,
    params: &mut Vec<SqlValue>,
) {
    let prefix = if sql_op == "=" { "EXISTS" } else { "NOT EXISTS" };
    clauses.push(format!("{prefix} (SELECT 1 FROM json_each({json_col}) WHERE value = ?)"));
    params.push(SqlValue::Text(raw_value.to_ascii_lowercase()));
}

fn push_linked_entity_clause(
    sql_op: &str,
    entity_kind: LinkedEntityKind,
    entity_id: Option<&str>,
    clauses: &mut Vec<String>,
    params: &mut Vec<SqlValue>,
) {
    let prefix = if sql_op == "=" { "EXISTS" } else { "NOT EXISTS" };
    if let Some(id) = entity_id {
        clauses.push(format!(
            "{prefix} (SELECT 1 FROM issues_links l \
             WHERE l.issue_key = i.issue_key AND l.target_kind = 'domain_entity' \
               AND l.entity_kind = ? AND l.entity_id = ?)"
        ));
        params.push(SqlValue::Text(entity_kind.as_str().to_string()));
        params.push(SqlValue::Text(id.to_string()));
    } else {
        clauses.push(format!(
            "{prefix} (SELECT 1 FROM issues_links l \
             WHERE l.issue_key = i.issue_key AND l.target_kind = 'domain_entity' \
               AND l.entity_kind = ?)"
        ));
        params.push(SqlValue::Text(entity_kind.as_str().to_string()));
    }
}

fn text_match(raw: &str, params: &mut Vec<SqlValue>) -> String {
    params.push(SqlValue::Text(raw.to_ascii_lowercase()));
    let n = params.len();
    format!(
        "CASE
            WHEN instr(i.search_text, ?{n}) THEN 'ticket'
            WHEN EXISTS (SELECT 1 FROM issues_attachments a WHERE a.issue_key = i.issue_key
                         AND instr(lower(a.filename), ?{n})) THEN 'attachment'
            WHEN EXISTS (SELECT 1 FROM issues_comments c WHERE c.issue_key = i.issue_key
                         AND instr(lower(c.body), ?{n})) THEN 'comment'
            WHEN EXISTS (SELECT 1 FROM issues_links l WHERE l.issue_key = i.issue_key
                         AND l.target_kind = 'domain_entity'
                         AND (instr(lower(l.entity_id), ?{n}) OR instr(lower(l.label), ?{n}))) THEN 'link'
         END"
    )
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
                return Err(ErpError::Validation(
                    "unterminated quoted string in query".into(),
                ));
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
                return Err(ErpError::Validation(
                    "expected 'BY' after 'ORDER' in query".into(),
                ));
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
            push_text_cmp("i.project_key", sql_op, raw_value.to_ascii_uppercase(), clauses, params);
        }
        "blocked" => {
            let equal = eq_or_ne(field, op)? == "=";
            let blocked = raw_value.to_ascii_lowercase().parse::<bool>()
                .map_err(|_| ErpError::Validation("Try blocked = true or blocked = false.".into()))?;
            let prefix = if blocked == equal { "" } else { "NOT " };
            clauses.push(format!("{prefix}EXISTS ({OPEN_BLOCKERS})"));
        }
        "status" => {
            let sql_op = eq_or_ne(field, op)?;
            push_text_cmp("i.status", sql_op, raw_value.to_ascii_lowercase(), clauses, params);
        }
        "category" | "status_category" => {
            let sql_op = eq_or_ne(field, op)?;
            let cat = StatusCategory::from_db(&raw_value.to_ascii_lowercase()).ok_or_else(|| {
                ErpError::Validation(format!("unknown status category '{raw_value}'"))
            })?;
            push_text_cmp("i.status_category", sql_op, cat.as_str().to_string(), clauses, params);
        }
        "type" | "issue_type" => {
            let sql_op = eq_or_ne(field, op)?;
            let kind = IssueType::from_db(&raw_value.to_ascii_lowercase()).ok_or_else(|| {
                ErpError::Validation(format!("unknown issue type '{raw_value}'"))
            })?;
            push_text_cmp("i.issue_type", sql_op, kind.as_str().to_string(), clauses, params);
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
                clauses.push(if sql_op == "=" {
                    "i.assignee_id IS NULL".into()
                } else {
                    "i.assignee_id IS NOT NULL".into()
                });
            } else {
                push_text_cmp("i.assignee_id", sql_op, raw_value.to_string(), clauses, params);
            }
        }
        "reporter" => {
            let sql_op = eq_or_ne(field, op)?;
            push_text_cmp("i.reporter_id", sql_op, raw_value.to_string(), clauses, params);
        }
        "sprint" => {
            let sql_op = eq_or_ne(field, op)?;
            if raw_value.eq_ignore_ascii_case("backlog") || raw_value.eq_ignore_ascii_case("empty") {
                clauses.push(if sql_op == "=" {
                    "i.sprint_id IS NULL".into()
                } else {
                    "i.sprint_id IS NOT NULL".into()
                });
            } else {
                let test = if sql_op == "=" { "EXISTS" } else { "NOT EXISTS" };
                clauses.push(format!(
                    "{test} (SELECT 1 FROM issues_sprints s
                     WHERE s.id = i.sprint_id AND s.project_key = i.project_key
                       AND (s.id = ? OR s.name = ? COLLATE NOCASE))"
                ));
                params.extend([SqlValue::Text(raw_value.into()), SqlValue::Text(raw_value.into())]);
            }
        }
        "parent" => {
            let sql_op = eq_or_ne(field, op)?;
            push_text_cmp("i.parent_key", sql_op, raw_value.to_ascii_uppercase(), clauses, params);
        }
        "label" => {
            let sql_op = eq_or_ne(field, op)?;
            push_json_tag_clause("i.labels_json", sql_op, raw_value, clauses, params);
        }
        "component" => {
            let sql_op = eq_or_ne(field, op)?;
            push_json_tag_clause("i.components_json", sql_op, raw_value, clauses, params);
        }
        "linked_entity" => {
            let sql_op = eq_or_ne(field, op)?;
            let (kind_raw, id_raw) = raw_value.split_once(':').ok_or_else(|| {
                ErpError::Validation("linked_entity value must use 'kind:id' format".into())
            })?;
            let kind = LinkedEntityKind::from_db(&kind_raw.to_ascii_lowercase()).ok_or_else(|| {
                ErpError::Validation(format!("unknown linked entity kind '{kind_raw}'"))
            })?;
            push_linked_entity_clause(sql_op, kind, Some(id_raw), clauses, params);
        }
        "text" => {
            if op != "~" && op != "=" {
                return Err(ErpError::Validation(
                    "field 'text' only supports '~' or '='".into(),
                ));
            }
            clauses.push(format!("({}) IS NOT NULL", text_match(raw_value, params)));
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
                return Err(ErpError::Validation(
                    "expected comma between ORDER BY terms".into(),
                ));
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
