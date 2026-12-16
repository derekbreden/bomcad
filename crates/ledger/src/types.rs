use std::collections::BTreeMap;
use std::fmt;

use chrono::{DateTime, NaiveDate};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    AccountCode, CompanyCode, CostCenter, Currency, ErpError, ErpResult, EventEnvelope, EventId,
    FxTable, JournalEntry, LotId, Money, PartId, PlantId, Qty, SerialNo, StorageLocation, Unit,
    WbsId, accounts,
};

/// Stock bucket classification (SAP MATDOC special stock & status dimensions).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StockBucket {
    /// Freely usable plant stock.
    Unrestricted,
    /// Project-dedicated ETO stock isolated by WBS element (`1330`).
    ProjectQStock(WbsId),
    /// Quality inspection / quarantine stock (`1340`).
    Quarantine,
    /// Stock in transit between plants or legal entities via STO (`1390`).
    InTransit,
    /// Blocked / on-hold stock that cannot be issued or reserved.
    Blocked,
    /// Stock physically held at an outside processor / subcontractor (`1315`).
    AtSubcontractor { vendor_id: String },
    /// Sales-order-dedicated make-to-order stock (`MSKA` special stock `E`).
    SalesOrderEStock { sales_order_id: String },
    /// Vendor-owned consignment stock on premise (`MKOL` special stock `K` — zero GL valuation
    /// until `411 K` withdrawal).
    VendorConsignmentKStock { vendor_id: String },
    /// Customer returns stock (`MARD.RETME` / `BWART 651` — blocked from ATP).
    CustomerReturns,
}

#[derive(Serialize, Deserialize)]
struct StockBucketWire {
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    vendor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sales_order_id: Option<String>,
}

impl Serialize for StockBucket {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = match self {
            Self::Unrestricted => StockBucketWire {
                kind: "unrestricted".to_string(),
                wbs_id: None,
                vendor_id: None,
                sales_order_id: None,
            },
            Self::ProjectQStock(wbs) => StockBucketWire {
                kind: "project_q_stock".to_string(),
                wbs_id: Some(wbs.clone()),
                vendor_id: None,
                sales_order_id: None,
            },
            Self::Quarantine => StockBucketWire {
                kind: "quarantine".to_string(),
                wbs_id: None,
                vendor_id: None,
                sales_order_id: None,
            },
            Self::InTransit => StockBucketWire {
                kind: "in_transit".to_string(),
                wbs_id: None,
                vendor_id: None,
                sales_order_id: None,
            },
            Self::Blocked => StockBucketWire {
                kind: "blocked".to_string(),
                wbs_id: None,
                vendor_id: None,
                sales_order_id: None,
            },
            Self::AtSubcontractor { vendor_id } => StockBucketWire {
                kind: "at_subcontractor".to_string(),
                wbs_id: None,
                vendor_id: Some(vendor_id.clone()),
                sales_order_id: None,
            },
            Self::SalesOrderEStock { sales_order_id } => StockBucketWire {
                kind: "sales_order_e_stock".to_string(),
                wbs_id: None,
                vendor_id: None,
                sales_order_id: Some(sales_order_id.clone()),
            },
            Self::VendorConsignmentKStock { vendor_id } => StockBucketWire {
                kind: "vendor_consignment_k_stock".to_string(),
                wbs_id: None,
                vendor_id: Some(vendor_id.clone()),
                sales_order_id: None,
            },
            Self::CustomerReturns => StockBucketWire {
                kind: "customer_returns".to_string(),
                wbs_id: None,
                vendor_id: None,
                sales_order_id: None,
            },
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for StockBucket {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = StockBucketWire::deserialize(deserializer)?;
        match wire.kind.as_str() {
            "unrestricted" => Ok(Self::Unrestricted),
            "project_q_stock" => {
                let wbs = wire
                    .wbs_id
                    .ok_or_else(|| serde::de::Error::missing_field("wbs_id"))?;
                Ok(Self::ProjectQStock(wbs))
            }
            "quarantine" => Ok(Self::Quarantine),
            "in_transit" => Ok(Self::InTransit),
            "blocked" => Ok(Self::Blocked),
            "at_subcontractor" => {
                let vendor_id = wire
                    .vendor_id
                    .ok_or_else(|| serde::de::Error::missing_field("vendor_id"))?;
                Ok(Self::AtSubcontractor { vendor_id })
            }
            "sales_order_e_stock" => {
                let sales_order_id = wire
                    .sales_order_id
                    .ok_or_else(|| serde::de::Error::missing_field("sales_order_id"))?;
                Ok(Self::SalesOrderEStock { sales_order_id })
            }
            "vendor_consignment_k_stock" => {
                let vendor_id = wire
                    .vendor_id
                    .ok_or_else(|| serde::de::Error::missing_field("vendor_id"))?;
                Ok(Self::VendorConsignmentKStock { vendor_id })
            }
            "customer_returns" => Ok(Self::CustomerReturns),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &[
                    "unrestricted",
                    "project_q_stock",
                    "quarantine",
                    "in_transit",
                    "blocked",
                    "at_subcontractor",
                    "sales_order_e_stock",
                    "vendor_consignment_k_stock",
                    "customer_returns",
                ],
            )),
        }
    }
}

impl StockBucket {
    pub fn description(&self) -> String {
        match self {
            Self::Unrestricted => "unrestricted stock".into(),
            Self::ProjectQStock(wbs) => format!("stock for project {wbs}"),
            Self::Quarantine => "quarantined stock".into(),
            Self::InTransit => "stock in transit".into(),
            Self::Blocked => "blocked stock".into(),
            Self::AtSubcontractor { vendor_id } => format!("stock at subcontractor {vendor_id}"),
            Self::SalesOrderEStock { sales_order_id } => format!("stock for sales order {sales_order_id}"),
            Self::VendorConsignmentKStock { vendor_id } => format!("stock on consignment from {vendor_id}"),
            Self::CustomerReturns => "customer returns".into(),
        }
    }

