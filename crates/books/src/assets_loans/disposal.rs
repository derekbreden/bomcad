//! Fixed asset & livestock disposal, Form 4797 recapture, and asset schedules.

use super::*;

/// Disposes (sells, trades in, or partially culls) a fixed asset or livestock lot, computing exact
/// IRS Form 4797 Section 1245 ordinary depreciation recapture (`4920`) vs Section 1231 capital
/// gain/loss (`4910`) or Schedule F Line 1 feeder livestock (`4110`).
pub fn dispose_fixed_asset(
    ws: &BooksWorkspace,
    req: impl Into<DisposeFixedAssetV2Request>,
) -> ErpResult<AssetDisposalRecord> {
    let req: DisposeFixedAssetV2Request = req.into();
    let actor = req
        .sign_off
        .require_confirmed(ws.company(), "books.assets.dispose")?;
    let did = req.disposal_id.trim();
    if did.is_empty() {
        return Err(ErpError::Validation("disposal_id must not be empty".into()));
    }

    let prior = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_fixed_asset".to_string()),
        event_type: Some("books.fixed_asset_disposed".to_string()),
        ..Default::default()
    })?;
    for ev in prior {
        let rec: AssetDisposalRecord = serde_json::from_value(ev.payload)?;
        if rec.disposal_id == did {
            return Ok(rec);
        }
    }

    let mut asset = list_fixed_assets(ws)?
        .into_iter()
        .find(|a| a.asset_id == req.asset_id.trim())
        .ok_or_else(|| {
            ErpError::NotFound(format!("fixed asset '{}' not found", req.asset_id))
        })?;
    if asset.disposal.is_some() || asset.status == "disposed" {
        return Err(ErpError::Validation(format!(
            "fixed asset '{}' has already been disposed",
            asset.asset_id
        )));
    }
    if req.disposal_date < asset.in_service_date {
        return Err(ErpError::Validation(format!(
            "disposal_date ({}) precedes asset in_service_date ({})",
            req.disposal_date, asset.in_service_date
        )));
    }

    let ccy = ws.currency();
    let sale_proceeds = round_ccy(req.sale_proceeds, ccy);
    let disposal_costs = round_ccy(req.disposal_costs, ccy);
    if sale_proceeds < Decimal::ZERO || disposal_costs < Decimal::ZERO {
        return Err(ErpError::Validation(
            "sale_proceeds and disposal_costs cannot be negative".into(),
        ));
    }

    // Validate optional partial herd culling head count.
    let (is_partial, pro_rata_frac, culled_head_count) = match req.culled_head_count {
        Some(culled) => {
            if culled == 0 {
                return Err(ErpError::Validation(
                    "culled_head_count must be positive".into(),
                ));
            }
            let rem = asset.remaining_head_count.ok_or_else(|| {
                ErpError::Validation(format!(
                    "fixed asset '{}' does not track head_count; omit culled_head_count for full disposal",
                    asset.asset_id
                ))
            })?;
            if culled > rem {
                return Err(ErpError::Validation(format!(
                    "culled_head_count ({culled}) exceeds remaining head_count ({rem}) on '{}'",
                    asset.asset_id
                )));
            }
            if culled < rem {
                (true, Decimal::from(culled) / Decimal::from(rem), Some(culled))
            } else {
                (false, Decimal::ONE, Some(culled))
            }
        }
        None => (false, Decimal::ONE, asset.remaining_head_count),
    };

    // Disposal-year depreciation runs only when explicitly opted in and
    // depreciation for `disposal_date.year()` has not already been posted on this asset.
    let mut disposal_year_depr_posted = Decimal::ZERO;
    let disposal_year = req.disposal_date.year();
    if req.auto_post_disposal_year_depreciation
        && !is_partial
        && !asset.depreciated_tax_years.contains(&disposal_year)
        && !matches!(
            asset.livestock_class,
            LivestockClass::RaisedBreeding | LivestockClass::FeederResale
        )
    {
        let all_assets = list_fixed_assets(ws)?;
        let use_mq = is_mid_quarter_convention_triggered(&all_assets, asset.in_service_date.year());
        let original_cost = norm_ccy(original_cost_basis(&asset), ccy);
        let scaled_sec179 =
            scale_basis_pro_rata(asset.section_179_election, asset.cost_basis, original_cost, ccy);
        let (s179, bonus, reg, rec_yr, conv) = compute_asset_year_depreciation_with_carryforward(
            &asset,
            disposal_year,
            asset.accumulated_depreciation,
            Some(req.disposal_date),
            use_mq,
            None,
            Some(scaled_sec179),
            Decimal::ZERO,
            None,
            ccy,
        );
        let disp_depr = round_ccy(s179 + bonus + reg, ccy);
        if disp_depr > Decimal::ZERO {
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
            let mut dims = DimensionTags::new()
                .with_tax_line_hint("Form 4562 Disposal-Year Depreciation")
                .with_custom("asset_id", &asset.asset_id)
                .with_custom("depreciation_method", asset.method.label())
                .with_custom("convention", conv)
                .with_custom("tax_year", disposal_year.to_string());
            if let Some(ref ent) = asset.enterprise_tag {
                dims = dims.with_enterprise(ent.clone());
            }
            let memo = format!(
                "{disposal_year} depreciation on disposal of {} ({})",
                asset.name, asset.asset_id
            );
            let disp_run_id = format!("DISP-{did}");
            let mut disp_je_id = None;
            if req.post_to_ledger {
                let entry = JournalEntry {
                    id: format!("DEPR-{disp_run_id}"),
                    company: ws.company().clone(),
                    posting_date: req.disposal_date,
                    document_date: req.disposal_date,
                    period: FiscalPeriod::from_date(req.disposal_date),
                    reference: format!("DEPR-DISP:{}:{}", asset.asset_id, did),
                    source_event_id: None,
                    reverses_entry_id: None,
                    lines: vec![
                        JournalLine::debit(depr_acct, disp_depr, ccy, memo.clone())
                            .with_dimensions(dims.clone()),
                        JournalLine::credit(accum_acct, disp_depr, ccy, memo)
                            .with_dimensions(dims),
                    ],
                    posted_by: actor.id.clone(),
                };
                let engine = build_finance_engine(ws)?;
                let posted = engine.post_journal(ws.store(), &actor, entry)?;
                disp_je_id = Some(posted.entry.id);
            }
            let ending_accum = round_ccy(asset.accumulated_depreciation + disp_depr, ccy);
            let run_res = DepreciationRunResult {
                run_id: disp_run_id.clone(),
                tax_year: disposal_year,
                posting_date: req.disposal_date,
                idempotent_replay: false,
                journal_entry_id: disp_je_id,
                total_depreciation: disp_depr,
                total_bonus_depreciation: bonus,
                section_179_carryforward: Decimal::ZERO,
                mid_quarter_triggered: use_mq,
                lines: vec![DepreciationLineSummary {
                    asset_id: asset.asset_id.clone(),
                    asset_name: asset.name.clone(),
                    method: asset.method,
                    recovery_year: rec_yr,
                    section_179_amount: s179,
                    bonus_depreciation_amount: bonus,
                    regular_depreciation: reg,
                    total_depreciation: disp_depr,
                    section_179_carryforward: Decimal::ZERO,
                    convention: conv.to_string(),
                    ending_accumulated_depreciation: ending_accum,
                    ending_adjusted_basis: round_ccy(asset.cost_basis - ending_accum, ccy),
                    enterprise_tag: asset.enterprise_tag.clone(),
                }],
            };
            let depr_ev = EventEnvelope::new(
                ws.company().clone(),
                None,
                &actor.id,
                BOOKS_WRITER_ID,
                "books_depreciation_run",
                &disp_run_id,
                "books.depreciation_posted",
                serde_json::to_value(&run_res)?,
            )
            .with_occurred_at(date_to_utc(req.disposal_date));
            ws.store().append(&[depr_ev])?;
            asset.accumulated_depreciation = ending_accum;
            asset.depreciated_tax_years.push(disposal_year);
            disposal_year_depr_posted = disp_depr;
        }
    }

    let disposed_cost_basis = if is_partial {
        round_ccy(asset.cost_basis * pro_rata_frac, ccy)
    } else {
        asset.cost_basis
    };
    let disposed_accum_depr = if is_partial {
        round_ccy(asset.accumulated_depreciation * pro_rata_frac, ccy)
    } else {
        asset.accumulated_depreciation
    };

    let net_proceeds = round_ccy(sale_proceeds - disposal_costs, ccy);
    let adjusted_basis = round_ccy(disposed_cost_basis - disposed_accum_depr, ccy);
    let total_gain_loss = round_ccy(net_proceeds - adjusted_basis, ccy);
    let holding_months = full_months_between(asset.in_service_date, req.disposal_date);
    let required_1231_months = match asset.livestock_class {
        LivestockClass::RaisedBreeding | LivestockClass::PurchasedBreeding
            if req.is_cattle_or_horse =>
        {
            24
        }
        _ => 12,
    };
    let is_long_term_1231 = match asset.livestock_class {
        LivestockClass::FeederResale => false,
        LivestockClass::RaisedBreeding | LivestockClass::PurchasedBreeding => {
            holding_months >= required_1231_months
        }
        LivestockClass::None => {
            // IRC § 1231(b)(1): held MORE than 1 year (strictly > 12 months).
            req.disposal_date > add_months(asset.in_service_date, 12)
        }
    };

    let (sec1245, sec1231, ordinary, part, classification) =
        if asset.livestock_class == LivestockClass::FeederResale {
            (
                Decimal::ZERO,
                Decimal::ZERO,
                total_gain_loss,
                "Schedule F Part I Line 1".to_string(),
                "Schedule F Line 1 (Livestock Purchased for Resale — Ordinary Farm Income)"
                    .to_string(),
            )
        } else if total_gain_loss > Decimal::ZERO {
            let recapture = total_gain_loss.min(disposed_accum_depr);
            let excess = total_gain_loss - recapture;
            if is_long_term_1231 {
                let (part, cls) = if recapture > Decimal::ZERO && excess > Decimal::ZERO {
                    (
                        "Form 4797 Part III + Part I".to_string(),
                        "Form 4797 Part III (Sec 1245 Ordinary Recapture) + Part I (Sec 1231 Capital Gain)".to_string(),
                    )
                } else if recapture > Decimal::ZERO {
                    (
                        "Form 4797 Part III".to_string(),
                        "Form 4797 Part III (Sec 1245 Ordinary Depreciation Recapture)".to_string(),
                    )
                } else {
                    (
                        "Form 4797 Part I".to_string(),
                        "Form 4797 Part I (Sec 1231 Long-Term Capital Gain)".to_string(),
                    )
                };
                (recapture, excess, recapture, part, cls)
            } else {
                (
                    recapture,
                    Decimal::ZERO,
                    total_gain_loss,
                    "Form 4797 Part II".to_string(),
                    "Form 4797 Part II (Short-Term Ordinary Gain)".to_string(),
                )
            }
        } else if total_gain_loss < Decimal::ZERO {
            if is_long_term_1231 {
                (
                    Decimal::ZERO,
                    total_gain_loss,
                    Decimal::ZERO,
                    "Form 4797 Part I".to_string(),
                    "Form 4797 Part I (Sec 1231 Ordinary Loss)".to_string(),
                )
            } else {
                (
                    Decimal::ZERO,
                    Decimal::ZERO,
                    total_gain_loss,
                    "Form 4797 Part II".to_string(),
                    "Form 4797 Part II (Short-Term Ordinary Loss)".to_string(),
                )
            }
        } else {
            (
                Decimal::ZERO,
                Decimal::ZERO,
                Decimal::ZERO,
                "Form 4797".to_string(),
                "Form 4797 (Break-Even Disposition)".to_string(),
            )
        };

    let mut journal_entry_id = None;
    if req.post_to_ledger
        && (net_proceeds != Decimal::ZERO
            || sale_proceeds != Decimal::ZERO
            || disposal_costs != Decimal::ZERO
            || disposed_cost_basis != Decimal::ZERO
            || disposed_accum_depr != Decimal::ZERO)
    {
        let accum_acct = ensure_role_account(
            ws,
            &req.sign_off,
            AccountRole::ContraAsset,
            accounts::ACCUMULATED_DEPRECIATION,
            "Accumulated Depreciation",
            AccountType::ContraAsset,
            Some("Form 4562 Accumulated Depreciation"),
        )?;
        let (sec1231_acct, sec1245_acct) = if asset.livestock_class == LivestockClass::FeederResale
        {
            ensure_system_books_account(
                ws,
                &req.sign_off,
                FEEDER_LIVESTOCK_SALES_ACCOUNT,
                "Livestock & Produce Bought for Resale",
                AccountType::Revenue,
                AccountRole::Revenue,
                Some("Schedule F Line 1a"),
            )?;
            ensure_system_books_account(
                ws,
                &req.sign_off,
                FEEDER_LIVESTOCK_COGS_ACCOUNT,
                "Cost of Livestock Bought for Resale",
                AccountType::Expense,
                AccountRole::Cogs,
                Some("Schedule F Line 1b"),
            )?;
            (None, None)
        } else {
            let s1231 = ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::Form4797Sec1231,
                small_biz_accounts::FORM_4797_SEC_1231_GAIN_LOSS,
                "Form 4797 Part I — Sec. 1231 Capital Gain / (Loss)",
                AccountType::Revenue,
                Some("Form 4797 Part I"),
            )?;
            let s1245 = ensure_role_account(
                ws,
                &req.sign_off,
                AccountRole::Form4797Sec1245,
                small_biz_accounts::FORM_4797_SEC_1245_RECAPTURE,
                "Form 4797 Part III — Sec. 1245 Ordinary Recapture",
                AccountType::Revenue,
                Some("Form 4797 Part III"),
            )?;
            if total_gain_loss > Decimal::ZERO && total_gain_loss > sec1245 + sec1231 {
                ensure_system_books_account(
                    ws,
                    &req.sign_off,
                    GAIN_ON_ASSET_DISPOSAL_ACCOUNT,
                    "Gain on Disposal of Assets (Form 4797)",
                    AccountType::Revenue,
                    AccountRole::Revenue,
                    Some("Form 4797 Gain"),
                )?;
            }
            if total_gain_loss < Decimal::ZERO {
                ensure_system_books_account(
                    ws,
                    &req.sign_off,
                    LOSS_ON_ASSET_DISPOSAL_ACCOUNT,
                    "Loss on Disposal of Assets (Form 4797)",
                    AccountType::Expense,
                    AccountRole::Expense,
                    Some("Form 4797 Loss"),
                )?;
            }
            (Some(s1231), Some(s1245))
        };

        let catalog = load_accounts_catalog(ws)?;
        let proceeds_acct = require_active_account(&catalog, &req.proceeds_account)?;

        let mut dims = DimensionTags::new()
            .with_tax_line_hint(classification.clone())
            .with_custom("asset_id", &asset.asset_id)
            .with_custom("form_4797_part", &part)
            .with_custom("section_1245_recapture", sec1245.to_string())
            .with_custom("section_1231_gain_loss", sec1231.to_string());
        if let Some(ref ent) = asset.enterprise_tag {
            dims = dims.with_enterprise(ent.clone());
        }

        let mut je_lines = Vec::new();
        if net_proceeds > Decimal::ZERO {
            je_lines.push(
                JournalLine::debit(
                    proceeds_acct.code,
                    net_proceeds,
                    ccy,
                    format!("Disposal proceeds — {} ({})", asset.name, did),
                )
                .with_dimensions(dims.clone()),
            );
        } else if net_proceeds < Decimal::ZERO {
            je_lines.push(
                JournalLine::credit(
                    proceeds_acct.code,
                    -net_proceeds,
                    ccy,
                    format!("Net disposal cost outflow — {} ({})", asset.name, did),
                )
                .with_dimensions(dims.clone()),
            );
        }
        if disposed_accum_depr > Decimal::ZERO {
            je_lines.push(
                JournalLine::debit(
                    accum_acct,
                    disposed_accum_depr,
                    ccy,
                    format!("Clear accumulated depreciation — {}", asset.asset_id),
                )
                .with_dimensions(dims.clone()),
            );
        }
        if disposed_cost_basis > Decimal::ZERO {
            je_lines.push(
                JournalLine::credit(
                    asset.asset_account.clone(),
                    disposed_cost_basis,
                    ccy,
                    format!("Remove cost basis — {}", asset.asset_id),
                )
                .with_dimensions(dims.clone()),
            );
        }
        if asset.livestock_class == LivestockClass::FeederResale {
            let mut rev_dims = dims.clone().with_tax_line_hint("Schedule F Line 1a");
            if let Some(hc) = culled_head_count {
                rev_dims = rev_dims.with_custom("head_count", hc.to_string());
            }
            let cogs_dims = dims.with_tax_line_hint("Schedule F Line 1b");
            if sale_proceeds > Decimal::ZERO {
                je_lines.push(
                    JournalLine::credit(
                        FEEDER_LIVESTOCK_SALES_ACCOUNT,
                        sale_proceeds,
                        ccy,
                        format!(
                            "Schedule F Line 1a feeder/resale livestock sales — {}",
                            asset.name
                        ),
                    )
                    .with_dimensions(rev_dims),
                );
            }
            let basis_and_costs = round_ccy(adjusted_basis + disposal_costs, ccy);
            if basis_and_costs > Decimal::ZERO {
                je_lines.push(
                    JournalLine::debit(
                        FEEDER_LIVESTOCK_COGS_ACCOUNT,
                        basis_and_costs,
                        ccy,
                        format!(
                            "Schedule F Line 1b cost basis of feeder/resale livestock sold — {}",
                            asset.name
                        ),
                    )
                    .with_dimensions(cogs_dims),
                );
            }
        } else if total_gain_loss > Decimal::ZERO {
            if sec1245 > Decimal::ZERO
                && let Some(acct) = sec1245_acct
            {
                je_lines.push(
                    JournalLine::credit(
                        acct,
                        sec1245,
                        ccy,
                        format!("Form 4797 Part III Sec. 1245 Recapture — {}", asset.name),
                    )
                    .with_dimensions(dims.clone()),
                );
            }
            if sec1231 > Decimal::ZERO
                && let Some(acct) = sec1231_acct
            {
                je_lines.push(
                    JournalLine::credit(
                        acct,
                        sec1231,
                        ccy,
                        format!("Form 4797 Part I Sec. 1231 Capital Gain — {}", asset.name),
                    )
                    .with_dimensions(dims.clone()),
                );
            }
            let short_term_rem = round_ccy(total_gain_loss - sec1245 - sec1231, ccy);
            if short_term_rem > Decimal::ZERO {
                je_lines.push(
                    JournalLine::credit(
                        GAIN_ON_ASSET_DISPOSAL_ACCOUNT,
                        short_term_rem,
                        ccy,
                        format!("{classification} — {}", asset.name),
                    )
                    .with_dimensions(dims),
                );
            }
        } else if total_gain_loss < Decimal::ZERO {
            je_lines.push(
                JournalLine::debit(
                    LOSS_ON_ASSET_DISPOSAL_ACCOUNT,
                    -total_gain_loss,
                    ccy,
                    format!("{classification} — {}", asset.name),
                )
                .with_dimensions(dims),
            );
        }

        if !je_lines.is_empty() {
            let entry = JournalEntry {
                id: format!("FA-DISP-{did}"),
                company: ws.company().clone(),
                posting_date: req.disposal_date,
                document_date: req.disposal_date,
                period: FiscalPeriod::from_date(req.disposal_date),
                reference: format!("FA-DISP:{}:{}", asset.asset_id, did),
                source_event_id: None,
                reverses_entry_id: None,
                lines: je_lines,
                posted_by: actor.id.clone(),
            };
            let engine = build_finance_engine(ws)?;
            let posted = engine.post_journal(ws.store(), &actor, entry)?;
            journal_entry_id = Some(posted.entry.id);
        }
    }

    let record = AssetDisposalRecord {
        disposal_id: did.to_string(),
        asset_id: asset.asset_id.clone(),
        asset_name: asset.name.clone(),
        livestock_class: asset.livestock_class,
        in_service_date: asset.in_service_date,
        disposal_date: req.disposal_date,
        holding_months,
        is_long_term_1231,
        cost_basis: disposed_cost_basis,
        accumulated_depreciation: disposed_accum_depr,
        adjusted_basis,
        sale_proceeds,
        disposal_costs,
        net_proceeds,
        total_gain_loss,
        section_1245_recapture: sec1245,
        section_1231_gain_loss: sec1231,
        ordinary_gain_loss: ordinary,
        form_4797_part: part,
        form_classification: classification,
        culled_head_count,
        is_partial_disposal: is_partial,
        disposal_year_depreciation_posted: disposal_year_depr_posted,
        journal_entry_id,
        notes: req.notes.trim().to_string(),
    };

    let ev = EventEnvelope::new(
        ws.company().clone(),
        None,
        &actor.id,
        BOOKS_WRITER_ID,
        "books_fixed_asset",
        &asset.asset_id,
        "books.fixed_asset_disposed",
        serde_json::to_value(&record)?,
    )
    .with_occurred_at(date_to_utc(req.disposal_date));
    ws.store().append(&[ev])?;

    if let Ok(updated) = list_fixed_assets(ws) {
        if let Some(a) = updated.into_iter().find(|x| x.asset_id == asset.asset_id) {
            sync_fixed_asset_to_master(ws, &a);
        }
    }
    Ok(record)
}

