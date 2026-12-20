//! Manual journal entries, reversals, fiscal period close/reopen, year lock, and owner dashboard.

use super::*;

/// Posts a multi-debit / multi-credit balanced manual General Journal entry (`books.journal.post`)
/// with optional per-line [`DimensionTags`] and optional physical `quantity`/`unit` metadata.
/// Rejects direct postings to inventory control accounts (`1300..1390`) and respects fiscal period
/// locks. Idempotent by `entry_id`.
pub fn post_manual_journal(
    ws: &BooksWorkspace,
    req: impl Into<PostManualJournalV2Request>,
) -> ErpResult<PostedJournal> {
    let req: PostManualJournalV2Request = req.into();
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.journal.post")?;
    let entry_id = req.entry_id.trim();
    if entry_id.is_empty() {
        return Err(ErpError::Validation("entry_id must not be empty".into()));
    }
    if req.lines.len() < 2 {
        return Err(ErpError::Validation(
            "manual journal entry requires at least two balanced lines".into(),
        ));
    }

    if let Some(existing) = find_existing_journal(ws, entry_id)? {
        if existing.entry.posting_date == req.date
            && existing.entry.lines.len() == req.lines.len()
        {
            return Ok(existing);
        }
        return Err(ErpError::Validation(format!(
            "journal entry '{entry_id}' already exists with different date or lines"
        )));
    }

    let catalog = load_accounts_catalog(ws)?;
    let ccy = ws.currency();
    let default_memo = req.memo.trim().to_string();
    let mut journal_lines = Vec::with_capacity(req.lines.len());

    let std_coa = bomcad_finance::ChartOfAccounts::standard();
    for (idx, l) in req.lines.iter().enumerate() {
        let trimmed_acct = l.account.trim();
        let acct_code = if catalog.contains_key(&AccountCode::from(trimmed_acct)) {
            require_active_account(&catalog, trimmed_acct)?.code
        } else if matches!(
            trimmed_acct,
            accounts::INTERCOMPANY_RECEIVABLE | accounts::INTERCOMPANY_PAYABLE
        ) {
            let code = AccountCode::from(trimmed_acct);
            std_coa
                .get(&code)
                .ok_or_else(|| ErpError::NotFound(format!("unknown account '{trimmed_acct}'")))?
                .code
                .clone()
        } else {
            require_active_account(&catalog, trimmed_acct)?.code
        };
        let dr = round_ccy(l.debit.unwrap_or(Decimal::ZERO), ccy);
        let cr = round_ccy(l.credit.unwrap_or(Decimal::ZERO), ccy);
        if dr < Decimal::ZERO || cr < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "journal '{entry_id}' line {} debit/credit cannot be negative",
                idx + 1
            )));
        }
        if (dr > Decimal::ZERO) == (cr > Decimal::ZERO) {
            return Err(ErpError::Validation(format!(
                "journal '{entry_id}' line {} must have strictly positive debit OR credit (not both or neither)",
                idx + 1
            )));
        }
        let line_memo = if l.memo.trim().is_empty() {
            default_memo.clone()
        } else {
            l.memo.trim().to_string()
        };
        let mut jl = if dr > Decimal::ZERO {
            JournalLine::debit(acct_code, dr, ccy, line_memo)
        } else {
            JournalLine::credit(acct_code, cr, ccy, line_memo)
        };
        let mut eff_dims = l.dimensions.clone().unwrap_or_default();
        if let Some(qty) = l.quantity {
            if qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "journal '{entry_id}' line {} quantity must be positive",
                    idx + 1
                )));
            }
            eff_dims
                .custom
                .insert("quantity".to_string(), qty.normalize().to_string());
        }
        if let Some(ref u) = l.unit
            && !u.trim().is_empty()
        {
            eff_dims
                .custom
                .insert("unit".to_string(), u.trim().to_string());
        }
        if !eff_dims.custom.contains_key("source") && !eff_dims.custom.contains_key("journal_source")
        {
            let default_source = if req.period_13_adjustment {
                "cpa_adjustment"
            } else {
                "manual"
            };
            eff_dims
                .custom
                .insert("source".to_string(), default_source.to_string());
        }
        let line_is_cpa_adj = req.period_13_adjustment
            || eff_dims
                .custom
                .get("source")
                .or_else(|| eff_dims.custom.get("journal_source"))
                .is_some_and(|s| s.eq_ignore_ascii_case("cpa_adjustment"));
        if line_is_cpa_adj {
            eff_dims
                .custom
                .entry("is_adjusting_entry".to_string())
                .or_insert_with(|| "true".to_string());
        }
        if !eff_dims.is_empty() {
            jl = jl.with_dimensions(eff_dims);
        }
        if let Some(ref cc) = l.cost_center
            && !cc.trim().is_empty()
        {
            jl.cost_center = Some(CostCenter::new(cc.trim()));
        }
        if let Some(ref w) = l.wbs
            && !w.trim().is_empty()
        {
            jl = jl.with_wbs(Some(WbsId::new(w.trim())));
        }
        journal_lines.push(jl);
    }

    let period = if req.period_13_adjustment && req.date.month() == 12 {
        FiscalPeriod::new(req.date.year(), 13)?
    } else {
        FiscalPeriod::from_date(req.date)
    };
    let entry = JournalEntry {
        id: entry_id.to_string(),
        company: ws.company().clone(),
        posting_date: req.date,
        document_date: req.date,
        period,
        reference: if req.reference.trim().is_empty() {
            entry_id.to_string()
        } else {
            req.reference.trim().to_string()
        },
        source_event_id: None,
        reverses_entry_id: None,
        lines: journal_lines,
        posted_by: actor.id.clone(),
    };
    let engine = build_finance_engine(ws)?;
    engine.post_manual_journal(ws.store(), &actor, entry)
}