    pub fn is_project_q(&self) -> bool {
        matches!(self, Self::ProjectQStock(_))
    }

    pub fn is_at_subcontractor(&self) -> bool {
        matches!(self, Self::AtSubcontractor { .. })
    }

    pub fn is_sales_order_e(&self) -> bool {
        matches!(self, Self::SalesOrderEStock { .. })
    }

    pub fn is_vendor_consignment_k(&self) -> bool {
        matches!(self, Self::VendorConsignmentKStock { .. })
    }

    pub fn is_customer_returns(&self) -> bool {
        matches!(self, Self::CustomerReturns)
    }

    pub fn wbs_id(&self) -> Option<&WbsId> {
        match self {
            Self::ProjectQStock(w) => Some(w),
            _ => None,
        }
    }

    pub fn subcontractor_vendor_id(&self) -> Option<&str> {
        match self {
            Self::AtSubcontractor { vendor_id } => Some(vendor_id.as_str()),
            _ => None,
        }
    }

    pub fn sales_order_id(&self) -> Option<&str> {
        match self {
            Self::SalesOrderEStock { sales_order_id } => Some(sales_order_id.as_str()),
            _ => None,
        }
    }

    pub fn consignment_vendor_id(&self) -> Option<&str> {
        match self {
            Self::VendorConsignmentKStock { vendor_id } => Some(vendor_id.as_str()),
            _ => None,
        }
    }

    /// Returns `true` only for general plant-available unrestricted stock (never Q-stock,
    /// quarantine, in-transit, blocked, subcontractor, sales-order E-stock, vendor consignment
    /// K-stock, or customer returns).
    pub fn is_general_available(&self) -> bool {
        matches!(self, Self::Unrestricted)
    }

    pub fn can_issue_or_deliver(&self) -> bool {
        matches!(self, Self::Unrestricted | Self::ProjectQStock(_))
    }

    pub fn can_reserve(&self) -> bool {
        matches!(self, Self::Unrestricted | Self::ProjectQStock(_))
    }

    /// Maps the stock bucket and part inventory class to the canonical GL inventory account.
    pub fn inventory_account(&self, class: InventoryClass) -> AccountCode {
        match self {
            Self::ProjectQStock(_) => AccountCode::from(accounts::INVENTORY_Q_STOCK),
            Self::Quarantine | Self::CustomerReturns => {
                AccountCode::from(accounts::INVENTORY_QUARANTINE)
            }
            Self::InTransit => AccountCode::from(accounts::INTERCOMPANY_IN_TRANSIT),
            Self::AtSubcontractor { .. } => {
                AccountCode::from(accounts::INVENTORY_AT_SUBCONTRACTOR)
            }
            Self::Unrestricted
            | Self::Blocked
            | Self::SalesOrderEStock { .. }
            | Self::VendorConsignmentKStock { .. } => class.inventory_account(),
        }
    }
}

impl fmt::Display for StockBucket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unrestricted => f.write_str("unrestricted"),
            Self::ProjectQStock(wbs) => write!(f, "project_q_stock:{wbs}"),
            Self::Quarantine => f.write_str("quarantine"),
            Self::InTransit => f.write_str("in_transit"),
            Self::Blocked => f.write_str("blocked"),
            Self::AtSubcontractor { vendor_id } => write!(f, "at_subcontractor:{vendor_id}"),
            Self::SalesOrderEStock { sales_order_id } => {
                write!(f, "sales_order_e:{sales_order_id}")
            }
            Self::VendorConsignmentKStock { vendor_id } => {
                write!(f, "vendor_consignment_k:{vendor_id}")
            }
            Self::CustomerReturns => f.write_str("customer_returns"),
        }
    }
}

/// Inventory material class controlling the unrestricted/blocked GL inventory account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum InventoryClass {
    #[default]
    Raw,
    Wip,
    FinishedGoods,
}

impl InventoryClass {
    pub fn inventory_account(self) -> AccountCode {
        match self {
            Self::Raw => AccountCode::from(accounts::INVENTORY_RAW),
            Self::Wip => AccountCode::from(accounts::INVENTORY_WIP),
            Self::FinishedGoods => AccountCode::from(accounts::INVENTORY_FG),
        }
    }
}

/// SAP batch shelf-life expiration (`MCHA.VFDAT`) and manufacture date (`MCHA.HSDAT`),
/// stored in a side-map on [`crate::StockLedger`] so 7-dimensional [`StockKey`] fields remain unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchDates {
    /// Expiration / best-before date (`MCHA.VFDAT`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vfdat: Option<NaiveDate>,
    /// Date of manufacture (`MCHA.HSDAT`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hsdat: Option<NaiveDate>,
}

impl BatchDates {
    pub fn new(vfdat: Option<NaiveDate>, hsdat: Option<NaiveDate>) -> Self {
        Self { vfdat, hsdat }
    }

    /// Returns `true` when the batch is usable on `date` with at least `min_remaining_days`
    /// (`MARA.MHDRZ`) shelf life remaining (`vfdat >= date + min_remaining_days`), or has no expiry.
    pub fn is_usable_on(&self, date: NaiveDate, min_remaining_days: u32) -> bool {
        match self.vfdat {
            None => true,
            Some(vfdat) => {
                let required = date
                    .checked_add_signed(chrono::TimeDelta::days(i64::from(min_remaining_days)))
                    .unwrap_or(NaiveDate::MAX);
                vfdat >= required
            }
        }
    }
}

