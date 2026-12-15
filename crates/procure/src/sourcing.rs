//! Vendor Master & Purchasing Info Records (PIR) with multi-currency optimal sourcing.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventStore, FxTable, Money, PartId, Permission, PlantId, Unit, VendorId, WbsId,
};

use crate::po::{PoLine, PurchaseOrder};

/// Supplier / vendor master record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vendor {
    pub id: VendorId,
    pub name: String,
    /// ISO-3166 alpha-2 country code (e.g. "US", "DE", "MX", "CN").
    pub country: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_id: Option<String>,
    pub default_currency: Currency,
    pub payment_terms: String,
    /// Lower value = higher preference (e.g. 1 is primary preferred vendor).
    pub preferred_rank: u32,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

impl Vendor {
    pub fn validate(&self) -> ErpResult<()> {
        if self.id.as_str().trim().is_empty() {
            return Err(ErpError::Validation("vendor id cannot be empty".into()));
        }
        if self.name.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "vendor '{}' name cannot be empty",
                self.id
            )));
        }
        if self.country.trim().len() != 2
            || !self.country.chars().all(|c| c.is_ascii_alphabetic())
        {
            return Err(ErpError::Validation(format!(
                "vendor '{}' country must be a 2-letter ISO code, got '{}'",
                self.id, self.country
            )));
        }
        Ok(())
    }
}

/// Quantity-tiered unit price break on a [`PurchasingInfoRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceBreak {
    #[serde(with = "rust_decimal::serde::str")]
    pub min_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
}

/// Vendor-part Purchasing Info Record (PIR) holding price breaks, pack rounding, MOQ, and lead time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchasingInfoRecord {
    pub id: String,
    pub vendor_id: VendorId,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_part_number: Option<String>,
    pub unit: Unit,
    pub currency: Currency,
    pub price_breaks: Vec<PriceBreak>,
    /// Order quantities are rounded up to exact integer multiples of `pack_size`.
    #[serde(with = "rust_decimal::serde::str")]
    pub pack_size: Decimal,
    /// Minimum order quantity enforced before pack rounding.
    #[serde(with = "rust_decimal::serde::str")]
    pub moq: Decimal,
    pub lead_days: u32,
    /// Lower value = higher preference for this vendor-part combination.
    pub preferred_rank: u32,
    /// ISO-3166 alpha-2 country code for vendor/origin.
    pub country: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<NaiveDate>,
    pub active: bool,
}

impl PurchasingInfoRecord {
    pub fn validate(&self) -> ErpResult<()> {
        if self.id.trim().is_empty() {
            return Err(ErpError::Validation("PIR id cannot be empty".into()));
        }
        if self.pack_size <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "PIR '{}' pack_size must be positive, got {}",
                self.id, self.pack_size
            )));
        }
        if self.moq < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "PIR '{}' moq cannot be negative, got {}",
                self.id, self.moq
            )));
        }
        if self.price_breaks.is_empty() {
            return Err(ErpError::Validation(format!(
                "PIR '{}' must define at least one price break",
                self.id
            )));
        }
        for pb in &self.price_breaks {
            if pb.min_qty <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "PIR '{}' price break min_qty must be positive, got {}",
                    self.id, pb.min_qty
                )));
            }
            if pb.unit_price < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "PIR '{}' price break unit_price cannot be negative, got {}",
                    self.id, pb.unit_price
                )));
            }
        }
        if let (Some(from), Some(to)) = (self.valid_from, self.valid_to) {
            if from > to {
                return Err(ErpError::Validation(format!(
                    "PIR '{}' valid_from ({from}) is after valid_to ({to})",
                    self.id
                )));
            }
        }
        Ok(())
    }

    pub fn is_effective_on(&self, date: NaiveDate) -> bool {
        if !self.active {
            return false;
        }
        if let Some(from) = self.valid_from {
            if date < from {
                return false;
            }
        }
        if let Some(to) = self.valid_to {
            if date > to {
                return false;
            }
        }
        true
    }

    /// Computes the pack-rounded order quantity meeting `requested_qty`, `moq`, and the lowest price break.
    pub fn order_qty_for(&self, requested_qty: Decimal) -> ErpResult<Decimal> {
        self.validate()?;
        if requested_qty <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "requested quantity must be positive, got {requested_qty}"
            )));
        }
        let lowest_break_min = self
            .price_breaks
            .iter()
            .map(|b| b.min_qty)
            .min()
            .unwrap_or(Decimal::ONE);
        let floor_qty = requested_qty.max(self.moq).max(lowest_break_min);
        let packs = floor_qty
            .checked_div(self.pack_size)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow computing pack count for PIR '{}' (qty={}, pack_size={})",
                    self.id, floor_qty, self.pack_size
                ))
            })?
            .ceil();
        let rounded = packs
            .checked_mul(self.pack_size)
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "numeric overflow computing order quantity for PIR '{}' (packs={}, pack_size={})",
                    self.id, packs, self.pack_size
                ))
            })?
            .normalize();
        Ok(rounded)
    }

    /// Returns the unit price applicable to `order_qty` (the highest break with `min_qty <= order_qty`).
    pub fn unit_price_for(&self, order_qty: Decimal) -> ErpResult<Money> {
        self.validate()?;
        let best = self
            .price_breaks
            .iter()
            .filter(|b| b.min_qty <= order_qty)
            .max_by(|a, b| a.min_qty.cmp(&b.min_qty))
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "order quantity {order_qty} is below all price breaks for PIR '{}'",
                    self.id
                ))
            })?;
        Ok(Money::new(best.unit_price, self.currency))
    }
}