/// Posts an immutable append-only balanced reversal (`books.journal.reverse`) referencing the
/// original posted journal entry via `reverses: Some(orig_event_id)` and `reverses_entry_id`.
pub fn reverse_journal(
    ws: &BooksWorkspace,
    req: ReverseJournalRequest,
) -> ErpResult<PostedJournal> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.journal.reverse")?;
    let entry_id = req.entry_id.trim();
    if entry_id.is_empty() {
        return Err(ErpError::Validation("entry_id must not be empty".into()));
    }
    let reversed = ws.post_events(|| {
        if let Some(check) = list_checks(ws)?.into_iter().find(|c| c.journal_entry_id == entry_id) {
            let reason = match req.reason.trim() {
                "" => "Reversed via journal register",
                text => text,
            };
            let (_, journal, events) = prepare_void(ws, &actor, check, req.date, reason)?;
            return Ok((journal, events));
        }
        let matched_journals = crate::banking::active_matched_journals_map(ws)?;
        if let Some(cleared_ref) = matched_journals.get(entry_id) {
            if let Some(recon_id) = cleared_ref.strip_prefix("paper_reconciliation:") {
                return Err(ErpError::Validation(format!(
                    "cannot reverse journal entry '{entry_id}' because it is locked in completed paper reconciliation '{recon_id}'; reopen that reconciliation first"
                )));
            }
            return Err(ErpError::Validation(format!(
                "cannot reverse journal entry '{entry_id}' because it is matched to bank statement line '{cleared_ref}'; unmatch that statement line first"
            )));
        }
        crate::banking::require_receipt_reversible(ws, entry_id, req.date)?;
        crate::builds_sales::require_deposit_reversible(ws, entry_id, req.date)?;
        let (posted, event) = build_finance_engine(ws)?.prepare_journal_reversal(
            ws.store(), &actor, ws.company(), entry_id, req.date, Some(&req.reason),
        )?;
        Ok((posted, vec![event]))
    })?;
    let _ = crate::assets_loans::resync_loan_by_journal_entry(ws, entry_id);
    let _ = crate::assets_loans::resync_fixed_assets_by_journal_entry(ws, entry_id);
    Ok(reversed)
}

pub(super) fn derive_journal_description(entry: &JournalEntry) -> String {
    if let Some(memo) = entry
        .lines
        .iter()
        .map(|l| l.memo.trim())
        .find(|m| !m.is_empty())
    {
        memo.to_string()
    } else if !entry.reference.trim().is_empty() {
        entry.reference.trim().to_string()
    } else {
        entry.id.clone()
    }
}

#[derive(Default)]
pub(crate) struct JournalHumanizer {
    vendor_names: BTreeMap<String, String>,
    customer_names: BTreeMap<String, String>,
    bill_info: BTreeMap<String, (String, String, String)>,
    invoice_info: BTreeMap<String, String>,
    payee_by_je: BTreeMap<String, String>,
}

