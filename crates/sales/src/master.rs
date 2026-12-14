//! Customer Master, tiered Price Lists, volume breaks, discount rules, and event-sourced master catalog.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, Currency, CustomerId, ErpError, ErpResult, EventEnvelope,
    EventFilter, EventStore, FxTable, Money, PartId, PartyTaxInfo, Permission, PlantId, Unit,
};

/// Commercial segmentation tier driving automatic price list discounts.
///
/// Canonical vocabulary: `Standard`, `Silver` (alias `Preferred`), `Gold`,
/// `Platinum` (alias `VIP`), `Distributor`, `Oem`, `Intercompany`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomerTier {
    #[serde(alias = "Standard")]
    Standard,
    #[serde(alias = "Silver")]
    Silver,
    #[serde(alias = "Preferred")]
    Preferred,
    #[serde(alias = "Gold")]
    Gold,
    #[serde(alias = "Platinum", alias = "vip", alias = "VIP")]
    Platinum,
    #[serde(alias = "OEM", alias = "Oem")]
    Oem,
    #[serde(alias = "Distributor")]
    Distributor,
    #[serde(alias = "Intercompany")]
    Intercompany,
}

impl CustomerTier {
    /// Parses a free-text customer tier string into a canonical [`CustomerTier`],
    /// mapping `Preferred` -> `Silver` and `VIP` -> `Platinum`.
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "silver" | "preferred" | "silver / preferred" | "silver_preferred" => Self::Silver,
            "gold" => Self::Gold,
            "platinum" | "vip" | "platinum / vip" | "platinum_vip" => Self::Platinum,
            "oem" => Self::Oem,
            "distributor" | "dist" => Self::Distributor,
            "intercompany" | "ic" => Self::Intercompany,
            _ => Self::Standard,
        }
    }

    /// Normalizes legacy alias variants (`Preferred` -> `Silver`) for tier equality checks.
    pub const fn canonical(self) -> Self {
        match self {
            Self::Preferred => Self::Silver,
            other => other,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self.canonical() {
            Self::Standard => "standard",
            Self::Silver | Self::Preferred => "silver",
            Self::Gold => "gold",
            Self::Platinum => "platinum",
            Self::Oem => "oem",
            Self::Distributor => "distributor",
            Self::Intercompany => "intercompany",
        }
    }
}

/// Commercial and tax master record for a customer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerMaster {
    pub id: CustomerId,
    /// Selling legal entity (e.g. `US01`, `DE01`, `MX01`).
    pub company: CompanyCode,
    /// Primary customer-facing plant (e.g. `MX-01`).
    pub default_plant: PlantId,
    pub tier: CustomerTier,
    /// Canonical jurisdiction tax/address identity used directly in `TaxInvoice`.
    pub tax_info: PartyTaxInfo,
    pub currency: Currency,
    pub payment_terms: String,
    pub payment_days: i64,
    /// SAT `MetodoPago` ("PUE"/"PPD") or payment method label.
    pub payment_method: String,
    /// SAT `FormaPago` ("03") or UNTDID 4461 ("30"/"58").
    pub payment_form: String,
    /// SAT `UsoCFDI` (e.g. "G01", "G03") or EN 16931 Leitweg-ID / buyer reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buyer_reference: Option<String>,
    pub credit_limit: Money,
    pub price_list_id: String,
    /// Additional negotiated customer-specific discount percentage in `[0, 100]`.
    #[serde(with = "rust_decimal::serde::str")]
    pub negotiated_discount_pct: Decimal,
    pub active: bool,
}

impl CustomerMaster {
    pub fn validate(&self) -> ErpResult<()> {
        if self.id.as_str().trim().is_empty() {
            return Err(ErpError::Validation("customer id cannot be empty".into()));
        }
        if self.tax_info.legal_name.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "customer '{}' legal_name cannot be empty",
                self.id
            )));
        }
        if self.payment_days < 0 || self.payment_days > 36_500 {
            return Err(ErpError::Validation(format!(
                "customer '{}' payment_days ({}) must be in [0, 36500]",
                self.id, self.payment_days
            )));
        }
        if self.credit_limit.amount < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "customer '{}' credit_limit cannot be negative",
                self.id
            )));
        }
        if self.negotiated_discount_pct < Decimal::ZERO
            || self.negotiated_discount_pct > Decimal::from(100)
        {
            return Err(ErpError::Validation(format!(
                "customer '{}' negotiated_discount_pct must be in [0, 100]",
                self.id
            )));
        }
        Ok(())
    }
}