/// Event payload for `stock.batch_dates_recorded` persisting batch `VFDAT`/`HSDAT` metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchDatesRecordedPayload {
    pub company: CompanyCode,
    pub plant: PlantId,
    pub part_id: PartId,
    pub lot_id: LotId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vfdat: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hsdat: Option<NaiveDate>,
}

/// Canonical 7-dimensional MATDOC stock key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StockKey {
    pub company: CompanyCode,
    pub plant: PlantId,
    pub storage_location: StorageLocation,
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
}

impl StockKey {
    pub fn new(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        bucket: StockBucket,
        lot_id: Option<LotId>,
        serial_no: Option<SerialNo>,
    ) -> Self {
        Self {
            company: company.into(),
            plant: plant.into(),
            storage_location: storage_location.into(),
            part_id: part_id.into(),
            bucket,
            lot_id,
            serial_no,
        }
    }

    pub fn as_tuple(
        &self,
    ) -> (
        CompanyCode,
        PlantId,
        StorageLocation,
        PartId,
        StockBucket,
        Option<LotId>,
        Option<SerialNo>,
    ) {
        (
            self.company.clone(),
            self.plant.clone(),
            self.storage_location.clone(),
            self.part_id.clone(),
            self.bucket.clone(),
            self.lot_id.clone(),
            self.serial_no.clone(),
        )
    }

    pub fn pool_slug(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}",
            self.company,
            self.plant,
            self.storage_location,
            self.part_id,
            self.bucket,
            self.lot_id.as_ref().map(|l| l.as_str()).unwrap_or("-"),
            self.serial_no.as_ref().map(|s| s.as_str()).unwrap_or("-"),
        )
    }
}

impl
    From<(
        CompanyCode,
        PlantId,
        StorageLocation,
        PartId,
        StockBucket,
        Option<LotId>,
        Option<SerialNo>,
    )> for StockKey
{
    fn from(
        t: (
            CompanyCode,
            PlantId,
            StorageLocation,
            PartId,
            StockBucket,
            Option<LotId>,
            Option<SerialNo>,
        ),
    ) -> Self {
        Self {
            company: t.0,
            plant: t.1,
            storage_location: t.2,
            part_id: t.3,
            bucket: t.4,
            lot_id: t.5,
            serial_no: t.6,
        }
    }
}

/// Inventory valuation method per part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum ValuationMethod {
    #[default]
    Fifo,
    MovingAverage,
    StandardCost {
        #[serde(with = "rust_decimal::serde::str")]
        standard_unit_cost: Decimal,
    },
}

/// Per-part stock & valuation configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartValuationConfig {
    pub part_id: PartId,
    #[serde(default)]
    pub non_stock: bool,
    pub base_unit: Unit,
    pub valuation_method: ValuationMethod,
    pub inventory_class: InventoryClass,
    pub currency: Currency,
    /// Optional explicit per-part conversion factors into `base_unit` (e.g., `Pack -> 100 Ea`).
    #[serde(default)]
    pub unit_factors: BTreeMap<Unit, Decimal>,
}

impl PartValuationConfig {
    pub fn new(
        part_id: impl Into<PartId>,
        base_unit: Unit,
        valuation_method: ValuationMethod,
        inventory_class: InventoryClass,
        currency: Currency,
    ) -> Self {
        Self {
            part_id: part_id.into(),
            non_stock: false,
            base_unit,
            valuation_method,
            inventory_class,
            currency,
            unit_factors: BTreeMap::new(),
        }
    }

    pub fn with_unit_factor(mut self, from_unit: Unit, factor_to_base: Decimal) -> Self {
        self.unit_factors.insert(from_unit, factor_to_base);
        self
    }

    /// Converts a transaction quantity into this part's base stock unit.
    pub fn to_base_qty(&self, qty: Qty) -> ErpResult<Qty> {
        if qty.unit == self.base_unit {
            return Ok(qty);
        }
        if let Some(factor) = self.unit_factors.get(&qty.unit) {
            if *factor <= Decimal::ZERO {
                return Err(ErpError::Validation(format!(
                    "unit conversion factor for {} must be positive",
                    qty.unit
                )));
            }
            let converted = qty.value.checked_mul(*factor).ok_or_else(|| {
                ErpError::Validation(format!(
                    "unit conversion overflow for {} ({} * {})",
                    qty.unit, qty.value, factor
                ))
            })?;
            return Ok(Qty::new(converted.normalize(), self.base_unit));
        }
        qty.convert_to(self.base_unit)
    }
}

mod company_parts_serde {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        map: &BTreeMap<(CompanyCode, PartId), PartValuationConfig>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut nested: BTreeMap<&CompanyCode, BTreeMap<&PartId, &PartValuationConfig>> =
            BTreeMap::new();
        for ((co, pid), cfg) in map {
            nested.entry(co).or_default().insert(pid, cfg);
        }
        nested.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<(CompanyCode, PartId), PartValuationConfig>, D::Error> {
        let nested =
            BTreeMap::<CompanyCode, BTreeMap<PartId, PartValuationConfig>>::deserialize(deserializer)?;
        let mut flat = BTreeMap::new();
        for (co, by_part) in nested {
            for (pid, cfg) in by_part {
                flat.insert((co.clone(), pid), cfg);
            }
        }
        Ok(flat)
    }
}

/// Policy registry governing part base units, valuation methods, inventory classes, and currencies.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerPolicy {
    pub default_currency: Currency,
    pub default_base_unit: Unit,
    pub default_valuation: ValuationMethod,
    pub default_inventory_class: InventoryClass,
    pub writer_id: String,
    pub parts: BTreeMap<PartId, PartValuationConfig>,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        with = "company_parts_serde"
    )]
    pub company_parts: BTreeMap<(CompanyCode, PartId), PartValuationConfig>,
    pub company_currencies: BTreeMap<CompanyCode, Currency>,
    pub fx_table: FxTable,
}

