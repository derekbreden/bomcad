//! Fixed asset registration and MACRS / Section 179 / Bonus depreciation runs.

use super::*;

/// Registers a fixed asset or livestock basis record (idempotent by `asset_id`).
pub fn register_fixed_asset(
    ws: &BooksWorkspace,
    req: RegisterFixedAssetRequest,
) -> ErpResult<FixedAsset> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.assets.register")?;
    let aid = req.asset_id.trim();
    if aid.is_empty() {
        return Err(ErpError::Validation("asset_id must not be empty".into()));
    }
    if req.name.trim().is_empty() {
        return Err(ErpError::Validation("asset name must not be empty".into()));
    }

    let ccy = ws.currency();
    let cost_basis = norm_ccy(req.cost_basis, ccy);
    let salvage_value = norm_ccy(req.salvage_value, ccy);
    if cost_basis < Decimal::ZERO || salvage_value < Decimal::ZERO {
        return Err(ErpError::Validation(
            "cost_basis and salvage_value cannot be negative".into(),
        ));
    }
    if salvage_value > cost_basis {
        return Err(ErpError::Validation(
            "salvage_value cannot exceed cost_basis".into(),
        ));
    }

    let resolved_method = match req.declining_balance_pct {
        Some(150) => req.method.to_150_db(),
        Some(200) => req.method.to_200_db(),
        Some(other) => {
            return Err(ErpError::Validation(format!(
                "declining_balance_pct must be 150 or 200 (got {other})"
            )));
        }
        None => {
            if ws.business_profile() == Some(BusinessProfile::AgFarm)
                && (req.in_service_date.year() < 2018
                    || matches!(
                        req.method,
                        DepreciationMethod::Macrs15 | DepreciationMethod::Macrs20
                    ))
            {
                req.method.to_150_db()
            } else {
                req.method
            }
        }
    };

    let lower_desc = format!(
        "{} {}",
        req.category.to_ascii_lowercase(),
        req.name.to_ascii_lowercase()
    );
    let is_bearing_tree_or_vine = [
        "fruit tree",
        "nut tree",
        "bearing tree",
        "orchard tree",
        "vineyard",
        "grapevine",
        "grape vine",
        "apple tree",
        "peach tree",
        "cherry tree",
        "pear tree",
        "plum tree",
        "citrus tree",
        "pecan tree",
        "almond tree",
        "walnut tree",
        "pistachio tree",
    ]
    .iter()
    .any(|kw| lower_desc.contains(kw));
    if is_bearing_tree_or_vine
        && matches!(
            resolved_method,
            DepreciationMethod::Macrs3
                | DepreciationMethod::Macrs3_150Db
                | DepreciationMethod::Macrs5
                | DepreciationMethod::Macrs5_150Db
                | DepreciationMethod::Macrs7
                | DepreciationMethod::Macrs7_150Db
                | DepreciationMethod::Macrs10
                | DepreciationMethod::Macrs10_150Db
                | DepreciationMethod::Macrs15
                | DepreciationMethod::Macrs15_150Db
                | DepreciationMethod::Macrs20
                | DepreciationMethod::Macrs20_150Db
        )
    {
        return Err(ErpError::Validation(
            "Fruit- and nut-bearing trees and vines must use 10-year MACRS Straight-Line (macrs10_sl) under 26 U.S.C. § 168(b)(3)(E), not declining-balance MACRS".into(),
        ));
    }

    if let Some(hc) = req.head_count
        && hc == 0
    {
        return Err(ErpError::Validation(
            "head_count must be positive when provided".into(),
        ));
    }

    match req.livestock_class {
        LivestockClass::RaisedBreeding => {
            if cost_basis != Decimal::ZERO {
                return Err(ErpError::Validation(
                    "RaisedBreeding livestock has $0.00 tax cost basis on cash-basis farms; use PurchasedBreeding for purchased animals with positive basis".into(),
                ));
            }
        }
        LivestockClass::None | LivestockClass::PurchasedBreeding | LivestockClass::FeederResale => {
            if cost_basis <= Decimal::ZERO {
                return Err(ErpError::Validation(
                    "cost_basis must be positive for non-raised fixed assets and purchased livestock".into(),
                ));
            }
        }
    }

    let is_real_property = req.is_real_property || resolved_method.is_mid_month_real_property();
    let sec179 = match req.section_179_election {
        Some(v) => {
            let r = norm_ccy(v, ccy);
            if r < Decimal::ZERO || r > cost_basis {
                return Err(ErpError::Validation(format!(
                    "section_179_election ({r}) must be within 0..={cost_basis}"
                )));
            }
            if resolved_method == DepreciationMethod::StraightLine && r > Decimal::ZERO {
                return Err(ErpError::Validation(
                    "Section 179 immediate expensing cannot be combined with StraightLine book depreciation; choose a MACRS tax method or set section_179_election to 0.00".into(),
                ));
            }
            if is_real_property && r > Decimal::ZERO {
                return Err(ErpError::Validation(
                    "Section 179 immediate expensing is not permitted on 27.5-yr / 39-yr real property".into(),
                ));
            }
            if matches!(
                req.livestock_class,
                LivestockClass::RaisedBreeding | LivestockClass::FeederResale
            ) && r > Decimal::ZERO
            {
                return Err(ErpError::Validation(
                    "Section 179 is not permitted on RaisedBreeding or FeederResale livestock".into(),
                ));
            }
            r
        }
        None if resolved_method == DepreciationMethod::Section179
            && !is_real_property
            && !matches!(
                req.livestock_class,
                LivestockClass::RaisedBreeding | LivestockClass::FeederResale
            ) =>
        {
            cost_basis
        }
        None => Decimal::ZERO,
    };

    if let Some(rate) = req.bonus_depreciation_rate_override
        && (rate < Decimal::ZERO || rate > Decimal::ONE)
    {
        return Err(ErpError::Validation(format!(
            "bonus_depreciation_rate_override ({rate}) must be within 0..=1"
        )));
    }
    let obbba_cutoff = NaiveDate::from_ymd_opt(2025, 1, 19).expect("valid OBBBA cutoff date");
    let effective_regime = req
        .tax_regime
        .unwrap_or_else(|| DepreciationTaxRegime::default_for_year(req.in_service_date.year()));
    if req.bonus_depreciation_elected
        && resolved_method.is_bonus_eligible()
        && !is_real_property
        && req.bonus_depreciation_rate_override.is_none()
        && effective_regime == DepreciationTaxRegime::Obbba2025
        && req.in_service_date > obbba_cutoff
        && req.acquisition_date.is_none()
    {
        return Err(ErpError::Validation(
            "OBBBA 100% bonus depreciation requires an explicit acquisition_date (binding contract date) for property placed in service after 2025-01-19; supply acquisition_date or select tcja_phase_down".into(),
        ));
    }

    let useful_life_months = req.useful_life_months.unwrap_or(match resolved_method {
        DepreciationMethod::StraightLine => 60,
        DepreciationMethod::Macrs3 | DepreciationMethod::Macrs3_150Db => 36,
        DepreciationMethod::Macrs5 | DepreciationMethod::Macrs5_150Db => 60,
        DepreciationMethod::Macrs7 | DepreciationMethod::Macrs7_150Db => 84,
        DepreciationMethod::Macrs10
        | DepreciationMethod::Macrs10_150Db
        | DepreciationMethod::Macrs10Sl => 120,
        DepreciationMethod::Macrs15 | DepreciationMethod::Macrs15_150Db => 180,
        DepreciationMethod::Macrs20 | DepreciationMethod::Macrs20_150Db => 240,
        DepreciationMethod::Macrs27_5MidMonth => 330,
        DepreciationMethod::Macrs39MidMonth => 468,
        DepreciationMethod::Section179 => 12,
    });
    if useful_life_months == 0 {
        return Err(ErpError::Validation(
            "useful_life_months must be positive".into(),
        ));
    }

    let depreciable_basis = match resolved_method {
        DepreciationMethod::StraightLine => (cost_basis - salvage_value).max(Decimal::ZERO),
        _ => cost_basis,
    };
    let opening_accum = match req.opening_accumulated_depreciation {
        Some(v) => {
            let r = norm_ccy(v, ccy);
            if r < Decimal::ZERO || r > depreciable_basis {
                return Err(ErpError::Validation(format!(
                    "opening_accumulated_depreciation ({r}) must be within 0..={depreciable_basis}"
                )));
            }
            Some(r)
        }
        None => None,
    };
    if let Some(thru_yr) = req.opening_depreciated_through_year
        && thru_yr < req.in_service_date.year()
    {
        return Err(ErpError::Validation(format!(
            "opening_depreciated_through_year ({thru_yr}) cannot precede in_service_date year ({})",
            req.in_service_date.year()
        )));
    }
    let opening_sec179_cf = match req.opening_section_179_carryforward {
        Some(v) => {
            let r = norm_ccy(v, ccy);
            if r < Decimal::ZERO || r > cost_basis {
                return Err(ErpError::Validation(format!(
                    "opening_section_179_carryforward ({r}) must be within 0..={cost_basis}"
                )));
            }
            Some(r)
        }
        None => None,
    };

    if let Some(existing) = list_fixed_assets(ws)?
        .into_iter()
        .find(|a| a.asset_id == aid)
    {
        if existing.cost_basis != cost_basis
            || existing.salvage_value != salvage_value
            || existing.in_service_date != req.in_service_date
            || existing.acquisition_date != req.acquisition_date
            || existing.method != resolved_method
            || existing.useful_life_months != useful_life_months
            || existing.section_179_election != sec179
            || existing.bonus_depreciation_elected != req.bonus_depreciation_elected
            || existing.bonus_depreciation_rate_override != req.bonus_depreciation_rate_override
            || existing.is_real_property != is_real_property
            || existing.livestock_class != req.livestock_class
            || existing.opening_accumulated_depreciation != opening_accum
            || existing.opening_depreciated_through_year != req.opening_depreciated_through_year
            || existing.name != req.name.trim()
        {
            return Err(ErpError::Validation(format!(
                "asset_id '{aid}' already exists with different financial terms (cost {}, in_service {}, method {:?}, sec179 {}); use a new asset_id",
                existing.cost_basis, existing.in_service_date, existing.method, existing.section_179_election
            )));
        }
        return Ok(existing);
    }

    let resolved_asset_code = if req.asset_account.trim() == accounts::FIXED_ASSETS {
        ensure_role_account(
            ws,
            &req.sign_off,
            AccountRole::FixedAsset,
            accounts::FIXED_ASSETS,
            "Property, Plant & Equipment",
            AccountType::Asset,
            Some("Form 4562 Fixed Assets"),
        )?
    } else {
        AccountCode::from(req.asset_account.trim())
    };
    let catalog = load_accounts_catalog(ws)?;
    let asset_acct = require_active_account(&catalog, resolved_asset_code.as_str())?;

    let ent_tag = req
        .enterprise_tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let mut batch: Vec<EventEnvelope> = Vec::new();
    let mut acq_je_id = None;
    if let Some(ref fund_code) = req
        .funding_account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && cost_basis > Decimal::ZERO
    {
        if req
            .opening_accumulated_depreciation
            .is_some_and(|v| v > Decimal::ZERO)
        {
            return Err(ErpError::Validation(format!(
                "Asset '{aid}' carries opening accumulated depreciation (already booked in prior books); leave funding_account empty (Register Only) to avoid double-crediting '{fund_code}'"
            )));
        }
        let fund_acct = require_active_account(&catalog, fund_code)?;
        let je_id = format!("FA-ACQ-{aid}");
        let mut dims = DimensionTags::new()
            .with_tax_line_hint("Form 4562 Fixed Asset Acquisition")
            .with_custom("asset_id", aid)
            .with_custom("cash_flow_activity", "investing");
        if let Some(ref ent) = ent_tag {
            dims = dims.with_enterprise(ent.clone());
        }
        let memo = format!("Capitalize fixed asset {} ({})", aid, req.name.trim());
        let entry = JournalEntry {
            id: je_id.clone(),
            company: ws.company().clone(),
            posting_date: req.in_service_date,
            document_date: req.in_service_date,
            period: FiscalPeriod::from_date(req.in_service_date),
            reference: format!("FA-ACQ:{aid}"),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(asset_acct.code.clone(), cost_basis, ccy, memo.clone())
                    .with_dimensions(dims),
                JournalLine::credit(fund_acct.code, cost_basis, ccy, memo),
            ],
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;
        acq_je_id = Some(posted.entry.id);
        batch.push(je_ev);
    }

    let payload = FixedAssetRegisteredPayload {
        asset_id: aid.to_string(),
        name: req.name.trim().to_string(),
        category: req.category.trim().to_string(),
        in_service_date: req.in_service_date,
        acquisition_date: req.acquisition_date,
        cost_basis,
        salvage_value,
        method: resolved_method,
        useful_life_months,
        section_179_election: sec179,
        bonus_depreciation_elected: req.bonus_depreciation_elected,
        bonus_depreciation_rate_override: req.bonus_depreciation_rate_override,
        tax_regime: req.tax_regime,
        is_real_property,
        head_count: req.head_count,
        livestock_class: req.livestock_class,
        asset_account: asset_acct.code.clone(),
        enterprise_tag: ent_tag.clone(),
        serial_or_vin: req
            .serial_or_vin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        opening_accumulated_depreciation: opening_accum,
        opening_depreciated_through_year: req.opening_depreciated_through_year,
        opening_section_179_carryforward: opening_sec179_cf,
        notes: req.notes.trim().to_string(),
        acquisition_journal_id: acq_je_id.clone(),
    };
    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_fixed_asset",
        aid,
        "books.fixed_asset_registered",
        serde_json::to_value(&payload)?,
    )
    .with_occurred_at(date_to_utc(req.in_service_date));
    batch.push(ev);
    ws.store().append(&batch)?;

    let asset = FixedAsset {
        asset_id: payload.asset_id,
        name: payload.name,
        category: payload.category,
        in_service_date: payload.in_service_date,
        acquisition_date: payload.acquisition_date,
        cost_basis: payload.cost_basis,
        salvage_value: payload.salvage_value,
        method: payload.method,
        useful_life_months: payload.useful_life_months,
        section_179_election: payload.section_179_election,
        section_179_carryforward: payload.opening_section_179_carryforward.unwrap_or(Decimal::ZERO),
        bonus_depreciation_elected: payload.bonus_depreciation_elected,
        bonus_depreciation_rate_override: payload.bonus_depreciation_rate_override,
        tax_regime: payload.tax_regime,
        is_real_property: payload.is_real_property,
        head_count: payload.head_count,
        remaining_head_count: payload.head_count,
        livestock_class: payload.livestock_class,
        asset_account: payload.asset_account,
        enterprise_tag: payload.enterprise_tag,
        serial_or_vin: payload.serial_or_vin,
        notes: payload.notes,
        accumulated_depreciation: payload.opening_accumulated_depreciation.unwrap_or(Decimal::ZERO),
        opening_accumulated_depreciation: payload.opening_accumulated_depreciation,
        opening_depreciated_through_year: payload.opening_depreciated_through_year,
        net_book_value: round_ccy(
            (payload.cost_basis - payload.opening_accumulated_depreciation.unwrap_or(Decimal::ZERO))
                .max(Decimal::ZERO),
            ccy,
        ),
        depreciated_tax_years: vec![],
        status: "active".to_string(),
        acquisition_journal_id: payload.acquisition_journal_id,
        disposal: None,
        partial_disposals: vec![],
    };
    sync_fixed_asset_to_master(ws, &asset);
    Ok(asset)
}

