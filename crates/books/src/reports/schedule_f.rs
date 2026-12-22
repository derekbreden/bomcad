//! Balance-sheet classification, Form 4797 dispositions, and IRS Schedule F reporting.

use super::*;

/// Returns `true` when the workspace is configured for an `ag_farm` (IRS Schedule F) tenant.
pub fn is_ag_farm_workspace(
    ws: &BooksWorkspace,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
) -> bool {
    ws.business_profile() == Some(BusinessProfile::AgFarm)
        || catalog.values().any(|a| {
            a.tax_line_hint
                .as_deref()
                .is_some_and(|h| h.starts_with("Schedule F"))
        })
}

/// Returns `true` when an account represents an IRS Form 4797 asset or breeding livestock
/// disposition (excluded from Schedule F Gross Farm Income & Net Farm Profit / SE tax).
pub fn is_form_4797_account(
    acct: Option<&BooksAccount>,
    code: &str,
    line_hint: Option<&str>,
    _is_ag_farm: bool,
) -> bool {
    // Explicit user/CPA tax_line_hint always takes precedence over account numbers and templates.
    if let Some(explicit) = acct
        .and_then(|a| a.tax_line_hint.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return explicit.to_ascii_lowercase().starts_with("form 4797");
    }
    if let Some(h) = line_hint.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = h.to_ascii_lowercase();
        if lower.starts_with("form 4797") {
            return true;
        }
        if lower.starts_with("schedule f") || lower.starts_with("schedule c") {
            return false;
        }
    }
    if let Some(a) = acct
        && matches!(
            a.role,
            AccountRole::Form4797Sec1231 | AccountRole::Form4797Sec1245
        )
    {
        return true;
    }
    if matches!(
        code,
        small_biz_accounts::FORM_4797_SEC_1231_GAIN_LOSS
            | small_biz_accounts::FORM_4797_SEC_1245_RECAPTURE
            | "4900"
            | "6590"
    ) {
        return match acct {
            None => true,
            Some(a) => {
                let lower = a.name.to_ascii_lowercase();
                lower.is_empty()
                    || lower.contains("4797")
                    || lower.contains("1231")
                    || lower.contains("1245")
                    || lower.contains("dispos")
                    || lower.contains("breeding")
                    || lower.contains("cull")
                    || lower.contains("recapture")
                    || lower.contains("gain")
                    || lower.contains("loss")
                    || lower.contains("sale of")
            }
        };
    }
    false
}

/// Classifies an asset or contra-asset account into `"current"` or `"long_term"` by [`AccountRole`].
pub fn classify_asset_class(acct: Option<&BooksAccount>, code: &str) -> &'static str {
    if let Some(a) = acct {
        match a.role {
            AccountRole::FixedAsset | AccountRole::ContraAsset => return "long_term",
            AccountRole::Bank
            | AccountRole::UndepositedFunds
            | AccountRole::ProcessorClearing
            | AccountRole::Receivable
            | AccountRole::CurrentAsset
            | AccountRole::Inventory
            | AccountRole::SubcontractorInventory => return "current",
            _ => {
                let lower = a.name.to_ascii_lowercase();
                if lower.contains("prepaid")
                    || lower.contains("insurance")
                    || lower.contains("short-term")
                    || lower.contains("short term")
                {
                    return "current";
                }
                if lower.contains("retained equity")
                    || lower.contains("equity investment")
                    || lower.contains("farmland")
                    || lower.contains("machinery")
                    || lower.contains("accumulated depreciation")
                    || lower.contains("fixed asset")
                {
                    return "long_term";
                }
            }
        }
    }
    if code == accounts::FIXED_ASSETS
        || code == accounts::ACCUMULATED_DEPRECIATION
        || code == accounts::COOP_RETAINED_EQUITY
        || code.starts_with("15")
        || code.starts_with("16")
        || code.starts_with("17")
        || code.starts_with("18")
    {
        "long_term"
    } else {
        "current"
    }
}

/// Classifies a liability or clearing account into `"current"` or `"long_term"` by [`AccountRole`].
///
/// `AccountRole::OperatingLoc` (`2510`), `CreditCard` (`2050`), `Payable` (`2100`),
/// `TaxPayable` (`2200`/`2220`/`2230`), `PayrollLiability` (`2250`), `DeferredRevenue` (`2300`),
/// and `ReceiptClearing` (`2110`) classify as `"current"`; `AccountRole::LoanPayable`
/// (`2500`/`2520`/`2530`) classifies as `"long_term"`.
pub fn classify_liability_class(acct: Option<&BooksAccount>, code: &str) -> &'static str {
    if let Some(a) = acct {
        match a.role {
            AccountRole::OperatingLoc
            | AccountRole::CreditCard
            | AccountRole::Payable
            | AccountRole::TaxPayable
            | AccountRole::PayrollLiability
            | AccountRole::DeferredRevenue
            | AccountRole::ReceiptClearing => return "current",
            AccountRole::LoanPayable => return "long_term",
            _ => {}
        }
    }
    if code == accounts::OPERATING_LOC
        || matches!(
            code,
            accounts::CREDIT_CARD
                | accounts::ACCOUNTS_PAYABLE
                | accounts::GR_IR_CLEARING
                | accounts::TAX_PAYABLE
                | accounts::WITHHOLDING_TAX_PAYABLE
                | accounts::EMPLOYER_PAYROLL_TAX_PAYABLE
                | accounts::CREW_TIPS_PAYABLE
                | accounts::DEFERRED_REVENUE
                | accounts::INTERCOMPANY_PAYABLE
        )
    {
        "current"
    } else if code == accounts::LOANS_PAYABLE
        || code.starts_with("25")
        || code.starts_with("26")
        || code.starts_with("27")
        || code.starts_with("28")
    {
        "long_term"
    } else {
        "current"
    }
}

