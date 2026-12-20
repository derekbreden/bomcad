//! Bank statement parsers for CSV, OFX/QFX, and Plaid feeds.

use super::*;

// ============================================================================
// Real US Bank CSV Parser (Chase, Amex, Mercury, Capital One, Pinnacle, QBO CSV)
// ============================================================================

pub(super) struct ParsedCsvInternal {
    pub(super) lines: Vec<RawStatementLine>,
    pub(super) has_debit_credit_columns: bool,
    pub(super) detected_chase_cc_negative_sales: bool,
}

/// Parses real-world US bank & credit-card CSV statements (Chase, Amex, Mercury, Capital One,
/// Pinnacle Bank, QuickBooks exports) supporting all US date formats, currency formatting,
/// parenthesized negatives `($74.20)`, and two-column `Debit`/`Credit` layouts (`Credit - Debit`).
pub fn parse_csv_statement(raw: &str) -> ErpResult<Vec<RawStatementLine>> {
    parse_csv_statement_with_map(raw, None)
}

/// Parses a US bank/card CSV statement with an optional explicit [`CsvColumnMap`] override.
pub fn parse_csv_statement_with_map(
    raw: &str,
    column_map: Option<&CsvColumnMap>,
) -> ErpResult<Vec<RawStatementLine>> {
    Ok(parse_csv_statement_internal(raw, column_map)?.lines)
}

pub(super) fn normalize_csv_header(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('\u{feff}')
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn resolve_explicit_col(headers: &[String], spec: &str) -> ErpResult<usize> {
    let trimmed = spec.trim();
    if let Ok(idx) = trimmed.parse::<usize>()
        && idx < headers.len()
    {
        return Ok(idx);
    }
    let norm = normalize_csv_header(trimmed);
    headers
        .iter()
        .position(|h| h == &norm)
        .ok_or_else(|| ErpError::Validation(format!("CSV column override '{spec}' not found")))
}

pub(super) fn find_header_by_priority(headers: &[String], candidates: &[&str]) -> Option<usize> {
    for &cand in candidates {
        if let Some(pos) = headers.iter().position(|h| h == cand) {
            return Some(pos);
        }
    }
    None
}

/// Parses all real-world US bank date formats:
/// `YYYY-MM-DD`, `YYYY/MM/DD`, `MM/DD/YYYY`, `M/D/YYYY`, `MM-DD-YYYY`, `M-D-YYYY`,
/// `MM/DD/YY`, `M/D/YY`, `MM-DD-YY`, `M-D-YY`, plus ISO timestamp prefixes.
pub fn parse_flexible_us_date(raw: &str, explicit_format: Option<&str>) -> ErpResult<NaiveDate> {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return Err(ErpError::Validation("empty date value".into()));
    }
    if let Some(fmt) = explicit_format.map(str::trim).filter(|s| !s.is_empty()) {
        return NaiveDate::parse_from_str(trimmed, fmt).map_err(|e| {
            ErpError::Validation(format!("invalid date '{trimmed}' for format '{fmt}': {e}"))
        });
    }
    // Strip trailing time/timezone portion if present (e.g. `2026-06-12T14:30:00Z` or `06/12/2026 12:00:00`).
    let date_part = trimmed
        .split(['T', ' '])
        .next()
        .unwrap_or(trimmed)
        .trim();

    // Dispatch strictly by 4-digit vs 2-digit year position so chrono's `%Y` never greedily
    // parses `6/5/26` as year `0006`!
    for sep in ['-', '/'] {
        let parts: Vec<&str> = date_part.split(sep).collect();
        if parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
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
                return Ok(d);
            }
        }
    }
    Err(ErpError::Validation(format!(
        "unsupported date format '{trimmed}' (expected YYYY-MM-DD, MM/DD/YYYY, M/D/YYYY, MM-DD-YYYY, MM/DD/YY, or M/D/YY)"
    )))
}

