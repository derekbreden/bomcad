//! Vendor W-9/1099 tax profiles, payment tracking, 1099 summary, and IRIS CSV export.

use super::*;

// ============================================================================
// 3. IRS 1099-NEC & 1099-MISC (Box 1 Rent) Vendor Tracker
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VendorEntityType {
    Individual,
    SoleProp,
    Partnership,
    Llc,
    SCorp,
    CCorp,
}

impl VendorEntityType {
    pub fn is_corporate_exempt_default(self) -> bool {
        matches!(self, Self::SCorp | Self::CCorp)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Form1099Type {
    /// Form 1099-NEC Box 1 (Nonemployee Compensation: custom harvesters, arborists, freelancers).
    Nec,
    /// Form 1099-MISC Box 1 (Rents: cash-rent landlords, equipment/shop leases).
    MiscRent,
    /// Form 1099-MISC Box 6 (Medical and Health Care Payments, including veterinary clinics).
    #[serde(alias = "misc_box6", alias = "misc_box_6", alias = "medical")]
    MiscMedical,
}

impl Form1099Type {
    pub fn box_label(self) -> &'static str {
        match self {
            Self::Nec => "Form 1099-NEC Box 1 (Nonemployee Compensation)",
            Self::MiscRent => "Form 1099-MISC Box 1 (Rents)",
            Self::MiscMedical => "1099-MISC Box 6 (Medical and Health Care Payments)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentChannel {
    Check,
    Ach,
    Cash,
    Wire,
    /// Excluded from 1099-NEC/MISC under IRC § 6050W (reported on Form 1099-K by card issuer).
    CreditCard,
    /// PayPal / Stripe / Venmo / Square PSE: excluded under IRC § 6050W (Form 1099-K).
    ThirdPartyNetwork,
}

impl PaymentChannel {
    pub fn is_1099_k_excluded(self) -> bool {
        matches!(self, Self::CreditCard | Self::ThirdPartyNetwork)
    }
}

/// Request to create or update a vendor's W-9 / 1099 tax profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertVendorTaxProfileRequest {
    pub vendor_id: String,
    pub legal_name: String,
    pub tin_or_ein: String,
    pub entity_type: VendorEntityType,
    #[serde(default = "default_true_flag")]
    pub track_1099: bool,
    pub form_1099_type: Form1099Type,
    /// IRS § 6045(f) / § 6041 exception: attorneys and medical providers are 1099-reportable
    /// even when organized as a C-Corp or S-Corp.
    #[serde(default)]
    pub is_attorney_or_medical: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(default)]
    pub w9_on_file: bool,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorTaxProfile {
    pub vendor_id: String,
    pub legal_name: String,
    pub tin_or_ein: String,
    pub entity_type: VendorEntityType,
    pub track_1099: bool,
    pub form_1099_type: Form1099Type,
    pub is_attorney_or_medical: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    pub w9_on_file: bool,
}

impl VendorTaxProfile {
    pub fn is_exempt_corporate_entity(&self) -> bool {
        self.entity_type.is_corporate_exempt_default()
            && !self.is_attorney_or_medical
            && self.form_1099_type != Form1099Type::MiscMedical
    }
}

/// Request to record a direct vendor disbursement (e.g., cash-rent landlord check or contractor
/// ACH/card payment) posting a balanced expense journal and tracking payment channel for 1099s.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordVendorPaymentRequest {
    pub payment_id: String,
    pub vendor_id: String,
    pub date: NaiveDate,
    #[serde(deserialize_with = "de_decimal_flex")]
    pub amount: Decimal,
    pub payment_channel: PaymentChannel,
    pub expense_account: String,
    #[serde(default = "default_checking_acct")]
    pub paid_from_account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default)]
    pub memo: String,
    #[serde(default)]
    pub sign_off: ActionSignOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorPaymentRecord {
    pub payment_id: String,
    pub vendor_id: String,
    pub date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    pub payment_channel: PaymentChannel,
    pub expense_account: AccountCode,
    pub paid_from_account: AccountCode,
    pub journal_entry_id: String,
    pub memo: String,
}

/// Per-vendor aggregated 1099 line item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vendor1099Line {
    pub vendor_id: String,
    pub legal_name: String,
    pub tin_or_ein: String,
    pub entity_type: VendorEntityType,
    pub form_1099_type: Form1099Type,
    pub box_label: String,
    pub is_attorney_or_medical: bool,
    pub w9_on_file: bool,
    #[serde(default)]
    pub missing_w9: bool,
    #[serde(with = "rust_decimal::serde::str")]
    pub reportable_amount: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub excluded_card_or_pse_amount: Decimal,
    pub payment_count: usize,
    pub meets_threshold: bool,
    pub reportable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusion_reason: Option<String>,
}

/// Complete IRS 1099-NEC, 1099-MISC Box 1 (Rent), and 1099-MISC Box 6 (Medical/Vet) summary for `tax_year`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Form1099Summary {
    pub tax_year: i32,
    #[serde(with = "rust_decimal::serde::str")]
    pub reporting_threshold: Decimal,
    /// Eligible vendors meeting threshold reportable on Form 1099-NEC Box 1.
    pub nec_vendors: Vec<Vendor1099Line>,
    /// Eligible vendors meeting threshold reportable on Form 1099-MISC Box 1 (Rents).
    pub misc_rent_vendors: Vec<Vendor1099Line>,
    /// Eligible medical and veterinary vendors meeting threshold reportable on Form 1099-MISC Box 6.
    #[serde(default)]
    pub misc_medical_vendors: Vec<Vendor1099Line>,
    /// Eligible vendors whose cash/check/ACH payments stayed below the reporting threshold.
    pub below_threshold_vendors: Vec<Vendor1099Line>,
    /// C-Corp / S-Corp vendors excluded under IRS corporate exemption (non-attorney/non-medical).
    pub excluded_corporate_vendors: Vec<Vendor1099Line>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_1099_nec: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_1099_misc_rent: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub total_1099_misc_medical: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub excluded_card_1099k_total: Decimal,
    #[serde(default)]
    pub missing_w9_vendor_ids: Vec<String>,
    pub compliance_note: String,
}