/// Builds a Current vs. Long-Term classified Balance Sheet from a [`BalanceSheet`] and CoA catalog.
pub fn build_classified_balance_sheet(
    bs: &BalanceSheet,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    coa: &ChartOfAccounts,
    is_ag_farm: bool,
) -> ClassifiedBalanceSheet {
    let ccy = bs.functional_currency;
    let mut current_assets = Vec::new();
    let mut long_term_assets = Vec::new();
    let mut total_current_assets = Decimal::ZERO;
    let mut total_long_term_assets = Decimal::ZERO;

    for (code, amt) in &bs.assets {
        let acct = catalog.get(code);
        let cls = classify_asset_class(acct, code.as_str());
        let bal = norm_zero(*amt, ccy);
        let row = ClassifiedBalanceSheetLine {
            account_code: code.clone(),
            account_name: coa.name_or_code(code),
            account_role: acct.map(|a| a.role).unwrap_or(AccountRole::Other),
            classification: cls.to_string(),
            balance: bal,
        };
        if cls == "long_term" {
            total_long_term_assets += bal;
            long_term_assets.push(row);
        } else {
            total_current_assets += bal;
            current_assets.push(row);
        }
    }

    let mut current_liabilities = Vec::new();
    let mut long_term_liabilities = Vec::new();
    let mut total_current_liabilities = Decimal::ZERO;
    let mut total_long_term_liabilities = Decimal::ZERO;

    for (code, amt) in &bs.liabilities {
        // Never surface zero-balance SMB Crew Tips Payable (2250) on ag_farm tenants.
        if is_ag_farm && code.as_str() == accounts::CREW_TIPS_PAYABLE && amt.is_zero() {
            continue;
        }
        let acct = catalog.get(code);
        let cls = classify_liability_class(acct, code.as_str());
        let bal = norm_zero(*amt, ccy);
        let row = ClassifiedBalanceSheetLine {
            account_code: code.clone(),
            account_name: coa.name_or_code(code),
            account_role: acct.map(|a| a.role).unwrap_or(AccountRole::Other),
            classification: cls.to_string(),
            balance: bal,
        };
        if cls == "long_term" {
            total_long_term_liabilities += bal;
            long_term_liabilities.push(row);
        } else {
            total_current_liabilities += bal;
            current_liabilities.push(row);
        }
    }

    let tca = norm_zero(total_current_assets, ccy);
    let tlta = norm_zero(total_long_term_assets, ccy);
    let tcl = norm_zero(total_current_liabilities, ccy);
    let tltl = norm_zero(total_long_term_liabilities, ccy);
    ClassifiedBalanceSheet {
        as_of: bs.as_of,
        current_assets,
        total_current_assets: tca,
        long_term_assets,
        total_long_term_assets: tlta,
        current_liabilities,
        total_current_liabilities: tcl,
        long_term_liabilities,
        total_long_term_liabilities: tltl,
        working_capital: norm_zero(tca - tcl, ccy),
    }
}

pub(crate) const FARM_TAX_LINE: &str = "Schedule F Line 29";

/// Returns `true` only when `acct` matches the canonical `ag_farm` template row for its code
/// (same account type and matching name), preventing imported charts that reuse numbers
/// such as `6200 Contract Spraying` from inheriting unrelated template tax lines (`6200 Insurance`).
pub(crate) fn account_matches_farm_template(acct: &BooksAccount) -> bool {
    let Some(tpl) = bomcad_master::ag_farm_template_account(acct.code.as_str()) else {
        return false;
    };
    acct.account_type == tpl.account_type && acct.name.trim().eq_ignore_ascii_case(tpl.name)
}

/// The farm tax expense needs an explicit mapping. An import can reuse its number for another expense.
pub(crate) fn farm_template_hint(code: &str) -> Option<&'static str> {
    ag_farm_schedule_f_line_hint(code).filter(|hint| *hint != FARM_TAX_LINE)
}

/// Returns the `ag_farm` template Schedule F hint only when the account actually matches the
/// farm template (or has no catalog metadata), without overriding a renamed imported account.
pub(crate) fn farm_template_hint_for_account(
    code: &str,
    acct: Option<&BooksAccount>,
) -> Option<&'static str> {
    if acct.is_some_and(|a| !account_matches_farm_template(a)) {
        return None;
    }
    farm_template_hint(code)
}

pub(crate) fn is_explicit_non_schedule_f_hint(hint: &str) -> bool {
    let lower = hint.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.contains("schedule f") {
        return false;
    }
    lower.contains("schedule c")
        || lower.contains("schedule e")
        || lower.contains("schedule a")
        || lower.contains("schedule d")
        || lower.contains("form 4797")
        || lower.contains("form 1120")
        || lower.contains("form 1065")
        || lower.contains("form 8825")
        || lower.contains("non-farm")
        || lower.contains("nonfarm")
        || lower.contains("exclude")
}