/// Quantity-based unit price tier inside a [`PriceListEntry`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeTier {
    #[serde(with = "rust_decimal::serde::str")]
    pub min_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
}

/// Catalog pricing definition for one part on a [`PriceList`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceListEntry {
    pub part_id: PartId,
    pub description: String,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub base_unit_price: Decimal,
    #[serde(default)]
    pub volume_tiers: Vec<VolumeTier>,
    /// Maximum combined discount percentage allowed on this SKU (protects margin floor).
    #[serde(with = "rust_decimal::serde::str")]
    pub max_discount_pct: Decimal,
    /// Optional UNSPSC / SAT `ClaveProdServ` (e.g. `"26121600"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commodity_code: Option<String>,
}

impl PriceListEntry {
    pub fn validate(&self) -> ErpResult<()> {
        if self.base_unit_price < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "part '{}' base_unit_price cannot be negative",
                self.part_id
            )));
        }
        if self.max_discount_pct < Decimal::ZERO || self.max_discount_pct > Decimal::from(100) {
            return Err(ErpError::Validation(format!(
                "part '{}' max_discount_pct must be in [0, 100]",
                self.part_id
            )));
        }
        for tier in &self.volume_tiers {
            if tier.min_qty <= Decimal::ZERO || tier.unit_price < Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "part '{}' has invalid volume tier",
                    self.part_id
                )));
            }
        }
        Ok(())
    }

    pub fn list_price_for_qty(&self, qty: Decimal) -> Decimal {
        self.volume_tiers
            .iter()
            .filter(|t| t.min_qty <= qty)
            .max_by(|a, b| a.min_qty.cmp(&b.min_qty))
            .map(|t| t.unit_price)
            .unwrap_or(self.base_unit_price)
    }
}

/// Commercial discount rule evaluated against customer tier, part, quantity, and effective dates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscountRule {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_tier: Option<CustomerTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<PartId>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub min_qty: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub discount_pct: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<NaiveDate>,
}

impl DiscountRule {
    pub fn applies(&self, tier: CustomerTier, part_id: &PartId, qty: Decimal, as_of: NaiveDate) -> bool {
        if let Some(t) = self.customer_tier
            && t.canonical() != tier.canonical()
        {
            return false;
        }
        if let Some(p) = &self.part_id
            && p != part_id
        {
            return false;
        }
        if let Some(mq) = self.min_qty
            && qty < mq
        {
            return false;
        }
        if let Some(from) = self.valid_from
            && as_of < from
        {
            return false;
        }
        if let Some(to) = self.valid_to
            && as_of > to
        {
            return false;
        }
        true
    }
}

/// Exact evaluated line pricing result returned by [`PriceList::price_line`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PricingBreakdown {
    pub part_id: PartId,
    pub description: String,
    pub unit: Unit,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub list_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub applied_discount_pct: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub line_total: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commodity_code: Option<String>,
    pub applied_rules: Vec<String>,
}

/// Multi-tier commercial price list supporting volume breaks, rule discounts, and FX conversion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceList {
    pub id: String,
    pub name: String,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<NaiveDate>,
    pub entries: BTreeMap<PartId, PriceListEntry>,
    #[serde(default)]
    pub discount_rules: Vec<DiscountRule>,
}

