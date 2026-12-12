//! 3D-Pick-to-Spare-Parts resolution engine (`resolve_spare_from_3d_pick`) producing
//! ECO-resolved spare-parts quotes (`SPARE_PARTS_REVENUE` `4200`), canonical `TaxInvoice`s,
//! balanced Universal Journal entries, and persisted 20-year field service history.

use std::collections::BTreeMap;

use chrono::{Days, NaiveDate, NaiveTime};
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, Actor, Authorizer, CompanyCode, Currency, CustomerId, ErpError, ErpResult,
    EventEnvelope, EventStore, FiscalPeriod, FxTable, InvoiceKind, JournalEntry, JournalLine,
    Money, PartId, PartyTaxInfo, Permission, Role, SerialNo, TaxInvoice, TaxInvoiceLine, Unit,
    accounts,
};

use crate::asset::{AsBuiltComponent, InstalledAsset, ServiceAction, ServiceRecord};
use crate::supersession::{RequiredAdapterKit, SupersessionMap, SupersessionRule};

/// Buyable spare-part pricing entry in a [`SpareCatalog`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpareCatalogPrice {
    pub part_id: PartId,
    pub description: String,
    pub unit: Unit,
    pub unit_price: Money,
    pub lead_days: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commodity_code: Option<String>,
    pub buyable: bool,
}

impl SpareCatalogPrice {
    pub fn new(
        part_id: impl Into<PartId>,
        description: impl Into<String>,
        unit: Unit,
        unit_price: Money,
        lead_days: u32,
    ) -> Self {
        Self {
            part_id: part_id.into(),
            description: description.into(),
            unit,
            unit_price,
            lead_days,
            commodity_code: None,
            buyable: true,
        }
    }

    pub fn with_commodity_code(mut self, code: impl Into<String>) -> Self {
        self.commodity_code = Some(code.into());
        self
    }

    pub fn with_buyable(mut self, buyable: bool) -> Self {
        self.buyable = buyable;
        self
    }
}

/// Active spare-parts catalog mapping current buyable part IDs to prices and lead times.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpareCatalog {
    pub prices: BTreeMap<PartId, SpareCatalogPrice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_table: Option<FxTable>,
}

impl SpareCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_fx_table(mut self, fx_table: FxTable) -> Self {
        self.fx_table = Some(fx_table);
        self
    }

    pub fn insert(&mut self, entry: SpareCatalogPrice) {
        self.prices.insert(entry.part_id.clone(), entry);
    }

    pub fn get(&self, part_id: &PartId) -> Option<&SpareCatalogPrice> {
        self.prices.get(part_id)
    }
}

/// Role of a line item on a [`SparePartsQuote`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpareLineRole {
    ReplacementPart,
    RequiredAdapterKit,
}

/// Priced line item on a spare-parts quote (`SPARE_PARTS_REVENUE` `4200`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpareQuoteLine {
    pub line_no: u32,
    pub part_id: PartId,
    pub description: String,
    pub role: SpareLineRole,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: Unit,
    pub unit_price: Money,
    pub extended_price: Money,
    pub lead_days: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commodity_code: Option<String>,
    pub revenue_account: AccountCode,
}

/// ECO-resolved spare-parts quote generated directly from a 3D solid pick on an [`InstalledAsset`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SparePartsQuote {
    pub quote_id: String,
    pub asset_id: String,
    pub asset_serial_no: SerialNo,
    pub customer_id: CustomerId,
    pub company: CompanyCode,
    pub quote_date: NaiveDate,
    pub valid_until: NaiveDate,
    pub currency: Currency,
    pub under_warranty: bool,
    /// Canonical spare parts revenue account (`4200` `SPARE_PARTS_REVENUE`).
    pub revenue_account: AccountCode,
    pub lines: Vec<SpareQuoteLine>,
    pub subtotal: Money,
    pub max_lead_days: u32,
}