/// Parses currency-formatted bank amounts: `$1,234.56`, `-$74.20`, `$-74.20`, `($74.20)`, `(74.20)`, `74.20-`, `+$195.00`.
pub fn parse_flexible_money(raw: &str) -> ErpResult<Decimal> {
    let mut s = raw.trim().trim_matches('"').trim().to_string();
    if s.is_empty() {
        return Err(ErpError::Validation("empty money amount".into()));
    }
    let mut neg_markers = 0usize;
    if s.starts_with('(') && s.ends_with(')') && s.len() >= 2 {
        neg_markers += 1;
        s = s[1..s.len() - 1].trim().to_string();
    }
    if s.ends_with('-') {
        neg_markers += 1;
        s.pop();
        s = s.trim().to_string();
    }
    let mut t = s.as_str().trim();
    if let Some(rest) = t.strip_prefix("USD").or_else(|| t.strip_prefix("usd")) {
        t = rest.trim_start();
    }
    if let Some(rest) = t.strip_suffix("USD").or_else(|| t.strip_suffix("usd")) {
        t = rest.trim_end();
    }
    if let Some(rest) = t.strip_prefix('-') {
        neg_markers += 1;
        t = rest.trim_start();
    } else if let Some(rest) = t.strip_prefix('+') {
        if neg_markers > 0 {
            return Err(ErpError::Validation(format!(
                "ambiguous signed money amount '{raw}'"
            )));
        }
        t = rest.trim_start();
    }
    if let Some(rest) = t.strip_prefix('$') {
        t = rest.trim_start();
    }
    if let Some(rest) = t.strip_prefix('-') {
        neg_markers += 1;
        t = rest.trim_start();
    }
    if neg_markers > 1 {
        return Err(ErpError::Validation(format!(
            "ambiguous double-negated money amount '{raw}'"
        )));
    }
    let neg = neg_markers == 1;
    if t.is_empty() || t.chars().any(|c| c.is_whitespace() || c == '\u{00a0}') {
        return Err(ErpError::Validation(format!("invalid money amount '{raw}'")));
    }
    let (int_part, frac_part) = match t.split_once('.') {
        Some((i, f)) => {
            if f.contains('.') || f.contains(',') || !f.chars().all(|c| c.is_ascii_digit()) {
                return Err(ErpError::Validation(format!("invalid money amount '{raw}'")));
            }
            (i, Some(f))
        }
        None => (t, None),
    };
    let clean_int = if int_part.contains(',') {
        let mut groups = int_part.split(',');
        let first = groups.next().unwrap_or("");
        if first.is_empty()
            || first.len() > 3
            || !first.chars().all(|c| c.is_ascii_digit())
        {
            return Err(ErpError::Validation(format!(
                "invalid money amount '{raw}': commas must separate 3-digit thousands groups (use '.' for decimals)"
            )));
        }
        for grp in groups {
            if grp.len() != 3 || !grp.chars().all(|c| c.is_ascii_digit()) {
                return Err(ErpError::Validation(format!(
                    "invalid money amount '{raw}': commas must separate 3-digit thousands groups (use '.' for decimals)"
                )));
            }
        }
        int_part.replace(',', "")
    } else {
        if !int_part.chars().all(|c| c.is_ascii_digit()) {
            return Err(ErpError::Validation(format!("invalid money amount '{raw}'")));
        }
        int_part.to_string()
    };
    let cleaned = match frac_part {
        Some(f) => format!("{clean_int}.{f}"),
        None => clean_int,
    };
    let val = cleaned
        .parse::<Decimal>()
        .map_err(|e| ErpError::Validation(format!("invalid money amount '{raw}': {e}")))?;
    Ok(normalize_zero(if neg { -val.abs() } else { val }))
}