impl Default for LedgerPolicy {
    fn default() -> Self {
        Self {
            default_currency: Currency::USD,
            default_base_unit: Unit::Ea,
            default_valuation: ValuationMethod::Fifo,
            default_inventory_class: InventoryClass::Raw,
            writer_id: "ledger".to_string(),
            parts: BTreeMap::new(),
            company_parts: BTreeMap::new(),
            company_currencies: BTreeMap::new(),
            fx_table: FxTable::new(),
        }
    }
}

impl LedgerPolicy {
    pub fn new(default_currency: Currency) -> Self {
        Self {
            default_currency,
            ..Self::default()
        }
    }

    pub fn with_writer(mut self, writer_id: impl Into<String>) -> Self {
        self.writer_id = writer_id.into();
        self
    }

    pub fn with_company_currency(
        mut self,
        company: impl Into<CompanyCode>,
        currency: Currency,
    ) -> Self {
        self.company_currencies.insert(company.into(), currency);
        self
    }

    pub fn with_part(mut self, config: PartValuationConfig) -> Self {
        self.parts.insert(config.part_id.clone(), config);
        self
    }

    pub fn register_part(&mut self, config: PartValuationConfig) {
        self.parts.insert(config.part_id.clone(), config);
    }

    pub fn with_company_part(
        mut self,
        company: impl Into<CompanyCode>,
        config: PartValuationConfig,
    ) -> Self {
        self.register_company_part(company, config);
        self
    }

    pub fn register_company_part(
        &mut self,
        company: impl Into<CompanyCode>,
        config: PartValuationConfig,
    ) {
        self.company_parts
            .insert((company.into(), config.part_id.clone()), config);
    }

    pub fn register_company_currency(&mut self, company: impl Into<CompanyCode>, currency: Currency) {
        self.company_currencies.insert(company.into(), currency);
    }

    pub fn functional_currency(&self, company: &CompanyCode) -> Currency {
        self.company_currencies
            .get(company)
            .copied()
            .unwrap_or(self.default_currency)
    }

    fn convert_standard_cost(
        &self,
        standard_unit_cost: Decimal,
        from_ccy: Currency,
        to_ccy: Currency,
    ) -> Option<Decimal> {
        if from_ccy == to_ccy {
            return Some(standard_unit_cost);
        }
        let rate = self.fx_table.rate(from_ccy, to_ccy, NaiveDate::MAX).ok()?;
        let converted = standard_unit_cost.checked_mul(rate)?;
        Some(
            converted
                .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
                .normalize(),
        )
    }

    fn adapt_part_config_currency(
        &self,
        mut cfg: PartValuationConfig,
        target_ccy: Currency,
    ) -> PartValuationConfig {
        if cfg.currency != target_ccy {
            if let ValuationMethod::StandardCost { standard_unit_cost } = cfg.valuation_method {
                cfg.valuation_method = self
                    .convert_standard_cost(standard_unit_cost, cfg.currency, target_ccy)
                    .map(|converted| ValuationMethod::StandardCost {
                        standard_unit_cost: converted,
                    })
                    .unwrap_or(ValuationMethod::Fifo);
            }
            cfg.currency = target_ccy;
        }
        cfg
    }

    pub fn part_config_for(&self, company: &CompanyCode, part_id: &PartId) -> PartValuationConfig {
        let target_ccy = self.functional_currency(company);
        if let Some(cfg) = self
            .company_parts
            .get(&(company.clone(), part_id.clone()))
        {
            return self.adapt_part_config_currency(cfg.clone(), target_ccy);
        }
        if let Some(cfg) = self.parts.get(part_id) {
            return self.adapt_part_config_currency(cfg.clone(), target_ccy);
        }
        let default_cfg = PartValuationConfig {
            part_id: part_id.clone(),
            non_stock: false,
            base_unit: self.default_base_unit,
            valuation_method: self.default_valuation,
            inventory_class: self.default_inventory_class,
            currency: self.default_currency,
            unit_factors: BTreeMap::new(),
        };
        self.adapt_part_config_currency(default_cfg, target_ccy)
    }

    pub fn part_config(&self, company: &CompanyCode, part_id: &PartId) -> PartValuationConfig {
        self.part_config_for(company, part_id)
    }
}