pub(crate) fn extract_schedule_f_line_key(hint: &str) -> Option<String> {
    let lower = hint.trim().to_ascii_lowercase();
    let pos = lower.find("schedule f")?;
    let after = &lower[pos + "schedule f".len()..];
    let line_pos = after.find("line ")?;
    let rest = after[line_pos + "line ".len()..].trim_start();
    let token: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

pub(super) fn form_4797_part_label(acct: Option<&BooksAccount>, code: &str, hint: Option<&str>) -> String {
    if let Some(h) = hint {
        let lower = h.to_ascii_lowercase();
        if lower.contains("part iii") || lower.contains("1245") {
            return "Form 4797 Part III".to_string();
        }
        if lower.contains("part ii") {
            return "Form 4797 Part II".to_string();
        }
        if lower.contains("part i") || lower.contains("1231") {
            return "Form 4797 Part I".to_string();
        }
    }
    if let Some(a) = acct {
        match a.role {
            AccountRole::Form4797Sec1245 => return "Form 4797 Part III".to_string(),
            AccountRole::Form4797Sec1231 => return "Form 4797 Part I".to_string(),
            _ => {}
        }
    }
    if code == small_biz_accounts::FORM_4797_SEC_1245_RECAPTURE {
        "Form 4797 Part III".to_string()
    } else if code == "6590" {
        "Form 4797 Part I / Part II".to_string()
    } else {
        "Form 4797 Part I".to_string()
    }
}

/// Extracts all Form 4797 disposition lines from an [`IncomeStatement`].
pub fn extract_form_4797_dispositions(
    is: &IncomeStatement,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    coa: &bomcad_finance::ChartOfAccounts,
    is_ag_farm: bool,
) -> (Vec<Form4797DispositionLine>, Decimal) {
    let ccy = is.functional_currency;
    let mut rows = Vec::new();
    let mut net_total = Decimal::ZERO;
    for (code, amt) in &is.account_balances {
        if amt.is_zero() {
            continue;
        }
        let acct = catalog.get(code);
        let hint = acct
            .and_then(|a| a.tax_line_hint.as_deref())
            .or_else(|| is_ag_farm.then(|| farm_template_hint_for_account(code.as_str(), acct)).flatten());
        if !is_form_4797_account(acct, code.as_str(), hint, is_ag_farm) {
            continue;
        }
        let acct_type = acct
            .map(|a| a.account_type)
            .unwrap_or_else(|| coa.classify(code));
        // On IncomeStatement, revenue balances are positive credits and expense balances are positive debits.
        let signed = match acct_type {
            AccountType::Revenue => *amt,
            AccountType::Expense => -*amt,
            _ => *amt,
        };
        let norm = norm_zero(signed, ccy);
        net_total += norm;
        let part = form_4797_part_label(acct, code.as_str(), hint);
        rows.push(Form4797DispositionLine {
            account_code: code.clone(),
            account_name: coa.name_or_code(code),
            tax_line_hint: hint.unwrap_or(&part).to_string(),
            form_part: part,
            net_amount: norm,
        });
    }
    (rows, norm_zero(net_total, ccy))
}

fn has_word(haystack: &str, word: &str) -> bool {
    haystack
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| token == word)
}

/// Infers a canonical IRS Schedule F line hint from an imported account's name when no explicit
/// `tax_line_hint` was set, keeping `06_schedule_f_form_1040.csv` and `02_profit_and_loss_*.csv`
/// in agreement when imported account numbers differ from the farm template.
pub(crate) fn infer_schedule_f_hint_from_account(acct: &BooksAccount) -> Option<&'static str> {
    let lower = acct.name.to_ascii_lowercase();
    if acct.account_type == AccountType::Revenue {
        if lower.contains("resale") || lower.contains("bought for resale") {
            return Some("Schedule F Line 1a");
        }
        if lower.contains("patronage") || lower.contains("1099-patr") {
            return Some("Schedule F Line 3b");
        }
        if lower.contains("custom hire")
            || lower.contains("custom spray")
            || lower.contains("contract spray")
            || lower.contains("custom applicat")
            || lower.contains("custom farm")
            || lower.contains("custom work")
            || lower.contains("custom harvest")
            || lower.contains("custom combin")
            || lower.contains("spraying")
            || lower.contains("sprayer")
            || lower.contains("spray service")
            || lower.contains("machine work")
        {
            return Some("Schedule F Line 7");
        }
        if lower.contains("crop insurance") || lower.contains("disaster") {
            return Some("Schedule F Line 6b");
        }
        if has_word(&lower, "ccc") || lower.contains("commodity credit") {
            return Some("Schedule F Line 5a");
        }
        if lower.contains("program")
            || has_word(&lower, "usda")
            || has_word(&lower, "arc")
            || has_word(&lower, "plc")
        {
            return Some("Schedule F Line 4b");
        }
        if lower.contains("other farm income") || lower.contains("other income") {
            return Some("Schedule F Line 8");
        }
        if lower.contains("sales")
            || lower.contains("produce")
            || lower.contains("grain")
            || lower.contains("crop")
            || lower.contains("orchard")
            || lower.contains("cider")
            || lower.contains("revenue")
        {
            return Some("Schedule F Line 2");
        }
        return None;
    }
    if lower.contains("resale")
        && (lower.contains("cost")
            || lower.contains("purchase")
            || lower.contains("cogs")
            || acct.role == AccountRole::Cogs)
    {
        return Some("Schedule F Line 1b");
    }
    if lower.contains("chemical")
        || lower.contains("herbicide")
        || lower.contains("pesticide")
        || lower.contains("fungicide")
        || lower.contains("insecticide")
    {
        return Some("Schedule F Line 11");
    }
    if lower.contains("conservation") {
        return Some("Schedule F Line 12");
    }
    if lower.contains("employee benefit") {
        return Some("Schedule F Line 15");
    }
    if lower.contains("pension") || lower.contains("profit-sharing") || lower.contains("profit sharing") {
        return Some("Schedule F Line 23");
    }
    if lower.contains("storage") || lower.contains("warehous") {
        return Some("Schedule F Line 27");
    }
    if lower.contains("rent") || lower.contains("lease") {
        return if lower.contains("machinery")
            || lower.contains("equipment")
            || lower.contains("vehicle")
            || lower.contains("tractor")
            || lower.contains("combine")
            || lower.contains("sprayer")
            || lower.contains("harvester")
            || lower.contains("implement")
            || lower.contains("trailer")
            || lower.contains("loader")
            || lower.contains("forklift")
        {
            Some("Schedule F Line 24a")
        } else {
            Some("Schedule F Line 24b")
        };
    }
    if lower.contains("fertilizer") || lower.contains("lime") {
        return Some("Schedule F Line 17");
    }
    if lower.contains("repair") || lower.contains("maintenance") {
        return Some("Schedule F Line 25");
    }
    if lower.contains("seed") || lower.contains("plant") {
        return Some("Schedule F Line 26");
    }
    if lower.contains("feed") {
        return Some("Schedule F Line 16");
    }
    if lower.contains("fuel") || lower.contains("diesel") || lower.contains("gasoline") || lower.contains("gas ") {
        return Some("Schedule F Line 19");
    }
    if lower.contains("insurance") {
        return Some("Schedule F Line 20");
    }
    if lower.contains("suppl") || lower.contains("parts") {
        return Some("Schedule F Line 28");
    }
    if lower.contains("utilit") || lower.contains("electric") || lower.contains("water") || lower.contains("internet") {
        return Some("Schedule F Line 30");
    }
    if lower.contains("freight") || lower.contains("trucking") || lower.contains("shipping") {
        return Some("Schedule F Line 18");
    }
    if lower.contains("payroll tax")
        || has_word(&lower, "fica")
        || has_word(&lower, "futa")
        || has_word(&lower, "suta")
        || lower.contains("property tax")
        || lower.contains("real estate tax")
    {
        return Some("Schedule F Line 29");
    }
    if lower.contains("wage") || lower.contains("labor") || lower.contains("payroll") || lower.contains("salary") {
        return Some("Schedule F Line 22");
    }
    if lower.contains("depreciation") || lower.contains("section 179") {
        return Some("Schedule F Line 14");
    }
    if lower.contains("veterinary") || lower.contains("breeding") || lower.contains("medicine") {
        return Some("Schedule F Line 31");
    }
    if lower.contains("interest") {
        return if lower.contains("mortgage") || lower.contains("real estate") || lower.contains("land") {
            Some("Schedule F Line 21a")
        } else {
            Some("Schedule F Line 21b")
        };
    }
    if lower.contains("custom hire")
        || lower.contains("machine work")
        || lower.contains("contract spray")
        || lower.contains("custom spray")
        || lower.contains("aerial spray")
        || lower.contains("spraying")
        || lower.contains("custom applicat")
        || lower.contains("custom harvest")
        || lower.contains("custom combin")
        || lower.contains("custom work")
    {
        return Some("Schedule F Line 13");
    }
    if lower.contains("car ") || lower.contains("truck") || lower.contains("vehicle") || lower.contains("auto") {
        return Some("Schedule F Line 10");
    }
    None
}