impl JournalHumanizer {
    pub(crate) fn load(ws: &BooksWorkspace) -> Self {
        let mut h = Self::default();

        let db = ws.store();
        let query = ListQuery {
            company: Some(ws.company().as_str().to_string()),
            include_archived: true,
            limit: Some(2_000),
            ..Default::default()
        };
        let _ = db.with_reader(|conn| {
            if let Ok(vendors) = MasterStore::list::<VendorRecord>(conn, &query) {
                for v in vendors.items {
                    let name = v.data.name.trim().to_string();
                    if !name.is_empty() {
                        h.vendor_names
                            .insert(v.data.id.as_str().trim().to_string(), name.clone());
                        if !v.data.code.trim().is_empty() {
                            h.vendor_names
                                .entry(v.data.code.trim().to_string())
                                .or_insert(name);
                        }
                    }
                }
            }
            if let Ok(customers) = MasterStore::list::<CustomerRecord>(conn, &query) {
                for c in customers.items {
                    let name = c.data.name.trim().to_string();
                    if !name.is_empty() {
                        h.customer_names
                            .insert(c.data.id.as_str().trim().to_string(), name.clone());
                        if !c.data.code.trim().is_empty() {
                            h.customer_names
                                .entry(c.data.code.trim().to_string())
                                .or_insert(name);
                        }
                    }
                }
            }
            Ok(())
        });

        if let Ok(profiles) = list_vendor_tax_profiles(ws) {
            for p in profiles {
                if !p.legal_name.trim().is_empty() {
                    h.vendor_names
                        .entry(p.vendor_id.trim().to_string())
                        .or_insert_with(|| p.legal_name.trim().to_string());
                }
            }
        }
        if let Ok(scusts) = list_service_customers(ws) {
            for c in scusts {
                if !c.name.trim().is_empty() {
                    h.customer_names
                        .entry(c.customer_id.trim().to_string())
                        .or_insert_with(|| c.name.trim().to_string());
                }
            }
        }

        if let Ok(bills) = list_vendor_bills(ws, NaiveDate::MAX) {
            for b in bills.bills {
                let vid = b.vendor_id.trim().to_string();
                let vname = h
                    .vendor_names
                    .get(&vid)
                    .cloned()
                    .or_else(|| {
                        let bn = b.vendor_name.trim();
                        if !bn.is_empty() {
                            Some(bn.to_string())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| vid.clone());
                if !vname.is_empty() {
                    h.vendor_names.entry(vid).or_insert_with(|| vname.clone());
                    h.payee_by_je
                        .entry(b.journal_entry_id.clone())
                        .or_insert_with(|| vname.clone());
                }
                let info = (vname, b.bill_id.clone(), b.description.trim().to_string());
                h.bill_info.insert(b.internal_bill_id.clone(), info.clone());
                h.bill_info.entry(b.bill_id.clone()).or_insert(info);
            }
        }

        if let Ok(invs) = list_customer_invoices(ws, NaiveDate::MAX) {
            for inv in invs.invoices {
                let cid = inv.customer_id.trim().to_string();
                let cname = h
                    .customer_names
                    .get(&cid)
                    .cloned()
                    .or_else(|| {
                        let cn = inv.customer_name.trim();
                        if !cn.is_empty() {
                            Some(cn.to_string())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| cid.clone());
                if !cname.is_empty() {
                    h.customer_names.entry(cid).or_insert_with(|| cname.clone());
                    h.invoice_info.insert(inv.invoice_id.clone(), cname.clone());
                    h.payee_by_je
                        .entry(inv.journal_entry_id.clone())
                        .or_insert(cname);
                }
            }
        }

        if let Ok(checks) = list_checks(ws) {
            for chk in checks {
                let p = chk.payee_name.trim().to_string();
                if !p.is_empty() {
                    h.payee_by_je.insert(chk.journal_entry_id, p.clone());
                    if let Some(void_je) = chk.void_journal_entry_id {
                        h.payee_by_je.insert(void_je, p);
                    }
                }
            }
        }

        if let Ok(ap_evs) = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("ap".to_string()),
            ..Default::default()
        }) {
            for ev in ap_evs {
                if let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str()) {
                    let bill_ref = ev
                        .payload
                        .get("invoice_id")
                        .or_else(|| ev.payload.get("bill_id"))
                        .or_else(|| ev.payload.get("document_id"))
                        .and_then(|v| v.as_str());
                    if let Some(br) = bill_ref {
                        let resolved = h
                            .bill_info
                            .get(br)
                            .map(|(vn, _, _)| vn.clone())
                            .or_else(|| {
                                br.split_once("::")
                                    .and_then(|(vid, _)| h.vendor_names.get(vid).cloned())
                            });
                        if let Some(vname) = resolved {
                            h.payee_by_je.entry(je_id.to_string()).or_insert(vname);
                        }
                    }
                }
            }
        }

        if let Ok(ar_evs) = ws.store().query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("ar".to_string()),
            ..Default::default()
        }) {
            for ev in ar_evs {
                if let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str()) {
                    let inv_ref = ev
                        .payload
                        .get("invoice_id")
                        .or_else(|| ev.payload.get("document_id"))
                        .and_then(|v| v.as_str());
                    if let Some(ir) = inv_ref
                        && let Some(cname) = h.invoice_info.get(ir).cloned()
                    {
                        h.payee_by_je.entry(je_id.to_string()).or_insert(cname);
                    }
                }
            }
        }

        h
    }

    fn resolve_vendor(&self, raw_ref: &str) -> Option<String> {
        let trimmed = raw_ref.trim();
        if let Some((vn, _, _)) = self.bill_info.get(trimmed)
            && !vn.is_empty()
        {
            return Some(vn.clone());
        }
        if let Some((vid, bid)) = trimmed.split_once("::") {
            if let Some((vn, _, _)) = self.bill_info.get(bid)
                && !vn.is_empty()
            {
                return Some(vn.clone());
            }
            if let Some(vn) = self.vendor_names.get(vid.trim()) {
                return Some(vn.clone());
            }
        }
        self.vendor_names.get(trimmed).cloned()
    }

    pub(crate) fn humanize(&self, entry: &JournalEntry) -> (String, String, Option<String>) {
        let raw = derive_journal_description(entry);
        let mut payee = entry
            .lines
            .iter()
            .find_map(|l| {
                l.dimensions
                    .as_ref()
                    .and_then(|d| d.custom.get("payee"))
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            })
            .or_else(|| self.payee_by_je.get(&entry.id).cloned());

        if let Some((kind, id)) = entry.reference.split_once(':') {
            let description = match kind {
                "LOAN-PAY" => entry.lines.last().map(|payment| {
                    let payment_id = id.rsplit(':').next().unwrap_or(id);
                    payment.memo.replacen(
                        &format!("Loan payment {payment_id} — "),
                        "Loan payment — ",
                        1,
                    )
                }),
                "FUEL" => raw
                    .strip_prefix(&format!("Fuel purchase {id} ("))
                    .and_then(|rest| rest.split_once(", "))
                    .map(|(fuel, details)| {
                        let label = fuel.replace("off_road", "off-road").replace('_', " ");
                        format!("Fuel purchase ({label}, {details}")
                    }),
                "GRAIN-TKT" => raw
                    .strip_prefix(&format!("Net elevator settlement {id} "))
                    .map(|details| format!("Net elevator settlement {details}")),
                "PATR" => raw.strip_suffix(&format!(" ({id})")).map(str::to_owned),
                _ => None,
            };
            if let Some(clean) = description {
                return (raw, clean, payee);
            }
        }

        // Pattern 1: "AP Payment PAY-... settling V-COOP::BILL-..."
        if let Some(rest) = raw.strip_prefix("AP Payment ")
            && let Some((_pay_id, target)) = rest.split_once(" settling ")
        {
            let target = target.trim();
            let clean_bill = target
                .split_once("::")
                .map(|(_, b)| b.trim())
                .unwrap_or(target);
            let vname = self.resolve_vendor(target).or_else(|| payee.clone());
            let clean = match vname {
                Some(ref vn) if !vn.is_empty() => {
                    payee = Some(vn.clone());
                    format!("Payment to {vn} — Bill {clean_bill}")
                }
                _ => format!("Bill Payment — {clean_bill}"),
            };
            return (raw, clean, payee);
        }

        // Pattern 2: "AP Invoice V-COOP::BILL-... from V-COOP"
        if let Some(rest) = raw.strip_prefix("AP Invoice ")
            && let Some((bill_ref, vendor_ref)) = rest.split_once(" from ")
        {
            let bill_ref = bill_ref.trim();
            let vendor_ref = vendor_ref.trim();
            let clean_bill = bill_ref
                .split_once("::")
                .map(|(_, b)| b.trim())
                .unwrap_or(bill_ref);
            let meta = self
                .bill_info
                .get(bill_ref)
                .or_else(|| self.bill_info.get(clean_bill));
            let vname = meta
                .map(|(vn, _, _)| vn.clone())
                .or_else(|| self.resolve_vendor(bill_ref))
                .or_else(|| self.resolve_vendor(vendor_ref))
                .or_else(|| payee.clone())
                .unwrap_or_else(|| vendor_ref.to_string());
            if !vname.is_empty() {
                payee = Some(vname.clone());
            }
            let desc_opt = meta
                .map(|(_, _, d)| d.as_str())
                .filter(|d| !d.is_empty() && !d.starts_with("AP Invoice "));
            let clean = match desc_opt {
                Some(d) => format!("{vname} — {d} (Bill {clean_bill})"),
                None => format!("Vendor Bill {clean_bill} — {vname}"),
            };
            return (raw, clean, payee);
        }

        let ar_target = ["Cash receipt ", "Card receipt ", "Customer receipt "]
            .into_iter()
            .find_map(|prefix| raw.strip_prefix(prefix))
            .and_then(|r| r.split_once(" for ").map(|(_, inv)| inv.trim()))
            .or_else(|| {
                raw.strip_prefix("AR Receipt ")
                    .and_then(|r| r.split_once(" settling ").map(|(_, inv)| inv.trim()))
            });
        if let Some(inv_id) = ar_target {
            let cname = self
                .invoice_info
                .get(inv_id)
                .cloned()
                .or_else(|| payee.clone());
            let clean = match cname {
                Some(ref cn) if !cn.is_empty() => {
                    payee = Some(cn.clone());
                    format!("Payment from {cn} — Invoice {inv_id}")
                }
                _ => format!("Customer Payment — Invoice {inv_id}"),
            };
            return (raw, clean, payee);
        }

        // Pattern 4: "AR Credit Refund ... settling CN-..."
        if let Some(rest) = raw.strip_prefix("AR Credit Refund ")
            && let Some((_ref_id, cn_id)) = rest.split_once(" settling ")
        {
            let cn_id = cn_id.trim();
            let cname = self
                .invoice_info
                .get(cn_id)
                .cloned()
                .or_else(|| payee.clone());
            let clean = match cname {
                Some(ref cn) if !cn.is_empty() => {
                    payee = Some(cn.clone());
                    format!("Credit Refund to {cn} — {cn_id}")
                }
                _ => format!("Customer Credit Refund — {cn_id}"),
            };
            return (raw, clean, payee);
        }

        // Pattern 5: Any remaining scoped vendor key `V-XXX::BILL-YYY` in a description.
        if raw.contains("::") {
            let mut cleaned = raw.clone();
            for (vid, vname) in &self.vendor_names {
                let prefix = format!("{vid}::");
                if cleaned.contains(&prefix) {
                    cleaned = cleaned.replace(&prefix, &format!("{vname} — "));
                    if payee.is_none() {
                        payee = Some(vname.clone());
                    }
                }
            }
            return (raw, cleaned, payee);
        }

        (raw.clone(), raw, payee)
    }
}