impl PriceList {
    pub fn new(id: impl Into<String>, name: impl Into<String>, currency: Currency) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            currency,
            valid_from: None,
            valid_to: None,
            entries: BTreeMap::new(),
            discount_rules: Vec::new(),
        }
    }

    pub fn add_entry(&mut self, entry: PriceListEntry) -> ErpResult<()> {
        entry.validate()?;
        self.entries.insert(entry.part_id.clone(), entry);
        Ok(())
    }

    pub fn add_discount_rule(&mut self, rule: DiscountRule) -> ErpResult<()> {
        if rule.discount_pct < Decimal::ZERO || rule.discount_pct > Decimal::from(100) {
            return Err(ErpError::Validation(format!(
                "discount rule '{}' pct must be in [0, 100]",
                rule.name
            )));
        }
        self.discount_rules.push(rule);
        Ok(())
    }

    pub fn is_effective_on(&self, date: NaiveDate) -> bool {
        if let Some(from) = self.valid_from
            && date < from
        {
            return false;
        }
        if let Some(to) = self.valid_to
            && date > to
        {
            return false;
        }
        true
    }

    /// Computes exact fixed-point list price, tier + negotiated discounts (capped by margin floor),
    /// FX conversion into `customer.currency`, and extended line total.
    pub fn price_line(
        &self,
        part_id: &PartId,
        qty: Decimal,
        customer: &CustomerMaster,
        as_of: NaiveDate,
        fx_table: Option<&FxTable>,
    ) -> ErpResult<PricingBreakdown> {
        if !self.is_effective_on(as_of) {
            return Err(ErpError::Validation(format!(
                "price list '{}' is not effective on {as_of}",
                self.id
            )));
        }
        if qty <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "pricing quantity for '{part_id}' must be positive, got {qty}"
            )));
        }
        let entry = self.entries.get(part_id).ok_or_else(|| {
            ErpError::NotFound(format!(
                "part '{part_id}' not found on price list '{}'",
                self.id
            ))
        })?;

        let raw_list = entry.list_price_for_qty(qty);
        let list_in_cust_ccy = if self.currency == customer.currency {
            raw_list
        } else {
            let fx = fx_table.ok_or_else(|| ErpError::MissingFxRate {
                from: self.currency,
                to: customer.currency,
                as_of: as_of.to_string(),
            })?;
            let rate = fx.rate(self.currency, customer.currency, as_of)?;
            (raw_list * rate).round_dp_with_strategy(
                customer.currency.minor_units().max(4),
                RoundingStrategy::MidpointNearestEven,
            )
        };

        let mut combined_discount = Decimal::ZERO;
        let mut applied_rules = Vec::new();
        for rule in &self.discount_rules {
            if rule.applies(customer.tier, part_id, qty, as_of) {
                combined_discount += rule.discount_pct;
                applied_rules.push(rule.name.clone());
            }
        }
        if customer.negotiated_discount_pct > Decimal::ZERO {
            combined_discount += customer.negotiated_discount_pct;
            applied_rules.push(format!("customer:{}", customer.id));
        }

        let capped_discount = combined_discount
            .min(entry.max_discount_pct)
            .min(Decimal::from(100))
            .max(Decimal::ZERO);

        let factor = (Decimal::from(100) - capped_discount) / Decimal::from(100);
        let net_unit_price = (list_in_cust_ccy * factor).round_dp_with_strategy(
            customer.currency.minor_units(),
            RoundingStrategy::MidpointNearestEven,
        );
        let line_total = (net_unit_price * qty).round_dp_with_strategy(
            customer.currency.minor_units(),
            RoundingStrategy::MidpointNearestEven,
        );

        Ok(PricingBreakdown {
            part_id: entry.part_id.clone(),
            description: entry.description.clone(),
            unit: entry.unit,
            currency: customer.currency,
            quantity: qty,
            list_unit_price: list_in_cust_ccy.round_dp_with_strategy(
                customer.currency.minor_units(),
                RoundingStrategy::MidpointNearestEven,
            ),
            applied_discount_pct: capped_discount,
            net_unit_price,
            line_total,
            commodity_code: entry.commodity_code.clone(),
            applied_rules,
        })
    }
}

/// Event-sourced repository for Customer Masters and Price Lists (`aggregate_type = "master"`).
#[derive(Debug, Clone, Default)]
pub struct SalesMasterCatalog {
    pub customers: BTreeMap<CustomerId, CustomerMaster>,
    pub price_lists: BTreeMap<String, PriceList>,
}