/// Full SAP MATDOC movement type vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovementType {
    /// SAP 101: Goods receipt against Purchase Order.
    GoodsReceiptPo,
    /// SAP 201: Supplies taken for internal use.
    InternalUse,
    /// SAP 261: Goods issue to Production / Work Order (into WIP `1310`).
    GoodsIssueToOrder,
    /// SAP 101-WO: Goods receipt of manufactured assembly from Work Order (from WIP `1310`).
    GoodsReceiptFromOrder,
    /// SAP 531: Goods receipt of co-product / by-product (e.g. machining swarf / recoverable drop)
    /// from Production Order — debits inventory (`1300`/`1320`/`1330`) and credits WIP (`1310`).
    ByProductReceipt531,
    /// SAP 311: Storage location transfer within a plant.
    StorageTransfer,
    /// SAP 301: Direct plant-to-plant transfer within a company.
    PlantTransfer,
    /// SAP 641: Stock Transport Order goods issue into `InTransit` (`1390`).
    StoShip,
    /// SAP 101-STO: Stock Transport Order goods receipt out of `InTransit` (`1390`).
    StoReceive,
    /// SAP 601: Sales delivery to customer (`5000` COGS or `5050` Intercompany COGS).
    SalesDelivery,
    /// SAP 551: Scrap write-off (`5120` Scrap/Cycle-Count Variance).
    Scrap,
    /// Stock already owned when opening the books, offset to opening equity.
    OpeningStock,
    /// SAP 701 (+ gain) / 702 (- loss): Physical inventory cycle-count adjustment (`5120`).
    CycleCountAdjustment,
    /// SAP 322: Transfer from unrestricted / Q-stock into Quarantine (`1340`).
    MoveToQuarantine,
    /// SAP 321: Release from Quarantine (`1340`) into unrestricted / Q-stock / blocked.
    ReleaseFromQuarantine,
    /// Soft reservation against available stock (non-financial).
    Reserve,
    /// Release of a prior soft reservation (non-financial).
    Unreserve,
    /// SAP 541: Transfer of components/WIP from plant inventory (`1300`/`1310`/`1320`/`1330`)
    /// to outside processor / subcontractor stock (`1315`), preserving exact FIFO layer cost.
    TransferToSubcontractor,
    /// SAP 543 / 101-SUB: Return from subcontractor (`1315`) into WIP (`1310`) or FG (`1320`)
    /// with atomic outside-processing vendor service fee capitalization (`Dr 1310/1320 / Cr 2110`).
    ReceiveFromSubcontractor,
    /// Landed cost capitalization (`Dr 1300/1330 / Cr 2110 GR/IR`) onto open FIFO/MA inventory layers.
    LandedCostCapitalization,
    /// SAP MR21 / CK40N: Standard-cost inventory revaluation across on-hand `STD:*` layers.
    StandardCostRevaluation,
    /// Immutable reversal of a previously posted movement.
    Reversal,
}

impl MovementType {
    pub fn sap_code(self) -> &'static str {
        match self {
            Self::GoodsReceiptPo => "101",
            Self::InternalUse => "201",
            Self::GoodsIssueToOrder => "261",
            Self::GoodsReceiptFromOrder => "101-WO",
            Self::ByProductReceipt531 => "531",
            Self::StorageTransfer => "311",
            Self::PlantTransfer => "301",
            Self::StoShip => "641",
            Self::StoReceive => "101-STO",
            Self::SalesDelivery => "601",
            Self::Scrap => "551",
            Self::OpeningStock => "561",
            Self::CycleCountAdjustment => "701/702",
            Self::MoveToQuarantine => "322",
            Self::ReleaseFromQuarantine => "321",
            Self::Reserve => "RES",
            Self::Unreserve => "UNRES",
            Self::TransferToSubcontractor => "541",
            Self::ReceiveFromSubcontractor => "101-SUB",
            Self::LandedCostCapitalization => "LC-CAP",
            Self::StandardCostRevaluation => "MR21",
            Self::Reversal => "REV",
        }
    }

    pub fn sap_code_for_qty(self, qty: Decimal) -> &'static str {
        match self {
            Self::CycleCountAdjustment => {
                if qty >= Decimal::ZERO {
                    "701"
                } else {
                    "702"
                }
            }
            other => other.sap_code(),
        }
    }

    /// Canonical event type string defined in `docs/architecture/ERP-CONTRACTS.md`.
    pub fn event_type(self) -> &'static str {
        match self {
            Self::GoodsReceiptPo => "stock.received",
            Self::InternalUse | Self::GoodsIssueToOrder | Self::SalesDelivery => "stock.issued",
            Self::GoodsReceiptFromOrder => "stock.build_completed",
            Self::ByProductReceipt531 => "stock.byproduct_received",
            Self::StorageTransfer | Self::PlantTransfer => "stock.transferred",
            Self::StoShip => "stock.sto_shipped",
            Self::StoReceive => "stock.sto_received",
            Self::Scrap => "stock.scrapped",
            Self::OpeningStock => "stock.opened",
            Self::CycleCountAdjustment => "stock.cycle_counted",
            Self::MoveToQuarantine => "stock.quarantined",
            Self::ReleaseFromQuarantine => "stock.released",
            Self::Reserve => "stock.reserved",
            Self::Unreserve => "stock.unreserved",
            Self::TransferToSubcontractor => "stock.subcontract_issued",
            Self::ReceiveFromSubcontractor => "stock.subcontract_received",
            Self::LandedCostCapitalization => "stock.landed_cost_capitalized",
            Self::StandardCostRevaluation => "stock.revalued",
            Self::Reversal => "stock.reversed",
        }
    }

    pub fn is_financial(self) -> bool {
        !matches!(self, Self::Reserve | Self::Unreserve)
    }
}

impl fmt::Display for MovementType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}({})", self.sap_code())
    }
}

/// Command for [`crate::LedgerService::revalue_standard_cost`] updating all on-hand `STD:*`
/// cost layers for a part atomically with its GL inventory/variance journal entry (`MR21`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandardCostRevaluationCommand {
    pub company: CompanyCode,
    pub part_id: PartId,
    pub posting_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub new_standard_cost: Decimal,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variance_account: Option<AccountCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<CostCenter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
}