/// Evaluated sourcing option for a requested part and quantity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceOption {
    pub vendor_id: VendorId,
    pub vendor_name: String,
    pub pir_id: String,
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub requested_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub order_qty: Decimal,
    pub unit: Unit,
    pub unit_price: Money,
    pub extended_cost: Money,
    /// Extended cost normalized to the comparison currency (`currency_opt` or common currency).
    pub comparison_cost: Money,
    pub lead_days: u32,
    pub preferred_rank: u32,
    pub vendor_country: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_tax_id: Option<String>,
}

/// Evaluates all eligible active sources for `part_id` and `qty`, sorted best-first.
pub fn rank_sources_for(
    vendors: &[Vendor],
    pirs: &[PurchasingInfoRecord],
    part_id: &PartId,
    qty: Decimal,
    currency_opt: Option<Currency>,
    fx_table: Option<&FxTable>,
    as_of: NaiveDate,
) -> ErpResult<Vec<SourceOption>> {
    if qty <= Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "sourcing quantity must be positive, got {qty}"
        )));
    }
    let vendor_map: BTreeMap<&VendorId, &Vendor> = vendors.iter().map(|v| (&v.id, v)).collect();

    let eligible: Vec<(&Vendor, &PurchasingInfoRecord)> = pirs
        .iter()
        .filter(|p| &p.part_id == part_id && p.is_effective_on(as_of))
        .filter_map(|p| {
            let v = vendor_map.get(&p.vendor_id).copied()?;
            if !v.active {
                return None;
            }
            Some((v, p))
        })
        .collect();

    if eligible.is_empty() {
        return Err(ErpError::NotFound(format!(
            "no active sourcing record found for part '{}' on {}",
            part_id, as_of
        )));
    }

    // Determine comparison currency: caller's requested currency, or common currency if all match,
    // or USD when mixed currencies are present and an FX table is supplied.
    let comparison_ccy = match currency_opt {
        Some(c) => c,
        None => {
            let first_ccy = eligible[0].1.currency;
            if eligible.iter().all(|(_, p)| p.currency == first_ccy) {
                first_ccy
            } else {
                Currency::USD
            }
        }
    };

    let mut options = Vec::with_capacity(eligible.len());
    for (vendor, pir) in eligible {
        let base_qty = pir.order_qty_for(qty)?;
        let mut order_qty = base_qty;
        let mut unit_price = pir.unit_price_for(order_qty)?;
        let base_ext = order_qty.checked_mul(unit_price.amount).ok_or_else(|| {
            ErpError::Validation(format!(
                "numeric overflow computing extended cost for PIR '{}' (qty={}, unit_price={})",
                pir.id, order_qty, unit_price.amount
            ))
        })?;
        let mut extended_cost = Money::new(base_ext, pir.currency).rounded();

        // Also evaluate every higher quantity price-break tier rounded up to pack_size so strictly
        // cheaper higher tiers (e.g. buying 10 at bulk discount instead of 9 at retail) are chosen.
        for pb in &pir.price_breaks {
            if pb.min_qty > base_qty {
                let cand_qty = pir.order_qty_for(pb.min_qty)?;
                let cand_unit_price = pir.unit_price_for(cand_qty)?;
                let cand_ext_amt = cand_qty.checked_mul(cand_unit_price.amount).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "numeric overflow computing price-break extended cost for PIR '{}' (qty={}, unit_price={})",
                        pir.id, cand_qty, cand_unit_price.amount
                    ))
                })?;
                let cand_ext = Money::new(cand_ext_amt, pir.currency).rounded();
                if cand_ext.amount < extended_cost.amount
                    || (cand_ext.amount == extended_cost.amount && cand_qty < order_qty)
                {
                    order_qty = cand_qty;
                    unit_price = cand_unit_price;
                    extended_cost = cand_ext;
                }
            }
        }
        let comparison_cost = if pir.currency == comparison_ccy {
            extended_cost
        } else {
            let fx = fx_table.ok_or_else(|| ErpError::MissingFxRate {
                from: pir.currency,
                to: comparison_ccy,
                as_of: as_of.to_string(),
            })?;
            fx.convert(extended_cost, comparison_ccy, as_of)?
        };

        options.push(SourceOption {
            vendor_id: vendor.id.clone(),
            vendor_name: vendor.name.clone(),
            pir_id: pir.id.clone(),
            part_id: pir.part_id.clone(),
            requested_qty: qty,
            order_qty,
            unit: pir.unit,
            unit_price,
            extended_cost,
            comparison_cost,
            lead_days: pir.lead_days,
            preferred_rank: pir.preferred_rank.min(vendor.preferred_rank),
            vendor_country: pir.country.clone(),
            vendor_tax_id: pir.tax_id.clone().or_else(|| vendor.tax_id.clone()),
        });
    }

    options.sort_by(|a, b| {
        a.comparison_cost
            .amount
            .cmp(&b.comparison_cost.amount)
            .then_with(|| a.lead_days.cmp(&b.lead_days))
            .then_with(|| a.preferred_rank.cmp(&b.preferred_rank))
            .then_with(|| a.vendor_id.cmp(&b.vendor_id))
            .then_with(|| a.pir_id.cmp(&b.pir_id))
    });

    Ok(options)
}