/// Single source of truth for IRS Schedule F / Form 4797 line hints used by both
/// `06_schedule_f_form_1040.csv` and the Cash/Accrual P&L CSVs so workpapers always agree.
pub(crate) fn canonical_schedule_f_hint(acct: &BooksAccount) -> String {
    if let Some(h) = acct
        .tax_line_hint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return h.to_string();
    }
    if let Some(hint) = infer_schedule_f_hint_from_account(acct) {
        return hint.to_string();
    }
    if let Some(hint) = farm_template_hint_for_account(acct.code.as_str(), Some(acct)) {
        return hint.to_string();
    }
    match acct.role {
        AccountRole::Form4797Sec1231 => "Form 4797 Part I".into(),
        AccountRole::Form4797Sec1245 => "Form 4797 Part III".into(),
        AccountRole::PatronageIncome => "Schedule F Line 3b".into(),
        AccountRole::Cogs => "Schedule F Line 1b".into(),
        AccountRole::Depreciation => "Schedule F Line 14".into(),
        AccountRole::Fuel => "Schedule F Line 19".into(),
        AccountRole::MortgageInterest => "Schedule F Line 21a".into(),
        AccountRole::LoanInterest => "Schedule F Line 21b".into(),
        AccountRole::Payroll => "Schedule F Line 22".into(),
        AccountRole::Contractors1099 => "Schedule F Line 13".into(),
        _ if acct.code.as_str() == "6590" => "Form 4797 Part I / Part II".into(),
        _ => match acct.account_type {
            AccountType::Revenue => "Schedule F Line 2".into(),
            _ => "Schedule F Line 32".into(),
        },
    }
}