/// Input command for [`crate::LedgerService::post_movement`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovementRequest {
    pub movement_type: MovementType,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub storage_location: StorageLocation,
    pub part_id: PartId,
    pub qty: Qty,
    pub posting_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_at: Option<DateTime<chrono::Utc>>,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dest_plant: Option<PlantId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dest_storage_location: Option<StorageLocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dest_bucket: Option<StockBucket>,
    /// Transaction unit cost per `qty.unit`.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub unit_cost: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<Currency>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub fx_rate: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
    /// Optional planned issue quantity for 261 manufacturing usage variance (`5110`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planned_qty: Option<Qty>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<CostCenter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_company: Option<CompanyCode>,
    /// Source plant holding `InTransit` stock for `StoReceive`. Defaults to `plant`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_plant: Option<PlantId>,
    /// Source storage location holding `InTransit` stock for `StoReceive`. Defaults to `storage_location`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_storage_location: Option<StorageLocation>,
    #[serde(default)]
    pub consume_reservation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverses_event_id: Option<EventId>,
    /// Outside-processing vendor service fee total (for `ReceiveFromSubcontractor`) or
    /// total landed cost capitalization amount (for `LandedCostCapitalization`).
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub service_fee_total: Option<Decimal>,
    /// Optional destination inventory class override (e.g., `InventoryClass::Wip` `1310` or
    /// `InventoryClass::FinishedGoods` `1320` on `ReceiveFromSubcontractor`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dest_inventory_class: Option<InventoryClass>,
    /// Optional specific FIFO layer ID to capitalize landed cost onto (for `LandedCostCapitalization`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_layer_id: Option<String>,
}