impl SparePartsQuote {
    /// Builds a canonical [`TaxInvoice`] from this spare-parts quote for downstream compliance & AR.
    #[allow(clippy::too_many_arguments)]
    pub fn to_tax_invoice(
        &self,
        invoice_id: impl Into<String>,
        series: impl Into<String>,
        folio: impl Into<String>,
        invoice_date: NaiveDate,
        due_date: NaiveDate,
        seller: PartyTaxInfo,
        buyer: PartyTaxInfo,
        payment_terms: impl Into<String>,
        payment_method: impl Into<String>,
        payment_form: impl Into<String>,
        tax_category: impl Into<String>,
        tax_rate: Decimal,
        fx_rate_to_functional: Decimal,
    ) -> ErpResult<TaxInvoice> {
        if tax_rate < Decimal::ZERO {
            return Err(ErpError::Validation("tax_rate cannot be negative".into()));
        }
        if fx_rate_to_functional <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "fx_rate_to_functional must be positive".into(),
            ));
        }

        let tax_cat = tax_category.into();
        let mut inv_lines = Vec::with_capacity(self.lines.len());
        let mut subtotal = Decimal::ZERO;
        let mut tax_total = Decimal::ZERO;

        for l in &self.lines {
            let line_sub = l.extended_price.amount;
            let line_tax = (line_sub * tax_rate).round_dp_with_strategy(
                self.currency.minor_units(),
                RoundingStrategy::MidpointNearestEven,
            );
            subtotal += line_sub;
            tax_total += line_tax;
            inv_lines.push(TaxInvoiceLine {
                line_no: l.line_no,
                part_id: l.part_id.clone(),
                description: l.description.clone(),
                quantity: l.quantity,
                unit: l.unit,
                unit_price: l.unit_price.amount,
                line_total: line_sub,
                commodity_code: l.commodity_code.clone(),
                tax_category: tax_cat.clone(),
                tax_rate,
                tax_amount: line_tax,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            });
        }

        let issue_dt = invoice_date
            .and_time(NaiveTime::from_hms_opt(12, 0, 0).expect("valid noon"))
            .and_utc();

        Ok(TaxInvoice {
            invoice_id: invoice_id.into(),
            company: self.company.clone(),
            series: series.into(),
            folio: folio.into(),
            kind: InvoiceKind::Standard,
            issue_datetime: issue_dt,
            due_date,
            currency: self.currency,
            fx_rate_to_functional,
            seller,
            buyer,
            payment_terms: payment_terms.into(),
            payment_method: payment_method.into(),
            payment_form: payment_form.into(),
            buyer_reference: None,
            export_code: None,
            lines: inv_lines,
            subtotal,
            tax_total,
            withholding_total: Decimal::ZERO,
            grand_total: subtotal + tax_total,
            reference_po: None,
            reference_so: Some(self.quote_id.clone()),
            wbs_id: None,
            partner_company: None,
        })
    }

    /// Builds a balanced Universal Journal entry (`DR AR 1200 / CR SPARE_PARTS_REVENUE 4200`
    /// + `CR TAX_PAYABLE 2200` if taxed) ready for posting into `bomcad-finance`.
    pub fn build_revenue_journal_entry(
        &self,
        entry_id: impl Into<String>,
        posting_date: NaiveDate,
        tax_amount: Decimal,
        functional_currency: Currency,
        fx_rate_to_functional: Decimal,
        posted_by: impl Into<String>,
    ) -> ErpResult<JournalEntry> {
        if tax_amount < Decimal::ZERO {
            return Err(ErpError::Validation("tax_amount cannot be negative".into()));
        }
        if fx_rate_to_functional <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "fx_rate_to_functional must be positive".into(),
            ));
        }
        let grand = self.subtotal.amount + tax_amount;
        let rev_line = JournalLine::credit(
            accounts::SPARE_PARTS_REVENUE,
            self.subtotal.amount,
            self.currency,
            format!(
                "Spare parts revenue 4200 for asset {} ({})",
                self.asset_serial_no, self.quote_id
            ),
        )
        .with_functional(functional_currency, fx_rate_to_functional);

        let tax_line = if tax_amount > Decimal::ZERO {
            Some(
                JournalLine::credit(
                    accounts::TAX_PAYABLE,
                    tax_amount,
                    self.currency,
                    format!("Output tax on spare parts quote {}", self.quote_id),
                )
                .with_functional(functional_currency, fx_rate_to_functional),
            )
        } else {
            None
        };

        // Derive functional AR debit from the exact sum of rounded functional credit lines so
        // multi-currency FX rounding always satisfies `validate_balanced()`.
        let fn_ar_debit = rev_line.functional_credit
            + tax_line
                .as_ref()
                .map_or(Decimal::ZERO, |t| t.functional_credit);
        let mut ar_line = JournalLine::debit(
            accounts::ACCOUNTS_RECEIVABLE,
            grand,
            self.currency,
            format!(
                "Spare parts AR for asset {} ({})",
                self.asset_serial_no, self.quote_id
            ),
        );
        ar_line.functional_currency = functional_currency;
        ar_line.functional_debit = fn_ar_debit;
        ar_line.functional_credit = Decimal::ZERO;

        let mut lines = vec![ar_line, rev_line];
        if let Some(tl) = tax_line {
            lines.push(tl);
        }
        let entry = JournalEntry {
            id: entry_id.into(),
            company: self.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: self.quote_id.clone(),
            source_event_id: None,
            reverses_entry_id: None,
            lines,
            posted_by: posted_by.into(),
        };
        entry.validate_balanced()?;
        Ok(entry)
    }
}