pub(super) fn parse_csv_statement_internal(
    raw: &str,
    column_map: Option<&CsvColumnMap>,
) -> ErpResult<ParsedCsvInternal> {
    let stripped = raw.trim_start_matches('\u{feff}');
    let mut rdr = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(stripped.as_bytes());
    let headers: Vec<String> = rdr
        .headers()
        .map_err(|e| ErpError::Validation(format!("invalid CSV header: {e}")))?
        .iter()
        .map(normalize_csv_header)
        .collect();

    let date_idx = if let Some(spec) = column_map.and_then(|m| m.date_column.as_deref()) {
        resolve_explicit_col(&headers, spec)?
    } else {
        find_header_by_priority(
            &headers,
            &[
                "posting date",
                "posting_date",
                "post date",
                "post_date",
                "posted date",
                "posted_date",
                "date",
                "date (utc)",
                "date utc",
                "date_utc",
                "transaction date",
                "transaction_date",
                "trans. date",
                "trans date",
                "trans_date",
                "txn date",
                "txn_date",
                "effective date",
                "settlement date",
                "trade date",
                "value date",
            ],
        )
        .ok_or_else(|| ErpError::Validation("CSV statement missing 'date' column".into()))?
    };

    // Secondary date column fallback (e.g. Chase Ink / Capital One have `Post Date` + `Transaction Date`,
    // where pending items may have empty `Post Date` and populated `Transaction Date`).
    let fallback_date_idx = if column_map.and_then(|m| m.date_column.as_ref()).is_some() {
        None
    } else {
        find_header_by_priority(
            &headers,
            &[
                "transaction date",
                "transaction_date",
                "trans. date",
                "trans date",
                "txn date",
                "txn_date",
            ],
        )
        .filter(|&i| i != date_idx)
    };

    let desc_idx = if let Some(spec) = column_map.and_then(|m| m.description_column.as_deref()) {
        resolve_explicit_col(&headers, spec)?
    } else {
        // Prefer `description` / `merchant` / `payee` / `name` BEFORE `details` / `memo`,
        // because Chase Checking puts `"DEBIT"`/`"CREDIT"` in `Details` and the real payee in `Description`!
        find_header_by_priority(
            &headers,
            &[
                "description",
                "bank description",
                "transaction description",
                "original description",
                "merchant",
                "merchant name",
                "merchant_name",
                "payee",
                "vendor",
                "name",
                "memo",
                "details",
                "narrative",
                "particulars",
            ],
        )
        .ok_or_else(|| ErpError::Validation("CSV statement missing 'description' column".into()))?
    };

    let memo_extra_idx = if headers.get(desc_idx).map(String::as_str) == Some("description") {
        find_header_by_priority(&headers, &["memo", "note"]).filter(|&i| i != desc_idx)
    } else {
        None
    };

    let explicit_amt = column_map
        .and_then(|m| m.amount_column.as_deref())
        .map(|s| resolve_explicit_col(&headers, s))
        .transpose()?;
    let explicit_debit = column_map
        .and_then(|m| m.debit_column.as_deref())
        .map(|s| resolve_explicit_col(&headers, s))
        .transpose()?;
    let explicit_credit = column_map
        .and_then(|m| m.credit_column.as_deref())
        .map(|s| resolve_explicit_col(&headers, s))
        .transpose()?;

    let amt_idx = explicit_amt.or_else(|| {
        if explicit_debit.is_some() || explicit_credit.is_some() {
            None
        } else {
            find_header_by_priority(
                &headers,
                &[
                    "amount",
                    "amt",
                    "amount (usd)",
                    "transaction amount",
                    "net amount",
                    "value",
                    "total",
                ],
            )
        }
    });

    let (debit_idx, credit_idx) = if amt_idx.is_none() {
        let d_idx = explicit_debit.or_else(|| {
            find_header_by_priority(
                &headers,
                &[
                    "debit",
                    "debits",
                    "debit amount",
                    "withdrawal",
                    "withdrawals",
                    "payment",
                    "payments",
                    "outflow",
                    "charge",
                    "charges",
                    "money out",
                ],
            )
        });
        let c_idx = explicit_credit.or_else(|| {
            find_header_by_priority(
                &headers,
                &[
                    "credit",
                    "credits",
                    "credit amount",
                    "deposit",
                    "deposits",
                    "inflow",
                    "money in",
                ],
            )
        });
        if d_idx.is_none() && c_idx.is_none() {
            return Err(ErpError::Validation(
                "CSV statement missing 'amount' or 'debit'/'credit' columns".into(),
            ));
        }
        (d_idx, c_idx)
    } else {
        (None, None)
    };
    let has_debit_credit_columns = amt_idx.is_none() && (debit_idx.is_some() || credit_idx.is_some());

    let id_idx = if let Some(spec) = column_map.and_then(|m| m.external_id_column.as_deref()) {
        Some(resolve_explicit_col(&headers, spec)?)
    } else {
        find_header_by_priority(
            &headers,
            &[
                "id",
                "external_id",
                "external id",
                "fitid",
                "transaction id",
                "transaction_id",
                "trans id",
                "ref",
                "reference",
                "confirmation",
                "trace number",
            ],
        )
    };

    let check_idx = if let Some(spec) = column_map.and_then(|m| m.check_number_column.as_deref()) {
        Some(resolve_explicit_col(&headers, spec)?)
    } else {
        find_header_by_priority(
            &headers,
            &[
                "check number",
                "check_number",
                "check #",
                "check#",
                "check no",
                "check no.",
                "check or slip #",
                "check/slip #",
                "checknum",
                "check",
                "cheque number",
            ],
        )
    };

    let pending_idx = if let Some(spec) = column_map.and_then(|m| m.status_column.as_deref()) {
        Some(resolve_explicit_col(&headers, spec)?)
    } else {
        find_header_by_priority(&headers, &["pending", "status"])
    };

    let type_idx = find_header_by_priority(&headers, &["type", "transaction type", "txn type"]);
    let explicit_date_fmt = column_map.and_then(|m| m.date_format.as_deref());

    let mut out = Vec::new();
    let mut saw_neg_sale = false;
    let mut saw_pos_sale = false;

    for (row_num, rec) in rdr.records().enumerate() {
        let rec = rec.map_err(|e| {
            ErpError::Validation(format!("invalid CSV row {}: {e}", row_num + 2))
        })?;
        if rec.len() > headers.len()
            && rec.iter().skip(headers.len()).any(|f| !f.trim().is_empty())
        {
            return Err(ErpError::Validation(format!(
                "row {}: expected {} columns (matching header), got {} (unquoted comma in amount or description?)",
                row_num + 2,
                headers.len(),
                rec.len()
            )));
        }
        let mut raw_date = rec.get(date_idx).unwrap_or("").trim();
        let mut date_came_from_fallback = false;
        if raw_date.is_empty()
            && let Some(fb) = fallback_date_idx
        {
            raw_date = rec.get(fb).unwrap_or("").trim();
            date_came_from_fallback = true;
        }
        if raw_date.is_empty() {
            let row_has_content = rec.iter().any(|field| !field.trim().is_empty());
            if row_has_content {
                return Err(ErpError::Validation(format!(
                    "row {}: missing transaction date",
                    row_num + 2
                )));
            }
            continue;
        }
        let date = parse_flexible_us_date(raw_date, explicit_date_fmt).map_err(|e| {
            ErpError::Validation(format!("row {}: {e}", row_num + 2))
        })?;

        let base_desc = rec.get(desc_idx).unwrap_or("").trim();
        let extra_memo = memo_extra_idx
            .and_then(|i| rec.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let desc = match extra_memo {
            Some(m) if !base_desc.is_empty() && !base_desc.to_ascii_lowercase().contains(&m.to_ascii_lowercase()) => {
                format!("{base_desc} — {m}")
            }
            Some(m) if base_desc.is_empty() => m.to_string(),
            _ => base_desc.to_string(),
        };

        let amount = if let Some(a_idx) = amt_idx {
            let raw_amt = rec.get(a_idx).unwrap_or("").trim();
            if raw_amt.is_empty() {
                return Err(ErpError::Validation(format!(
                    "row {}: missing transaction amount",
                    row_num + 2
                )));
            }
            parse_flexible_money(raw_amt).map_err(|e| {
                ErpError::Validation(format!("row {}: {e}", row_num + 2))
            })?
        } else {
            let raw_debit = debit_idx.and_then(|i| rec.get(i)).unwrap_or("").trim();
            let raw_credit = credit_idx.and_then(|i| rec.get(i)).unwrap_or("").trim();
            if raw_debit.is_empty() && raw_credit.is_empty() {
                return Err(ErpError::Validation(format!(
                    "row {}: missing transaction amount (both debit and credit are blank)",
                    row_num + 2
                )));
            }
            let debit_mag = if raw_debit.is_empty() {
                Decimal::ZERO
            } else {
                parse_flexible_money(raw_debit)
                    .map_err(|e| ErpError::Validation(format!("row {} debit: {e}", row_num + 2)))?
                    .abs()
            };
            let credit_mag = if raw_credit.is_empty() {
                Decimal::ZERO
            } else {
                parse_flexible_money(raw_credit)
                    .map_err(|e| ErpError::Validation(format!("row {} credit: {e}", row_num + 2)))?
                    .abs()
            };
            if debit_mag > Decimal::ZERO && credit_mag > Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "row {}: ambiguous bank statement row has both non-zero debit ({}) and credit ({}); split into separate rows",
                    row_num + 2,
                    debit_mag,
                    credit_mag
                )));
            }
            normalize_zero(credit_mag - debit_mag)
        };

        if let Some(t_idx) = type_idx {
            let t_val = rec.get(t_idx).unwrap_or("").trim().to_ascii_lowercase();
            if matches!(t_val.as_str(), "sale" | "purchase" | "fee" | "charge") {
                if amount < Decimal::ZERO {
                    saw_neg_sale = true;
                } else if amount > Decimal::ZERO {
                    saw_pos_sale = true;
                }
            }
        }

        let external_id = id_idx
            .and_then(|i| rec.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let check_number = check_idx
            .and_then(|i| rec.get(i))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let pending = pending_idx
            .and_then(|i| rec.get(i))
            .map(|s| {
                matches!(
                    s.trim().to_ascii_lowercase().as_str(),
                    "true" | "1" | "pending" | "processing"
                )
            })
            .unwrap_or(date_came_from_fallback);

        out.push(RawStatementLine {
            date,
            external_id,
            description: desc,
            amount,
            pending,
            replaces_pending_id: None,
            removed: false,
            check_number,
        });
    }

    Ok(ParsedCsvInternal {
        lines: out,
        has_debit_credit_columns,
        detected_chase_cc_negative_sales: saw_neg_sale && !saw_pos_sale,
    })
}