/// Builds an on-screen IRS Schedule F (Form 1040) report from an already-computed [`IncomeStatement`].
pub fn build_schedule_f_report_from_is(
    is: &IncomeStatement,
    basis: AccountingBasis,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    coa: &bomcad_finance::ChartOfAccounts,
) -> ScheduleFReport {
    let ccy = is.functional_currency;
    const PART_I_SPECS: &[(&str, &str, &str)] = &[
        ("1a", "Sales of livestock and other resale items", "Schedule F Line 1a"),
        ("1b", "Cost or other basis of livestock or other items reported on line 1a", "Schedule F Line 1b"),
        ("2", "Sales of livestock, produce, grains, and other products you raised", "Schedule F Line 2"),
        ("3a", "Cooperative distributions (Form(s) 1099-PATR)", "Schedule F Line 3a"),
        ("3b", "Cooperative distributions — Taxable amount", "Schedule F Line 3b"),
        ("4a", "Agricultural program payments (USDA / ARC / PLC)", "Schedule F Line 4a"),
        ("4b", "Agricultural program payments — Taxable amount", "Schedule F Line 4b"),
        ("5a", "Commodity Credit Corporation (CCC) loans reported under election", "Schedule F Line 5a"),
        ("5b", "CCC loans forfeited", "Schedule F Line 5b"),
        ("5c", "CCC loans forfeited — Taxable amount", "Schedule F Line 5c"),
        ("6a", "Crop insurance proceeds and federal crop disaster payments — Amount received", "Schedule F Line 6a"),
        ("6b", "Crop insurance proceeds and federal crop disaster payments — Taxable amount", "Schedule F Line 6b"),
        ("6d", "Crop insurance proceeds deferred from previous year", "Schedule F Line 6d"),
        ("7", "Custom hire (machine work) income", "Schedule F Line 7"),
        ("8", "Other farm income", "Schedule F Line 8"),
    ];
    const PART_II_SPECS: &[(&str, &str, &str)] = &[
        ("10", "Car and truck expenses", "Schedule F Line 10"),
        ("11", "Chemicals", "Schedule F Line 11"),
        ("12", "Conservation expenses", "Schedule F Line 12"),
        ("13", "Custom hire (machine work)", "Schedule F Line 13"),
        ("14", "Depreciation and section 179 expense", "Schedule F Line 14"),
        ("15", "Employee benefit programs", "Schedule F Line 15"),
        ("16", "Feed", "Schedule F Line 16"),
        ("17", "Fertilizers and lime", "Schedule F Line 17"),
        ("18", "Freight and trucking", "Schedule F Line 18"),
        ("19", "Gasoline, fuel, and oil", "Schedule F Line 19"),
        ("20", "Insurance (other than health)", "Schedule F Line 20"),
        ("21a", "Interest — Mortgage (paid to banks, etc.)", "Schedule F Line 21a"),
        ("21b", "Interest — Other (operating LOC & machinery loans)", "Schedule F Line 21b"),
        ("22", "Labor hired", "Schedule F Line 22"),
        ("23", "Pension and profit-sharing plans", "Schedule F Line 23"),
        ("24a", "Rent or lease — Vehicles, machinery, and equipment", "Schedule F Line 24a"),
        ("24b", "Rent or lease — Other (land, animals, etc.)", "Schedule F Line 24b"),
        ("25", "Repairs and maintenance", "Schedule F Line 25"),
        ("26", "Seeds and plants", "Schedule F Line 26"),
        ("27", "Storage and warehousing", "Schedule F Line 27"),
        ("28", "Supplies", "Schedule F Line 28"),
        ("29", "Taxes", FARM_TAX_LINE),
        ("30", "Utilities", "Schedule F Line 30"),
        ("31", "Veterinary, breeding, and medicine", "Schedule F Line 31"),
        ("32", "Other farm expenses", "Schedule F Line 32"),
    ];

    let mut buckets: BTreeMap<String, Vec<ScheduleFAccountDetail>> = BTreeMap::new();
    let (form_4797_part_i_iii, form_4797_net_total) =
        extract_form_4797_dispositions(is, catalog, coa, true);

    for (code, amt) in &is.account_balances {
        if amt.is_zero() {
            continue;
        }
        let acct = catalog.get(code);
        let explicit_hint = acct
            .and_then(|a| a.tax_line_hint.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let resolved_hint = acct.map(canonical_schedule_f_hint);
        let ssot_hint = farm_template_hint_for_account(code.as_str(), acct);
        let effective_hint = resolved_hint.as_deref().or(ssot_hint);
        if is_form_4797_account(acct, code.as_str(), effective_hint, true) {
            continue;
        }
        if explicit_hint.is_some_and(is_explicit_non_schedule_f_hint) {
            continue;
        }
        let acct_type = acct
            .map(|a| a.account_type)
            .unwrap_or_else(|| coa.classify(code));
        let line_key = effective_hint
            .and_then(extract_schedule_f_line_key)
            .or_else(|| ssot_hint.and_then(extract_schedule_f_line_key))
            .unwrap_or_else(|| match acct.map(|a| a.role) {
                Some(AccountRole::PatronageIncome) => "3b".to_string(),
                Some(AccountRole::Cogs) => "1b".to_string(),
                Some(AccountRole::Depreciation) => "14".to_string(),
                Some(AccountRole::Fuel) => "19".to_string(),
                Some(AccountRole::MortgageInterest) => "21a".to_string(),
                Some(AccountRole::LoanInterest) => "21b".to_string(),
                Some(AccountRole::Payroll) => "22".to_string(),
                _ if acct_type == AccountType::Revenue => "2".to_string(),
                _ => "32".to_string(),
            });

        // Normalize bare numeric aliases while keeping distinct a/b/c/d sublines separate.
        let normalized_key = match line_key.as_str() {
            "1" => if acct_type == AccountType::Expense { "1b" } else { "1a" },
            "3" => "3b",
            "4" => "4b",
            "5" => "5a",
            "6" => "6b",
            "21" => "21b",
            "24" => "24b",
            other if PART_I_SPECS.iter().any(|(k, _, _)| *k == other)
                || PART_II_SPECS.iter().any(|(k, _, _)| *k == other) =>
            {
                other
            }
            _ => if acct_type == AccountType::Revenue { "8" } else { "32" },
        };

        buckets
            .entry(normalized_key.to_string())
            .or_default()
            .push(ScheduleFAccountDetail {
                account_code: code.clone(),
                account_name: coa.name_or_code(code),
                amount: norm_zero(*amt, ccy),
            });
    }

    // Under IRS Pub. 225, qualified cooperative distributions (3a), agricultural program
    // payments (4a), CCC loans forfeited (5b), and crop insurance proceeds (6a) default to
    // taxable on 3b/4b/5c/6b when no explicit taxable sub-account is posted and the account
    // is not marked non-taxable, deferred, or already reported under IRC § 77.
    for &(gross_key, taxable_key) in &[("3a", "3b"), ("4a", "4b"), ("5b", "5c"), ("6a", "6b")] {
        let has_explicit_taxable = buckets
            .get(taxable_key)
            .is_some_and(|list| !list.is_empty());
        if !has_explicit_taxable
            && let Some(gross_accounts) = buckets.get(gross_key).cloned()
        {
            let is_non_taxable = |s: &str| {
                let lc = s.to_ascii_lowercase();
                lc.contains("non-taxable")
                    || lc.contains("nontaxable")
                    || lc.contains("deferred")
                    || lc.contains("exempt")
                    || lc.contains("personal")
                    || lc.contains("already reported")
                    || lc.contains("sec. 77")
                    || lc.contains("section 77")
                    || lc.contains("§ 77")
                    || lc.contains("§77")
            };
            let default_taxable: Vec<ScheduleFAccountDetail> = gross_accounts
                .into_iter()
                .filter(|detail| {
                    let account = catalog.get(&detail.account_code);
                    let name = account.map_or(detail.account_code.as_str(), |a| a.name.as_str());
                    let hint = account.and_then(|a| a.tax_line_hint.as_deref());
                    !is_non_taxable(name) && !hint.is_some_and(is_non_taxable)
                })
                .collect();
            if !default_taxable.is_empty() {
                buckets.insert(taxable_key.to_string(), default_taxable);
            }
        }
    }

    let mut part_i_income = Vec::new();
    let mut line_1a_amt = Decimal::ZERO;
    let mut line_1b_amt = Decimal::ZERO;
    let mut gross_income = Decimal::ZERO;

    // IRS Schedule F Part I Line 9 sums only the taxable right-column lines:
    // 1c, 2, 3b, 4b, 5a, 5c, 6b, 6d, 7, and 8.
    for &(key, label, irs_ref) in PART_I_SPECS {
        let accounts_list = buckets.remove(key).unwrap_or_default();
        let sum: Decimal = norm_zero(accounts_list.iter().map(|a| a.amount).sum(), ccy);
        if key == "1a" {
            line_1a_amt = sum;
        } else if key == "1b" {
            line_1b_amt = sum;
        } else if matches!(
            key,
            "2" | "3b" | "4b" | "5a" | "5c" | "6b" | "6d" | "7" | "8"
        ) {
            gross_income += sum;
        }
        part_i_income.push(ScheduleFLineItem {
            line: key.to_string(),
            label: label.to_string(),
            irs_reference: irs_ref.to_string(),
            amount: sum,
            accounts: accounts_list,
        });
        if key == "1b" {
            let line_1c = norm_zero(line_1a_amt - line_1b_amt, ccy);
            gross_income += line_1c;
            part_i_income.push(ScheduleFLineItem {
                line: "1c".to_string(),
                label: "Subtract line 1b from line 1a (net resale livestock)".to_string(),
                irs_reference: "Schedule F Line 1c".to_string(),
                amount: line_1c,
                accounts: Vec::new(),
            });
        }
    }
    let gross_farm_income_line_9 = norm_zero(gross_income, ccy);

    let mut part_ii_expenses = Vec::new();
    let mut total_expenses = Decimal::ZERO;
    for &(key, label, irs_ref) in PART_II_SPECS {
        let accounts_list = buckets.remove(key).unwrap_or_default();
        let sum: Decimal = norm_zero(accounts_list.iter().map(|a| a.amount).sum(), ccy);
        total_expenses += sum;
        part_ii_expenses.push(ScheduleFLineItem {
            line: key.to_string(),
            label: label.to_string(),
            irs_reference: irs_ref.to_string(),
            amount: sum,
            accounts: accounts_list,
        });
    }
    let total_farm_expenses_line_33 = norm_zero(total_expenses, ccy);
    let net_farm_profit_line_34 =
        norm_zero(gross_farm_income_line_9 - total_farm_expenses_line_33, ccy);
    let total_comprehensive_net_income =
        norm_zero(net_farm_profit_line_34 + form_4797_net_total, ccy);

    ScheduleFReport {
        company: is.company.to_string(),
        from: is.from,
        to: is.to,
        basis,
        currency: ccy,
        part_i_income,
        gross_farm_income_line_9,
        part_ii_expenses,
        total_farm_expenses_line_33,
        net_farm_profit_line_34,
        form_4797_part_i_iii,
        form_4797_net_total,
        total_comprehensive_net_income,
    }
}

/// Attaches non-reversed IRC § 77 CCC forfeiture informational credits (`4153`) to Schedule F
/// Line 5b while keeping Line 5c, Line 9, and Net Farm Profit aligned with Cash and Accrual P&L.
pub(crate) fn apply_sec77_ccc_forfeited_memo(
    ws: &BooksWorkspace,
    engine: &bomcad_finance::FinanceEngine,
    is: &IncomeStatement,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    report: &mut ScheduleFReport,
) -> ErpResult<()> {
    let memo_code = AccountCode::from(crate::ag_domain::CCC_SEC77_FORFEITED_MEMO_ACCOUNT);
    if is
        .account_balances
        .get(&memo_code)
        .is_some_and(|v| !v.is_zero())
    {
        return Ok(());
    }
    let entries = engine.load_journal_entries(ws.store(), ws.company())?;
    let opening_ids = load_opening_journal_ids(ws)?;
    let reversed_ids: BTreeSet<&str> = entries
        .iter()
        .filter_map(|e| e.reverses_entry_id.as_deref())
        .collect();
    let mut total = Decimal::ZERO;
    for entry in &entries {
        if entry.posting_date < report.from
            || entry.posting_date > report.to
            || entry.reverses_entry_id.is_some()
            || reversed_ids.contains(entry.id.as_str())
            || is_opening_journal(entry, &opening_ids)
        {
            continue;
        }
        for line in &entry.lines {
            if line.account == memo_code {
                total += line.functional_credit - line.functional_debit;
            }
        }
    }
    let ccy = report.currency;
    let total = norm_zero(total, ccy);
    if total.is_zero() {
        return Ok(());
    }
    if let Some(line_5b) = report.part_i_income.iter_mut().find(|l| l.line == "5b") {
        let acct_name = catalog
            .get(&memo_code)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| {
                "CCC Loans Forfeited (Already Reported Under IRC § 77)".to_string()
            });
        line_5b.amount = norm_zero(line_5b.amount + total, ccy);
        line_5b.accounts.push(ScheduleFAccountDetail {
            account_code: memo_code,
            account_name: acct_name,
            amount: total,
        });
    }
    Ok(())
}