impl MovementRequest {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn base(
        movement_type: MovementType,
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        posting_date: NaiveDate,
        reference: impl Into<String>,
    ) -> Self {
        Self {
            movement_type,
            company: company.into(),
            plant: plant.into(),
            storage_location: storage_location.into(),
            part_id: part_id.into(),
            qty,
            posting_date,
            occurred_at: None,
            bucket: StockBucket::Unrestricted,
            dest_plant: None,
            dest_storage_location: None,
            dest_bucket: None,
            unit_cost: None,
            currency: None,
            fx_rate: None,
            lot_id: None,
            serial_no: None,
            reference: reference.into(),
            order_id: None,
            planned_qty: None,
            wbs_id: None,
            cost_center: None,
            partner_company: None,
            source_plant: None,
            source_storage_location: None,
            consume_reservation: false,
            reason: None,
            git_commit: None,
            correlation_id: None,
            reverses_event_id: None,
            service_fee_total: None,
            dest_inventory_class: None,
            target_layer_id: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn goods_receipt_po(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        unit_cost: Decimal,
        posting_date: NaiveDate,
        po_reference: impl Into<String>,
    ) -> Self {
        let mut r = Self::base(
            MovementType::GoodsReceiptPo,
            company,
            plant,
            storage_location,
            part_id,
            qty,
            posting_date,
            po_reference,
        );
        r.unit_cost = Some(unit_cost);
        r
    }

    pub fn goods_issue_to_order(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        posting_date: NaiveDate,
        order_id: impl Into<String>,
    ) -> Self {
        let oid = order_id.into();
        let mut r = Self::base(
            MovementType::GoodsIssueToOrder,
            company,
            plant,
            storage_location,
            part_id,
            qty,
            posting_date,
            oid.clone(),
        );
        r.order_id = Some(oid);
        r
    }

    #[allow(clippy::too_many_arguments)]
    pub fn goods_receipt_from_order(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        actual_unit_cost: Decimal,
        posting_date: NaiveDate,
        order_id: impl Into<String>,
    ) -> Self {
        let oid = order_id.into();
        let mut r = Self::base(
            MovementType::GoodsReceiptFromOrder,
            company,
            plant,
            storage_location,
            part_id,
            qty,
            posting_date,
            oid.clone(),
        );
        r.order_id = Some(oid);
        r.unit_cost = Some(actual_unit_cost);
        r
    }

    /// SAP `531`: Receipt of a co-product / by-product (machining swarf, bar drop, or co-product)
    /// from a production order — debits destination inventory and credits `1310` WIP.
    #[allow(clippy::too_many_arguments)]
    pub fn by_product_receipt_531(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        recovery_unit_cost: Decimal,
        posting_date: NaiveDate,
        order_id: impl Into<String>,
    ) -> Self {
        let oid = order_id.into();
        let mut r = Self::base(
            MovementType::ByProductReceipt531,
            company,
            plant,
            storage_location,
            part_id,
            qty,
            posting_date,
            oid.clone(),
        );
        r.order_id = Some(oid);
        r.unit_cost = Some(recovery_unit_cost);
        r
    }

    #[allow(clippy::too_many_arguments)]
    pub fn storage_transfer(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        from_location: impl Into<StorageLocation>,
        to_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        posting_date: NaiveDate,
        reference: impl Into<String>,
    ) -> Self {
        let mut r = Self::base(
            MovementType::StorageTransfer,
            company,
            plant,
            from_location,
            part_id,
            qty,
            posting_date,
            reference,
        );
        r.dest_storage_location = Some(to_location.into());
        r
    }

    #[allow(clippy::too_many_arguments)]
    pub fn plant_transfer(
        company: impl Into<CompanyCode>,
        from_plant: impl Into<PlantId>,
        from_location: impl Into<StorageLocation>,
        to_plant: impl Into<PlantId>,
        to_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        posting_date: NaiveDate,
        reference: impl Into<String>,
    ) -> Self {
        let mut r = Self::base(
            MovementType::PlantTransfer,
            company,
            from_plant,
            from_location,
            part_id,
            qty,
            posting_date,
            reference,
        );
        r.dest_plant = Some(to_plant.into());
        r.dest_storage_location = Some(to_location.into());
        r
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sto_ship(
        company: impl Into<CompanyCode>,
        from_plant: impl Into<PlantId>,
        from_location: impl Into<StorageLocation>,
        to_plant: impl Into<PlantId>,
        to_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        posting_date: NaiveDate,
        sto_reference: impl Into<String>,
    ) -> Self {
        let mut r = Self::base(
            MovementType::StoShip,
            company,
            from_plant,
            from_location,
            part_id,
            qty,
            posting_date,
            sto_reference,
        );
        r.dest_plant = Some(to_plant.into());
        r.dest_storage_location = Some(to_location.into());
        r.dest_bucket = Some(StockBucket::InTransit);
        r
    }

    pub fn sto_receive(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        posting_date: NaiveDate,
        sto_reference: impl Into<String>,
    ) -> Self {
        let mut r = Self::base(
            MovementType::StoReceive,
            company,
            plant,
            storage_location,
            part_id,
            qty,
            posting_date,
            sto_reference,
        );
        r.dest_bucket = Some(StockBucket::Unrestricted);
        r
    }

    pub fn sales_delivery(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        posting_date: NaiveDate,
        so_reference: impl Into<String>,
    ) -> Self {
        Self::base(
            MovementType::SalesDelivery,
            company,
            plant,
            storage_location,
            part_id,
            qty,
            posting_date,
            so_reference,
        )
    }

    pub fn scrap(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        posting_date: NaiveDate,
        reference: impl Into<String>,
    ) -> Self {
        Self::base(
            MovementType::Scrap,
            company,
            plant,
            storage_location,
            part_id,
            qty,
            posting_date,
            reference,
        )
    }

    pub fn cycle_count(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty_delta: Qty,
        posting_date: NaiveDate,
        reference: impl Into<String>,
    ) -> Self {
        Self::base(
            MovementType::CycleCountAdjustment,
            company,
            plant,
            storage_location,
            part_id,
            qty_delta,
            posting_date,
            reference,
        )
    }

    pub fn move_to_quarantine(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        posting_date: NaiveDate,
        reference: impl Into<String>,
    ) -> Self {
        let mut r = Self::base(
            MovementType::MoveToQuarantine,
            company,
            plant,
            storage_location,
            part_id,
            qty,
            posting_date,
            reference,
        );
        r.dest_bucket = Some(StockBucket::Quarantine);
        r
    }

    pub fn release_from_quarantine(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        posting_date: NaiveDate,
        reference: impl Into<String>,
    ) -> Self {
        let mut r = Self::base(
            MovementType::ReleaseFromQuarantine,
            company,
            plant,
            storage_location,
            part_id,
            qty,
            posting_date,
            reference,
        );
        r.bucket = StockBucket::Quarantine;
        r.dest_bucket = Some(StockBucket::Unrestricted);
        r
    }

    pub fn reserve(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        posting_date: NaiveDate,
        reference: impl Into<String>,
    ) -> Self {
        Self::base(
            MovementType::Reserve,
            company,
            plant,
            storage_location,
            part_id,
            qty,
            posting_date,
            reference,
        )
    }

    pub fn unreserve(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        qty: Qty,
        posting_date: NaiveDate,
        reference: impl Into<String>,
    ) -> Self {
        Self::base(
            MovementType::Unreserve,
            company,
            plant,
            storage_location,
            part_id,
            qty,
            posting_date,
            reference,
        )
    }

    /// SAP `541`: Transfer stock from plant inventory (`1300`/`1310`/`1320`/`1330`) to
    /// `StockBucket::AtSubcontractor { vendor_id }` (`1315`), preserving exact FIFO cost layers.
    #[allow(clippy::too_many_arguments)]
    pub fn transfer_to_subcontractor(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        vendor_id: impl Into<String>,
        qty: Qty,
        posting_date: NaiveDate,
        reference: impl Into<String>,
    ) -> Self {
        let mut r = Self::base(
            MovementType::TransferToSubcontractor,
            company,
            plant,
            storage_location,
            part_id,
            qty,
            posting_date,
            reference,
        );
        r.dest_bucket = Some(StockBucket::AtSubcontractor {
            vendor_id: vendor_id.into(),
        });
        r
    }

    /// SAP `543` / `101-SUB`: Receive processed parts back from `StockBucket::AtSubcontractor`
    /// (`1315`) into WIP (`1310`) or FG (`1320`), atomically capitalizing `service_fee_total`
    /// (`Dr 1310/1320 / Cr 2110 GR/IR`) into the received cost layers.
    #[allow(clippy::too_many_arguments)]
    pub fn receive_from_subcontractor(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        vendor_id: impl Into<String>,
        qty: Qty,
        service_fee_total: Decimal,
        posting_date: NaiveDate,
        reference: impl Into<String>,
    ) -> Self {
        let mut r = Self::base(
            MovementType::ReceiveFromSubcontractor,
            company,
            plant,
            storage_location,
            part_id,
            qty,
            posting_date,
            reference,
        );
        r.bucket = StockBucket::AtSubcontractor {
            vendor_id: vendor_id.into(),
        };
        r.dest_bucket = Some(StockBucket::Unrestricted);
        r.service_fee_total = Some(service_fee_total);
        r
    }

    /// Capitalize landed cost (freight, customs brokerage, Section 301 tariffs) onto open
    /// FIFO/MovingAverage inventory layers (`Dr 1300/1330 / Cr 2110 GR/IR`).
    #[allow(clippy::too_many_arguments)]
    pub fn capitalize_landed_cost(
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        storage_location: impl Into<StorageLocation>,
        part_id: impl Into<PartId>,
        amount_total: Decimal,
        posting_date: NaiveDate,
        reference: impl Into<String>,
    ) -> Self {
        let mut r = Self::base(
            MovementType::LandedCostCapitalization,
            company,
            plant,
            storage_location,
            part_id,
            Qty::new(Decimal::ZERO, Unit::Ea),
            posting_date,
            reference,
        );
        r.service_fee_total = Some(amount_total);
        r
    }

    pub fn with_service_fee_total(mut self, fee: Decimal) -> Self {
        self.service_fee_total = Some(fee);
        self
    }

    pub fn with_dest_inventory_class(mut self, class: InventoryClass) -> Self {
        self.dest_inventory_class = Some(class);
        self
    }

    pub fn with_target_layer_id(mut self, layer_id: impl Into<String>) -> Self {
        self.target_layer_id = Some(layer_id.into());
        self
    }

    pub fn with_bucket(mut self, bucket: StockBucket) -> Self {
        self.bucket = bucket;
        self
    }

    pub fn with_dest_bucket(mut self, bucket: StockBucket) -> Self {
        self.dest_bucket = Some(bucket);
        self
    }

    pub fn with_dest_location(mut self, loc: impl Into<StorageLocation>) -> Self {
        self.dest_storage_location = Some(loc.into());
        self
    }

    pub fn with_dest_plant(mut self, plant: impl Into<PlantId>) -> Self {
        self.dest_plant = Some(plant.into());
        self
    }

    pub fn with_unit_cost(mut self, cost: Decimal) -> Self {
        self.unit_cost = Some(cost);
        self
    }

    pub fn with_currency(mut self, currency: Currency) -> Self {
        self.currency = Some(currency);
        self
    }

    pub fn with_fx_rate(mut self, fx_rate: Decimal) -> Self {
        self.fx_rate = Some(fx_rate);
        self
    }

    pub fn with_lot(mut self, lot_id: impl Into<LotId>) -> Self {
        self.lot_id = Some(lot_id.into());
        self
    }

    pub fn with_serial(mut self, serial_no: impl Into<SerialNo>) -> Self {
        self.serial_no = Some(serial_no.into());
        self
    }

    pub fn with_order_id(mut self, order_id: impl Into<String>) -> Self {
        self.order_id = Some(order_id.into());
        self
    }

    pub fn with_planned_qty(mut self, planned_qty: Qty) -> Self {
        self.planned_qty = Some(planned_qty);
        self
    }

    pub fn with_wbs(mut self, wbs_id: impl Into<WbsId>) -> Self {
        self.wbs_id = Some(wbs_id.into());
        self
    }

    pub fn with_cost_center(mut self, cc: impl Into<CostCenter>) -> Self {
        self.cost_center = Some(cc.into());
        self
    }

    pub fn with_partner_company(mut self, partner: impl Into<CompanyCode>) -> Self {
        self.partner_company = Some(partner.into());
        self
    }

    pub fn with_source_transit(
        mut self,
        plant: impl Into<PlantId>,
        location: impl Into<StorageLocation>,
    ) -> Self {
        self.source_plant = Some(plant.into());
        self.source_storage_location = Some(location.into());
        self
    }

    pub fn with_consume_reservation(mut self, consume: bool) -> Self {
        self.consume_reservation = consume;
        self
    }

    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    pub fn with_git_commit(mut self, sha: impl Into<String>) -> Self {
        self.git_commit = Some(sha.into());
        self
    }

    pub fn with_occurred_at(mut self, at: DateTime<chrono::Utc>) -> Self {
        self.occurred_at = Some(at);
        self
    }

    pub fn with_correlation_id(mut self, corr: impl Into<String>) -> Self {
        self.correlation_id = Some(corr.into());
        self
    }
}

/// Active inventory cost layer held in a [`StockKey`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostLayer {
    pub layer_id: String,
    pub received_at: DateTime<chrono::Utc>,
    pub source_event_id: EventId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_value: Decimal,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_class: Option<InventoryClass>,
}

/// Immutable per-layer quantity & valuation delta recorded inside every `stock.*` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerDelta {
    pub stock_key: StockKey,
    pub layer_id: String,
    pub received_at: DateTime<chrono::Utc>,
    pub source_event_id: EventId,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_delta: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub value_delta: Decimal,
    pub currency: Currency,
    pub base_unit: Unit,
    pub inventory_class: InventoryClass,
    pub valuation_method: ValuationMethod,
}

/// Soft reservation delta recorded inside `stock.reserved` / `stock.unreserved` / `stock.issued` events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReservationDelta {
    pub stock_key: StockKey,
    #[serde(with = "rust_decimal::serde::str")]
    pub reserved_delta: Decimal,
    pub base_unit: Unit,
    pub currency: Currency,
    pub inventory_class: InventoryClass,
    pub valuation_method: ValuationMethod,
}