pub(super) struct PriorDeprLine {
    pub(super) section_179_amount: Decimal,
    pub(super) section_179_carryforward: Decimal,
    pub(super) run_cost_basis: Decimal,
}

pub(super) fn original_cost_basis(asset: &FixedAsset) -> Decimal {
    let partial_cost: Decimal = asset.partial_disposals.iter().map(|p| p.cost_basis).sum();
    asset.cost_basis + partial_cost
}

pub(super) fn cost_basis_as_of_year(asset: &FixedAsset, tax_year: i32) -> Decimal {
    let original = original_cost_basis(asset);
    let disposed_through_year: Decimal = asset
        .partial_disposals
        .iter()
        .filter(|p| p.disposal_date.year() <= tax_year)
        .map(|p| p.cost_basis)
        .sum();
    (original - disposed_through_year).max(Decimal::ZERO)
}

pub(super) fn scale_basis_pro_rata(
    amount: Decimal,
    remaining_cost_basis: Decimal,
    original_cost_basis: Decimal,
    currency: Currency,
) -> Decimal {
    if amount <= Decimal::ZERO || remaining_cost_basis <= Decimal::ZERO {
        return Decimal::new(0, currency.minor_units());
    }
    let scaled =
        if original_cost_basis > Decimal::ZERO && remaining_cost_basis < original_cost_basis {
            norm_ccy(amount * remaining_cost_basis / original_cost_basis, currency)
        } else {
            norm_ccy(amount, currency)
        };
    scaled.clamp(Decimal::ZERO, norm_ccy(remaining_cost_basis, currency))
}