/// Lists all registered fixed assets and livestock basis lots with live depreciation & disposal state.
pub fn list_fixed_assets(ws: &BooksWorkspace) -> ErpResult<Vec<FixedAsset>> {
    let mut reg_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_fixed_asset".to_string()),
        ..Default::default()
    })?;
    reg_events.sort_by_key(|ev| ev.seq);

    let mut map: BTreeMap<String, FixedAsset> = BTreeMap::new();
    let mut full_disposals: BTreeMap<String, AssetDisposalRecord> = BTreeMap::new();
    let mut partial_disposals: BTreeMap<String, Vec<AssetDisposalRecord>> = BTreeMap::new();
    for ev in reg_events {
        match ev.event_type.as_str() {
            "books.fixed_asset_registered" => {
                let p: FixedAssetRegisteredPayload = serde_json::from_value(ev.payload)?;
                map.insert(
                    p.asset_id.clone(),
                    FixedAsset {
                        asset_id: p.asset_id,
                        name: p.name,
                        category: p.category,
                        in_service_date: p.in_service_date,
                        acquisition_date: p.acquisition_date,
                        cost_basis: p.cost_basis,
                        salvage_value: p.salvage_value,
                        method: p.method,
                        useful_life_months: p.useful_life_months,
                        section_179_election: p.section_179_election,
                        section_179_carryforward: p
                            .opening_section_179_carryforward
                            .unwrap_or(Decimal::ZERO),
                        bonus_depreciation_elected: p.bonus_depreciation_elected,
                        bonus_depreciation_rate_override: p.bonus_depreciation_rate_override,
                        tax_regime: p.tax_regime,
                        is_real_property: p.is_real_property,
                        head_count: p.head_count,
                        remaining_head_count: p.head_count,
                        livestock_class: p.livestock_class,
                        asset_account: p.asset_account,
                        enterprise_tag: p.enterprise_tag,
                        serial_or_vin: p.serial_or_vin,
                        notes: p.notes,
                        accumulated_depreciation: p
                            .opening_accumulated_depreciation
                            .unwrap_or(Decimal::ZERO),
                        opening_accumulated_depreciation: p.opening_accumulated_depreciation,
                        opening_depreciated_through_year: p.opening_depreciated_through_year,
                        net_book_value: (p.cost_basis
                            - p.opening_accumulated_depreciation.unwrap_or(Decimal::ZERO))
                        .max(Decimal::ZERO),
                        depreciated_tax_years: vec![],
                        status: "active".to_string(),
                        acquisition_journal_id: p.acquisition_journal_id,
                        disposal: None,
                        partial_disposals: vec![],
                    },
                );
            }
            "books.fixed_asset_disposed" => {
                let d: AssetDisposalRecord = serde_json::from_value(ev.payload)?;
                if d.is_partial_disposal {
                    partial_disposals
                        .entry(d.asset_id.clone())
                        .or_default()
                        .push(d);
                } else {
                    full_disposals.insert(d.asset_id.clone(), d);
                }
            }
            _ => {}
        }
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

    let mut depr_runs: Vec<(i32, Option<u64>, DepreciationRunResult)> = ws
        .store()
        .query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("books_depreciation_run".to_string()),
            event_type: Some("books.depreciation_posted".to_string()),
            ..Default::default()
        })?
        .into_iter()
        .map(|ev| {
            let run: DepreciationRunResult = serde_json::from_value(ev.payload)?;
            Ok((run.tax_year, ev.seq, run))
        })
        .collect::<ErpResult<Vec<_>>>()?
        .into_iter()
        .filter(|(_, _, run)| {
            run.journal_entry_id
                .as_deref()
                .is_none_or(|je_id| !reversed_je_ids.contains(je_id))
        })
        .collect();
    depr_runs.sort_by_key(|(yr, seq, _)| (*yr, *seq));

    for (_, _, run) in depr_runs {
        for line in run.lines {
            if let Some(asset) = map.get_mut(&line.asset_id) {
                asset.accumulated_depreciation += line.total_depreciation;
                asset.section_179_carryforward = line.section_179_carryforward;
                if !asset.depreciated_tax_years.contains(&run.tax_year) {
                    asset.depreciated_tax_years.push(run.tax_year);
                }
            }
        }
    }

    let ccy = ws.currency();
    for asset in map.values_mut() {
        asset.depreciated_tax_years.sort();
        if let Some(partials) = partial_disposals.remove(&asset.asset_id) {
            for p in &partials {
                asset.cost_basis = round_ccy((asset.cost_basis - p.cost_basis).max(Decimal::ZERO), ccy);
                asset.accumulated_depreciation = round_ccy(
                    (asset.accumulated_depreciation - p.accumulated_depreciation).max(Decimal::ZERO),
                    ccy,
                );
                if let (Some(rem), Some(culled)) = (asset.remaining_head_count, p.culled_head_count) {
                    asset.remaining_head_count = Some(rem.saturating_sub(culled));
                }
            }
            asset.partial_disposals = partials;
        }
        if let Some(d) = full_disposals.remove(&asset.asset_id) {
            asset.status = "disposed".to_string();
            asset.net_book_value = Decimal::ZERO;
            asset.section_179_carryforward = Decimal::ZERO;
            if asset.remaining_head_count.is_some() {
                asset.remaining_head_count = Some(0);
            }
            asset.disposal = Some(d);
        } else {
            asset.net_book_value =
                round_ccy((asset.cost_basis - asset.accumulated_depreciation).max(Decimal::ZERO), ccy);
        }
    }

    Ok(map.into_values().collect())
}