/// Computes an on-screen IRS Schedule F (Form 1040) report for `[from, to]` under `basis`.
pub fn build_schedule_f_report(
    ws: &BooksWorkspace,
    from: NaiveDate,
    to: NaiveDate,
    basis: AccountingBasis,
) -> ErpResult<ScheduleFReport> {
    if to < from {
        return Err(ErpError::Validation(format!(
            "Schedule F end date {to} precedes start date {from}"
        )));
    }
    let engine = build_finance_engine(ws)?;
    let catalog = load_accounts_catalog(ws)?;
    let is = match basis {
        AccountingBasis::Accrual => engine.income_statement(ws.store(), ws.company(), from, to)?,
        AccountingBasis::Cash => compute_cash_basis_income_statement(ws, from, to)?,
    };
    let mut report = build_schedule_f_report_from_is(&is, basis, &catalog, engine.coa());
    apply_sec77_ccc_forfeited_memo(ws, &engine, &is, &catalog, &mut report)?;
    Ok(report)
}

pub(crate) fn workspace_fiscal_year_start_month(ws: &BooksWorkspace) -> u32 {
    if let Ok(Some(se)) = ws.store().with_reader(|conn| {
        MasterStore::get::<bomcad_master::CompanyRecord>(conn, ws.company().as_str())
    }) {
        return u32::from(se.data.fiscal_year_start_month.clamp(1, 12));
    }
    u32::from(ws.company_details().fiscal_year_start_month.clamp(1, 12))
}