/// Finds the single optimal vendor source for `part_id` and `qty`.
pub fn best_source_for(
    vendors: &[Vendor],
    pirs: &[PurchasingInfoRecord],
    part_id: &PartId,
    qty: Decimal,
    currency_opt: Option<Currency>,
    fx_table: Option<&FxTable>,
    as_of: NaiveDate,
) -> ErpResult<SourceOption> {
    let mut ranked = rank_sources_for(vendors, pirs, part_id, qty, currency_opt, fx_table, as_of)?;
    Ok(ranked.remove(0))
}

/// Evaluates eligible sources for `(part_id, plant, qty)` while enforcing SAP `EORD` source-list
/// rules: strictly excludes any vendor with `NOTKZ='X'` (`is_blocked == true`) and prioritizes
/// an active non-blocked fixed vendor (`FESKZ='X'`, `is_fixed == true`) ahead of cost ranking.
#[allow(clippy::too_many_arguments)]
pub fn rank_sources_for_with_eord(
    vendors: &[Vendor],
    pirs: &[PurchasingInfoRecord],
    eord_rules: &[crate::sap_extensions::SourceListRule],
    part_id: &PartId,
    plant: &PlantId,
    qty: Decimal,
    currency_opt: Option<Currency>,
    fx_table: Option<&FxTable>,
    as_of: NaiveDate,
) -> ErpResult<Vec<SourceOption>> {
    use crate::sap_extensions::{SourceListCheckOutcome, check_source_list_vendor};

    let filtered_vendors: Vec<Vendor> = vendors
        .iter()
        .filter(|v| {
            !check_source_list_vendor(eord_rules, part_id, plant, &v.id, as_of).is_blocked()
        })
        .cloned()
        .collect();

    if filtered_vendors.is_empty() && !vendors.is_empty() {
        return Err(ErpError::Validation(format!(
            "all candidate vendors for part '{}' in plant '{}' are blocked by EORD.NOTKZ='X'",
            part_id, plant
        )));
    }

    let mut ranked = rank_sources_for(
        &filtered_vendors,
        pirs,
        part_id,
        qty,
        currency_opt,
        fx_table,
        as_of,
    )?;

    // Promote active non-blocked EORD fixed vendor (`FESKZ='X'`) to the top while preserving
    // cost/lead/rank ordering among non-fixed sources.
    ranked.sort_by(|a, b| {
        let a_fixed = matches!(
            check_source_list_vendor(eord_rules, part_id, plant, &a.vendor_id, as_of),
            SourceListCheckOutcome::Allowed { is_fixed: true }
        );
        let b_fixed = matches!(
            check_source_list_vendor(eord_rules, part_id, plant, &b.vendor_id, as_of),
            SourceListCheckOutcome::Allowed { is_fixed: true }
        );
        b_fixed.cmp(&a_fixed)
    });

    Ok(ranked)
}