pub(super) fn is_opening_balance_entry(entry: &JournalEntry) -> bool {
    let id_up = entry.id.to_ascii_uppercase();
    let ref_up = entry.reference.to_ascii_uppercase();
    id_up.starts_with("OPEN-")
        || id_up.starts_with("JE-OPEN-")
        || id_up.starts_with("MIG-OPEN-STOCK-")
        || ref_up.starts_with("OPEN:")
        || ref_up.starts_with("OPEN-")
        || ref_up.contains("#OPEN-")
        || ref_up.contains("#OPEN:")
}

/// Lists General Ledger journal entries (`books.journal.list`) with optional account register
/// running balances, date range filtering, full-text search, reversal tracking, ordering, and pagination.
pub fn list_journal_entries(
    ws: &BooksWorkspace,
    req: JournalListRequest,
) -> ErpResult<JournalListResponse> {
    let mut result = journal_rows(ws, &req, None)?;
    result.entries = result.entries.into_iter()
        .skip(req.offset.unwrap_or(0))
        .take(req.limit.unwrap_or(200).min(2000))
        .collect();
    Ok(result)
}

pub(super) fn journal_rows(
    ws: &BooksWorkspace,
    req: &JournalListRequest,
    ids: Option<&BTreeSet<String>>,
) -> ErpResult<JournalListResponse> {
    if let (Some(from), Some(to)) = (req.from, req.to)
        && to < from
    {
        return Err(ErpError::Validation(format!(
            "journal list end date {to} precedes start date {from}"
        )));
    }

    let engine = build_finance_engine(ws)?;
    let humanizer = JournalHumanizer::load(ws);
    let ccy = ws.currency();
    let zero_ccy = Decimal::new(0, ccy.minor_units());
    let all_entries = if req.account.is_some() {
        register_entries(ws)?
    } else {
        engine.load_journal_entries(ws.store(), ws.company())?
    };

    let mut reversed_by: BTreeMap<String, String> = BTreeMap::new();
    for entry in &all_entries {
        if let Some(ref orig_id) = entry.reverses_entry_id {
            reversed_by
                .entry(orig_id.clone())
                .or_insert_with(|| entry.id.clone());
        }
    }

    let account_filter = req
        .account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let clearances = account_filter
        .as_deref()
        .map(|code| crate::banking::account_clearances(ws, &AccountCode::from(code)))
        .transpose()?
        .unwrap_or_default();
    let q_lower = req
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let include_reversed = req.include_reversed.unwrap_or(true);

    let mut opening_balance = zero_ccy;
    let mut in_range_opening_balance = zero_ccy;
    let mut running_balance = zero_ccy;
    let mut matched_views: Vec<JournalEntryView> = Vec::new();

    for entry in &all_entries {
        if ids.is_some_and(|wanted| !wanted.contains(&entry.id)) {
            continue;
        }
        let reversed_by_id = reversed_by.get(&entry.id).cloned();
        let is_reversed = reversed_by_id.is_some();
        if !include_reversed && (is_reversed || entry.reverses_entry_id.is_some()) {
            continue;
        }

        let entry_account_delta = if let Some(code) = &account_filter {
            let delta = entry
                .lines
                .iter()
                .filter(|line| line.account.as_str() == code)
                .map(|line| register_delta(engine.coa().classify(&line.account), line))
                .reduce(|total, change| total + change);
            let Some(delta) = delta else { continue };
            Some(round_ccy(delta, ccy))
        } else {
            None
        };

        if let Some(from) = req.from
            && entry.posting_date < from
        {
            if let Some(delta) = entry_account_delta {
                opening_balance = round_ccy(opening_balance + delta, ccy);
                running_balance = opening_balance;
            }
            continue;
        }
        if let Some(to) = req.to
            && entry.posting_date > to
        {
            continue;
        }

        let row_running = entry_account_delta.map(|delta| {
            if is_opening_balance_entry(entry) {
                in_range_opening_balance = round_ccy(in_range_opening_balance + delta, ccy);
            }
            running_balance = round_ccy(running_balance + delta, ccy);
            running_balance
        });

        let (raw_description, description, payee_name) = humanizer.humanize(entry);
        let mut total_debit = zero_ccy;
        let mut total_credit = zero_ccy;
        let mut line_views = Vec::with_capacity(entry.lines.len());
        for l in &entry.lines {
            let dr = round_ccy(l.functional_debit, ccy);
            let cr = round_ccy(l.functional_credit, ccy);
            total_debit = round_ccy(total_debit + dr, ccy);
            total_credit = round_ccy(total_credit + cr, ccy);
            line_views.push(JournalEntryLineView {
                account: l.account.as_str().to_string(),
                account_name: engine.coa().name_or_code(&l.account),
                debit: dr,
                credit: cr,
                memo: l.memo.clone(),
            });
        }

        if let Some(ref needle) = q_lower {
            let matches_header = entry.id.to_ascii_lowercase().contains(needle)
                || entry.reference.to_ascii_lowercase().contains(needle)
                || description.to_ascii_lowercase().contains(needle)
                || raw_description.to_ascii_lowercase().contains(needle)
                || payee_name
                    .as_deref()
                    .is_some_and(|p| p.to_ascii_lowercase().contains(needle));
            let matches_line = line_views.iter().any(|l| {
                l.account.to_ascii_lowercase().contains(needle)
                    || l.account_name.to_ascii_lowercase().contains(needle)
                    || l.memo.to_ascii_lowercase().contains(needle)
            });
            if !matches_header && !matches_line {
                continue;
            }
        }

        let (entry_source, entry_is_adjusting) = journal_entry_source_and_adjusting(entry);
        matched_views.push(JournalEntryView {
            cleared_on: clearances.get(&entry.id).copied(),
            id: entry.id.clone(),
            date: entry.posting_date,
            display_description: Some(description.clone()),
            description,
            payee_name,
            reference: entry.reference.clone(),
            source_event_id: entry.source_event_id.map(|id| id.to_string()),
            period: Some(entry.period.period),
            is_adjusting_entry: entry_is_adjusting,
            source: entry_source,
            is_reversed,
            reversed_by_id,
            reverses_entry_id: entry.reverses_entry_id.clone(),
            total_debit,
            total_credit,
            account_delta: entry_account_delta,
            running_balance: row_running,
            lines: line_views,
        });
    }

    let ascending = req
        .order
        .as_deref()
        .map(str::trim)
        .is_some_and(|o| o.eq_ignore_ascii_case("asc"));
    if !ascending {
        matched_views.reverse();
    }

    let total = matched_views.len();
    let (opening_out, closing_out) = if account_filter.is_some() {
        let eff_opening = round_ccy(opening_balance + in_range_opening_balance, ccy);
        (Some(eff_opening), Some(running_balance))
    } else {
        (None, None)
    };

    Ok(JournalListResponse {
        entries: matched_views,
        total,
        account: account_filter,
        opening_balance: opening_out,
        closing_balance: closing_out,
    })
}