/// Builds a full annual fixed asset, Form 4562 depreciation, and Form 4797 disposition schedule
/// for `tax_year`.
pub fn fixed_asset_schedule(ws: &BooksWorkspace, tax_year: i32) -> ErpResult<FixedAssetSchedule> {
    let assets = list_fixed_assets(ws)?;

    // Collect posted depreciation per `(asset_id, year)` and prior § 179 history.
    let mut posted_by_asset_year: BTreeMap<(String, i32), Decimal> = BTreeMap::new();
    let mut prior_179_by_asset: BTreeMap<String, Vec<PriorDeprLine>> = BTreeMap::new();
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

    let mut depr_runs: Vec<(i32, Option<u64>, DepreciationRunResult)> = ws
        .store()
        .query(&EventFilter {
            company: Some(ws.company().clone()),
            aggregate_type: Some("books_depreciation_run".to_string()),
            event_type: Some("books.depreciation_posted".to_string()),
            ..Default::default()
        })?
        .into_iter()
        .map(|ev| {
            let run: DepreciationRunResult = serde_json::from_value(ev.payload)?;
            Ok((run.tax_year, ev.seq, run))
        })
        .collect::<ErpResult<Vec<_>>>()?
        .into_iter()
        .filter(|(_, _, run)| {
            run.journal_entry_id
                .as_deref()
                .is_none_or(|je_id| !reversed_je_ids.contains(je_id))
        })
        .collect();
    depr_runs.sort_by_key(|(yr, seq, _)| (*yr, *seq));
    for (_, _, run) in depr_runs {
        for line in run.lines {
            *posted_by_asset_year
                .entry((line.asset_id.clone(), run.tax_year))
                .or_insert(Decimal::ZERO) += line.total_depreciation;
            if run.tax_year < tax_year {
                prior_179_by_asset
                    .entry(line.asset_id)
                    .or_default()
                    .push(PriorDeprLine {
                        section_179_amount: line.section_179_amount,
                        section_179_carryforward: line.section_179_carryforward,
                        run_cost_basis: line.ending_accumulated_depreciation
                            + line.ending_adjusted_basis,
                    });
            }
        }
    }

    let mut mq_by_year: BTreeMap<i32, bool> = BTreeMap::new();
    for asset in &assets {
        let yr = asset.in_service_date.year();
        mq_by_year
            .entry(yr)
            .or_insert_with(|| is_mid_quarter_convention_triggered(&assets, yr));
    }

    let ccy = ws.currency();
    let mut rows = Vec::new();
    let mut form_4797_disposals = Vec::new();
    let mut total_cost = Decimal::ZERO;
    let mut total_cy_depr = Decimal::ZERO;
    let mut total_accum = Decimal::ZERO;
    let mut total_nbv = Decimal::ZERO;
    let mut total_1245 = Decimal::ZERO;
    let mut total_1231 = Decimal::ZERO;
    let mut total_ord = Decimal::ZERO;

    for asset in assets {
        if asset.in_service_date.year() > tax_year {
            continue;
        }
        let disp_date = asset.disposal.as_ref().map(|d| d.disposal_date);
        let disp_year = disp_date.map(|d| d.year());
        if disp_year.is_some_and(|dy| dy < tax_year) {
            continue;
        }

        let original_cost = norm_ccy(original_cost_basis(&asset), ccy);
        let as_of_cost = norm_ccy(cost_basis_as_of_year(&asset, tax_year), ccy);
        let cleared_accum_before_year: Decimal = asset
            .partial_disposals
            .iter()
            .filter(|p| p.disposal_date.year() < tax_year)
            .map(|p| p.accumulated_depreciation)
            .sum();
        let cleared_accum_in_year: Decimal = asset
            .partial_disposals
            .iter()
            .filter(|p| p.disposal_date.year() == tax_year)
            .map(|p| p.accumulated_depreciation)
            .sum();

        let posted_before_year: Decimal = posted_by_asset_year
            .iter()
            .filter(|((aid, yr), _)| aid == &asset.asset_id && *yr < tax_year)
            .map(|(_, amt)| *amt)
            .sum();
        let beg_accum = norm_ccy(
            (posted_before_year - cleared_accum_before_year).max(Decimal::ZERO),
            ccy,
        );

        let (cy_depr, cy_posted) = match posted_by_asset_year.get(&(asset.asset_id.clone(), tax_year))
        {
            Some(posted_amt) => (*posted_amt, true),
            None => {
                let use_mq = mq_by_year
                    .get(&asset.in_service_date.year())
                    .copied()
                    .unwrap_or(false);
                let mut as_of_asset = asset.clone();
                as_of_asset.cost_basis = as_of_cost;
                as_of_asset.section_179_election = scale_basis_pro_rata(
                    asset.section_179_election,
                    as_of_cost,
                    original_cost,
                    ccy,
                );
                let prior_accum_for_cap =
                    norm_ccy((beg_accum - cleared_accum_in_year).max(Decimal::ZERO), ccy);
                let prior_lines = prior_179_by_asset.get(&asset.asset_id);
                let (allowed_override, elected_basis) = if tax_year > asset.in_service_date.year() {
                    if let Some(lines) = prior_lines.filter(|l| !l.is_empty()) {
                        let (scaled_elected, scaled_cf) =
                            scaled_prior_sec179_state(lines, as_of_cost, original_cost, ccy);
                        (
                            (scaled_cf > Decimal::ZERO).then_some(scaled_cf),
                            Some(scaled_elected),
                        )
                    } else {
                        (None, Some(as_of_asset.section_179_election))
                    }
                } else {
                    (None, None)
                };
                let (s179, bonus, reg, _, _) = compute_asset_year_depreciation_with_carryforward(
                    &as_of_asset,
                    tax_year,
                    prior_accum_for_cap,
                    disp_date,
                    use_mq,
                    allowed_override,
                    elected_basis,
                    Decimal::ZERO,
                    None,
                    ccy,
                );
                (round_ccy(s179 + bonus + reg, ccy), false)
            }
        };

        let end_accum = norm_ccy(
            (beg_accum + cy_depr - cleared_accum_in_year).max(Decimal::ZERO),
            ccy,
        );
        let adj_basis = norm_ccy((as_of_cost - end_accum).max(Decimal::ZERO), ccy);
        let disposed_this_year = disp_year == Some(tax_year);

        for pd in &asset.partial_disposals {
            if pd.disposal_date.year() == tax_year {
                total_1245 += pd.section_1245_recapture;
                total_1231 += pd.section_1231_gain_loss;
                total_ord += pd.ordinary_gain_loss;
                form_4797_disposals.push(pd.clone());
            }
        }
        if let Some(d) = asset.disposal.clone()
            && disposed_this_year
        {
            total_1245 += d.section_1245_recapture;
            total_1231 += d.section_1231_gain_loss;
            total_ord += d.ordinary_gain_loss;
            form_4797_disposals.push(d);
        }

        if !disposed_this_year {
            total_cost += as_of_cost;
            total_accum += end_accum;
            total_nbv += adj_basis;
        }
        total_cy_depr += cy_depr;

        rows.push(FixedAssetScheduleRow {
            asset_id: asset.asset_id,
            name: asset.name,
            category: asset.category,
            in_service_date: asset.in_service_date,
            method: asset.method,
            livestock_class: asset.livestock_class,
            enterprise_tag: asset.enterprise_tag,
            cost_basis: as_of_cost,
            salvage_value: norm_ccy(asset.salvage_value, ccy),
            beginning_accumulated_depreciation: beg_accum,
            current_year_depreciation: norm_ccy(cy_depr, ccy),
            current_year_posted: cy_posted,
            ending_accumulated_depreciation: end_accum,
            adjusted_tax_basis: if disposed_this_year {
                norm_ccy(Decimal::ZERO, ccy)
            } else {
                adj_basis
            },
            status: if disposed_this_year {
                "disposed".to_string()
            } else {
                "active".to_string()
            },
        });
    }

    Ok(FixedAssetSchedule {
        tax_year,
        rows,
        form_4797_disposals,
        total_cost_basis: norm_ccy(total_cost, ccy),
        total_current_year_depreciation: norm_ccy(total_cy_depr, ccy),
        total_accumulated_depreciation: norm_ccy(total_accum, ccy),
        total_net_book_value: norm_ccy(total_nbv, ccy),
        total_section_1245_recapture: norm_ccy(total_1245, ccy),
        total_section_1231_gain_loss: norm_ccy(total_1231, ccy),
        total_ordinary_gain_loss: norm_ccy(total_ord, ccy),
        statutory_options: Some(StatutoryDepreciationOptions::for_year(tax_year)),
    })
}