// ============================================================================
// OFX / QFX / QBO Parser (SGML v1 & XML v2)
// ============================================================================

/// Parses SGML/XML OFX / QFX / QBO `<STMTTRN>` transaction blocks cleanly offline,
/// including `<CHECKNUM>`.
pub fn parse_ofx_statement(raw: &str) -> ErpResult<Vec<RawStatementLine>> {
    Ok(parse_ofx_statement_full(raw)?.lines)
}

/// Parses an OFX / QFX / QBO document into transactions PLUS envelope metadata:
/// `<CREDITCARDMSGSRSV1>`/`<CCSTMTTRNRS>`/`<CCACCTFROM>` detection, `<CHECKNUM>`,
/// `<LEDGERBAL><BALAMT>` + `<DTASOF>`, and `<DTSTART>` / `<DTEND>`.
pub fn parse_ofx_statement_full(raw: &str) -> ErpResult<ParsedOfxStatement> {
    let upper = raw.to_ascii_uppercase();
    let is_credit_card = upper.contains("<CREDITCARDMSGSRSV1>")
        || upper.contains("<CCSTMTTRNRS>")
        || upper.contains("<CCSTMTRS>")
        || upper.contains("<CCACCTFROM>");

    // Extract account ID from <BANKACCTFROM> or <CCACCTFROM>.
    let account_id = extract_ofx_section(raw, &upper, "CCACCTFROM")
        .or_else(|| extract_ofx_section(raw, &upper, "BANKACCTFROM"))
        .and_then(|sec| extract_ofx_tag(sec, "ACCTID"))
        .filter(|s| !s.is_empty());

    // Extract statement date range <DTSTART> / <DTEND> from <BANKTRANLIST> header (before first <STMTTRN>).
    let tranlist_header = if let Some(bt_pos) = upper.find("<BANKTRANLIST>") {
        let after = bt_pos + "<BANKTRANLIST>".len();
        let stop = upper[after..]
            .find("<STMTTRN>")
            .or_else(|| upper[after..].find("</BANKTRANLIST>"))
            .map(|rel| after + rel)
            .unwrap_or(raw.len());
        &raw[after..stop]
    } else {
        raw
    };
    let period_start = extract_ofx_tag(tranlist_header, "DTSTART")
        .and_then(|s| parse_ofx_date(&s).ok());
    let period_end = extract_ofx_tag(tranlist_header, "DTEND")
        .and_then(|s| parse_ofx_date(&s).ok());

    // Extract <LEDGERBAL><BALAMT> and <DTASOF> strictly inside <LEDGERBAL>.
    let (ledger_balance, balance_as_of) =
        if let Some(lb_sec) = extract_ofx_section(raw, &upper, "LEDGERBAL") {
            let bal = extract_ofx_tag(lb_sec, "BALAMT")
                .map(|s| parse_ofx_decimal(&s))
                .transpose()?;
            let as_of = extract_ofx_tag(lb_sec, "DTASOF")
                .and_then(|s| parse_ofx_date(&s).ok());
            (bal, as_of)
        } else {
            (None, None)
        };

    // Parse every <STMTTRN> block (works with or without closing </STMTTRN> tags in OFX 1.x SGML!).
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel_start) = upper[cursor..].find("<STMTTRN>") {
        let start = cursor + rel_start + "<STMTTRN>".len();
        let next_close = upper[start..].find("</STMTTRN>");
        let next_open = upper[start..].find("<STMTTRN>");
        let next_list_end = upper[start..].find("</BANKTRANLIST>");
        let end_rel = [next_close, next_open, next_list_end]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(raw.len() - start);
        let end = start + end_rel;
        let block = &raw[start..end];
        cursor = if next_close == Some(end_rel) {
            end + "</STMTTRN>".len()
        } else {
            end
        };

        let dt_raw = extract_ofx_tag(block, "DTPOSTED").unwrap_or_default();
        let date = parse_ofx_date(&dt_raw)?;

        let amt_raw = extract_ofx_tag(block, "TRNAMT")
            .ok_or_else(|| ErpError::Validation("OFX STMTTRN missing <TRNAMT>".into()))?;
        let amount = parse_ofx_decimal(&amt_raw)?;

        let fitid = extract_ofx_tag(block, "FITID").filter(|s| !s.is_empty());
        let check_number = extract_ofx_tag(block, "CHECKNUM").filter(|s| !s.is_empty());
        let name = extract_ofx_tag(block, "NAME")
            .map(|s| unescape_ofx_entities(&s))
            .unwrap_or_default();
        let memo = extract_ofx_tag(block, "MEMO")
            .map(|s| unescape_ofx_entities(&s))
            .unwrap_or_default();
        let description = match (name.is_empty(), memo.is_empty()) {
            (false, false) => {
                if name.eq_ignore_ascii_case(&memo) {
                    name
                } else {
                    format!("{name} — {memo}")
                }
            }
            (false, true) => name,
            (true, false) => memo,
            (true, true) => "OFX Transaction".to_string(),
        };
        out.push(RawStatementLine {
            date,
            external_id: fitid,
            description,
            amount,
            pending: false,
            replaces_pending_id: None,
            removed: false,
            check_number,
        });
    }

    Ok(ParsedOfxStatement {
        lines: out,
        is_credit_card,
        ledger_balance,
        balance_as_of,
        period_start,
        period_end,
        account_id,
    })
}