/// Reopens a previously closed or soft-closed accounting month (`books.period.reopen`) with an
/// audit `reason`, restricted to `Admin` and `Accountant` roles (`Permission::ClosePeriod`).
pub fn reopen_month(
    ws: &BooksWorkspace,
    req: ReopenMonthRequest,
) -> ErpResult<PeriodReopenReport> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.period.reopen")?;
    let period = FiscalPeriod::new(req.year, req.month)?;
    let engine = build_finance_engine(ws)?;
    let res = engine.reopen_period(ws.store(), &actor, ws.company(), period, &req.reason)?;
    Ok(PeriodReopenReport {
        period: res.period.key(),
        previous_status: res.previous_status,
        status: res.status,
        reason: res.reason,
        reopened_by: res.reopened_by,
        event_id: res.event_id,
    })
}

/// Closes an accounting month after verifying balanced Trial Balance and zero bank reconciliation differences.
pub fn close_month(ws: &BooksWorkspace, req: CloseMonthRequest) -> ErpResult<MonthCloseReport> {
    ws.store().commit_from_snapshot(
        || prepare_month_close(ws, &req),
        |tx, (report, event)| {
            bomcad_platform_db::TenantDb::commit_close_in_tx(tx, event, &report.checkpoint)?;
            Ok(report)
        },
    )
}