/// Self-contained MATDOC event payload stored in `EventEnvelope.payload` for all `stock.*` events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockEventPayload {
    pub movement_type: MovementType,
    pub sap_code: String,
    pub part_id: PartId,
    pub posting_date: NaiveDate,
    pub reference: String,
    pub base_unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub base_qty: Decimal,
    pub tx_qty: Qty,
    pub currency: Currency,
    pub valuation_method: ValuationMethod,
    pub inventory_class: InventoryClass,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_value: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variance_account: Option<AccountCode>,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub variance_amount: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_key: Option<StockKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dest_key: Option<StockKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_company: Option<CompanyCode>,
    /// Exact signed delta applied to `1310` WIP subledger for `order_id`.
    #[serde(with = "rust_decimal::serde::str")]
    pub wip_delta: Decimal,
    pub layer_deltas: Vec<LayerDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reservation_deltas: Vec<ReservationDelta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_event_id: Option<EventId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_event_id: Option<EventId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Result returned by [`crate::LedgerService::post_movement`] and [`crate::LedgerService::reverse_movement`].
#[derive(Debug, Clone)]
pub struct PostMovementResult {
    pub stock_event_id: EventId,
    pub stock_events: Vec<EventEnvelope>,
    pub journal_events: Vec<EventEnvelope>,
    pub journal_entry: Option<JournalEntry>,
    pub base_qty: Qty,
    pub total_value: Money,
    pub variance: Option<(AccountCode, Money)>,
}