pub(super) fn is_cash_basis_excluded_asset(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    if matches!(
        bomcad_finance::sap_alpha_strip(code.as_str()),
        accounts::ACCOUNTS_RECEIVABLE | accounts::INTERCOMPANY_RECEIVABLE
    ) {
        return true;
    }
    catalog
        .get(code)
        .is_some_and(|a| a.role == AccountRole::Receivable)
}

pub(super) fn is_cash_basis_deferred_revenue(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    if bomcad_finance::sap_alpha_strip(code.as_str()) == accounts::DEFERRED_REVENUE {
        return true;
    }
    catalog
        .get(code)
        .is_some_and(|a| a.role == AccountRole::DeferredRevenue)
}

pub(super) fn is_cash_basis_excluded_payable(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    if matches!(
        bomcad_finance::sap_alpha_strip(code.as_str()),
        accounts::ACCOUNTS_PAYABLE | accounts::INTERCOMPANY_PAYABLE
    ) {
        return true;
    }
    catalog
        .get(code)
        .is_some_and(|a| a.role == AccountRole::Payable)
}

pub(super) fn is_cash_basis_excluded_liability(
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    code: &AccountCode,
) -> bool {
    is_cash_basis_excluded_payable(catalog, code) || is_cash_basis_deferred_revenue(catalog, code)
}

pub(super) fn pnl_lines_net_income(lines: &[RecognizedPnlLine]) -> Decimal {
    lines.iter().fold(Decimal::ZERO, |acc, l| {
        if l.is_revenue {
            acc + l.signed_amount
        } else {
            acc - l.signed_amount
        }
    })
}

pub(super) fn distribute_exact_amount(
    targets: &[(AccountCode, Decimal)],
    total_delta: Decimal,
    ccy: Currency,
) -> Vec<(AccountCode, Decimal)> {
    if targets.is_empty() || total_delta.is_zero() {
        return Vec::new();
    }
    if targets.len() == 1 {
        return vec![(targets[0].0.clone(), total_delta)];
    }
    let weight_sum: Decimal = targets.iter().map(|(_, w)| w.abs()).sum();
    if weight_sum.is_zero() {
        return vec![(targets[0].0.clone(), total_delta)];
    }
    let mut out = Vec::with_capacity(targets.len());
    let mut allocated = Decimal::ZERO;
    let mut largest_idx = 0usize;
    let mut largest_weight = Decimal::ZERO;
    for (idx, (acct, weight)) in targets.iter().enumerate() {
        let abs_w = weight.abs();
        if abs_w > largest_weight {
            largest_weight = abs_w;
            largest_idx = idx;
        }
        let share = round_ccy(total_delta * abs_w / weight_sum, ccy);
        allocated += share;
        out.push((acct.clone(), share));
    }
    let remainder = total_delta - allocated;
    if !remainder.is_zero() {
        out[largest_idx].1 += remainder;
    }
    out
}

pub(super) fn find_cash_basis_ar_account(
    entry: &JournalEntry,
    fallback: Option<&JournalEntry>,
    coa: &bomcad_finance::ChartOfAccounts,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
) -> AccountCode {
    for candidate in std::iter::once(entry).chain(fallback) {
        if let Some(line) = candidate.lines.iter().find(|l| {
            matches!(
                coa.classify(&l.account),
                AccountType::Asset | AccountType::ContraAsset
            ) && is_cash_basis_excluded_asset(catalog, &l.account)
        }) {
            return line.account.clone();
        }
    }
    AccountCode::from(accounts::ACCOUNTS_RECEIVABLE)
}

pub(super) fn find_cash_basis_ap_account(
    entry: &JournalEntry,
    fallback: Option<&JournalEntry>,
    coa: &bomcad_finance::ChartOfAccounts,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
) -> AccountCode {
    for candidate in std::iter::once(entry).chain(fallback) {
        if let Some(line) = candidate.lines.iter().find(|l| {
            matches!(
                coa.classify(&l.account),
                AccountType::Liability | AccountType::Clearing
            ) && is_cash_basis_excluded_payable(catalog, &l.account)
        }) {
            return line.account.clone();
        }
    }
    AccountCode::from(accounts::ACCOUNTS_PAYABLE)
}