pub(super) fn extract_ofx_section<'a>(raw: &'a str, upper: &str, tag: &str) -> Option<&'a str> {
    let open = format!("<{}>", tag.to_ascii_uppercase());
    let close = format!("</{}>", tag.to_ascii_uppercase());
    let start_pos = upper.find(&open)? + open.len();
    let end_rel = upper[start_pos..]
        .find(&close)
        .or_else(|| upper[start_pos..].find("<AVAILBAL>"))
        .or_else(|| upper[start_pos..].find("</STMTRS>"))
        .or_else(|| upper[start_pos..].find("</CCSTMTRS>"))
        .unwrap_or(raw.len() - start_pos);
    Some(&raw[start_pos..start_pos + end_rel])
}

pub(super) fn parse_ofx_date(raw: &str) -> ErpResult<NaiveDate> {
    let dt_digits: String = raw.chars().filter(|c| c.is_ascii_digit()).take(8).collect();
    if dt_digits.len() != 8 {
        return Err(ErpError::Validation(format!(
            "invalid OFX date value '{raw}'"
        )));
    }
    NaiveDate::parse_from_str(&dt_digits, "%Y%m%d")
        .map_err(|e| ErpError::Validation(format!("invalid OFX date '{dt_digits}': {e}")))
}

pub(super) fn parse_ofx_decimal(raw: &str) -> ErpResult<Decimal> {
    let cleaned = raw.trim().replace([',', '$', ' '], "");
    cleaned
        .parse::<Decimal>()
        .map_err(|e| ErpError::Validation(format!("invalid OFX decimal '{raw}': {e}")))
}