pub(super) fn scaled_prior_sec179_state(
    lines: &[PriorDeprLine],
    target_cost_basis: Decimal,
    original_cost_basis: Decimal,
    currency: Currency,
) -> (Decimal, Decimal) {
    let mut scaled_ded = Decimal::ZERO;
    let mut scaled_cf = Decimal::ZERO;
    for line in lines {
        let base_cost = if line.run_cost_basis > Decimal::ZERO {
            line.run_cost_basis
        } else {
            original_cost_basis
        };
        scaled_ded += scale_basis_pro_rata(
            line.section_179_amount,
            target_cost_basis,
            base_cost,
            currency,
        );
        scaled_cf = scale_basis_pro_rata(
            line.section_179_carryforward,
            target_cost_basis,
            base_cost,
            currency,
        );
    }
    let elected = norm_ccy(scaled_ded + scaled_cf, currency)
        .clamp(Decimal::ZERO, norm_ccy(target_cost_basis, currency));
    (elected, norm_ccy(scaled_cf, currency))
}

/// Evaluates the IRC § 168(d)(3) Mid-Quarter Convention test for `placed_in_service_year`:
/// returns `true` when strictly more than 40% of aggregate depreciable basis (after § 179) of
/// personal property placed in service during `placed_in_service_year` was placed in service in Q4.
pub fn is_mid_quarter_convention_triggered(assets: &[FixedAsset], placed_in_service_year: i32) -> bool {
    let mut total_basis = Decimal::ZERO;
    let mut q4_basis = Decimal::ZERO;
    for a in assets {
        if a.in_service_date.year() != placed_in_service_year {
            continue;
        }
        if a.is_real_property
            || a.method.is_mid_month_real_property()
            || a.method == DepreciationMethod::StraightLine
            || matches!(
                a.livestock_class,
                LivestockClass::RaisedBreeding | LivestockClass::FeederResale
            )
        {
            continue;
        }
        // Property placed in service and disposed of in the exact same year is excluded from § 168(d)(3).
        if a.disposal
            .as_ref()
            .is_some_and(|d| d.disposal_date.year() == placed_in_service_year)
        {
            continue;
        }
        let original_cost = original_cost_basis(a);
        let year_cost = cost_basis_as_of_year(a, placed_in_service_year);
        let year_sec179 =
            scale_basis_pro_rata(a.section_179_election, year_cost, original_cost, Currency::USD);
        let basis_after_179 = (year_cost - year_sec179).max(Decimal::ZERO);
        if basis_after_179 <= Decimal::ZERO {
            continue;
        }
        total_basis += basis_after_179;
        if calendar_quarter(a.in_service_date) == 3 {
            q4_basis += basis_after_179;
        }
    }
    total_basis > Decimal::ZERO && q4_basis * Decimal::from(100) > total_basis * Decimal::from(40)
}