impl SalesMasterCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn upsert_customer(
        &mut self,
        customer: CustomerMaster,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check_any(
            actor,
            &[
                Permission::WriteSales,
                Permission::ManageFinanceMaster,
                Permission::ManageMasterData,
            ],
            &customer.company,
            Some(&customer.default_plant),
        )?;
        customer.validate()?;
        let env = EventEnvelope::new(
            customer.company.clone(),
            Some(customer.default_plant.clone()),
            &actor.id,
            writer_id,
            "master",
            format!("customer:{}", customer.id),
            "master.customer_upserted",
            serde_json::to_value(&customer)?,
        );
        let appended = store.append(&[env])?;
        self.customers.insert(customer.id.clone(), customer);
        appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("master.customer_upserted not appended".into()))
    }

    pub fn upsert_price_list(
        &mut self,
        price_list: PriceList,
        company: &CompanyCode,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> ErpResult<EventEnvelope> {
        Authorizer::check_any(
            actor,
            &[
                Permission::WriteSales,
                Permission::ManageFinanceMaster,
                Permission::ManageMasterData,
            ],
            company,
            None,
        )?;
        let env = EventEnvelope::new(
            company.clone(),
            None,
            &actor.id,
            writer_id,
            "master",
            format!("price_list:{}", price_list.id),
            "master.price_list_upserted",
            serde_json::to_value(&price_list)?,
        );
        let appended = store.append(&[env])?;
        self.price_lists.insert(price_list.id.clone(), price_list);
        appended
            .into_iter()
            .next()
            .ok_or_else(|| ErpError::Storage("master.price_list_upserted not appended".into()))
    }

    pub fn rebuild_from_store(
        store: &dyn EventStore,
        company: Option<&CompanyCode>,
    ) -> ErpResult<Self> {
        let events = store.query(&EventFilter {
            company: company.cloned(),
            aggregate_type: Some("master".to_string()),
            ..Default::default()
        })?;
        let mut cat = Self::new();
        let mut customer_owners: BTreeMap<CustomerId, (CompanyCode, PlantId)> = BTreeMap::new();
        let mut price_list_owners: BTreeMap<String, (CompanyCode, Option<PlantId>)> =
            BTreeMap::new();
        for ev in events {
            if let Some(co) = company
                && &ev.company != co
            {
                continue;
            }
            match ev.event_type.as_str() {
                "master.customer_upserted" => {
                    let Ok(c) = serde_json::from_value::<CustomerMaster>(ev.payload) else {
                        continue;
                    };
                    if c.validate().is_err()
                        || c.company != ev.company
                        || ev.plant.as_ref() != Some(&c.default_plant)
                        || ev.aggregate_id != format!("customer:{}", c.id)
                    {
                        continue;
                    }
                    if let Some((owner_co, owner_plant)) = customer_owners.get(&c.id)
                        && (*owner_co != ev.company || Some(owner_plant) != ev.plant.as_ref())
                    {
                        continue;
                    }
                    customer_owners
                        .entry(c.id.clone())
                        .or_insert_with(|| (ev.company.clone(), c.default_plant.clone()));
                    cat.customers.insert(c.id.clone(), c);
                }
                "master.price_list_upserted" => {
                    let Ok(pl) = serde_json::from_value::<PriceList>(ev.payload) else {
                        continue;
                    };
                    if pl.id.trim().is_empty()
                        || ev.aggregate_id != format!("price_list:{}", pl.id)
                        || pl.entries.values().any(|e| e.validate().is_err())
                    {
                        continue;
                    }
                    if let Some((owner_co, owner_plant)) = price_list_owners.get(&pl.id)
                        && (*owner_co != ev.company || *owner_plant != ev.plant)
                    {
                        continue;
                    }
                    price_list_owners
                        .entry(pl.id.clone())
                        .or_insert_with(|| (ev.company.clone(), ev.plant.clone()));
                    cat.price_lists.insert(pl.id.clone(), pl);
                }
                _ => {}
            }
        }
        Ok(cat)
    }
}