pub(super) fn unescape_ofx_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

pub(super) fn extract_ofx_tag(block: &str, tag: &str) -> Option<String> {
    let needle = format!("<{}>", tag.to_ascii_uppercase());
    let upper = block.to_ascii_uppercase();
    let idx = upper.find(&needle)?;
    let rest = &block[idx + needle.len()..];
    let val_end = rest.find(['<', '\n', '\r']).unwrap_or(rest.len());
    Some(rest[..val_end].trim().to_string())
}

pub(super) fn parse_json_statement(raw: &str) -> ErpResult<Vec<RawStatementLine>> {
    serde_json::from_str(raw)
        .map_err(|e| ErpError::Validation(format!("invalid JSON statement lines: {e}")))
}

/// Parses a Plaid `/transactions/sync`-shaped sandbox fixture JSON (`added`, `modified`, `removed`)
/// into the same [`RawStatementLine`] pipeline as CSV/OFX files.
/// Note: Plaid uses positive for outflow and negative for inflow on depository accounts;
/// this adapter normalizes depository accounts to bank-checking sign (`+deposit / -withdrawal`)
/// unless `already_signed: true` is specified on the fixture.
pub fn parse_plaid_sandbox_feed(raw: &str) -> ErpResult<Vec<RawStatementLine>> {
    let val: serde_json::Value = serde_json::from_str(raw)
        .map_err(|e| ErpError::Validation(format!("invalid Plaid sandbox fixture JSON: {e}")))?;
    let already_signed = val
        .get("already_signed")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut out = Vec::new();

    for key in ["added", "modified"] {
        if let Some(arr) = val.get(key).and_then(|v| v.as_array()) {
            for item in arr {
                let date_str = item
                    .get("date")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        ErpError::Validation("Plaid fixture txn missing 'date'".into())
                    })?;
                let date = NaiveDate::parse_from_str(date_str, "%Y-%m-%d").map_err(|e| {
                    ErpError::Validation(format!("invalid Plaid fixture date '{date_str}': {e}"))
                })?;
                let raw_amt_val = item.get("amount").ok_or_else(|| {
                    ErpError::Validation("Plaid fixture txn missing 'amount'".into())
                })?;
                let raw_amt: Decimal = if let Some(s) = raw_amt_val.as_str() {
                    s.parse()
                        .map_err(|e| ErpError::Validation(format!("invalid amount '{s}': {e}")))?
                } else if raw_amt_val.is_number() {
                    raw_amt_val
                        .to_string()
                        .parse()
                        .map_err(|e| ErpError::Validation(format!("invalid numeric amount: {e}")))?
                } else {
                    return Err(ErpError::Validation("invalid Plaid fixture amount".into()));
                };
                let amount = if already_signed { raw_amt } else { -raw_amt };
                let desc = item
                    .get("name")
                    .or_else(|| item.get("merchant_name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Feed transaction")
                    .to_string();
                let ext = item
                    .get("transaction_id")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
                let pending = item
                    .get("pending")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let replaces_pending_id = item
                    .get("pending_transaction_id")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
                let check_number = item
                    .get("check_number")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                out.push(RawStatementLine {
                    date,
                    external_id: ext,
                    description: desc,
                    amount,
                    pending,
                    replaces_pending_id,
                    removed: false,
                    check_number,
                });
            }
        }
    }

    if let Some(arr) = val.get("removed").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(tid) = item.get("transaction_id").and_then(|v| v.as_str()) {
                out.push(RawStatementLine {
                    date: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap_or(NaiveDate::MIN),
                    external_id: Some(tid.to_string()),
                    description: "Removed pending authorization".to_string(),
                    amount: Decimal::ZERO,
                    pending: true,
                    replaces_pending_id: None,
                    removed: true,
                    check_number: None,
                });
            }
        }
    }

    Ok(out)
}