/// Complete output of [`resolve_spare_from_3d_pick`] / [`preview_spare_from_3d_pick`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SparePickResolution {
    pub picked_input: String,
    pub matched_component: AsBuiltComponent,
    pub as_built_part: PartId,
    pub resolved_part: PartId,
    pub supersession_chain: Vec<SupersessionRule>,
    pub required_adapter_kits: Vec<RequiredAdapterKit>,
    pub compatibility_summary: String,
    pub compatibility_notes: Vec<String>,
    pub requires_engineering_review: bool,
    pub asset_age_days: i64,
    pub under_warranty: bool,
    pub quote: SparePartsQuote,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_event: Option<EventEnvelope>,
}

/// Pure preview variant of [`resolve_spare_from_3d_pick`] that performs 3D-pick mapping,
/// multi-hop ECO supersession resolution, and spare-parts quoting without mutating `asset`
/// or writing to `EventStore`.
pub fn preview_spare_from_3d_pick(
    asset: &InstalledAsset,
    picked_solid_or_part: &str,
    supersessions: &SupersessionMap,
    catalog_prices: &SpareCatalog,
    as_of: NaiveDate,
    fx_table: Option<&FxTable>,
) -> ErpResult<SparePickResolution> {
    let matches = asset.find_components(picked_solid_or_part);
    if matches.is_empty() {
        return Err(ErpError::NotFound(format!(
            "3D pick '{}' did not match any component in as-built BOM of asset '{}' (commit {})",
            picked_solid_or_part, asset.serial_no, asset.git_commit
        )));
    }
    if matches.len() > 1 {
        let nodes: Vec<&str> = matches.iter().map(|c| c.node_id.as_str()).collect();
        return Err(ErpError::Validation(format!(
            "3D pick '{}' matched multiple as-built components on '{}': {} — pass a specific solid or node path",
            picked_solid_or_part,
            asset.serial_no,
            nodes.join(", ")
        )));
    }
    let comp = matches[0].clone();
    let as_built_part = comp.part_id.clone();

    let chain = supersessions.resolve_chain(&as_built_part, Some(as_of))?;
    let resolved_part = chain.current_part.clone();

    let main_entry = catalog_prices.get(&resolved_part).ok_or_else(|| {
        ErpError::NotFound(format!(
            "resolved spare part '{}' (from as-built '{}') not found in spare-parts catalog",
            resolved_part, as_built_part
        ))
    })?;
    if !main_entry.buyable {
        return Err(ErpError::Validation(format!(
            "resolved spare part '{}' is marked non-buyable in spare-parts catalog",
            resolved_part
        )));
    }

    let quote_ccy = main_entry.unit_price.currency;
    let rep_qty = comp.qty.value;
    let rep_ext_amt = rep_qty
        .checked_mul(main_entry.unit_price.amount)
        .ok_or_else(|| {
            ErpError::Validation(format!(
                "extended price overflow for part '{}' (qty={} * unit_price={})",
                resolved_part, rep_qty, main_entry.unit_price.amount
            ))
        })?;
    let rep_ext = Money::new(rep_ext_amt, quote_ccy).rounded();

    let mut lines = vec![SpareQuoteLine {
        line_no: 1,
        part_id: resolved_part.clone(),
        description: main_entry.description.clone(),
        role: SpareLineRole::ReplacementPart,
        quantity: rep_qty,
        unit: main_entry.unit,
        unit_price: main_entry.unit_price.rounded(),
        extended_price: rep_ext,
        lead_days: main_entry.lead_days,
        commodity_code: main_entry.commodity_code.clone(),
        revenue_account: AccountCode::from(accounts::SPARE_PARTS_REVENUE),
    }];

    let mut subtotal = rep_ext;
    let mut max_lead_days = main_entry.lead_days;

    for (idx, kit) in chain.required_adapter_kits.iter().enumerate() {
        let kit_entry = catalog_prices.get(&kit.resolved_kit_part).ok_or_else(|| {
            ErpError::NotFound(format!(
                "required adapter kit '{}' (from ECO {}) not found in spare-parts catalog",
                kit.resolved_kit_part, kit.triggered_by_eco
            ))
        })?;
        if !kit_entry.buyable {
            return Err(ErpError::Validation(format!(
                "required adapter kit '{}' is marked non-buyable",
                kit.resolved_kit_part
            )));
        }

        let kit_unit_price = if kit_entry.unit_price.currency == quote_ccy {
            kit_entry.unit_price.rounded()
        } else {
            let fx = fx_table
                .or(catalog_prices.fx_table.as_ref())
                .ok_or_else(|| ErpError::MissingFxRate {
                    from: kit_entry.unit_price.currency,
                    to: quote_ccy,
                    as_of: as_of.to_string(),
                })?;
            fx.convert(kit_entry.unit_price, quote_ccy, as_of)?
        };
        let kit_ext_amt = rep_qty
            .checked_mul(kit_unit_price.amount)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "extended price overflow for adapter kit '{}' (qty={} * unit_price={})",
                    kit.resolved_kit_part, rep_qty, kit_unit_price.amount
                ))
            })?;
        let kit_ext = Money::new(kit_ext_amt, quote_ccy).rounded();
        subtotal = subtotal.checked_add(kit_ext)?;
        max_lead_days = max_lead_days.max(kit_entry.lead_days);

        lines.push(SpareQuoteLine {
            line_no: (idx as u32) + 2,
            part_id: kit.resolved_kit_part.clone(),
            description: kit_entry.description.clone(),
            role: SpareLineRole::RequiredAdapterKit,
            quantity: rep_qty,
            unit: kit_entry.unit,
            unit_price: kit_unit_price,
            extended_price: kit_ext,
            lead_days: kit_entry.lead_days,
            commodity_code: kit_entry.commodity_code.clone(),
            revenue_account: AccountCode::from(accounts::SPARE_PARTS_REVENUE),
        });
    }

    let asset_age_days = asset.age_days(as_of);
    let under_warranty = asset.is_under_warranty(as_of);

    let mut compatibility_notes = Vec::new();
    if let Some(orig) = &comp.originally_shipped_part_id {
        compatibility_notes.push(format!(
            "Slot '{}' originally shipped with '{}' and was previously retrofitted to '{}'.",
            comp.node_id, orig, comp.part_id
        ));
    }
    compatibility_notes.extend(chain.compatibility_notes);
    if !chain.required_adapter_kits.is_empty() {
        let kits: Vec<&str> = chain
            .required_adapter_kits
            .iter()
            .map(|k| k.resolved_kit_part.as_str())
            .collect();
        compatibility_notes.push(format!(
            "Retrofit kit(s) automatically added to quote: {}.",
            kits.join(", ")
        ));
    }

    let compatibility_summary = if chain.requires_engineering_review {
        format!(
            "ENGINEERING REVIEW REQUIRED: {} cannot auto-substitute past ECO {}; current partial chain ends at {}.",
            as_built_part,
            chain
                .blocked_by_rule
                .as_ref()
                .map(|r| r.eco_id.as_str())
                .unwrap_or("unknown"),
            resolved_part
        )
    } else if chain.hops.is_empty() {
        format!("Direct match: {} is still active and buyable.", resolved_part)
    } else if chain.required_adapter_kits.is_empty() {
        format!(
            "Drop-in replacement across {} ECO hop(s): {} -> {}.",
            chain.hops.len(),
            as_built_part,
            resolved_part
        )
    } else {
        let kits: Vec<&str> = chain
            .required_adapter_kits
            .iter()
            .map(|k| k.resolved_kit_part.as_str())
            .collect();
        format!(
            "Superseded across {} ECO hop(s): {} -> {} with required adapter kit(s) [{}].",
            chain.hops.len(),
            as_built_part,
            resolved_part,
            kits.join(", ")
        )
    };

    let quote_id = format!(
        "SQ-{}-{}-{}",
        asset.serial_no,
        as_of.format("%Y%m%d"),
        asset.service_history.len() + 1
    );

    let valid_until = as_of.checked_add_days(Days::new(30)).ok_or_else(|| {
        ErpError::Validation(format!(
            "quote validity date overflow: as_of {} + 30 days exceeds NaiveDate range",
            as_of
        ))
    })?;

    let quote = SparePartsQuote {
        quote_id,
        asset_id: asset.asset_id.clone(),
        asset_serial_no: asset.serial_no.clone(),
        customer_id: asset.customer_id.clone(),
        company: asset.company.clone(),
        quote_date: as_of,
        valid_until,
        currency: quote_ccy,
        under_warranty,
        revenue_account: AccountCode::from(accounts::SPARE_PARTS_REVENUE),
        lines,
        subtotal: subtotal.rounded(),
        max_lead_days,
    };

    Ok(SparePickResolution {
        picked_input: picked_solid_or_part.to_string(),
        matched_component: comp,
        as_built_part,
        resolved_part,
        supersession_chain: chain.hops,
        required_adapter_kits: chain.required_adapter_kits,
        compatibility_summary,
        compatibility_notes,
        requires_engineering_review: chain.requires_engineering_review,
        asset_age_days,
        under_warranty,
        quote,
        service_event: None,
    })
}