pub(super) fn prepare_month_close(
    ws: &BooksWorkspace,
    req: &CloseMonthRequest,
) -> ErpResult<(MonthCloseReport, bomcad_erp_core::EventEnvelope)> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.period.close")?;
    let period = FiscalPeriod::new(req.year, req.month)?;
    let from = NaiveDate::from_ymd_opt(req.year, req.month as u32, 1)
        .ok_or_else(|| ErpError::Validation("invalid period year/month".into()))?;
    let to = bomcad_finance::period_end_date(period)?;

    let accounts = list_accounts(ws, to)?;
    let mut verified_recs = Vec::new();
    let mut unreconciled_accounts: Vec<String> = Vec::new();
    for acct in accounts.iter().filter(|a| a.role.is_reconcilable()) {
        let lines = list_statement_lines(ws, acct.code.as_str())?;
        let rec = reconciliation_status(
            ws,
            ReconcileStatusRequest {
                account_code: acct.code.as_str().to_string(),
                cutoff_date: to,
                statement_opening: None,
                statement_closing: None,
            },
        )?;
        let rec = if !rec.is_reconciled
            && rec.closed_reconciliation_id.is_none()
            && let Some(paper) = active_paper_reconciliations_for_account(ws, &acct.code)?
                .into_iter()
                .find(|p| (from..=to).contains(&p.statement_date))
        {
            reconciliation_status(
                ws,
                ReconcileStatusRequest {
                    account_code: acct.code.as_str().to_string(),
                    cutoff_date: paper.statement_date,
                    statement_opening: None,
                    statement_closing: None,
                },
            )?
        } else {
            rec
        };
        let has_activity = !acct.balance.is_zero()
            || lines.iter().any(|l| (from..=to).contains(&l.date) && !l.removed)
            || !rec.outstanding_book_items.is_empty();
        if !has_activity && rec.status == "missing_statement" {
            continue;
        }
        if rec.status == "missing_statement" {
            if req.require_bank_reconciliation {
                return Err(ErpError::Validation(format!(
                    "cannot close period {} without a statement for {} ({})",
                    period.key(), acct.name, acct.code.as_str()
                )));
            }
            unreconciled_accounts.push(format!(
                "{} {} (missing statement)",
                acct.code.as_str(),
                acct.name
            ));
        } else if !rec.is_reconciled {
            if req.require_bank_reconciliation {
                return Err(ErpError::Validation(format!(
                    "cannot close period {}: account '{}' ({}) has unreconciled bank difference {} ({} unmatched lines)",
                    period.key(),
                    acct.code.as_str(),
                    acct.name,
                    rec.reconciliation_difference,
                    rec.unmatched_statement_lines.len()
                )));
            }
            unreconciled_accounts.push(format!(
                "{} {} (difference {}, {} unmatched)",
                acct.code.as_str(),
                acct.name,
                rec.reconciliation_difference,
                rec.unmatched_statement_lines.len()
            ));
        }
        verified_recs.push(rec);
    }
    let bank_reconciliation_waived =
        !req.require_bank_reconciliation && !unreconciled_accounts.is_empty();
    let waiver_reason = req
        .bank_reconciliation_waiver_reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    // Refuse to close the period when AR or AP subledgers disagree with GL control accounts.
    let ar = crate::builds_sales::list_customer_invoices(ws, to)?;
    if !ar.reconciles_to_gl {
        return Err(ErpError::Validation(format!(
            "cannot close period {}: open receivables ({}) differ from GL 1200 ({})",
            period.key(),
            ar.total_open_invoices,
            ar.gl_ar_balance
        )));
    }
    let ap = crate::purchasing::list_vendor_bills(ws, to)?;
    if !ap.reconciles_to_gl {
        return Err(ErpError::Validation(format!(
            "cannot close period {}: open payables ({}) differ from GL 2100 ({})",
            period.key(),
            ap.total_open_bills,
            ap.gl_ap_balance
        )));
    }
    let inv = crate::verify::check_inventory_for_close(ws, to)?;
    if !inv.passed {
        return Err(ErpError::Validation(format!(
            "cannot close period {}: inventory or work-order WIP reconciliation failed ({})",
            period.key(),
            inv.issues.join("; ")
        )));
    }
    let sub = crate::verify::check_subledgers_for_close(ws);
    if !sub.passed {
        return Err(ErpError::Validation(format!(
            "cannot close period {}: subledger or GR/IR clearing verification failed ({})",
            period.key(),
            sub.issues.join("; ")
        )));
    }
    let dep = crate::verify::check_deposits_for_close(ws, to);
    if !dep.passed {
        return Err(ErpError::Validation(format!(
            "cannot close period {}: customer deposit verification failed ({})",
            period.key(),
            dep.issues.join("; ")
        )));
    }

    let engine = build_finance_engine(ws)?;
    let (mut event, checkpoint) = engine.prepare_close(ws.store(), &actor, ws.company(), period)?;
    let catalog = load_accounts_catalog(ws)?;
    let mut closed_chart = serde_json::Map::new();
    for (code, acct) in &catalog {
        closed_chart.insert(
            code.as_str().to_string(),
            serde_json::json!({
                "account_type": format!("{:?}", acct.account_type),
                "tax_line_hint": acct.tax_line_hint.as_deref().unwrap_or(""),
            }),
        );
    }
    if let Some(obj) = event.payload.as_object_mut() {
        obj.insert(
            "closed_account_classifications".to_string(),
            serde_json::Value::Object(closed_chart),
        );
        obj.insert(
            "bank_reconciliation_required".to_string(),
            serde_json::Value::Bool(req.require_bank_reconciliation),
        );
        obj.insert(
            "bank_reconciliation_verified".to_string(),
            serde_json::Value::Bool(unreconciled_accounts.is_empty()),
        );
        obj.insert(
            "bank_reconciliation_waived".to_string(),
            serde_json::Value::Bool(bank_reconciliation_waived),
        );
        if !unreconciled_accounts.is_empty() {
            obj.insert(
                "unreconciled_bank_accounts".to_string(),
                serde_json::json!(unreconciled_accounts),
            );
        }
        if let Some(ref reason) = waiver_reason {
            obj.insert(
                "bank_reconciliation_waiver_reason".to_string(),
                serde_json::Value::String(reason.clone()),
            );
        }
    }
    let stmts = financial_statements(ws, from, to, AccountingBasis::Accrual)?;

    let report = MonthCloseReport {
        period: period.key(),
        status: PeriodStatus::Closed,
        checkpoint,
        ledger_balanced: stmts.ledger_imbalance.is_zero(),
        bank_reconciliation_waived,
        bank_reconciliation_waiver_reason: waiver_reason,
        bank_reconciliations_verified: verified_recs,
        statements: stmts,
    };
    Ok((report, event))
}

