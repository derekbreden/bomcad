//! Vendor Master & Purchasing Info Records (PIR) with multi-currency optimal sourcing.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, ErpError, ErpResult, EventEnvelope, EventFilter,
    EventStore, FxTable, Money, PartId, Permission, PlantId, Unit, VendorId,
};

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
        Authorizer::check(actor, Permission::ManageMasterData, company, plant.as_ref())?;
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
        Authorizer::check(actor, Permission::ManageMasterData, company, plant.as_ref())?;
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