/// Persists or updates a vendor's W-9 / 1099 tax profile (`books.vendor_tax_profile_upserted`).
pub fn upsert_vendor_tax_profile(
    ws: &BooksWorkspace,
    req: UpsertVendorTaxProfileRequest,
) -> ErpResult<VendorTaxProfile> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.vendors.tax_profile.upsert")?;
    let vid = req.vendor_id.trim();
    if vid.is_empty() {
        return Err(ErpError::Validation("vendor_id must not be empty".into()));
    }
    if req.legal_name.trim().is_empty() {
        return Err(ErpError::Validation("legal_name must not be empty".into()));
    }

    let profile = VendorTaxProfile {
        vendor_id: vid.to_string(),
        legal_name: req.legal_name.trim().to_string(),
        tin_or_ein: req.tin_or_ein.trim().to_string(),
        entity_type: req.entity_type,
        track_1099: req.track_1099,
        form_1099_type: req.form_1099_type,
        is_attorney_or_medical: req.is_attorney_or_medical,
        address: req
            .address
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        w9_on_file: req.w9_on_file,
    };

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_vendor_tax_profile",
        vid,
        "books.vendor_tax_profile_upserted",
        serde_json::to_value(&profile)?,
    );
    ws.store().append(&[ev])?;
    Ok(profile)
}

/// Lists all persisted vendor W-9 / 1099 tax profiles (latest state per `vendor_id`).
pub fn list_vendor_tax_profiles(ws: &BooksWorkspace) -> ErpResult<Vec<VendorTaxProfile>> {
    let mut events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_vendor_tax_profile".to_string()),
        event_type: Some("books.vendor_tax_profile_upserted".to_string()),
        ..Default::default()
    })?;
    events.sort_by_key(|ev| ev.seq);

    let mut map: BTreeMap<String, VendorTaxProfile> = BTreeMap::new();
    for ev in events {
        let p: VendorTaxProfile = serde_json::from_value(ev.payload)?;
        map.insert(p.vendor_id.clone(), p);
    }
    Ok(map.into_values().collect())
}

/// Records a direct vendor payment (check, ACH, cash, wire, credit card, or PayPal/Stripe PSE)
/// posting a balanced expense journal (`Dr expense_account / Cr paid_from_account`) and logging
/// the exact payment channel for IRS 1099-NEC / 1099-MISC aggregation. Idempotent by `payment_id`.
pub fn record_vendor_1099_payment(
    ws: &BooksWorkspace,
    req: RecordVendorPaymentRequest,
) -> ErpResult<VendorPaymentRecord> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.vendors.payment.record")?;
    let pid = req.payment_id.trim();
    if pid.is_empty() {
        return Err(ErpError::Validation("payment_id must not be empty".into()));
    }
    let vid = req.vendor_id.trim();
    if vid.is_empty() {
        return Err(ErpError::Validation("vendor_id must not be empty".into()));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_vendor_payment".to_string()),
        aggregate_id: Some(pid.to_string()),
        event_type: Some("books.vendor_payment_recorded".to_string()),
        ..Default::default()
    })?;
    if let Some(ev) = prior.into_iter().next() {
        return Ok(serde_json::from_value(ev.payload)?);
    }

    let ccy = ws.currency();
    let amount = round_ccy(req.amount, ccy);
    if amount <= Decimal::ZERO {
        return Err(ErpError::Validation(
            "vendor payment amount must be positive".into(),
        ));
    }

    let catalog = load_accounts_catalog(ws)?;
    let exp_acct = require_active_account(&catalog, &req.expense_account)?;
    let pay_acct = require_active_account(&catalog, &req.paid_from_account)?;

    let je_id = format!("VPAY-{pid}");
    let mut dims = DimensionTags::new()
        .with_custom("vendor_id", vid)
        .with_custom("payment_channel", format!("{:?}", req.payment_channel));
    if let Some(ref ent) = req
        .enterprise_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        dims = dims.with_enterprise(*ent);
    }
    let memo = if req.memo.trim().is_empty() {
        format!("Vendor payment {} to {}", pid, vid)
    } else {
        req.memo.trim().to_string()
    };

    let posted_je_id = if let Some(existing_je) = find_existing_journal(ws, &je_id)? {
        existing_je.entry.id
    } else {
        let entry = JournalEntry {
            id: je_id,
            company: ws.company().clone(),
            posting_date: req.date,
            document_date: req.date,
            period: FiscalPeriod::from_date(req.date),
            reference: format!("VPAY:{vid}:{pid}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(exp_acct.code.clone(), amount, ccy, memo.clone())
                    .with_dimensions(dims),
                JournalLine::credit(pay_acct.code.clone(), amount, ccy, memo.clone()),
            ],
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        engine.post_journal(ws.store(), &actor, entry)?.entry.id
    };

    let rec = VendorPaymentRecord {
        payment_id: pid.to_string(),
        vendor_id: vid.to_string(),
        date: req.date,
        amount,
        payment_channel: req.payment_channel,
        expense_account: exp_acct.code,
        paid_from_account: pay_acct.code,
        journal_entry_id: posted_je_id,
        memo,
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_vendor_payment",
        pid,
        "books.vendor_payment_recorded",
        serde_json::to_value(&rec)?,
    )
    .with_occurred_at(date_to_utc(req.date));
    ws.store().append(&[ev])?;
    Ok(rec)
}

pub(super) fn sanitize_1099_vendor_slug(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "payee".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}

/// Aggregates all unreversed vendor payments in `tax_year` across AP bill settlements, direct
/// 1099 vendor payments, check register disbursements, approved receipts, and quick-entry cash/ACH
/// journal disbursements, excluding credit card & PayPal/Stripe/Venmo/Square 1099-K payments
/// (IRC § 6050W) and excluding C-Corp / S-Corp entities unless attorney or medical/veterinary
/// services apply (IRC § 6045(f) / Form 1099-MISC Box 6).
pub fn compute_1099_summary(ws: &BooksWorkspace, tax_year: i32) -> ErpResult<Form1099Summary> {
    let (summary, _) = collect_1099_summary_and_journals(ws, crate::types::calendar_year(tax_year)?)?;
    Ok(summary)
}