/// Resynchronizes the master-store fixed asset cache after reversing a depreciation journal.
pub(crate) fn resync_fixed_assets_by_journal_entry(
    ws: &BooksWorkspace,
    entry_id: &str,
) -> ErpResult<()> {
    let runs = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_depreciation_run".to_string()),
        event_type: Some("books.depreciation_posted".to_string()),
        ..Default::default()
    })?;
    let mut touched: BTreeSet<String> = BTreeSet::new();
    for ev in runs {
        if let Ok(run) = serde_json::from_value::<DepreciationRunResult>(ev.payload)
            && run.journal_entry_id.as_deref() == Some(entry_id)
        {
            for line in run.lines {
                touched.insert(line.asset_id);
            }
        }
    }
    if touched.is_empty() {
        return Ok(());
    }
    for asset in list_fixed_assets(ws)? {
        if touched.contains(&asset.asset_id) {
            sync_fixed_asset_to_master(ws, &asset);
        }
    }
    Ok(())
}

/// Verifies that the fixed-asset register's posted depreciation agrees with the general ledger's
/// accumulated depreciation postings (including reversed depreciation journals).
pub(crate) fn verify_depreciation_register_parity(ws: &BooksWorkspace) -> ErpResult<Vec<String>> {
    let assets = list_fixed_assets(ws)?;
    if assets.is_empty() {
        return Ok(Vec::new());
    }
    let raw_events = ws.store().query(&EventFilter {
        company: Some(ws.company().clone()),
        aggregate_type: Some("books_depreciation_run".to_string()),
        event_type: Some("books.depreciation_posted".to_string()),
        ..Default::default()
    })?;
    let mut runs: Vec<DepreciationRunResult> = Vec::new();
    let mut malformed_issues: Vec<String> = Vec::new();
    for ev in raw_events {
        match serde_json::from_value::<DepreciationRunResult>(ev.payload) {
            Ok(run) => runs.push(run),
            Err(err) => malformed_issues.push(format!(
                "Malformed books.depreciation_posted event '{}' (aggregate '{}'): {err}",
                ev.id, ev.aggregate_id
            )),
        }
    }
    if runs.is_empty() {
        return Ok(malformed_issues);
    }

    let ccy = ws.currency();
    let run_je_ids: BTreeSet<String> = runs
        .iter()
        .filter_map(|r| r.journal_entry_id.clone())
        .collect();
    let accum_acct = resolve_account_by_role(
        ws,
        AccountRole::ContraAsset,
        accounts::ACCUMULATED_DEPRECIATION,
    )
    .unwrap_or_else(|_| AccountCode::new(accounts::ACCUMULATED_DEPRECIATION));
    let engine = build_finance_engine(ws)?;
    let journals = engine.load_journal_entries(ws.store(), ws.company())?;
    let mut posted_ids: BTreeSet<String> = BTreeSet::new();
    let mut reversed_ids: BTreeSet<String> = BTreeSet::new();
    let mut gl_depr_net = Decimal::ZERO;
    for je in &journals {
        if let Some(ref orig) = je.reverses_entry_id {
            reversed_ids.insert(orig.clone());
            if run_je_ids.contains(orig) {
                for line in &je.lines {
                    if line.account == accum_acct {
                        gl_depr_net += line.functional_credit - line.functional_debit;
                    }
                }
            }
        } else {
            posted_ids.insert(je.id.clone());
            if run_je_ids.contains(&je.id) {
                for line in &je.lines {
                    if line.account == accum_acct {
                        gl_depr_net += line.functional_credit - line.functional_debit;
                    }
                }
            }
        }
    }

    let mut issues = malformed_issues;
    let mut active_runs_total = Decimal::ZERO;
    for run in &runs {
        if let Some(ref je_id) = run.journal_entry_id {
            if !posted_ids.contains(je_id) {
                issues.push(format!(
                    "Depreciation run '{}' references missing journal entry '{}'",
                    run.run_id, je_id
                ));
                continue;
            }
            if reversed_ids.contains(je_id) {
                continue;
            }
        }
        active_runs_total += run.total_depreciation;
    }

    // Reconcile each asset's current accumulated depreciation + disposal removals - opening balance
    // against the net GL depreciation posted to accumulated depreciation.
    let mut register_posted_total = Decimal::ZERO;
    for asset in &assets {
        let opening = asset
            .opening_accumulated_depreciation
            .unwrap_or(Decimal::ZERO);
        let partial_removed: Decimal = asset
            .partial_disposals
            .iter()
            .map(|p| p.accumulated_depreciation)
            .sum();
        register_posted_total += asset.accumulated_depreciation + partial_removed - opening;
    }

    let gl_depr_net = norm_ccy(gl_depr_net, ccy);
    let active_runs_total = norm_ccy(active_runs_total, ccy);
    let register_posted_total = norm_ccy(register_posted_total, ccy);
    let tol = Decimal::new(1, 2);
    if (register_posted_total - gl_depr_net).abs() > tol
        || (active_runs_total - gl_depr_net).abs() > tol
    {
        issues.push(format!(
            "Fixed-asset register accumulated depreciation ({register_posted_total}, active runs {active_runs_total}) differs from GL depreciation postings ({gl_depr_net})"
        ));
    }
    Ok(issues)
}