/// Finds the optimal non-blocked vendor source respecting SAP `EORD` (`NOTKZ='X'` / `FESKZ='X'`).
#[allow(clippy::too_many_arguments)]
pub fn best_source_for_with_eord(
    vendors: &[Vendor],
    pirs: &[PurchasingInfoRecord],
    eord_rules: &[crate::sap_extensions::SourceListRule],
    part_id: &PartId,
    plant: &PlantId,
    qty: Decimal,
    currency_opt: Option<Currency>,
    fx_table: Option<&FxTable>,
    as_of: NaiveDate,
) -> ErpResult<SourceOption> {
    let mut ranked = rank_sources_for_with_eord(
        vendors,
        pirs,
        eord_rules,
        part_id,
        plant,
        qty,
        currency_opt,
        fx_table,
        as_of,
    )?;
    Ok(ranked.remove(0))
}

/// Event-sourced repository for Vendor Master and Purchasing Info Records.
#[derive(Debug, Clone, Default)]
pub struct SourcingCatalog {
    pub vendors: BTreeMap<VendorId, Vendor>,
    pub pirs: BTreeMap<String, PurchasingInfoRecord>,
}

impl SourcingCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Upserts a vendor in memory and persists a `vendor.upserted` event.
    pub fn upsert_vendor(
        &mut self,
        vendor: Vendor,
        company: &CompanyCode,
        plant: Option<PlantId>,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check(actor, Permission::ManageProcurementMaster, company, plant.as_ref())?;
        vendor.validate()?;
        let payload = serde_json::to_value(&vendor)?;
        let env = EventEnvelope::new(
            company.clone(),
            plant,
            &actor.id,
            writer_id,
            "vendor",
            vendor.id.as_str(),
            "vendor.upserted",
            payload,
        );
        let appended = store.append(&[env])?;
        self.vendors.insert(vendor.id.clone(), vendor);
        Ok(appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("vendor.upserted event was not appended".into()))?)
    }

    /// Upserts a Purchasing Info Record in memory and persists a `pir.upserted` event.
    pub fn upsert_pir(
        &mut self,
        pir: PurchasingInfoRecord,
        company: &CompanyCode,
        plant: Option<PlantId>,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check(actor, Permission::ManageProcurementMaster, company, plant.as_ref())?;
        pir.validate()?;
        if !self.vendors.contains_key(&pir.vendor_id) {
            return Err(ErpError::NotFound(format!(
                "vendor '{}' not found for PIR '{}'",
                pir.vendor_id, pir.id
            )));
        }
        let payload = serde_json::to_value(&pir)?;
        let env = EventEnvelope::new(
            company.clone(),
            plant,
            &actor.id,
            writer_id,
            "vendor",
            &pir.id,
            "pir.upserted",
            payload,
        );
        let appended = store.append(&[env])?;
        self.pirs.insert(pir.id.clone(), pir);
        Ok(appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("pir.upserted event was not appended".into()))?)
    }

    /// Reconstructs the sourcing catalog by replaying `vendor.upserted` and `pir.upserted` events.
    pub fn rebuild_from_store(store: &dyn EventStore, company: Option<&CompanyCode>) -> ErpResult<Self> {
        let events = store.query(&EventFilter {
            company: company.cloned(),
            aggregate_type: Some("vendor".to_string()),
            ..Default::default()
        })?;
        let mut catalog = Self::new();
        let mut vendor_owners: BTreeMap<VendorId, (CompanyCode, Option<PlantId>)> = BTreeMap::new();
        let mut pir_owners: BTreeMap<String, (CompanyCode, Option<PlantId>)> = BTreeMap::new();
        for ev in events {
            if let Some(co) = company
                && &ev.company != co
            {
                continue;
            }
            match ev.event_type.as_str() {
                "vendor.upserted" => {
                    let Ok(v) = serde_json::from_value::<Vendor>(ev.payload) else {
                        continue;
                    };
                    if v.validate().is_err() || ev.aggregate_id != v.id.as_str() {
                        continue;
                    }
                    if let Some((owner_co, owner_plant)) = vendor_owners.get(&v.id)
                        && (*owner_co != ev.company || *owner_plant != ev.plant)
                    {
                        continue;
                    }
                    vendor_owners
                        .entry(v.id.clone())
                        .or_insert_with(|| (ev.company.clone(), ev.plant.clone()));
                    catalog.vendors.insert(v.id.clone(), v);
                }
                "pir.upserted" => {
                    let Ok(p) = serde_json::from_value::<PurchasingInfoRecord>(ev.payload) else {
                        continue;
                    };
                    if p.validate().is_err() || ev.aggregate_id != p.id {
                        continue;
                    }
                    if !catalog.vendors.contains_key(&p.vendor_id) {
                        continue;
                    }
                    if let Some((owner_co, owner_plant)) = pir_owners.get(&p.id)
                        && (*owner_co != ev.company || *owner_plant != ev.plant)
                    {
                        continue;
                    }
                    pir_owners
                        .entry(p.id.clone())
                        .or_insert_with(|| (ev.company.clone(), ev.plant.clone()));
                    catalog.pirs.insert(p.id.clone(), p);
                }
                _ => {}
            }
        }
        Ok(catalog)
    }

    pub fn best_source_for(
        &self,
        part_id: &PartId,
        qty: Decimal,
        currency_opt: Option<Currency>,
        fx_table: Option<&FxTable>,
        as_of: NaiveDate,
    ) -> ErpResult<SourceOption> {
        let vendors: Vec<Vendor> = self.vendors.values().cloned().collect();
        let pirs: Vec<PurchasingInfoRecord> = self.pirs.values().cloned().collect();
        best_source_for(&vendors, &pirs, part_id, qty, currency_opt, fx_table, as_of)
    }

    pub fn rank_sources_for(
        &self,
        part_id: &PartId,
        qty: Decimal,
        currency_opt: Option<Currency>,
        fx_table: Option<&FxTable>,
        as_of: NaiveDate,
    ) -> ErpResult<Vec<SourceOption>> {
        let vendors: Vec<Vendor> = self.vendors.values().cloned().collect();
        let pirs: Vec<PurchasingInfoRecord> = self.pirs.values().cloned().collect();
        rank_sources_for(&vendors, &pirs, part_id, qty, currency_opt, fx_table, as_of)
    }
}