/// Detailed statutory depreciation breakdown for one asset in `tax_year`:
/// `(sec179_allowed, bonus_depr, regular_depr, recovery_year, convention_code)`.
pub fn compute_asset_year_depreciation_detailed(
    asset: &FixedAsset,
    tax_year: i32,
    prior_accumulated: Decimal,
    disposal_date: Option<NaiveDate>,
    use_mid_quarter: bool,
    sec179_allowed_override: Option<Decimal>,
    currency: Currency,
) -> (Decimal, Decimal, Decimal, u32, &'static str) {
    compute_asset_year_depreciation_with_carryforward(
        asset,
        tax_year,
        prior_accumulated,
        disposal_date,
        use_mid_quarter,
        sec179_allowed_override,
        None,
        Decimal::ZERO,
        None,
        currency,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compute_asset_year_depreciation_with_carryforward(
    asset: &FixedAsset,
    tax_year: i32,
    prior_accumulated: Decimal,
    disposal_date: Option<NaiveDate>,
    use_mid_quarter: bool,
    sec179_allowed_override: Option<Decimal>,
    sec179_elected_basis_reduction: Option<Decimal>,
    sec179_reserved_carryforward: Decimal,
    run_tax_regime: Option<DepreciationTaxRegime>,
    currency: Currency,
) -> (Decimal, Decimal, Decimal, u32, &'static str) {
    if matches!(
        asset.livestock_class,
        LivestockClass::RaisedBreeding | LivestockClass::FeederResale
    ) {
        return (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, 0, "NONE");
    }
    if tax_year < asset.in_service_date.year() {
        return (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, 0, "NONE");
    }
    let disposal_year = disposal_date.map(|d| d.year());
    if let Some(dy) = disposal_year {
        if tax_year > dy {
            return (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, 0, "NONE");
        }
        // Treas. Reg. § 1.168(d)-1(b)(3)(ii): no MACRS personal-property depreciation if placed in
        // service and disposed in the exact same tax year.
        if dy == asset.in_service_date.year()
            && !matches!(
                asset.method,
                DepreciationMethod::StraightLine
                    | DepreciationMethod::Macrs27_5MidMonth
                    | DepreciationMethod::Macrs39MidMonth
            )
        {
            return (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, 1, "HY");
        }
    }

    let recovery_year = (tax_year - asset.in_service_date.year() + 1) as u32;
    let depreciable_cap = match asset.method {
        DepreciationMethod::StraightLine => {
            (asset.cost_basis - asset.salvage_value - prior_accumulated).max(Decimal::ZERO)
        }
        _ => (asset.cost_basis - prior_accumulated).max(Decimal::ZERO),
    };
    if depreciable_cap <= Decimal::ZERO {
        return (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, recovery_year, "HY");
    }

    match asset.method {
        DepreciationMethod::Section179 => {
            let fallback_179 = if asset.section_179_election > Decimal::ZERO {
                asset.section_179_election
            } else {
                asset.cost_basis
            };
            let desired = if recovery_year == 1 {
                sec179_allowed_override.unwrap_or(fallback_179)
            } else {
                sec179_allowed_override.unwrap_or(Decimal::ZERO)
            };
            let sec179 = desired.min(depreciable_cap);
            (
                norm_ccy(sec179, currency),
                Decimal::ZERO,
                Decimal::ZERO,
                recovery_year,
                "S179",
            )
        }
        DepreciationMethod::StraightLine => {
            let total_depreciable = (asset.cost_basis - asset.salvage_value).max(Decimal::ZERO);
            let life_months = Decimal::from(asset.useful_life_months.max(1));
            let active_months: u32 = if tax_year == asset.in_service_date.year() {
                let end_month = if disposal_year == Some(tax_year) {
                    disposal_date.map(|d| d.month()).unwrap_or(12)
                } else {
                    12
                };
                end_month.saturating_sub(asset.in_service_date.month()) + 1
            } else if disposal_year == Some(tax_year) {
                disposal_date.map(|d| d.month()).unwrap_or(6)
            } else {
                12
            };
            let raw = total_depreciable * Decimal::from(active_months) / life_months;
            let amt = norm_ccy(raw, currency).min(depreciable_cap);
            (Decimal::ZERO, Decimal::ZERO, norm_ccy(amt, currency), recovery_year, "SL")
        }
        DepreciationMethod::Macrs27_5MidMonth | DepreciationMethod::Macrs39MidMonth => {
            // Official IRS Pub. 946 Mid-Month Convention (Tables A-6 & A-7a):
            // 27.5-yr = 330 months, 39-yr = 468 months.
            let life_months = if asset.method == DepreciationMethod::Macrs27_5MidMonth {
                Decimal::from(330)
            } else {
                Decimal::from(468)
            };
            let in_m = Decimal::from(asset.in_service_date.month());
            let months_in_year = if disposal_year == Some(tax_year) {
                let disp_m = Decimal::from(disposal_date.map(|d| d.month()).unwrap_or(6));
                if tax_year == asset.in_service_date.year() {
                    (disp_m - in_m).max(Decimal::ZERO)
                } else {
                    (disp_m - Decimal::new(5, 1)).max(Decimal::ZERO)
                }
            } else if recovery_year == 1 {
                Decimal::new(125, 1) - in_m // 12.5 - month (Jan=11.5 .. Dec=0.5)
            } else {
                Decimal::from(12)
            };
            let raw = asset.cost_basis * months_in_year / life_months;
            let amt = norm_ccy(raw, currency).min(depreciable_cap);
            (Decimal::ZERO, Decimal::ZERO, norm_ccy(amt, currency), recovery_year, "MM")
        }
        macrs => {
            let idx = (recovery_year - 1) as usize;
            let sec179_this_year = if recovery_year == 1 {
                let allowed = sec179_allowed_override.unwrap_or(asset.section_179_election);
                norm_ccy(allowed.min(depreciable_cap), currency)
            } else {
                let allowed = sec179_allowed_override.unwrap_or(Decimal::ZERO);
                norm_ccy(allowed.min(depreciable_cap), currency)
            };
            // IRC § 179(b)(3) / Form 4562: depreciable basis for Bonus & MACRS is reduced by
            // the full elected § 179 amount (current-year allowed plus income-limited carryforward).
            let elected_sec179 = sec179_elected_basis_reduction.unwrap_or(asset.section_179_election);

            let bonus_rate = if asset.bonus_depreciation_elected
                && macrs.is_bonus_eligible()
                && !asset.is_real_property
            {
                let regime = asset
                    .tax_regime
                    .or(run_tax_regime)
                    .unwrap_or_else(|| {
                        DepreciationTaxRegime::default_for_year(asset.in_service_date.year())
                    });
                asset
                    .bonus_depreciation_rate_override
                    .unwrap_or_else(|| {
                        statutory_bonus_depreciation_rate_for_dates(
                            asset.in_service_date,
                            asset.acquisition_date,
                            regime,
                        )
                    })
            } else {
                Decimal::ZERO
            };
            let basis_after_179 = (asset.cost_basis - elected_sec179).max(Decimal::ZERO);
            let bonus_total = norm_ccy(basis_after_179 * bonus_rate, currency);
            let remaining_after_179 = (depreciable_cap
                - sec179_this_year
                - sec179_reserved_carryforward.max(Decimal::ZERO))
            .max(Decimal::ZERO);
            let bonus_this_year = if recovery_year == 1 {
                norm_ccy(bonus_total.min(remaining_after_179), currency)
            } else {
                Decimal::ZERO
            };

            let macrs_basis = (basis_after_179 - bonus_total).max(Decimal::ZERO);
            let remaining_for_regular = (remaining_after_179 - bonus_this_year).max(Decimal::ZERO);
            let (table, conv_code) = if use_mid_quarter {
                let q = calendar_quarter(asset.in_service_date);
                (
                    macrs
                        .macrs_mid_quarter_table(q)
                        .expect("MACRS MQ table present"),
                    "MQ",
                )
            } else {
                (macrs.macrs_table().expect("MACRS HY table present"), "HY")
            };
            let regular = if idx < table.len() && macrs_basis > Decimal::ZERO {
                let pct: Decimal = table[idx].parse().expect("valid IRS MACRS percentage");
                if idx + 1 == table.len() && (!use_mid_quarter || disposal_year != Some(tax_year)) {
                    // Final recovery year absorbs only a small rounding residual (<= $0.05) so
                    // lifetime depreciation reaches exact 0.00 without silently absorbing missing
                    // prior-year depreciation history.
                    let table_amt = norm_ccy(macrs_basis * pct, currency);
                    if (remaining_for_regular - table_amt).abs() <= Decimal::new(5, 2) {
                        norm_ccy(remaining_for_regular, currency)
                    } else {
                        norm_ccy(table_amt.min(remaining_for_regular), currency)
                    }
                } else {
                    let mut raw = macrs_basis * pct;
                    if disposal_year == Some(tax_year) {
                        if use_mid_quarter {
                            let dq = disposal_date.map(calendar_quarter).unwrap_or(1);
                            let mq_frac = match dq {
                                0 => Decimal::new(15, 1) / Decimal::from(12),  // 1.5 / 12
                                1 => Decimal::new(45, 1) / Decimal::from(12),  // 4.5 / 12
                                2 => Decimal::new(75, 1) / Decimal::from(12),  // 7.5 / 12
                                _ => Decimal::new(105, 1) / Decimal::from(12), // 10.5 / 12
                            };
                            raw *= mq_frac;
                        } else {
                            raw /= Decimal::from(2);
                        }
                    }
                    norm_ccy(norm_ccy(raw, currency).min(remaining_for_regular), currency)
                }
            } else {
                Decimal::ZERO
            };
            (sec179_this_year, bonus_this_year, regular, recovery_year, conv_code)
        }
    }
}

/// Computes exact statutory depreciation `(sec179_part, bonus_plus_regular_depr, recovery_year)` for
/// one asset in `tax_year`.
pub fn compute_asset_year_depreciation(
    asset: &FixedAsset,
    tax_year: i32,
    prior_accumulated: Decimal,
    disposal_year: Option<i32>,
    currency: Currency,
) -> (Decimal, Decimal, u32) {
    let disp_date = disposal_year.map(|dy| {
        asset
            .disposal
            .as_ref()
            .filter(|d| d.disposal_date.year() == dy)
            .map(|d| d.disposal_date)
            .or_else(|| NaiveDate::from_ymd_opt(dy, 6, 30))
            .unwrap_or(NaiveDate::MIN)
    });
    let (s179, bonus, reg, rec_yr, _) = compute_asset_year_depreciation_detailed(
        asset,
        tax_year,
        prior_accumulated,
        disp_date,
        false,
        None,
        currency,
    );
    (s179, round_ccy(bonus + reg, currency), rec_yr)
}

/// Computes exact IRS MACRS / Section 179 / Bonus / Mid-Quarter / Mid-Month / Straight-Line
/// depreciation for `tax_year` and posts ONE balanced depreciation journal entry with `DimensionTags`.
pub fn post_depreciation_run(
    ws: &BooksWorkspace,
    req: PostDepreciationRunRequest,
) -> ErpResult<DepreciationRunResult> {
    post_reviewed_depreciation(ws, req, None)
}

pub fn preview_depreciation(
    ws: &BooksWorkspace,
    req: &PostDepreciationRunRequest,
) -> ErpResult<DepreciationRunResult> {
    let run_id = req.run_id.trim();
    if run_id.is_empty() {
        return Err(ErpError::Validation("run_id must not be empty".into()));
    }

    let reversed_je_ids: BTreeSet<String> = ws
        .store()
        .query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("journal".to_string()),
            event_type: Some("journal.reversed".to_string()),
            ..Default::default()
        })?
        .into_iter()
        .filter_map(|ev| {
            serde_json::from_value::<JournalEntry>(ev.payload)
                .ok()
                .and_then(|je| je.reverses_entry_id)
        })
        .collect();

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_depreciation_run".to_string()),
        aggregate_id: Some(run_id.to_string()),
        event_type: Some("books.depreciation_posted".to_string()),
        ..Default::default()
    })?;
    let prior_result: Option<DepreciationRunResult> = prior
        .into_iter()
        .filter_map(|ev| serde_json::from_value::<DepreciationRunResult>(ev.payload).ok())
        .find(|r| {
            r.journal_entry_id
                .as_deref()
                .is_none_or(|je_id| !reversed_je_ids.contains(je_id))
        });

    let filter_ids: BTreeSet<String> = req
        .asset_ids
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let assets = list_fixed_assets(ws)?;
    let ccy = ws.currency();

    // Determine IRC § 168(d)(3) Mid-Quarter convention per in-service year present in register.
    let mut mq_by_year: BTreeMap<i32, bool> = BTreeMap::new();
    for asset in &assets {
        let yr = asset.in_service_date.year();
        mq_by_year
            .entry(yr)
            .or_insert_with(|| is_mid_quarter_convention_triggered(&assets, yr));
    }
    let mid_quarter_triggered_this_year = mq_by_year.get(&req.tax_year).copied().unwrap_or(false);

    // IRC § 179 annual statutory limit & phaseout cap for assets placed in service in `req.tax_year`.
    let run_regime = req
        .tax_regime
        .unwrap_or_else(|| DepreciationTaxRegime::default_for_year(req.tax_year));
    let (sec179_max, sec179_phaseout) =
        statutory_section_179_limits_for_regime(req.tax_year, run_regime);
    let total_sec179_eligible_placed: Decimal = assets
        .iter()
        .filter(|a| {
            a.in_service_date.year() == req.tax_year
                && !a.is_real_property
                && !a.method.is_mid_month_real_property()
                && !matches!(
                    a.livestock_class,
                    LivestockClass::RaisedBreeding | LivestockClass::FeederResale
                )
        })
        .map(|a| cost_basis_as_of_year(a, req.tax_year))
        .sum();
    let phaseout_reduction = (total_sec179_eligible_placed - sec179_phaseout).max(Decimal::ZERO);
    let mut remaining_dollar_cap = (sec179_max - phaseout_reduction).max(Decimal::ZERO);
    let mut remaining_income_cap = req.business_income_limit.map(|v| v.max(Decimal::ZERO));

    // Collect prior-year depreciation AND same-year already-posted § 179 deductions so separate
    // depreciation runs within one tax year cumulatively respect both statutory and income limits.
    #[derive(Default)]
    struct PriorAssetDeprState {
        prior_total_depreciation: Decimal,
        years_posted: BTreeSet<i32>,
        lines: Vec<PriorDeprLine>,
    }
    let all_posted_runs: Vec<(i32, Option<u64>, DepreciationRunResult)> = ws
        .store()
        .query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("books_depreciation_run".to_string()),
            event_type: Some("books.depreciation_posted".to_string()),
            ..Default::default()
        })?
        .into_iter()
        .filter_map(|ev| {
            serde_json::from_value::<DepreciationRunResult>(ev.payload)
                .ok()
                .filter(|r| {
                    r.journal_entry_id
                        .as_deref()
                        .is_none_or(|je_id| !reversed_je_ids.contains(je_id))
                })
                .map(|r| (r.tax_year, ev.seq, r))
        })
        .collect();
    let same_year_sec179_used: Decimal = all_posted_runs
        .iter()
        .filter(|(yr, _, run)| *yr == req.tax_year && run.run_id != run_id)
        .flat_map(|(_, _, run)| run.lines.iter())
        .map(|line| line.section_179_amount)
        .sum();
    let other_runs_same_year_assets: BTreeSet<String> = all_posted_runs
        .iter()
        .filter(|(yr, _, run)| *yr == req.tax_year && run.run_id != run_id)
        .flat_map(|(_, _, run)| run.lines.iter().map(|l| l.asset_id.clone()))
        .collect();
    remaining_dollar_cap = (remaining_dollar_cap - same_year_sec179_used).max(Decimal::ZERO);
    if let Some(ref mut inc_cap) = remaining_income_cap {
        *inc_cap = (*inc_cap - same_year_sec179_used).max(Decimal::ZERO);
    }

    let mut prior_runs: Vec<(i32, Option<u64>, DepreciationRunResult)> = all_posted_runs
        .into_iter()
        .filter(|(yr, _, _)| *yr < req.tax_year)
        .collect();
    prior_runs.sort_by_key(|(yr, seq, _)| (*yr, *seq));
    let mut prior_depr_by_asset: BTreeMap<String, PriorAssetDeprState> = BTreeMap::new();
    for (yr, _, run) in prior_runs {
        for line in run.lines {
            let st = prior_depr_by_asset.entry(line.asset_id).or_default();
            st.prior_total_depreciation += line.total_depreciation;
            st.years_posted.insert(yr);
            st.lines.push(PriorDeprLine {
                section_179_amount: line.section_179_amount,
                section_179_carryforward: line.section_179_carryforward,
                run_cost_basis: line.ending_accumulated_depreciation + line.ending_adjusted_basis,
            });
        }
    }

    let mut lines = Vec::new();
    let mut total_depr = Decimal::ZERO;
    let mut total_bonus = Decimal::ZERO;
    let mut total_sec179_carryforward = Decimal::ZERO;

    for asset in &assets {
        if !filter_ids.is_empty() && !filter_ids.contains(&asset.asset_id) {
            continue;
        }
        if other_runs_same_year_assets.contains(&asset.asset_id) {
            continue;
        }
        if asset
            .opening_depreciated_through_year
            .is_some_and(|thru| req.tax_year <= thru)
        {
            continue;
        }
        let disp_date = asset.disposal.as_ref().map(|d| d.disposal_date);
        if disp_date.is_some_and(|d| d.year() < req.tax_year) {
            continue;
        }
        let same_year_personal_disposal = disp_date
            .is_some_and(|d| d.year() == asset.in_service_date.year())
            && !matches!(
                asset.method,
                DepreciationMethod::StraightLine
                    | DepreciationMethod::Macrs27_5MidMonth
                    | DepreciationMethod::Macrs39MidMonth
            );
        let use_mq = mq_by_year
            .get(&asset.in_service_date.year())
            .copied()
            .unwrap_or(false);

        let original_cost = norm_ccy(original_cost_basis(asset), ccy);
        let as_of_cost = norm_ccy(cost_basis_as_of_year(asset, req.tax_year), ccy);
        let cleared_partial_accum_as_of: Decimal = asset
            .partial_disposals
            .iter()
            .filter(|p| p.disposal_date.year() <= req.tax_year)
            .map(|p| p.accumulated_depreciation)
            .sum();
        let hist = prior_depr_by_asset.get(&asset.asset_id);
        let opening_accum = asset.opening_accumulated_depreciation.unwrap_or(Decimal::ZERO);
        let prior_accum = norm_ccy(
            (opening_accum
                + hist
                    .map(|h| h.prior_total_depreciation)
                    .unwrap_or(Decimal::ZERO)
                - cleared_partial_accum_as_of)
                .max(Decimal::ZERO),
            ccy,
        );
        let depreciable_basis = match asset.method {
            DepreciationMethod::StraightLine => {
                norm_ccy((as_of_cost - asset.salvage_value).max(Decimal::ZERO), ccy)
            }
            _ => as_of_cost,
        };
        let is_depreciable = depreciable_basis > Decimal::ZERO
            && !matches!(
                asset.livestock_class,
                LivestockClass::RaisedBreeding | LivestockClass::FeederResale
            );
        if is_depreciable
            && prior_accum < depreciable_basis
            && req.tax_year > asset.in_service_date.year()
        {
            let missing_years: Vec<i32> = (asset.in_service_date.year()..req.tax_year)
                .filter(|yr| {
                    let covered_by_opening = asset.opening_accumulated_depreciation.is_some()
                        && asset
                            .opening_depreciated_through_year
                            .is_none_or(|thru| *yr <= thru);
                    let covered_by_run = hist.is_some_and(|h| h.years_posted.contains(yr));
                    !covered_by_opening && !covered_by_run
                })
                .collect();
            if !missing_years.is_empty() {
                return Err(ErpError::Validation(format!(
                    "Asset '{}' (placed in service {}) is missing prior depreciation history for tax year(s) {:?}; supply opening_accumulated_depreciation on registration or post prior depreciation runs before computing tax year {}",
                    asset.asset_id, asset.in_service_date, missing_years, req.tax_year
                )));
            }
        }
        let mut as_of_asset = asset.clone();
        as_of_asset.cost_basis = as_of_cost;
        as_of_asset.accumulated_depreciation = prior_accum;
        as_of_asset.section_179_election =
            scale_basis_pro_rata(asset.section_179_election, as_of_cost, original_cost, ccy);

        let (allowed_179_opt, elected_basis_reduction, line_carryforward) =
            if req.tax_year == asset.in_service_date.year() && !same_year_personal_disposal {
                let desired_179 = if asset.method == DepreciationMethod::StraightLine {
                    Decimal::ZERO
                } else if asset.method == DepreciationMethod::Section179 {
                    if as_of_asset.section_179_election > Decimal::ZERO {
                        as_of_asset.section_179_election
                    } else {
                        as_of_cost
                    }
                } else {
                    as_of_asset.section_179_election
                };
                if desired_179 > Decimal::ZERO {
                    let elected = desired_179.min(remaining_dollar_cap);
                    remaining_dollar_cap = (remaining_dollar_cap - elected).max(Decimal::ZERO);
                    let Some(inc) = remaining_income_cap.as_mut() else {
                        return Err(ErpError::Validation(format!(
                            "Section 179 deduction on asset '{}' requires an explicit business_income_limit (IRC § 179(b)(3)) so the deduction never exceeds taxable business income; pass 0.00 if no taxable business income is available",
                            asset.asset_id
                        )));
                    };
                    let allowed = elected.min(*inc);
                    *inc = (*inc - allowed).max(Decimal::ZERO);
                    let cf = round_ccy((elected - allowed).max(Decimal::ZERO), ccy);
                    total_sec179_carryforward += cf;
                    (Some(allowed), elected, cf)
                } else {
                    (None, Decimal::ZERO, Decimal::ZERO)
                }
            } else if req.tax_year > asset.in_service_date.year() {
                let (elected_basis, prior_cf) =
                    if let Some(h) = hist.filter(|h| !h.lines.is_empty()) {
                        scaled_prior_sec179_state(&h.lines, as_of_cost, original_cost, ccy)
                    } else {
                        let opening_cf = scale_basis_pro_rata(
                            asset.section_179_carryforward,
                            as_of_cost,
                            original_cost,
                            ccy,
                        );
                        let elected = if asset.method == DepreciationMethod::Section179
                            && as_of_asset.section_179_election.is_zero()
                        {
                            as_of_cost
                        } else {
                            as_of_asset.section_179_election
                        };
                        (elected, opening_cf)
                    };
                if prior_cf > Decimal::ZERO {
                    let cap_by_basis = (as_of_cost - prior_accum).max(Decimal::ZERO);
                    let eligible_cf = prior_cf.min(remaining_dollar_cap).min(cap_by_basis);
                    let Some(inc) = remaining_income_cap.as_mut() else {
                        return Err(ErpError::Validation(format!(
                            "Section 179 carryforward deduction on asset '{}' requires an explicit business_income_limit (IRC § 179(b)(3)); pass 0.00 if no taxable business income is available",
                            asset.asset_id
                        )));
                    };
                    let allowed_cf = eligible_cf.min(*inc);
                    *inc = (*inc - allowed_cf).max(Decimal::ZERO);
                    remaining_dollar_cap = (remaining_dollar_cap - allowed_cf).max(Decimal::ZERO);
                    let rem_cf = round_ccy((prior_cf - allowed_cf).max(Decimal::ZERO), ccy);
                    total_sec179_carryforward += rem_cf;
                    (Some(allowed_cf), elected_basis, rem_cf)
                } else {
                    (None, elected_basis, Decimal::ZERO)
                }
            } else {
                (None, Decimal::ZERO, Decimal::ZERO)
            };

        let obbba_cutoff = NaiveDate::from_ymd_opt(2025, 1, 19).expect("valid OBBBA cutoff date");
        let asset_effective_regime = asset.tax_regime.unwrap_or(run_regime);
        if req.tax_year == asset.in_service_date.year()
            && !same_year_personal_disposal
            && asset.bonus_depreciation_elected
            && asset.method.is_bonus_eligible()
            && !asset.is_real_property
            && asset.bonus_depreciation_rate_override.is_none()
            && asset_effective_regime == DepreciationTaxRegime::Obbba2025
            && asset.in_service_date > obbba_cutoff
            && asset.acquisition_date.is_none()
        {
            return Err(ErpError::Validation(format!(
                "Asset '{}' elects OBBBA 100% bonus depreciation after 2025-01-19 without an explicit acquisition_date; supply acquisition_date or switch to tcja_phase_down",
                asset.asset_id
            )));
        }

        let (sec179, bonus, regular, rec_yr, conv) =
            compute_asset_year_depreciation_with_carryforward(
                &as_of_asset,
                req.tax_year,
                prior_accum,
                disp_date,
                use_mq,
                allowed_179_opt,
                Some(elected_basis_reduction),
                line_carryforward,
                Some(run_regime),
                ccy,
            );
        let total = norm_ccy(sec179 + bonus + regular, ccy);
        if total <= Decimal::ZERO && line_carryforward <= Decimal::ZERO {
            continue;
        }

        let ending_accum = norm_ccy(prior_accum + total, ccy);
        let ending_basis = norm_ccy((as_of_cost - ending_accum).max(Decimal::ZERO), ccy);
        total_depr += total;
        total_bonus += bonus;

        lines.push(DepreciationLineSummary {
            asset_id: asset.asset_id.clone(),
            asset_name: asset.name.clone(),
            method: asset.method,
            recovery_year: rec_yr,
            section_179_amount: sec179,
            bonus_depreciation_amount: bonus,
            regular_depreciation: regular,
            total_depreciation: total,
            section_179_carryforward: line_carryforward,
            convention: conv.to_string(),
            ending_accumulated_depreciation: ending_accum,
            ending_adjusted_basis: ending_basis,
            enterprise_tag: asset.enterprise_tag.clone(),
        });
    }

    let computed = DepreciationRunResult {
        run_id: run_id.to_string(),
        tax_year: req.tax_year,
        posting_date: req.posting_date,
        idempotent_replay: false,
        journal_entry_id: None,
        total_depreciation: norm_ccy(total_depr, ccy),
        total_bonus_depreciation: norm_ccy(total_bonus, ccy),
        section_179_carryforward: norm_ccy(total_sec179_carryforward, ccy),
        mid_quarter_triggered: mid_quarter_triggered_this_year,
        lines,
    };

    if let Some(mut prev) = prior_result {
        let matches_prior = prev.tax_year == computed.tax_year
            && prev.posting_date == computed.posting_date
            && prev.total_depreciation == computed.total_depreciation
            && prev.total_bonus_depreciation == computed.total_bonus_depreciation
            && prev.section_179_carryforward == computed.section_179_carryforward
            && prev.mid_quarter_triggered == computed.mid_quarter_triggered
            && prev.lines == computed.lines;
        if matches_prior {
            prev.idempotent_replay = true;
            return Ok(prev);
        }
        return Err(ErpError::Validation(format!(
            "Depreciation run '{}' was already posted for {} (total {}) with different assets, dates, or Section 179 limits than the current calculation (total {}). Use a distinct supplemental run_id or reverse journal '{}' first.",
            run_id,
            prev.tax_year,
            prev.total_depreciation,
            computed.total_depreciation,
            prev.journal_entry_id.as_deref().unwrap_or(run_id)
        )));
    }

    Ok(computed)
}