/// Lists all currently closed fiscal period keys (e.g. `["2025-01", ..., "2025-12"]`) for the
/// workspace company, ordered chronologically (`books.periods.list_closed`).
pub fn list_closed_periods(ws: &BooksWorkspace) -> ErpResult<Vec<String>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("period".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);

    let mut status_by_period: BTreeMap<String, PeriodStatus> = BTreeMap::new();
    for ev in events {
        let key = ev.aggregate_id.trim().to_string();
        if key.is_empty() {
            continue;
        }
        let current = status_by_period
            .get(&key)
            .copied()
            .unwrap_or(PeriodStatus::Open);
        let parsed_status = ev
            .payload
            .get("status")
            .and_then(|v| serde_json::from_value::<PeriodStatus>(v.clone()).ok());
        let next = match ev.event_type.as_str() {
            "period.reopened" => parsed_status.unwrap_or(PeriodStatus::Open),
            "period.opened" if current != PeriodStatus::Closed => PeriodStatus::Open,
            "period.soft_closed" if current != PeriodStatus::Closed => PeriodStatus::SoftClosed,
            "period.closed" => PeriodStatus::Closed,
            _ if current != PeriodStatus::Closed => parsed_status.unwrap_or(current),
            _ => current,
        };
        status_by_period.insert(key, next);
    }

    Ok(status_by_period
        .into_iter()
        .filter(|(_, st)| *st == PeriodStatus::Closed)
        .map(|(k, _)| k)
        .collect())
}