// ============================================================================
// Purchase Requisition Lifecycle (`pr.created` -> `pr.converted_to_po`) — MD14/MD15
// ============================================================================

/// Lifecycle status of a [`PurchaseRequisition`] (SAP ME51N / MD14 / MD15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PurchaseRequisitionStatus {
    Open,
    Approved,
    ConvertedToPo,
    Cancelled,
}

impl std::fmt::Display for PurchaseRequisitionStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Open => "open",
            Self::Approved => "approved",
            Self::ConvertedToPo => "already a purchase order",
            Self::Cancelled => "cancelled",
        })
    }
}

/// One material requirement line on a [`PurchaseRequisition`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchaseRequisitionLine {
    pub line_no: u32,
    pub part_id: PartId,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: Unit,
    /// Optional 6-decimal-place estimated unit price in the PR's currency.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub estimated_unit_price: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_vendor_id: Option<VendorId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needed_by: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight_kg_per_unit: Option<Decimal>,
}

/// Event-sourced Purchase Requisition (`pr.created` -> `pr.approved` -> `pr.converted_to_po` / `pr.cancelled`)
/// supporting MRP planned-order conversion (`MD14` individual / `MD15` collective) to live [`PurchaseOrder`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchaseRequisition {
    pub id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub requested_by: String,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mrp_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planned_order_id: Option<String>,
    pub currency: Currency,
    pub status: PurchaseRequisitionStatus,
    pub lines: Vec<PurchaseRequisitionLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converted_po_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converted_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PrApprovedPayload {
    approved_by: String,
    approved_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PrConvertedToPoPayload {
    po_id: String,
    vendor_id: VendorId,
    converted_by: String,
    converted_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PrCancelledPayload {
    cancelled_by: String,
    reason: String,
}

impl PurchaseRequisition {
    /// Creates a new [`PurchaseRequisition`] in `Open` status and persists `pr.created`.
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        id: impl Into<String>,
        company: CompanyCode,
        plant: PlantId,
        currency: Currency,
        mrp_run_id: Option<String>,
        planned_order_id: Option<String>,
        lines: Vec<PurchaseRequisitionLine>,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<Self> {
        Authorizer::check(actor, Permission::WriteDraft, &company, Some(&plant))?;
        let id = id.into();
        if id.trim().is_empty() {
            return Err(ErpError::Validation(
                "purchase requisition id cannot be empty".into(),
            ));
        }
        let existing = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("pr".to_string()),
            aggregate_id: Some(id.clone()),
            event_type: Some("pr.created".to_string()),
            ..Default::default()
        })?;
        if !existing.is_empty() {
            return Err(ErpError::Validation(format!(
                "duplicate purchase requisition id '{id}' for company '{company}'"
            )));
        }
        if lines.is_empty() {
            return Err(ErpError::Validation(format!(
                "purchase requisition '{id}' must contain at least one line"
            )));
        }
        let mut seen = BTreeSet::new();
        for l in &lines {
            if l.quantity <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "purchase requisition '{id}' line {} quantity must be positive",
                    l.line_no
                )));
            }
            if let Some(p) = l.estimated_unit_price
                && p < Decimal::ZERO
            {
                return Err(ErpError::Validation(format!(
                    "purchase requisition '{id}' line {} estimated_unit_price cannot be negative",
                    l.line_no
                )));
            }
            if !seen.insert(l.line_no) {
                return Err(ErpError::Validation(format!(
                    "purchase requisition '{id}' duplicate line_no {}",
                    l.line_no
                )));
            }
        }

        let pr = Self {
            id: id.clone(),
            company: company.clone(),
            plant: plant.clone(),
            requested_by: actor.id.clone(),
            created_at: Utc::now(),
            mrp_run_id,
            planned_order_id,
            currency,
            status: PurchaseRequisitionStatus::Open,
            lines,
            approved_by: None,
            approved_at: None,
            converted_po_id: None,
            converted_at: None,
            cancel_reason: None,
        };

        let env = EventEnvelope::new(
            company,
            Some(plant),
            &actor.id,
            writer_id,
            "pr",
            &id,
            "pr.created",
            serde_json::to_value(&pr)?,
        );
        store.append(&[env])?;
        Ok(pr)
    }

    /// Approves an `Open` purchase requisition and persists `pr.approved`.
    pub fn approve(
        &mut self,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check(actor, Permission::ApprovePo, &self.company, Some(&self.plant))?;
        if self.status != PurchaseRequisitionStatus::Open {
            return Err(ErpError::Validation(format!(
                "Requisition {} is {} and cannot be approved.",
                self.id, self.status
            )));
        }
        let now = Utc::now();
        let payload = PrApprovedPayload {
            approved_by: actor.id.clone(),
            approved_at: now,
        };
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "pr",
            &self.id,
            "pr.approved",
            serde_json::to_value(&payload)?,
        );
        let appended = store.append(&[env])?;
        self.status = PurchaseRequisitionStatus::Approved;
        self.approved_by = Some(actor.id.clone());
        self.approved_at = Some(now);
        appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("pr.approved event was not appended".into()))
    }

    /// Converts an `Open` or `Approved` purchase requisition into a drafted [`PurchaseOrder`]
    /// (`po.drafted` + `pr.converted_to_po`), resolving vendor/PIR pricing when `catalog` is
    /// provided and preserving full 6-decimal-place `unit_price` precision.
    #[allow(clippy::too_many_arguments)]
    pub fn convert_to_po(
        &mut self,
        po_id: impl Into<String>,
        vendor_id: Option<VendorId>,
        catalog: Option<&SourcingCatalog>,
        fx_table: Option<&FxTable>,
        functional_currency: Currency,
        fx_rate_to_functional: Decimal,
        as_of: NaiveDate,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<PurchaseOrder> {
        Authorizer::check(actor, Permission::WriteDraft, &self.company, Some(&self.plant))?;
        if !matches!(
            self.status,
            PurchaseRequisitionStatus::Open | PurchaseRequisitionStatus::Approved
        ) {
            return Err(ErpError::Validation(format!(
                "Requisition {} is {} and cannot be converted.",
                self.id, self.status
            )));
        }

        // Cross-check durable store so a stale handle cannot double-convert a PR into two POs.
        let store_pr = Self::replay_from_store_for_company(store, &self.company, &self.id)?;
        if !matches!(
            store_pr.status,
            PurchaseRequisitionStatus::Open | PurchaseRequisitionStatus::Approved
        ) {
            return Err(ErpError::Validation(format!(
                "Requisition {} is {}. Refresh your list before creating an order.",
                self.id, store_pr.status
            )));
        }

        // Resolve target vendor: explicit argument > line preferred_vendor_id > best source from catalog.
        let resolved_vendor = if let Some(v) = vendor_id {
            v
        } else if let Some(pref) = self
            .lines
            .iter()
            .find_map(|l| l.preferred_vendor_id.clone())
        {
            pref
        } else if let Some(cat) = catalog {
            let first = &self.lines[0];
            cat.best_source_for(
                &first.part_id,
                first.quantity,
                Some(self.currency),
                fx_table,
                as_of,
            )?
            .vendor_id
        } else {
            return Err(ErpError::Validation(format!(
                "purchase requisition '{}' conversion requires vendor_id, preferred_vendor_id, or SourcingCatalog",
                self.id
            )));
        };

        let mut po_lines = Vec::with_capacity(self.lines.len());
        for l in &self.lines {
            let mut order_qty = l.quantity;
            let mut unit_price = l.estimated_unit_price;
            let mut expected_delivery = l.needed_by;

            if let Some(cat) = catalog {
                // Find an effective PIR for (resolved_vendor, l.part_id) to fill missing price/lead_days.
                let matching_pir = cat
                    .pirs
                    .values()
                    .find(|p| {
                        p.vendor_id == resolved_vendor
                            && p.part_id == l.part_id
                            && p.is_effective_on(as_of)
                            && p.currency == self.currency
                    });
                if let Some(pir) = matching_pir {
                    if unit_price.is_none() {
                        order_qty = pir.order_qty_for(l.quantity)?;
                        unit_price = Some(pir.unit_price_for(order_qty)?.amount);
                    }
                    if expected_delivery.is_none()
                        && let Some(delta) = chrono::TimeDelta::try_days(i64::from(pir.lead_days))
                    {
                        expected_delivery = as_of.checked_add_signed(delta);
                    }
                }
            }

            let resolved_price = unit_price.ok_or_else(|| {
                ErpError::Validation(format!(
                    "purchase requisition '{}' line {} ('{}') has no estimated_unit_price and no matching PIR for vendor '{}'",
                    self.id, l.line_no, l.part_id, resolved_vendor
                ))
            })?;

            po_lines.push(PoLine {
                line_no: l.line_no,
                part_id: l.part_id.clone(),
                description: l.description.clone(),
                ordered_qty: order_qty,
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: l.unit,
                unit_price: resolved_price,
                weight_kg_per_unit: l.weight_kg_per_unit,
                wbs_id: l.wbs_id.clone(),
                expected_delivery,
            });
        }

        let po = PurchaseOrder::draft(
            po_id,
            self.company.clone(),
            self.plant.clone(),
            resolved_vendor.clone(),
            self.currency,
            functional_currency,
            fx_rate_to_functional,
            Some(self.id.clone()),
            po_lines,
            actor,
            store,
            writer_id,
        )?;

        let now = Utc::now();
        let conv_payload = PrConvertedToPoPayload {
            po_id: po.id.clone(),
            vendor_id: resolved_vendor,
            converted_by: actor.id.clone(),
            converted_at: now,
        };
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "pr",
            &self.id,
            "pr.converted_to_po",
            serde_json::to_value(&conv_payload)?,
        );
        store.append(&[env])?;

        self.status = PurchaseRequisitionStatus::ConvertedToPo;
        self.converted_po_id = Some(po.id.clone());
        self.converted_at = Some(now);
        Ok(po)
    }

    /// Cancels an `Open` or `Approved` purchase requisition and persists `pr.cancelled`.
    pub fn cancel(
        &mut self,
        reason: impl Into<String>,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check(actor, Permission::ApprovePo, &self.company, Some(&self.plant))?;
        if !matches!(
            self.status,
            PurchaseRequisitionStatus::Open | PurchaseRequisitionStatus::Approved
        ) {
            return Err(ErpError::Validation(format!(
                "Requisition {} is {} and cannot be cancelled.",
                self.id, self.status
            )));
        }
        let reason = reason.into();
        let payload = PrCancelledPayload {
            cancelled_by: actor.id.clone(),
            reason: reason.clone(),
        };
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            &actor.id,
            writer_id,
            "pr",
            &self.id,
            "pr.cancelled",
            serde_json::to_value(&payload)?,
        );
        let appended = store.append(&[env])?;
        self.status = PurchaseRequisitionStatus::Cancelled;
        self.cancel_reason = Some(reason);
        appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("pr.cancelled event was not appended".into()))
    }

    /// Replays a [`PurchaseRequisition`] deterministically for `(company, pr_id)` from `store`.
    pub fn replay_from_store_for_company(
        store: &dyn EventStore,
        company: &CompanyCode,
        pr_id: &str,
    ) -> ErpResult<Self> {
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("pr".to_string()),
            aggregate_id: Some(pr_id.to_string()),
            ..Default::default()
        })?;
        Self::replay_events(events, pr_id)
    }

    /// Replays a [`PurchaseRequisition`] deterministically from `store`.
    pub fn replay_from_store(store: &dyn EventStore, pr_id: &str) -> ErpResult<Self> {
        let events = store.query(&EventFilter {
            aggregate_type: Some("pr".to_string()),
            aggregate_id: Some(pr_id.to_string()),
            ..Default::default()
        })?;
        let companies: BTreeSet<CompanyCode> = events.iter().map(|e| e.company.clone()).collect();
        if companies.len() > 1 {
            let names: Vec<String> = companies.into_iter().map(|c| c.to_string()).collect();
            return Err(ErpError::Validation(format!(
                "ambiguous PR '{pr_id}' exists in multiple companies ({}); call replay_from_store_for_company",
                names.join(", ")
            )));
        }
        Self::replay_events(events, pr_id)
    }

    /// Replays all [`PurchaseRequisition`]s for `company` from `store` (e.g. MD15 collective worklist).
    pub fn list_from_store(store: &dyn EventStore, company: &CompanyCode) -> ErpResult<Vec<Self>> {
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("pr".to_string()),
            ..Default::default()
        })?;
        let mut by_id: BTreeMap<String, Vec<EventEnvelope>> = BTreeMap::new();
        for ev in events {
            by_id.entry(ev.aggregate_id.clone()).or_default().push(ev);
        }
        let mut out = Vec::with_capacity(by_id.len());
        for (pr_id, evs) in by_id {
            if let Ok(pr) = Self::replay_events(evs, &pr_id) {
                out.push(pr);
            }
        }
        Ok(out)
    }

    fn replay_events(mut events: Vec<EventEnvelope>, pr_id: &str) -> ErpResult<Self> {
        events.sort_by(|a, b| {
            a.recorded_at
                .cmp(&b.recorded_at)
                .then_with(|| a.seq.unwrap_or(u64::MAX).cmp(&b.seq.unwrap_or(u64::MAX)))
                .then_with(|| a.id.cmp(&b.id))
        });

        let mut pr_opt: Option<Self> = None;
        for ev in &events {
            if ev.event_type != "pr.created" {
                continue;
            }
            let created: Self = serde_json::from_value(ev.payload.clone())?;
            if ev.company != created.company || ev.plant.as_ref() != Some(&created.plant) {
                continue;
            }
            pr_opt = Some(created);
            break;
        }
        let mut pr = pr_opt.ok_or_else(|| {
            ErpError::NotFound(format!("purchase requisition '{pr_id}' not found in event store"))
        })?;

        for ev in events {
            if ev.event_type == "pr.created" {
                continue;
            }
            if ev.company != pr.company || ev.plant.as_ref() != Some(&pr.plant) {
                continue;
            }
            match ev.event_type.as_str() {
                "pr.approved" => {
                    if pr.status != PurchaseRequisitionStatus::Open {
                        continue;
                    }
                    let p: PrApprovedPayload = serde_json::from_value(ev.payload)?;
                    pr.approved_by = Some(p.approved_by);
                    pr.approved_at = Some(p.approved_at);
                    pr.status = PurchaseRequisitionStatus::Approved;
                }
                "pr.converted_to_po" => {
                    if !matches!(
                        pr.status,
                        PurchaseRequisitionStatus::Open | PurchaseRequisitionStatus::Approved
                    ) {
                        continue;
                    }
                    let p: PrConvertedToPoPayload = serde_json::from_value(ev.payload)?;
                    pr.converted_po_id = Some(p.po_id);
                    pr.converted_at = Some(p.converted_at);
                    pr.status = PurchaseRequisitionStatus::ConvertedToPo;
                }
                "pr.cancelled" => {
                    if !matches!(
                        pr.status,
                        PurchaseRequisitionStatus::Open | PurchaseRequisitionStatus::Approved
                    ) {
                        continue;
                    }
                    let p: PrCancelledPayload = serde_json::from_value(ev.payload)?;
                    pr.cancel_reason = Some(p.reason);
                    pr.status = PurchaseRequisitionStatus::Cancelled;
                }
                _ => {}
            }
        }
        Ok(pr)
    }
}