pub(crate) fn post_reviewed_depreciation(
    ws: &BooksWorkspace,
    req: PostDepreciationRunRequest,
    reviewed: Option<DepreciationRunResult>,
) -> ErpResult<DepreciationRunResult> {
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.assets.depreciate")?;
    let mut result = preview_depreciation(ws, &req)?;
    if result.idempotent_replay {
        return Ok(result);
    }
    if reviewed.is_some_and(|review| review != result) {
        return Err(ErpError::Validation(
            "Depreciation has changed. Review the updated amounts before posting.".into(),
        ));
    }

    let run_id = result.run_id.as_str();
    let ccy = ws.currency();
    let depr_acct = ensure_role_account(
        ws,
        &req.sign_off,
        AccountRole::Depreciation,
        accounts::DEPRECIATION_EXPENSE,
        "Depreciation Expense",
        AccountType::Expense,
        Some("Form 4562 / Schedule C Line 13 / Schedule F Line 14"),
    )?;
    let accum_acct = ensure_role_account(
        ws,
        &req.sign_off,
        AccountRole::ContraAsset,
        accounts::ACCUMULATED_DEPRECIATION,
        "Accumulated Depreciation",
        AccountType::ContraAsset,
        Some("Form 4562 Accumulated Depreciation"),
    )?;

    let mut je_lines = Vec::new();
    for line in &result.lines {
        let total = line.total_depreciation;
        if total.is_zero() {
            continue;
        }
        let sec179 = line.section_179_amount;
        let bonus = line.bonus_depreciation_amount;
        let mut dims = DimensionTags::new()
            .with_tax_line_hint(if sec179 > Decimal::ZERO && bonus > Decimal::ZERO {
                "Form 4562 Part I Section 179 / Part II Sec 168(k) Bonus / Part III MACRS"
            } else if sec179 > Decimal::ZERO {
                "Form 4562 Part I Section 179 / Part III MACRS Depreciation"
            } else if bonus > Decimal::ZERO {
                "Form 4562 Part II Sec 168(k) Bonus / Part III MACRS Depreciation"
            } else {
                "Form 4562 Depreciation Expense"
            })
            .with_custom("asset_id", &line.asset_id)
            .with_custom("depreciation_method", line.method.label())
            .with_custom("convention", &line.convention)
            .with_custom("tax_year", req.tax_year.to_string());
        if let Some(ref ent) = line.enterprise_tag {
            dims = dims.with_enterprise(ent.clone());
        }
        let memo = format!(
            "{} depreciation for {} ({})",
            req.tax_year, line.asset_name, line.asset_id
        );
        je_lines.push(
            JournalLine::debit(depr_acct.clone(), total, ccy, memo.clone())
                .with_dimensions(dims.clone()),
        );
        je_lines.push(
            JournalLine::credit(accum_acct.clone(), total, ccy, memo).with_dimensions(dims),
        );
    }

    let mut batch: Vec<EventEnvelope> = Vec::new();
    if !je_lines.is_empty() {
        let base_je_id = format!("DEPR-{run_id}");
        let mut je_id = base_je_id.clone();
        let mut attempt = 2u32;
        while find_existing_journal(ws, &je_id)?.is_some() {
            je_id = format!("{base_je_id}-R{attempt}");
            attempt += 1;
        }
        let entry = JournalEntry {
            id: je_id,
            company: ws.company().clone(),
            posting_date: req.posting_date,
            document_date: req.posting_date,
            period: FiscalPeriod::from_date(req.posting_date),
            reference: format!("DEPR:{}:{}", req.tax_year, run_id),
            source_event_id: None,
            reverses_entry_id: None,
            lines: je_lines,
            posted_by: actor.id.clone(),
        };
        let engine = build_finance_engine(ws)?;
        let (posted, je_ev) = engine.prepare_journal(ws.store(), &actor, entry)?;
        result.journal_entry_id = Some(posted.entry.id);
        batch.push(je_ev);
    }

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_depreciation_run",
        run_id,
        "books.depreciation_posted",
        serde_json::to_value(&result)?,
    )
    .with_occurred_at(date_to_utc(req.posting_date));
    batch.push(ev);
    ws.store().append(&batch)?;

    if let Ok(updated) = list_fixed_assets(ws) {
        let touched: BTreeSet<&str> =
            result.lines.iter().map(|l| l.asset_id.as_str()).collect();
        for a in &updated {
            if touched.contains(a.asset_id.as_str()) {
                sync_fixed_asset_to_master(ws, a);
            }
        }
    }
    Ok(result)
}