/// Returns the vendor summary for the requested dates and the set of journal entry IDs
/// counted across all sources so `07_1099_summary.csv` avoids emitting duplicate rows.
pub(crate) fn collect_1099_summary_and_journals(
    ws: &BooksWorkspace,
    dates: std::ops::RangeInclusive<NaiveDate>,
) -> ErpResult<(Form1099Summary, BTreeSet<String>)> {
    let tax_year = dates.end().year();
    let profiles = list_vendor_tax_profiles(ws)?;
    let profile_by_id: BTreeMap<String, VendorTaxProfile> = profiles
        .iter()
        .map(|p| (p.vendor_id.to_ascii_uppercase(), p.clone()))
        .collect();
    let profile_id_by_name: BTreeMap<String, String> = profiles
        .iter()
        .map(|p| (p.legal_name.trim().to_ascii_lowercase(), p.vendor_id.clone()))
        .collect();

    let catalog = load_accounts_catalog(ws)?;
    let is_ag_farm = crate::reports::is_ag_farm_workspace(ws, &catalog);

    // Build lookup of all posted journals and reversed journal IDs so voided/reversed entries are excluded
    // and we can inspect exact credited payment accounts and memos.
    let mut journals_by_id: BTreeMap<String, JournalEntry> = BTreeMap::new();
    let mut reversed_je_ids: BTreeSet<String> = BTreeSet::new();
    let journal_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("journal".to_string()),
        ..Default::default()
    })?;
    for ev in journal_events {
        match ev.event_type.as_str() {
            "journal.posted" => {
                if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload) {
                    journals_by_id.insert(je.id.clone(), je);
                }
            }
            "journal.reversed" => {
                if let Ok(je) = serde_json::from_value::<JournalEntry>(ev.payload) {
                    if let Some(orig) = je.reverses_entry_id {
                        reversed_je_ids.insert(orig);
                    }
                }
            }
            _ => {}
        }
    }

    #[derive(Clone)]
    struct BillMeta1099 {
        vendor_id: String,
        vendor_name: String,
        expense_accounts: Vec<AccountCode>,
    }

    // Map `internal_bill_id` -> vendor & originating expense accounts from `books.bill_recorded`
    // and `ap.invoice_posted` (falling back to the posted bill journal's debit lines).
    let mut bill_meta: BTreeMap<String, BillMeta1099> = BTreeMap::new();
    let bill_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_bill".to_string()),
        event_type: Some("books.bill_recorded".to_string()),
        ..Default::default()
    })?;
    for ev in bill_events {
        if let (Some(iid), Some(vid), Some(vname)) = (
            ev.payload.get("internal_bill_id").and_then(|v| v.as_str()),
            ev.payload.get("vendor_id").and_then(|v| v.as_str()),
            ev.payload.get("vendor_name").and_then(|v| v.as_str()),
        ) {
            let mut expense_accounts: Vec<AccountCode> = ev
                .payload
                .get("lines")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|line| {
                            line.get("account_code")
                                .or_else(|| line.get("account"))
                                .and_then(|c| c.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(AccountCode::from)
                        })
                        .collect()
                })
                .unwrap_or_default();
            if expense_accounts.is_empty()
                && let Some(offset) = ev
                    .payload
                    .get("offset_account")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                expense_accounts.push(AccountCode::from(offset));
            }
            if expense_accounts.is_empty()
                && let Some(bill_je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str())
                && let Some(bill_je) = journals_by_id.get(bill_je_id)
            {
                expense_accounts = bill_je
                    .lines
                    .iter()
                    .filter(|l| l.functional_debit > Decimal::ZERO)
                    .map(|l| l.account.clone())
                    .collect();
            }
            let meta = BillMeta1099 {
                vendor_id: vid.to_string(),
                vendor_name: vname.to_string(),
                expense_accounts,
            };
            bill_meta.insert(iid.to_string(), meta.clone());
            if let Some(bid) = ev.payload.get("bill_id").and_then(|v| v.as_str()) {
                bill_meta.entry(bid.to_string()).or_insert(meta);
            }
        }
    }
    let ap_inv_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("ap".to_string()),
        event_type: Some("ap.invoice_posted".to_string()),
        ..Default::default()
    })?;
    for ev in ap_inv_events {
        if let (Some(iid), Some(tid), Some(cname)) = (
            ev.payload.get("invoice_id").and_then(|v| v.as_str()),
            ev.payload.get("counterparty_tax_id").and_then(|v| v.as_str()),
            ev.payload.get("counterparty_name").and_then(|v| v.as_str()),
        ) {
            let je_debits = || -> Vec<AccountCode> {
                ev.payload
                    .get("journal_entry_id")
                    .and_then(|v| v.as_str())
                    .and_then(|je_id| journals_by_id.get(je_id))
                    .map(|je| {
                        je.lines
                            .iter()
                            .filter(|l| l.functional_debit > Decimal::ZERO)
                            .map(|l| l.account.clone())
                            .collect()
                    })
                    .unwrap_or_default()
            };
            bill_meta
                .entry(iid.to_string())
                .and_modify(|existing| {
                    if existing.expense_accounts.is_empty() {
                        existing.expense_accounts = je_debits();
                    }
                })
                .or_insert_with(|| BillMeta1099 {
                    vendor_id: tid.to_string(),
                    vendor_name: cname.to_string(),
                    expense_accounts: je_debits(),
                });
        }
    }

    #[derive(Default)]
    struct VendorTotals {
        reportable: Decimal,
        excluded_1099k: Decimal,
        payment_count: usize,
        hit_medical_account: bool,
        hit_non_medical_account: bool,
    }
    struct UnprofiledTotals {
        vendor_id: String,
        legal_name: String,
        form_1099_type: Form1099Type,
        reportable: Decimal,
        payment_count: usize,
    }
    let mut totals_by_vendor: BTreeMap<String, VendorTotals> = BTreeMap::new();
    let mut unprofiled_by_key: BTreeMap<String, UnprofiledTotals> = BTreeMap::new();
    let mut counted_je_ids: BTreeSet<String> = BTreeSet::new();

    let resolve_profile_key = |vendor_id: &str, vendor_name: &str| -> Option<String> {
        let up = vendor_id.trim().to_ascii_uppercase();
        if !up.is_empty() && profile_by_id.contains_key(&up) {
            return Some(up);
        }
        let low_name = vendor_name.trim().to_ascii_lowercase();
        if !low_name.is_empty()
            && let Some(vid) = profile_id_by_name.get(&low_name)
        {
            return Some(vid.to_ascii_uppercase());
        }
        None
    };

    let is_account_1099k_excluded = |acct_code: &AccountCode| -> bool {
        if let Some(acct) = catalog.get(acct_code) {
            matches!(
                acct.role,
                AccountRole::CreditCard | AccountRole::ProcessorClearing
            )
        } else {
            matches!(
                acct_code.as_str(),
                accounts::CREDIT_CARD | accounts::PROCESSOR_CLEARING
            )
        }
    };

    let is_cash_check_loc_settlement = |acct_code: &AccountCode| -> bool {
        if let Some(acct) = catalog.get(acct_code) {
            matches!(acct.role, AccountRole::Bank | AccountRole::OperatingLoc)
        } else {
            matches!(
                acct_code.as_str(),
                accounts::CASH | "1110" | accounts::OPERATING_LOC | "2510"
            )
        }
    };

    let is_1099_eligible_account = |code: &AccountCode| -> bool {
        if let Some(acct) = catalog.get(code) {
            if acct.role == AccountRole::Contractors1099 {
                return true;
            }
            let name_lc = acct.name.to_ascii_lowercase();
            let hint_lc = acct
                .tax_line_hint
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(code.as_str(), "6240" | "6250")
                && (is_ag_farm
                    || name_lc.contains("repair")
                    || name_lc.contains("maintenance")
                    || name_lc.contains("rent")
                    || hint_lc.contains("24a")
                    || hint_lc.contains("line 25"))
            {
                return true;
            }
        } else if matches!(code.as_str(), "6240" | "6250") {
            return true;
        }
        if is_ag_farm
            && bomcad_master::ag_farm_template_account(code.as_str()).and_then(|t| t.role)
                == Some("contractors_1099")
        {
            return true;
        }
        catalog.get(code).is_none() && code.as_str() == small_biz_accounts::CONTRACTORS_EXPENSE
    };

    let is_medical_1099_account = |code: &AccountCode| -> bool {
        if let Some(acct) = catalog.get(code) {
            let name_lc = acct.name.to_ascii_lowercase();
            let hint_lc = acct
                .tax_line_hint
                .as_deref()
                .unwrap_or("")
                .to_ascii_lowercase();
            if name_lc.contains("software") || name_lc.contains("subscription") {
                return false;
            }
            if name_lc.contains("veterinary")
                || name_lc.contains("breeding & medicine")
                || name_lc.contains("medical")
                || name_lc.contains("health care")
                || hint_lc.contains("line 31")
                || hint_lc.contains("medical")
            {
                return true;
            }
        }
        is_ag_farm && code.as_str() == "6310"
    };

    let infer_form_1099_type = |code: &AccountCode| -> Form1099Type {
        if is_medical_1099_account(code) {
            return Form1099Type::MiscMedical;
        }
        let is_rent = matches!(code.as_str(), "6240" | "6245")
            || catalog.get(code).is_some_and(|a| {
                let name_lc = a.name.to_ascii_lowercase();
                a.tax_line_hint
                    .as_deref()
                    .is_some_and(|h| h.contains("24a") || h.contains("24b") || h.contains("Rent"))
                    || name_lc.contains("cash rent")
                    || name_lc.contains("equipment rent")
                    || (name_lc.contains("machinery") && name_lc.contains("rent"))
            });
        if is_rent {
            Form1099Type::MiscRent
        } else {
            Form1099Type::Nec
        }
    };

    // Source 1: Explicit 1099 direct vendor payments (`books.vendor_payment_recorded`).
    let vpay_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_vendor_payment".to_string()),
        event_type: Some("books.vendor_payment_recorded".to_string()),
        ..Default::default()
    })?;
    for ev in vpay_events {
        let rec: VendorPaymentRecord = serde_json::from_value(ev.payload)?;
        if !dates.contains(&rec.date) || reversed_je_ids.contains(&rec.journal_entry_id) {
            continue;
        }
        let Some(pkey) = resolve_profile_key(&rec.vendor_id, "") else {
            continue;
        };
        if !counted_je_ids.insert(rec.journal_entry_id.clone()) {
            continue;
        }
        let excluded_1099k = rec.payment_channel.is_1099_k_excluded()
            || is_account_1099k_excluded(&rec.paid_from_account)
            || text_indicates_1099k_processor(&rec.memo);
        let entry = totals_by_vendor.entry(pkey).or_default();
        if is_medical_1099_account(&rec.expense_account) {
            entry.hit_medical_account = true;
        } else {
            entry.hit_non_medical_account = true;
        }
        if excluded_1099k {
            entry.excluded_1099k += rec.amount;
        } else {
            entry.reportable += rec.amount;
            entry.payment_count += 1;
        }
    }

    // Source 2: Canonical AP Bill Settlements (`ap.payment_posted`).
    // Deduplicates per `(journal_entry_id, invoice_id)` so multi-bill checks count each settled
    // bill, then records counted AP `journal_entry_id`s so check and direct-JE scans skip them.
    let ap_pay_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("ap".to_string()),
        event_type: Some("ap.payment_posted".to_string()),
        ..Default::default()
    })?;
    let mut counted_ap_payments: BTreeSet<(String, String)> = BTreeSet::new();
    let mut ap_paid_je_ids: BTreeSet<String> = BTreeSet::new();
    for ev in ap_pay_events {
        let Some(inv_id) = ev.payload.get("invoice_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(je_id) = ev.payload.get("journal_entry_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(date_str) = ev.payload.get("settlement_date").and_then(|v| v.as_str()) else {
            continue;
        };
        let Ok(pay_date) = NaiveDate::parse_from_str(date_str, "%Y-%m-%d") else {
            continue;
        };
        if !dates.contains(&pay_date)
            || reversed_je_ids.contains(je_id)
            || counted_je_ids.contains(je_id)
        {
            continue;
        }
        let amt = ev
            .payload
            .get("cash_functional_amount")
            .or_else(|| ev.payload.get("amount"))
            .or_else(|| ev.payload.get("booked_functional_amount"))
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(Decimal::ZERO);
        if amt <= Decimal::ZERO {
            continue;
        }
        if !counted_ap_payments.insert((je_id.to_string(), inv_id.to_string())) {
            continue;
        }

        // Inspect posted JE to see if paid from Credit Card / Processor Clearing or PayPal/Stripe ref.
        let excluded_1099k = if let Some(je) = journals_by_id.get(je_id) {
            let credited_is_card_or_pse = je
                .lines
                .iter()
                .filter(|l| l.credit > Decimal::ZERO)
                .any(|l| is_account_1099k_excluded(&l.account));
            let text_is_pse = text_indicates_1099k_processor(&je.reference)
                || je
                    .lines
                    .iter()
                    .any(|l| text_indicates_1099k_processor(&l.memo));
            credited_is_card_or_pse || text_is_pse
        } else {
            false
        };

        let meta = bill_meta.get(inv_id);
        let (vid, vname) = meta
            .map(|m| (m.vendor_id.as_str(), m.vendor_name.as_str()))
            .unwrap_or(("", ""));
        if let Some(pkey) = resolve_profile_key(vid, vname) {
            ap_paid_je_ids.insert(je_id.to_string());
            let entry = totals_by_vendor.entry(pkey).or_default();
            if let Some(m) = meta {
                let has_med = m
                    .expense_accounts
                    .iter()
                    .any(|c| is_medical_1099_account(c));
                let has_other_1099 = m
                    .expense_accounts
                    .iter()
                    .any(|c| is_1099_eligible_account(c) && !is_medical_1099_account(c));
                if has_med {
                    entry.hit_medical_account = true;
                }
                if has_other_1099 || (!has_med && !m.expense_accounts.is_empty()) {
                    entry.hit_non_medical_account = true;
                }
            }
            if excluded_1099k {
                entry.excluded_1099k += amt;
            } else {
                entry.reportable += amt;
                entry.payment_count += 1;
            }
        } else if !excluded_1099k {
            let matched_1099_acct = meta.and_then(|m| {
                m.expense_accounts
                    .iter()
                    .find(|c| is_medical_1099_account(c))
                    .or_else(|| m.expense_accounts.iter().find(|c| is_1099_eligible_account(c)))
            });
            if let Some(matched_acct) = matched_1099_acct {
                ap_paid_je_ids.insert(je_id.to_string());
                let payee_name = if !vname.trim().is_empty() {
                    vname.trim().to_string()
                } else if !vid.trim().is_empty() {
                    vid.trim().to_string()
                } else {
                    inv_id.to_string()
                };
                let resolved_vid = if !vid.trim().is_empty() {
                    vid.trim().to_string()
                } else {
                    format!("DIRECT-{}", sanitize_1099_vendor_slug(&payee_name))
                };
                let inferred_type = infer_form_1099_type(matched_acct);
                let ukey = format!("{}::{:?}", resolved_vid.to_ascii_uppercase(), inferred_type);
                let agg = unprofiled_by_key
                    .entry(ukey)
                    .or_insert_with(|| UnprofiledTotals {
                        vendor_id: resolved_vid,
                        legal_name: payee_name,
                        form_1099_type: inferred_type,
                        reportable: Decimal::ZERO,
                        payment_count: 0,
                    });
                agg.reportable += amt;
                agg.payment_count += 1;
            }
        }
    }
    counted_je_ids.extend(ap_paid_je_ids);

    // Source 3: Written Checks (`books_check` events, excluding voided checks).
    let check_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_check".to_string()),
        ..Default::default()
    })?;
    let mut voided_check_ids: BTreeSet<String> = BTreeSet::new();
    for ev in &check_events {
        if ev.event_type == "books.check_voided" {
            voided_check_ids.insert(ev.aggregate_id.clone());
        }
    }
    let mut check_payee_by_je: BTreeMap<String, (String, String)> = BTreeMap::new();
    for ev in check_events {
        if ev.event_type != "books.check_written" || voided_check_ids.contains(&ev.aggregate_id) {
            continue;
        }
        let je_id = ev
            .payload
            .get("journal_entry_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !je_id.is_empty() && reversed_je_ids.contains(je_id) {
            continue;
        }
        let pay_date = ev
            .payload
            .get("date")
            .and_then(|v| v.as_str())
            .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
            .unwrap_or_else(|| ev.occurred_at.date_naive());
        if !dates.contains(&pay_date) {
            continue;
        }
        let vid = ev
            .payload
            .get("payee_vendor_id")
            .or_else(|| ev.payload.get("vendor_id"))
            .or_else(|| ev.payload.get("payee_id"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let vname = ev
            .payload
            .get("payee_name")
            .or_else(|| ev.payload.get("payee"))
            .or_else(|| ev.payload.get("vendor_name"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !je_id.is_empty() {
            check_payee_by_je.insert(je_id.to_string(), (vid.to_string(), vname.to_string()));
        }
        let Some(pkey) = resolve_profile_key(vid, vname) else {
            continue;
        };
        if !je_id.is_empty() && !counted_je_ids.insert(je_id.to_string()) {
            continue;
        }
        let amt = ev
            .payload
            .get("amount")
            .or_else(|| ev.payload.get("total_amount"))
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<Decimal>().ok())
            .unwrap_or(Decimal::ZERO);
        if amt <= Decimal::ZERO {
            continue;
        }
        let entry = totals_by_vendor.entry(pkey).or_default();
        if let Some(je) = journals_by_id.get(je_id) {
            for l in je.lines.iter().filter(|l| l.functional_debit > Decimal::ZERO) {
                if is_medical_1099_account(&l.account) {
                    entry.hit_medical_account = true;
                } else {
                    entry.hit_non_medical_account = true;
                }
            }
        }
        entry.reportable += amt;
        entry.payment_count += 1;
    }

    // Source 4: Approved receipts (`books.receipt_approved`) matching a tracked vendor profile.
    // Sums only cash/bank/LOC settlement credits, excluding patronage credits (4130), unpaid AP (2100),
    // and IRC § 6050W credit-card/PSE payments.
    let mut rcpt_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_receipt_doc".to_string()),
        event_type: Some("books.receipt_approved".to_string()),
        ..Default::default()
    })?;
    rcpt_events.sort_by_key(|ev| ev.seq);
    let mut receipt_approved_vendor_by_je: BTreeMap<String, String> = BTreeMap::new();
    let mut receipt_extracted_vendor_by_je: BTreeMap<String, String> = BTreeMap::new();
    for ev in rcpt_events {
        let Some(je_id) = ev.payload.get("linked_journal_id").and_then(|v| v.as_str()) else {
            continue;
        };
        if reversed_je_ids.contains(je_id) {
            continue;
        }
        let Some(je) = journals_by_id.get(je_id) else {
            continue;
        };
        if !dates.contains(&je.posting_date) {
            continue;
        }
        let approved_vendor = ev
            .payload
            .get("approved_vendor")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let je_dim_vendor = je.lines.iter().find_map(|jl| {
            jl.dimensions.as_ref().and_then(|d| {
                d.custom
                    .get("vendor_name")
                    .or_else(|| d.custom.get("payee"))
                    .map(String::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
        });
        let extracted_vendor = ev
            .payload
            .get("extracted")
            .and_then(|e| e.get("vendor"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(av) = approved_vendor {
            receipt_approved_vendor_by_je.insert(je_id.to_string(), av.to_string());
        }
        if let Some(ev_name) = extracted_vendor {
            receipt_extracted_vendor_by_je.insert(je_id.to_string(), ev_name.to_string());
        }
        let resolved_vendor = approved_vendor
            .or(je_dim_vendor)
            .or(extracted_vendor)
            .unwrap_or("");
        let Some(pkey) = resolve_profile_key("", resolved_vendor) else {
            continue;
        };
        if counted_je_ids.contains(je_id) {
            continue;
        }
        let je_is_pse_ref = text_indicates_1099k_processor(&je.reference);
        let mut cash_settlement_amt = Decimal::ZERO;
        let mut card_pse_amt = Decimal::ZERO;
        for l in je.lines.iter().filter(|l| l.functional_credit > Decimal::ZERO) {
            let line_is_pse = je_is_pse_ref || text_indicates_1099k_processor(&l.memo);
            if is_account_1099k_excluded(&l.account) {
                card_pse_amt += l.functional_credit;
            } else if is_cash_check_loc_settlement(&l.account) {
                if line_is_pse {
                    card_pse_amt += l.functional_credit;
                } else {
                    cash_settlement_amt += l.functional_credit;
                }
            }
        }
        if cash_settlement_amt <= Decimal::ZERO && card_pse_amt <= Decimal::ZERO {
            continue;
        }
        counted_je_ids.insert(je_id.to_string());
        let entry = totals_by_vendor.entry(pkey).or_default();
        for l in je.lines.iter().filter(|l| l.functional_debit > Decimal::ZERO) {
            if is_medical_1099_account(&l.account) {
                entry.hit_medical_account = true;
            } else {
                entry.hit_non_medical_account = true;
            }
        }
        if card_pse_amt > Decimal::ZERO {
            entry.excluded_1099k += card_pse_amt;
        }
        if cash_settlement_amt > Decimal::ZERO {
            entry.reportable += cash_settlement_amt;
            entry.payment_count += 1;
        }
    }

    // Source 5: Quick-Entry / direct cash, check, ACH, EFT, and Operating LOC journal payments
    // hitting 1099-eligible expense accounts (including unprofiled payees flagged for missing W-9).
    for je in journals_by_id.values() {
        if !dates.contains(&je.posting_date)
            || je.reverses_entry_id.is_some()
            || reversed_je_ids.contains(&je.id)
            || counted_je_ids.contains(&je.id)
            || je.id.starts_with("AP-PAY-")
            || je.id.starts_with("OPEN-")
            || je.id.starts_with("JE-OPEN-")
            || je.reference.starts_with("OPEN:")
            || je.reference.starts_with("OPEN-")
        {
            continue;
        }
        let je_is_pse_ref = text_indicates_1099k_processor(&je.reference);
        let mut cash_settled_total = Decimal::ZERO;
        let mut card_pse_total = Decimal::ZERO;
        for l in je.lines.iter().filter(|l| l.functional_credit > Decimal::ZERO) {
            let line_is_pse = je_is_pse_ref || text_indicates_1099k_processor(&l.memo);
            if is_account_1099k_excluded(&l.account) {
                card_pse_total += l.functional_credit;
            } else if is_cash_check_loc_settlement(&l.account) {
                if line_is_pse {
                    card_pse_total += l.functional_credit;
                } else {
                    cash_settled_total += l.functional_credit;
                }
            }
        }
        if cash_settled_total <= Decimal::ZERO && card_pse_total <= Decimal::ZERO {
            continue;
        }
        let eligible_debits: Vec<&JournalLine> = je
            .lines
            .iter()
            .filter(|l| is_1099_eligible_account(&l.account) && l.functional_debit > Decimal::ZERO)
            .collect();
        if eligible_debits.is_empty() {
            continue;
        }

        let mut remaining_cash = cash_settled_total;
        let mut remaining_card = card_pse_total;
        for l in eligible_debits {
            let dim_vid = l
                .dimensions
                .as_ref()
                .and_then(|d| {
                    d.custom
                        .get("vendor_id")
                        .or_else(|| d.custom.get("payee_vendor_id"))
                        .map(String::as_str)
                })
                .unwrap_or("");
            let dim_name = l
                .dimensions
                .as_ref()
                .and_then(|d| {
                    d.custom
                        .get("vendor_name")
                        .or_else(|| d.custom.get("payee"))
                        .map(String::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .or_else(|| {
                    je.lines.iter().find_map(|jl| {
                        jl.dimensions.as_ref().and_then(|d| {
                            d.custom
                                .get("vendor_name")
                                .or_else(|| d.custom.get("payee"))
                                .map(String::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        })
                    })
                })
                .unwrap_or("");
            let (chk_vid, chk_name) = check_payee_by_je
                .get(&je.id)
                .map(|(v, n)| (v.as_str(), n.as_str()))
                .unwrap_or(("", ""));
            let rcpt_approved_name = receipt_approved_vendor_by_je
                .get(&je.id)
                .map(String::as_str)
                .unwrap_or("");
            let rcpt_extracted_name = receipt_extracted_vendor_by_je
                .get(&je.id)
                .map(String::as_str)
                .unwrap_or("");

            let raw_vid = if !dim_vid.trim().is_empty() {
                dim_vid.trim()
            } else {
                chk_vid.trim()
            };
            let raw_name = if !rcpt_approved_name.trim().is_empty() {
                rcpt_approved_name.trim()
            } else if !dim_name.trim().is_empty() {
                dim_name.trim()
            } else if !chk_name.trim().is_empty() {
                chk_name.trim()
            } else if !rcpt_extracted_name.trim().is_empty() {
                rcpt_extracted_name.trim()
            } else if !je.reference.trim().is_empty()
                && !je.reference.trim().starts_with("RCPT-")
            {
                je.reference.trim()
            } else if !l.memo.trim().is_empty() {
                l.memo.trim()
            } else {
                je.reference.trim()
            };

            let line_cash = l.functional_debit.min(remaining_cash);
            remaining_cash -= line_cash;
            let line_card = (l.functional_debit - line_cash).min(remaining_card);
            remaining_card -= line_card;

            if let Some(pkey) = resolve_profile_key(raw_vid, raw_name) {
                counted_je_ids.insert(je.id.clone());
                let entry = totals_by_vendor.entry(pkey).or_default();
                if is_medical_1099_account(&l.account) {
                    entry.hit_medical_account = true;
                } else {
                    entry.hit_non_medical_account = true;
                }
                if line_cash > Decimal::ZERO {
                    entry.reportable += line_cash;
                    entry.payment_count += 1;
                }
                if line_card > Decimal::ZERO {
                    entry.excluded_1099k += line_card;
                }
            } else if line_cash > Decimal::ZERO {
                counted_je_ids.insert(je.id.clone());
                let payee_name = if !raw_name.is_empty() {
                    raw_name.to_string()
                } else if !raw_vid.is_empty() {
                    raw_vid.to_string()
                } else {
                    je.id.clone()
                };
                let vid = if !raw_vid.is_empty() {
                    raw_vid.to_string()
                } else {
                    format!("DIRECT-{}", sanitize_1099_vendor_slug(&payee_name))
                };
                let inferred_type = infer_form_1099_type(&l.account);
                let ukey = format!("{}::{:?}", vid.to_ascii_uppercase(), inferred_type);
                let agg = unprofiled_by_key
                    .entry(ukey)
                    .or_insert_with(|| UnprofiledTotals {
                        vendor_id: vid,
                        legal_name: payee_name,
                        form_1099_type: inferred_type,
                        reportable: Decimal::ZERO,
                        payment_count: 0,
                    });
                agg.reportable += line_cash;
                agg.payment_count += 1;
            }
        }
    }

    let threshold = form_1099_threshold(tax_year);
    let ccy = ws.currency();
    let mut nec_vendors = Vec::new();
    let mut misc_rent_vendors = Vec::new();
    let mut misc_medical_vendors = Vec::new();
    let mut below_threshold_vendors = Vec::new();
    let mut excluded_corporate_vendors = Vec::new();
    let mut total_1099_nec = Decimal::ZERO;
    let mut total_1099_misc_rent = Decimal::ZERO;
    let mut total_1099_misc_medical = Decimal::ZERO;
    let mut excluded_card_1099k_total = Decimal::ZERO;
    let mut missing_w9_vendor_ids: Vec<String> = Vec::new();

    for profile in profiles {
        let pkey = profile.vendor_id.to_ascii_uppercase();
        let agg = totals_by_vendor.remove(&pkey).unwrap_or_default();
        let reportable_amt = round_ccy(agg.reportable, ccy);
        let excluded_1099k = round_ccy(agg.excluded_1099k, ccy);
        excluded_card_1099k_total += excluded_1099k;

        if reportable_amt.is_zero() && excluded_1099k.is_zero() {
            continue;
        }

        let effective_form_type = if agg.hit_medical_account && !agg.hit_non_medical_account {
            Form1099Type::MiscMedical
        } else {
            profile.form_1099_type
        };
        let is_attorney_or_medical =
            profile.is_attorney_or_medical || effective_form_type == Form1099Type::MiscMedical;
        let corp_exempt =
            profile.entity_type.is_corporate_exempt_default() && !is_attorney_or_medical;
        let meets_threshold = reportable_amt >= threshold;
        let is_reportable = profile.track_1099 && !corp_exempt && meets_threshold;
        let missing_w9 = !profile.w9_on_file;

        let exclusion_reason = if !profile.track_1099 {
            Some("Vendor profile has track_1099 = false".to_string())
        } else if corp_exempt {
            Some(format!(
                "Exempt corporate entity ({:?}; non-attorney/non-medical per IRC § 6041)",
                profile.entity_type
            ))
        } else if !meets_threshold {
            if excluded_1099k > Decimal::ZERO {
                Some(format!(
                    "Cash/check/ACH reportable total ({reportable_amt}) is below ${threshold:.2} threshold (${excluded_1099k} paid via credit card/PSE excluded under Form 1099-K / IRC § 6050W)"
                ))
            } else {
                Some(format!(
                    "Reportable total ({reportable_amt}) is below ${threshold:.2} IRS threshold for tax year {tax_year}"
                ))
            }
        } else {
            None
        };

        let line = Vendor1099Line {
            vendor_id: profile.vendor_id,
            legal_name: profile.legal_name,
            tin_or_ein: profile.tin_or_ein,
            entity_type: profile.entity_type,
            form_1099_type: effective_form_type,
            box_label: effective_form_type.box_label().to_string(),
            is_attorney_or_medical,
            w9_on_file: profile.w9_on_file,
            missing_w9,
            reportable_amount: reportable_amt,
            excluded_card_or_pse_amount: excluded_1099k,
            payment_count: agg.payment_count,
            meets_threshold,
            reportable: is_reportable,
            exclusion_reason,
        };

        if corp_exempt {
            excluded_corporate_vendors.push(line);
        } else if is_reportable {
            if line.missing_w9 {
                missing_w9_vendor_ids.push(line.vendor_id.clone());
            }
            match line.form_1099_type {
                Form1099Type::Nec => {
                    total_1099_nec += line.reportable_amount;
                    nec_vendors.push(line);
                }
                Form1099Type::MiscRent => {
                    total_1099_misc_rent += line.reportable_amount;
                    misc_rent_vendors.push(line);
                }
                Form1099Type::MiscMedical => {
                    total_1099_misc_medical += line.reportable_amount;
                    misc_medical_vendors.push(line);
                }
            }
        } else if profile.track_1099 {
            below_threshold_vendors.push(line);
        }
    }

    for agg in unprofiled_by_key.into_values() {
        let reportable_amt = round_ccy(agg.reportable, ccy);
        if reportable_amt.is_zero() {
            continue;
        }
        let meets_threshold = reportable_amt >= threshold;
        let is_attorney_or_medical = agg.form_1099_type == Form1099Type::MiscMedical;
        let exclusion_reason = if !meets_threshold {
            Some(format!(
                "Reportable total ({reportable_amt}) is below ${threshold:.2} IRS threshold for tax year {tax_year}"
            ))
        } else {
            None
        };
        let line = Vendor1099Line {
            vendor_id: agg.vendor_id,
            legal_name: agg.legal_name,
            tin_or_ein: String::new(),
            entity_type: VendorEntityType::Individual,
            form_1099_type: agg.form_1099_type,
            box_label: agg.form_1099_type.box_label().to_string(),
            is_attorney_or_medical,
            w9_on_file: false,
            missing_w9: true,
            reportable_amount: reportable_amt,
            excluded_card_or_pse_amount: Decimal::ZERO,
            payment_count: agg.payment_count,
            meets_threshold,
            reportable: meets_threshold,
            exclusion_reason,
        };
        if meets_threshold {
            missing_w9_vendor_ids.push(line.vendor_id.clone());
            match line.form_1099_type {
                Form1099Type::Nec => {
                    total_1099_nec += line.reportable_amount;
                    nec_vendors.push(line);
                }
                Form1099Type::MiscRent => {
                    total_1099_misc_rent += line.reportable_amount;
                    misc_rent_vendors.push(line);
                }
                Form1099Type::MiscMedical => {
                    total_1099_misc_medical += line.reportable_amount;
                    misc_medical_vendors.push(line);
                }
            }
        } else {
            below_threshold_vendors.push(line);
        }
    }

    Ok((
        Form1099Summary {
            tax_year,
            reporting_threshold: threshold,
            nec_vendors,
            misc_rent_vendors,
            misc_medical_vendors,
            below_threshold_vendors,
            excluded_corporate_vendors,
            total_1099_nec: round_ccy(total_1099_nec, ccy),
            total_1099_misc_rent: round_ccy(total_1099_misc_rent, ccy),
            total_1099_misc_medical: round_ccy(total_1099_misc_medical, ccy),
            excluded_card_1099k_total: round_ccy(excluded_card_1099k_total, ccy),
            missing_w9_vendor_ids,
            compliance_note: format!(
                "IRS 1099-NEC / 1099-MISC Box 1 (Rent) / 1099-MISC Box 6 (Medical & Veterinary) summary (${threshold:.2} threshold for tax year {tax_year}): includes cash, check, ACH, and wire payments; excludes credit card and third-party network (PayPal/Stripe/Venmo/Square) payments reported on Form 1099-K per IRC § 6050W; excludes C-Corp/S-Corp payees except attorney and medical/veterinary services per IRC § 6045(f)."
            ),
        },
        counted_je_ids,
    ))
}

/// Single recipient row formatted for IRS IRIS CSV bulk upload (1099-NEC / 1099-MISC).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Iris1099Row {
    pub tax_year: i32,
    pub form_type: String,
    pub recipient_vendor_id: String,
    pub recipient_legal_name: String,
    pub recipient_tin: String,
    pub recipient_address: String,
    pub box_1_amount: String,
    #[serde(default)]
    pub box_6_amount: String,
    pub w9_on_file: bool,
}

/// IRS IRIS 1099-NEC / 1099-MISC CSV bulk-filing export package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Form1099IrisExport {
    pub tax_year: i32,
    pub payer_legal_name: String,
    pub payer_tin: String,
    pub nec_count: usize,
    pub misc_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_1099_nec: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_1099_misc_rent: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub total_1099_misc_medical: Decimal,
    pub missing_w9_vendor_ids: Vec<String>,
    pub rows: Vec<Iris1099Row>,
    pub csv_content: String,
}

/// Builds an IRS IRIS bulk CSV export payload for all reportable 1099-NEC & 1099-MISC vendors.
pub fn build_1099_iris_export(
    ws: &BooksWorkspace,
    tax_year: i32,
) -> ErpResult<Form1099IrisExport> {
    let summary = compute_1099_summary(ws, tax_year)?;
    let profiles = list_vendor_tax_profiles(ws)?;
    let addr_by_id: BTreeMap<String, String> = profiles
        .into_iter()
        .map(|p| (p.vendor_id, p.address.unwrap_or_default()))
        .collect();

    let payer_name = ws.company_details().legal_name.clone();
    let payer_tin = ws.company_details().tax_id.clone().unwrap_or_default();

    let mut rows = Vec::new();
    let mut missing_w9 = Vec::new();
    let mut csv = String::from(
        "TaxYear,FormType,PayerName,PayerTIN,RecipientVendorId,RecipientName,RecipientTIN,RecipientAddress,Box1Amount,Box6Amount,W9OnFile\n",
    );

    let esc = |s: &str| -> String {
        if s.contains(',') || s.contains('"') || s.contains('\n') {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_string()
        }
    };

    for (form_code, is_box_6, list) in [
        ("1099-NEC", false, &summary.nec_vendors),
        ("1099-MISC", false, &summary.misc_rent_vendors),
        ("1099-MISC Box 6", true, &summary.misc_medical_vendors),
    ] {
        for v in list {
            if !v.w9_on_file {
                missing_w9.push(v.vendor_id.clone());
            }
            let addr = addr_by_id.get(&v.vendor_id).cloned().unwrap_or_default();
            let amt_str = format!("{:.2}", v.reportable_amount);
            let (box_1_amount, box_6_amount) = if is_box_6 {
                (String::new(), amt_str)
            } else {
                (amt_str, String::new())
            };
            csv.push_str(&format!(
                "{},{},{},{},{},{},{},{},{},{},{}\n",
                tax_year,
                form_code,
                esc(&payer_name),
                esc(&payer_tin),
                esc(&v.vendor_id),
                esc(&v.legal_name),
                esc(&v.tin_or_ein),
                esc(&addr),
                box_1_amount,
                box_6_amount,
                v.w9_on_file
            ));
            rows.push(Iris1099Row {
                tax_year,
                form_type: form_code.to_string(),
                recipient_vendor_id: v.vendor_id.clone(),
                recipient_legal_name: v.legal_name.clone(),
                recipient_tin: v.tin_or_ein.clone(),
                recipient_address: addr,
                box_1_amount,
                box_6_amount,
                w9_on_file: v.w9_on_file,
            });
        }
    }

    Ok(Form1099IrisExport {
        tax_year,
        payer_legal_name: payer_name,
        payer_tin,
        nec_count: summary.nec_vendors.len(),
        misc_count: summary.misc_rent_vendors.len() + summary.misc_medical_vendors.len(),
        total_1099_nec: summary.total_1099_nec,
        total_1099_misc_rent: summary.total_1099_misc_rent,
        total_1099_misc_medical: summary.total_1099_misc_medical,
        missing_w9_vendor_ids: missing_w9,
        rows,
        csv_content: csv,
    })
}

pub(super) fn text_indicates_1099k_processor(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    low.contains("paypal")
        || low.contains("stripe")
        || low.contains("venmo")
        || low.contains("square")
        || low.contains("credit card")
        || low.contains("credit_card")
        || low.contains("1099-k")
}

pub(super) fn full_months_between(start: NaiveDate, end: NaiveDate) -> i32 {
    if end < start {
        return 0;
    }
    let mut months = (end.year() - start.year()) * 12 + (end.month() as i32 - start.month() as i32);
    let end_is_month_end = end.day() == days_in_month(end.year(), end.month());
    if end.day() < start.day() && !end_is_month_end {
        months -= 1;
    }
    months.max(0)
}

pub(super) fn add_months(date: NaiveDate, months: u32) -> NaiveDate {
    let total = (date.year() as i64 * 12 + (date.month() as i64 - 1)) + months as i64;
    let year = (total / 12) as i32;
    let month = (total % 12) as u32 + 1;
    let max_day = days_in_month(year, month);
    NaiveDate::from_ymd_opt(year, month, date.day().min(max_day))
        .expect("valid calendar date")
}

pub(super) fn days_in_month(year: i32, month: u32) -> u32 {
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    }
    .expect("valid month start");
    next.pred_opt().expect("valid prev day").day()
}