pub(super) fn find_non_pnl_asset_account(
    entry: &JournalEntry,
    coa: &bomcad_finance::ChartOfAccounts,
) -> AccountCode {
    entry
        .lines
        .iter()
        .find(|l| {
            matches!(
                coa.classify(&l.account),
                AccountType::Asset | AccountType::ContraAsset
            ) && !(l.functional_debit - l.functional_credit).is_zero()
        })
        .map(|l| l.account.clone())
        .unwrap_or_else(|| AccountCode::from("1360"))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_branch5_bs_residual(
    entry: &JournalEntry,
    coa: &bomcad_finance::ChartOfAccounts,
    catalog: &BTreeMap<AccountCode, BooksAccount>,
    residual: Decimal,
    entry_cash_ni: Decimal,
    ccy: Currency,
    assets: &mut BTreeMap<AccountCode, Decimal>,
    liabilities: &mut BTreeMap<AccountCode, Decimal>,
    equity_accounts: &mut BTreeMap<AccountCode, Decimal>,
) {
    if residual.is_zero() {
        return;
    }

    let mut excl_assets_map: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    let mut excl_liabs_map: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    for l in &entry.lines {
        match coa.classify(&l.account) {
            AccountType::Asset | AccountType::ContraAsset
                if is_cash_basis_excluded_asset(catalog, &l.account) =>
            {
                let delta = l.functional_debit - l.functional_credit;
                if !delta.is_zero() {
                    *excl_assets_map
                        .entry(l.account.clone())
                        .or_insert(Decimal::ZERO) += delta;
                }
            }
            AccountType::Liability | AccountType::Clearing
                if is_cash_basis_excluded_liability(catalog, &l.account) =>
            {
                let delta = l.functional_credit - l.functional_debit;
                if !delta.is_zero() {
                    *excl_liabs_map
                        .entry(l.account.clone())
                        .or_insert(Decimal::ZERO) += delta;
                }
            }
            _ => {}
        }
    }
    let excl_assets: Vec<(AccountCode, Decimal)> = excl_assets_map
        .into_iter()
        .filter(|(_, v)| !v.is_zero())
        .collect();
    let excl_liabs: Vec<(AccountCode, Decimal)> = excl_liabs_map
        .into_iter()
        .filter(|(_, v)| !v.is_zero())
        .collect();

    if !excl_assets.is_empty() && excl_liabs.is_empty() {
        for (acct, delta) in distribute_exact_amount(&excl_assets, residual, ccy) {
            *assets.entry(acct).or_insert(Decimal::ZERO) -= delta;
        }
        return;
    }
    if excl_assets.is_empty() && !excl_liabs.is_empty() {
        for (acct, delta) in distribute_exact_amount(&excl_liabs, residual, ccy) {
            *liabilities.entry(acct).or_insert(Decimal::ZERO) += delta;
        }
        return;
    }
    if !excl_assets.is_empty() && !excl_liabs.is_empty() {
        let net_excl_assets: Decimal = excl_assets.iter().map(|(_, v)| *v).sum();
        let net_excl_liabs: Decimal = excl_liabs.iter().map(|(_, v)| *v).sum();
        if net_excl_assets - net_excl_liabs == residual {
            for (acct, v) in excl_assets {
                *assets.entry(acct).or_insert(Decimal::ZERO) -= v;
            }
            for (acct, v) in excl_liabs {
                *liabilities.entry(acct).or_insert(Decimal::ZERO) -= v;
            }
        } else if residual > Decimal::ZERO {
            for (acct, delta) in distribute_exact_amount(&excl_assets, residual, ccy) {
                *assets.entry(acct).or_insert(Decimal::ZERO) -= delta;
            }
        } else {
            for (acct, delta) in distribute_exact_amount(&excl_liabs, residual, ccy) {
                *liabilities.entry(acct).or_insert(Decimal::ZERO) += delta;
            }
        }
        return;
    }

    if entry_cash_ni.is_zero() {
        for l in &entry.lines {
            match coa.classify(&l.account) {
                AccountType::Asset | AccountType::ContraAsset => {
                    *assets.entry(l.account.clone()).or_insert(Decimal::ZERO) -=
                        l.functional_debit - l.functional_credit;
                }
                AccountType::Liability | AccountType::Clearing => {
                    *liabilities
                        .entry(l.account.clone())
                        .or_insert(Decimal::ZERO) -= l.functional_credit - l.functional_debit;
                }
                AccountType::Equity => {
                    *equity_accounts
                        .entry(l.account.clone())
                        .or_insert(Decimal::ZERO) -= l.functional_credit - l.functional_debit;
                }
                AccountType::Revenue | AccountType::Expense => {}
            }
        }
        return;
    }

    let mut non_pnl_assets: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    let mut non_pnl_liabs: BTreeMap<AccountCode, Decimal> = BTreeMap::new();
    for l in &entry.lines {
        match coa.classify(&l.account) {
            AccountType::Asset | AccountType::ContraAsset => {
                *non_pnl_assets
                    .entry(l.account.clone())
                    .or_insert(Decimal::ZERO) += l.functional_debit - l.functional_credit;
            }
            AccountType::Liability | AccountType::Clearing => {
                *non_pnl_liabs
                    .entry(l.account.clone())
                    .or_insert(Decimal::ZERO) += l.functional_credit - l.functional_debit;
            }
            _ => {}
        }
    }
    let asset_targets: Vec<(AccountCode, Decimal)> = non_pnl_assets
        .into_iter()
        .filter(|(_, v)| !v.is_zero())
        .collect();
    let liab_targets: Vec<(AccountCode, Decimal)> = non_pnl_liabs
        .into_iter()
        .filter(|(_, v)| !v.is_zero())
        .collect();
    if residual > Decimal::ZERO && !asset_targets.is_empty() {
        for (acct, delta) in distribute_exact_amount(&asset_targets, residual, ccy) {
            *assets.entry(acct).or_insert(Decimal::ZERO) -= delta;
        }
    } else if !liab_targets.is_empty() {
        for (acct, delta) in distribute_exact_amount(&liab_targets, residual, ccy) {
            *liabilities.entry(acct).or_insert(Decimal::ZERO) += delta;
        }
    } else if !asset_targets.is_empty() {
        for (acct, delta) in distribute_exact_amount(&asset_targets, residual, ccy) {
            *assets.entry(acct).or_insert(Decimal::ZERO) -= delta;
        }
    }
}