/// Locks all 12 calendar months of `req.year` (`books.periods.lock_year`), skipping any months
/// already closed, and returns the newly locked periods plus the full list of closed periods.
pub fn lock_tax_year(
    ws: &BooksWorkspace,
    req: LockTaxYearRequest,
) -> ErpResult<LockTaxYearReport> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.periods.lock_year")?;
    if !(1900..=2200).contains(&req.year) {
        return Err(ErpError::Validation(format!(
            "invalid tax year {}: expected 1900..=2200",
            req.year
        )));
    }

    let engine = build_finance_engine(ws)?;
    let mut locked_periods = Vec::new();
    let mut already_closed_periods = Vec::new();

    for month in 1u8..=12 {
        let period = FiscalPeriod::new(req.year, month)?;
        let current = engine.period_status(ws.store(), ws.company(), period)?;
        if current == PeriodStatus::Closed {
            already_closed_periods.push(period.key());
            continue;
        }
        engine.close_period(ws.store(), &actor, ws.company(), period)?;
        locked_periods.push(period.key());
    }

    let closed_periods = list_closed_periods(ws)?;
    Ok(LockTaxYearReport {
        year: req.year,
        locked_periods,
        already_closed_periods,
        closed_periods,
    })
}

/// Computes the complete owner-facing dashboard snapshot (Review, Money Out, Money In, Builds & Margin, Close).
pub fn owner_dashboard(ws: &BooksWorkspace, as_of: NaiveDate) -> ErpResult<OwnerDashboard> {
    let period = FiscalPeriod::from_date(as_of);
    let month_start = NaiveDate::from_ymd_opt(period.year, period.period as u32, 1).unwrap_or(as_of);

    let engine = build_finance_engine(ws)?;
    let period_status = engine.period_status(ws.store(), ws.company(), period)?;
    let statements = financial_statements(ws, month_start, as_of, AccountingBasis::Accrual)?;
    let accounts = list_accounts(ws, as_of)?;
    let vendor_bills = list_vendor_bills(ws, as_of)?;
    let customer_invoices = list_customer_invoices(ws, as_of)?;
    let stock = list_stock(ws, as_of)?;
    let receipts_inbox = list_receipts(ws)?;

    // Reconciliations and unmatched statement lines across all Bank/Credit Card accounts.
    let mut reconciliations = Vec::new();
    let mut unmatched_statement_lines = Vec::new();
    let mut review_alerts = Vec::new();

    for acct in accounts.iter().filter(|a| a.role.is_reconcilable()) {
        let lines = list_statement_lines(ws, acct.code.as_str())?;
        let has_activity = !lines.is_empty() || !acct.balance.is_zero();
        if !has_activity && acct.code.as_str() != small_biz_accounts::CHECKING {
            continue;
        }
        let rec = reconciliation_status(
            ws,
            ReconcileStatusRequest {
                account_code: acct.code.as_str().to_string(),
                cutoff_date: as_of,
                statement_opening: None,
                statement_closing: None,
            },
        )?;
        for u in &rec.unmatched_statement_lines {
            unmatched_statement_lines.push(u.clone());
        }
        if !rec.reconciliation_difference.is_zero() || !rec.books_minus_statement.is_zero() {
            review_alerts.push(format!(
                "{} ({}) has bank difference {} (books {} vs statement {})",
                acct.name,
                acct.code.as_str(),
                fmt_money_2(rec.books_minus_statement),
                fmt_money_2(rec.books_balance),
                fmt_money_2(rec.statement_closing)
            ));
        }
        for w in &rec.modified_cleared_warnings {
            review_alerts.push(w.clone());
        }
        reconciliations.push(rec);
    }

    let pending_rcpts = receipts_inbox
        .iter()
        .filter(|r| r.status != "approved")
        .count();
    if pending_rcpts > 0 {
        review_alerts.push(format!(
            "{pending_rcpts} receipt{} waiting for owner review",
            if pending_rcpts == 1 { "" } else { "s" }
        ));
    }
    if !statements.receipt_clearing_balance.is_zero() {
        review_alerts.push(format!(
            "Receipt clearing (2110) has {} awaiting supplier bill match",
            fmt_money_2(statements.receipt_clearing_balance)
        ));
    }
    if vendor_bills.total_overdue_bills > Decimal::ZERO {
        review_alerts.push(format!(
            "Overdue vendor bills: {}",
            fmt_money_2(vendor_bills.total_overdue_bills)
        ));
    }
    if customer_invoices.total_overdue_invoices > Decimal::ZERO {
        review_alerts.push(format!(
            "Overdue customer invoices: {}",
            fmt_money_2(customer_invoices.total_overdue_invoices)
        ));
    }

    Ok(OwnerDashboard {
        as_of,
        period_status,
        statements,
        accounts,
        vendor_bills,
        customer_invoices,
        stock,
        reconciliations,
        unmatched_statement_lines,
        receipts_inbox,
        review_alerts,
    })
}