/// Maps a clicked 3D solid name (from `<bomcad-viewer>` or Bomcad for Mac) on a shipped
/// [`InstalledAsset`] to its exact as-built part, walks multi-hop ECO supersessions to the
/// current buyable replacement (including any required adapter kit), builds a priced spare-parts
/// quote tagged with `SPARE_PARTS_REVENUE` (`4200`), and appends a `field.spare_resolved`
/// service history event to `EventStore`.
///
/// Uses `catalog_prices.fx_table` when present for cross-currency kit conversion; see
/// [`resolve_spare_from_3d_pick_with_fx`] to pass an explicit [`FxTable`].
#[allow(clippy::too_many_arguments)]
pub fn resolve_spare_from_3d_pick(
    asset: &mut InstalledAsset,
    picked_solid_or_part: &str,
    supersessions: &SupersessionMap,
    catalog_prices: &SpareCatalog,
    as_of: NaiveDate,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<SparePickResolution> {
    resolve_spare_from_3d_pick_with_fx(
        asset,
        picked_solid_or_part,
        supersessions,
        catalog_prices,
        as_of,
        catalog_prices.fx_table.as_ref(),
        actor,
        store,
        writer_id,
    )
}

/// FX-aware variant of [`resolve_spare_from_3d_pick`] accepting an explicit [`FxTable`] for
/// multi-currency replacement + adapter-kit pricing before persisting `field.spare_resolved`.
#[allow(clippy::too_many_arguments)]
pub fn resolve_spare_from_3d_pick_with_fx(
    asset: &mut InstalledAsset,
    picked_solid_or_part: &str,
    supersessions: &SupersessionMap,
    catalog_prices: &SpareCatalog,
    as_of: NaiveDate,
    fx_table: Option<&FxTable>,
    actor: &Actor,
    store: &dyn EventStore,
    writer_id: &str,
) -> ErpResult<SparePickResolution> {
    if !actor
        .roles
        .iter()
        .any(|r| !matches!(r, Role::Agent | Role::Auditor))
    {
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: "configure_quote (human approval required to persist field.spare_resolved)"
                .into(),
            company: asset.company.to_string(),
        });
    }
    Authorizer::check(
        actor,
        Permission::ConfigureQuote,
        &asset.company,
        Some(&asset.plant),
    )?;

    let mut res = preview_spare_from_3d_pick(
        asset,
        picked_solid_or_part,
        supersessions,
        catalog_prices,
        as_of,
        fx_table,
    )?;

    let service_record = ServiceRecord {
        service_id: format!("SRV-{}-{}", asset.serial_no, asset.service_history.len() + 1),
        service_date: as_of,
        technician: actor.id.clone(),
        action: ServiceAction::SpareQuoteGenerated,
        picked_solid_or_part: Some(picked_solid_or_part.to_string()),
        node_id: Some(res.matched_component.node_id.clone()),
        old_part_id: Some(res.as_built_part.clone()),
        new_part_id: Some(res.resolved_part.clone()),
        new_revision: None,
        installed_lot_id: None,
        installed_serial_no: None,
        firmware_version: None,
        quote_id: Some(res.quote.quote_id.clone()),
        notes: res.compatibility_summary.clone(),
    };

    let env = EventEnvelope::new(
        asset.company.clone(),
        Some(asset.plant.clone()),
        &actor.id,
        writer_id,
        "field",
        asset.serial_no.as_str(),
        "field.spare_resolved",
        serde_json::to_value(&service_record)?,
    )
    .with_git_commit(asset.git_commit.clone());

    let appended = store.append(&[env])?;
    let ev = appended
        .into_iter()
        .next()
        .ok_or_else(|| ErpError::Storage("field.spare_resolved not appended".into()))?;

    asset.service_history.push(service_record);
    res.service_event = Some(ev);
    Ok(res)
}
