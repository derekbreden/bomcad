use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use bomcad_erp_core::{
    AccountCode, BinId, CompanyCode, Currency, CustomerId, ErpError, PartId, PlantId, Revision,
    SerialNo, StorageLocation, Unit, VendorId, WbsId,
};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::customer_document::CustomerDocument;

pub(crate) fn default_true() -> bool {
    true
}

fn default_fiscal_year_start_month() -> u8 {
    1
}

fn default_one_u32() -> u32 {
    1
}

/// Discriminator for all 21 core business master and transactional records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Company,
    Plant,
    WarehouseBin,
    Customer,
    Vendor,
    Item,
    ServiceItem,
    Bom,
    Routing,
    WorkCenter,
    SalesOrder,
    QuoteEstimate,
    WorkOrder,
    PurchaseOrder,
    PurchaseRequisition,
    PlannedOrder,
    FixedAsset,
    Loan,
    TaxProfile,
    RecurringSchedule,
    BankConnection,
}

impl EntityKind {
    pub const ALL: [Self; 21] = [
        Self::Company,
        Self::Plant,
        Self::WarehouseBin,
        Self::Customer,
        Self::Vendor,
        Self::Item,
        Self::ServiceItem,
        Self::Bom,
        Self::Routing,
        Self::WorkCenter,
        Self::SalesOrder,
        Self::QuoteEstimate,
        Self::WorkOrder,
        Self::PurchaseOrder,
        Self::PurchaseRequisition,
        Self::PlannedOrder,
        Self::FixedAsset,
        Self::Loan,
        Self::TaxProfile,
        Self::RecurringSchedule,
        Self::BankConnection,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Company => "company",
            Self::Plant => "plant",
            Self::WarehouseBin => "warehouse_bin",
            Self::Customer => "customer",
            Self::Vendor => "vendor",
            Self::Item => "item",
            Self::ServiceItem => "service_item",
            Self::Bom => "bom",
            Self::Routing => "routing",
            Self::WorkCenter => "work_center",
            Self::SalesOrder => "sales_order",
            Self::QuoteEstimate => "quote_estimate",
            Self::WorkOrder => "work_order",
            Self::PurchaseOrder => "purchase_order",
            Self::PurchaseRequisition => "purchase_requisition",
            Self::PlannedOrder => "planned_order",
            Self::FixedAsset => "fixed_asset",
            Self::Loan => "loan",
            Self::TaxProfile => "tax_profile",
            Self::RecurringSchedule => "recurring_schedule",
            Self::BankConnection => "bank_connection",
        }
    }
}

impl fmt::Display for EntityKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EntityKind {
    type Err = ErpError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "company" => Ok(Self::Company),
            "plant" => Ok(Self::Plant),
            "warehouse_bin" => Ok(Self::WarehouseBin),
            "customer" => Ok(Self::Customer),
            "vendor" => Ok(Self::Vendor),
            "item" => Ok(Self::Item),
            "service_item" => Ok(Self::ServiceItem),
            "bom" => Ok(Self::Bom),
            "routing" => Ok(Self::Routing),
            "work_center" => Ok(Self::WorkCenter),
            "sales_order" => Ok(Self::SalesOrder),
            "quote_estimate" => Ok(Self::QuoteEstimate),
            "work_order" => Ok(Self::WorkOrder),
            "purchase_order" => Ok(Self::PurchaseOrder),
            "purchase_requisition" => Ok(Self::PurchaseRequisition),
            "planned_order" => Ok(Self::PlannedOrder),
            "fixed_asset" => Ok(Self::FixedAsset),
            "loan" => Ok(Self::Loan),
            "tax_profile" => Ok(Self::TaxProfile),
            "recurring_schedule" => Ok(Self::RecurringSchedule),
            "bank_connection" => Ok(Self::BankConnection),
            other => Err(ErpError::Validation(format!("unknown entity_kind '{other}'"))),
        }
    }
}

/// Trait implemented by every strongly-typed record persisted through [`crate::MasterStore`].
pub trait MasterEntity: Serialize + DeserializeOwned + Clone {
    const KIND: EntityKind;

    fn entity_id(&self) -> &str;
    fn company_code(&self) -> &str;
    fn entity_code(&self) -> Option<&str>;
    fn display_name(&self) -> &str;

    fn parent_id(&self) -> Option<&str> {
        None
    }

    fn status_str(&self) -> &str {
        "active"
    }

    fn validate_fields(&self) -> Result<(), ErpError> {
        Ok(())
    }

    fn search_tokens(&self) -> Vec<String> {
        Vec::new()
    }
}

/// Industry business profile used to tailor Chart of Accounts templates and default workflows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusinessProfile {
    AgFarm,
    LocalService,
    SmbGeneral,
    HardwareD2c,
    CncJobShop,
    EnterpriseMfg,
}

impl BusinessProfile {
    pub const ALL: [Self; 6] = [
        Self::AgFarm,
        Self::LocalService,
        Self::SmbGeneral,
        Self::HardwareD2c,
        Self::CncJobShop,
        Self::EnterpriseMfg,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AgFarm => "ag_farm",
            Self::LocalService => "local_service",
            Self::SmbGeneral => "smb_general",
            Self::HardwareD2c => "hardware_d2c",
            Self::CncJobShop => "cnc_job_shop",
            Self::EnterpriseMfg => "enterprise_mfg",
        }
    }
}

impl fmt::Display for BusinessProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for BusinessProfile {
    type Err = ErpError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ag_farm" => Ok(Self::AgFarm),
            "local_service" => Ok(Self::LocalService),
            "smb_general" => Ok(Self::SmbGeneral),
            "hardware_d2c" => Ok(Self::HardwareD2c),
            "cnc_job_shop" => Ok(Self::CncJobShop),
            "enterprise_mfg" => Ok(Self::EnterpriseMfg),
            other => Err(ErpError::Validation(format!(
                "unknown business_profile '{other}'"
            ))),
        }
    }
}

/// Reusable structured postal address for plants, customers, vendors, and orders.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostalAddress {
    #[serde(default)]
    pub street: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub street2: Option<String>,
    #[serde(default)]
    pub city: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub postal_code: String,
    #[serde(default)]
    pub country_iso2: String,
}

fn push_opt(tokens: &mut Vec<String>, value: Option<&str>) {
    if let Some(v) = value {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            tokens.push(trimmed.to_string());
        }
    }
}

fn push_addr(tokens: &mut Vec<String>, addr: &PostalAddress) {
    for part in [
        addr.street.as_str(),
        addr.street2.as_deref().unwrap_or(""),
        addr.city.as_str(),
        addr.state.as_str(),
        addr.postal_code.as_str(),
        addr.country_iso2.as_str(),
    ] {
        if !part.trim().is_empty() {
            tokens.push(part.trim().to_string());
        }
    }
}

// ============================================================================
// 1. CompanyRecord
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyRecord {
    pub company_code: CompanyCode,
    pub legal_name: String,
    pub business_profile: BusinessProfile,
    pub base_currency: Currency,
    #[serde(default = "default_fiscal_year_start_month")]
    pub fiscal_year_start_month: u8,
    #[serde(default)]
    pub tax_id: String,
    #[serde(default)]
    pub street: String,
    #[serde(default)]
    pub city: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub postal_code: String,
    #[serde(default)]
    pub country_iso2: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remit_to_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo_base64: Option<String>,
    #[serde(default)]
    pub show_barcode: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multi_entity_group_id: Option<String>,
}

impl MasterEntity for CompanyRecord {
    const KIND: EntityKind = EntityKind::Company;

    fn entity_id(&self) -> &str {
        self.company_code.as_str()
    }

    fn company_code(&self) -> &str {
        self.company_code.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(self.company_code.as_str())
    }

    fn display_name(&self) -> &str {
        &self.legal_name
    }

    fn parent_id(&self) -> Option<&str> {
        self.multi_entity_group_id.as_deref()
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![
            self.business_profile.as_str().to_string(),
            self.base_currency.as_str().to_string(),
            self.tax_id.clone(),
            self.city.clone(),
            self.state.clone(),
            self.country_iso2.clone(),
        ];
        push_opt(&mut t, self.email.as_deref());
        push_opt(&mut t, self.phone.as_deref());
        t
    }
}

// ============================================================================
// 2. PlantRecord
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlantRecord {
    pub plant_id: PlantId,
    pub company: CompanyCode,
    pub name: String,
    #[serde(default)]
    pub address: PostalAddress,
    pub country_iso2: String,
    pub timezone: String,
    pub calendar_code: String,
}

impl MasterEntity for PlantRecord {
    const KIND: EntityKind = EntityKind::Plant;

    fn entity_id(&self) -> &str {
        self.plant_id.as_str()
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(self.plant_id.as_str())
    }

    fn display_name(&self) -> &str {
        &self.name
    }

    fn parent_id(&self) -> Option<&str> {
        Some(self.company.as_str())
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![
            self.country_iso2.clone(),
            self.timezone.clone(),
            self.calendar_code.clone(),
        ];
        push_addr(&mut t, &self.address);
        t
    }
}

// ============================================================================
// 3. WarehouseBinRecord
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum AbcClass {
    A,
    B,
    C,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarehouseBinRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub sloc: StorageLocation,
    #[serde(default)]
    pub zone: String,
    pub bin_code: BinId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub barcode: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub max_weight_kg: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abc_class: Option<AbcClass>,
    #[serde(default = "default_true")]
    pub active: bool,
}

impl MasterEntity for WarehouseBinRecord {
    const KIND: EntityKind = EntityKind::WarehouseBin;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(self.bin_code.as_str())
    }

    fn display_name(&self) -> &str {
        self.bin_code.as_str()
    }

    fn parent_id(&self) -> Option<&str> {
        Some(self.plant_id.as_str())
    }

    fn status_str(&self) -> &str {
        if self.active { "active" } else { "inactive" }
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![
            self.plant_id.as_str().to_string(),
            self.sloc.as_str().to_string(),
            self.zone.clone(),
        ];
        push_opt(&mut t, self.barcode.as_deref());
        t
    }
}

// ============================================================================
// 4. CustomerRecord
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerProperty {
    pub property_id: String,
    pub label: String,
    #[serde(default)]
    pub street: String,
    #[serde(default)]
    pub city: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub postal_code: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub lot_sqft: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_code: Option<String>,
    #[serde(default)]
    pub dog_warning: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub mowing_height_in: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerContactRecord {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default)]
    pub is_primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerRecord {
    pub id: CustomerId,
    pub company: CompanyCode,
    pub code: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default)]
    pub sms_opt_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_address: Option<PostalAddress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipping_address: Option<PostalAddress>,
    #[serde(default)]
    pub payment_terms_days: u16,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub credit_limit: Option<Decimal>,
    #[serde(default)]
    pub tax_exempt: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_cert_no: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_payment_ref: Option<String>,
    #[serde(default)]
    pub properties: Vec<CustomerProperty>,
    #[serde(default)]
    pub credit_hold: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_block: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_block: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<CustomerContactRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_list_id: Option<String>,
}

/// Normalizes free-text customer tier labels to the canonical Bomcad commercial vocabulary:
/// `Standard`, `Silver` (alias `Preferred`), `Gold`, `Platinum` (alias `VIP`),
/// `Distributor`, `Oem`, `Intercompany`.
pub fn normalize_customer_tier(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "silver" | "preferred" | "silver / preferred" | "silver_preferred" => "Silver",
        "gold" => "Gold",
        "platinum" | "vip" | "platinum / vip" | "platinum_vip" => "Platinum",
        "distributor" | "dist" => "Distributor",
        "oem" => "Oem",
        "intercompany" | "ic" => "Intercompany",
        _ => "Standard",
    }
}

impl MasterEntity for CustomerRecord {
    const KIND: EntityKind = EntityKind::Customer;

    fn entity_id(&self) -> &str {
        self.id.as_str()
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(&self.code)
    }

    fn display_name(&self) -> &str {
        &self.name
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = Vec::new();
        push_opt(&mut t, self.email.as_deref());
        push_opt(&mut t, self.phone.as_deref());
        push_opt(&mut t, self.exemption_cert_no.as_deref());
        if let Some(addr) = &self.billing_address {
            push_addr(&mut t, addr);
        }
        for prop in &self.properties {
            t.push(prop.label.clone());
            t.push(prop.street.clone());
            t.push(prop.city.clone());
            t.push(prop.postal_code.clone());
        }
        t
    }
}

// ============================================================================
// 5. VendorRecord
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Form1099Type {
    #[default]
    None,
    Nec,
    MiscRent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorRecord {
    pub id: VendorId,
    pub company: CompanyCode,
    pub code: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<PostalAddress>,
    pub currency: Currency,
    #[serde(default)]
    pub payment_terms_days: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_id_tin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legal_entity_type: Option<String>,
    #[serde(default)]
    pub track_1099: bool,
    #[serde(default)]
    pub form_1099_type: Form1099Type,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_expense_account: Option<AccountCode>,
    #[serde(default)]
    pub is_subcontractor: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intercompany_partner: Option<CompanyCode>,
}

impl MasterEntity for VendorRecord {
    const KIND: EntityKind = EntityKind::Vendor;

    fn entity_id(&self) -> &str {
        self.id.as_str()
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(&self.code)
    }

    fn display_name(&self) -> &str {
        &self.name
    }

    fn parent_id(&self) -> Option<&str> {
        self.intercompany_partner.as_ref().map(CompanyCode::as_str)
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![self.currency.as_str().to_string()];
        push_opt(&mut t, self.email.as_deref());
        push_opt(&mut t, self.phone.as_deref());
        push_opt(&mut t, self.tax_id_tin.as_deref());
        push_opt(&mut t, self.legal_entity_type.as_deref());
        if let Some(addr) = &self.address {
            push_addr(&mut t, addr);
        }
        t
    }
}

// ============================================================================
// 6. ItemRecord (Full SAP MRP 1-4 + Bar-Stock UOM + CAD Link)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Manufactured,
    Purchased,
    RawBarStock,
    Service,
    NonInventory,
    Phantom,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UomConversion {
    /// Purchase or alternate unit code (e.g. `"BAR"`, `"REEL"`, `"CASE"`).
    pub from_unit: String,
    /// Target unit code (e.g. `"IN"`, `"EA"`, `"LB"`).
    pub to_unit: String,
    /// Exact multiplier (`1 from_unit = factor * to_unit`, e.g. `1 BAR = 144 IN`).
    #[serde(with = "rust_decimal::serde::str")]
    pub factor: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alloy: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub density_lb_per_in3: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub cross_section_in2: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub saw_kerf_in: Option<Decimal>,
}

/// SAP MRP 1 planning type (`DISMM`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MrpType {
    /// Deterministic MRP.
    #[default]
    PD,
    /// Manual reorder point planning.
    VB,
    /// No planning.
    ND,
}

/// SAP MRP 3 planning strategy group (`STRGR`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlanningStrategy {
    /// Strategy 10: Make-to-Stock.
    #[serde(rename = "10")]
    #[default]
    MakeToStock10,
    /// Strategy 20: Make-to-Order.
    #[serde(rename = "20")]
    MakeToOrder20,
    /// Strategy 40: Planning with Final Assembly.
    #[serde(rename = "40")]
    PlanningWithFinalAssembly40,
}

/// SAP MRP 1 lot-sizing procedure (`DISLS`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MrpLotSizing {
    /// Lot-for-lot exact order quantity.
    #[default]
    EX,
    /// Fixed lot size.
    FX,
    /// Replenish to maximum stock level.
    HB,
    /// Monthly lot size.
    MB,
    /// Weekly lot size.
    WB,
    /// Period / pack lot size.
    PK,
}

/// SAP MRP 2 special procurement key (`SOBSL`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecialProcurement {
    #[default]
    None,
    Subcontract30,
    StoTransfer40,
    Phantom50,
}

/// Purchasing Info Record (PIR) quantity break tier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PirBreak {
    #[serde(with = "rust_decimal::serde::str")]
    pub min_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price_6dp: Decimal,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_time_days: Option<u32>,
}

/// Complete SAP MRP 1-4 plant-specific planning parameters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlantMrpSettings {
    #[serde(default)]
    pub mrp_type: MrpType,
    /// SAP `DISPO` MRP controller code.
    #[serde(default)]
    pub mrp_controller: String,
    #[serde(default)]
    pub planning_strategy: PlanningStrategy,
    #[serde(default)]
    pub lot_sizing: MrpLotSizing,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub fixed_lot_size: Option<Decimal>,
    /// SAP `BSTMI` minimum lot size.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub min_lot_size: Option<Decimal>,
    /// SAP `BSTMA` maximum lot size.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub max_lot_size: Option<Decimal>,
    /// SAP `MABST` maximum stock level for `HB` (replenish-to-maximum) lot sizing.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub max_stock_level: Option<Decimal>,
    /// SAP `MINBE` manual reorder point for `VB` reorder-point planning.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub reorder_point: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub rounding_value: Option<Decimal>,
    /// Optional plant/part-specific factory calendar override (e.g. `"STD"`, `"6DAY"`, `"7DAY"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planning_calendar: Option<String>,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub safety_stock: Decimal,
    /// SAP `SHZET` safety time in workdays.
    #[serde(default)]
    pub safety_time_days: u32,
    /// SAP `WEBAZ` goods-receipt processing time in workdays.
    #[serde(default)]
    pub gr_processing_days: u32,
    /// SAP `FXHOR` planning time fence in workdays.
    #[serde(default)]
    pub planning_time_fence_days: u32,
    #[serde(default)]
    pub lead_time_days: u32,
    /// SAP `AUSSS` assembly scrap percentage (e.g. `2.5` for 2.5%).
    #[serde(default, with = "rust_decimal::serde::str")]
    pub assembly_scrap_pct: Decimal,
    #[serde(default)]
    pub special_procurement: SpecialProcurement,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_plant: Option<PlantId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discontinuation_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub followup_item_id: Option<PartId>,
    #[serde(default)]
    pub approved_substitutes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_vendor_id: Option<VendorId>,
    #[serde(default)]
    pub pir_price_breaks: Vec<PirBreak>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchasing_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub procurement_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material_status: Option<String>,
    /// SAP `DZEIT` in-house production time in workdays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_house_production_days: Option<u32>,
    /// SAP `PLIFZ` planned delivery time in calendar days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planned_delivery_days: Option<u32>,
    /// SAP `VRMOD` PIR consumption mode (`"1"` backward, `"2"` backward/forward, `"3"` forward).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumption_mode: Option<String>,
    /// SAP `VINT1` backward consumption interval in workdays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bwd_consumption_days: Option<u32>,
    /// SAP `VINT2` forward consumption interval in workdays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fwd_consumption_days: Option<u32>,
    /// SAP `MTVFP` checking group for availability check (e.g. `"02"` individual requirements).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability_check: Option<String>,
    /// SAP `SBDKZ` individual / collective requirements indicator (`"1"` individual, `"2"` collective).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub individual_collective: Option<String>,
    /// Require Mill Test Report (MTR) certification on goods receipt for this plant/material.
    #[serde(default)]
    pub require_mtr_cert: bool,
    /// SAP `ALTSL` BOM selection method (`"2"` production version, `"3"` lot size, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bom_selection_method: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemRecord {
    pub id: PartId,
    pub company: CompanyCode,
    pub sku: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub kind: ItemKind,
    pub base_unit: Unit,
    #[serde(default)]
    pub uom_conversions: Vec<UomConversion>,
    #[serde(with = "rust_decimal::serde::str")]
    pub standard_unit_cost_6dp: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub default_sell_price: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<AccountCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cogs_account: Option<AccountCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_account: Option<AccountCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tax_category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cad_part_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cad_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cad_digest: Option<String>,
    /// SAP `MHDRZ` minimum remaining shelf life in days for batch FEFO/MRP filtering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_remaining_shelf_life_days: Option<u32>,
    /// SAP `MHDHB` total shelf life in days from manufacture date (`HSDAT`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_shelf_life_days: Option<u32>,
    /// Inventory valuation method (`"fifo"`, `"moving_average"`, `"standard"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valuation_method: Option<String>,
    #[serde(default)]
    pub plant_mrp: BTreeMap<String, PlantMrpSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<Revision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchasing_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub procurement_type: Option<String>,
}

impl MasterEntity for ItemRecord {
    const KIND: EntityKind = EntityKind::Item;

    fn entity_id(&self) -> &str {
        self.id.as_str()
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(&self.sku)
    }

    fn display_name(&self) -> &str {
        &self.name
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![self.description.clone()];
        push_opt(&mut t, self.cad_part_id.as_deref());
        push_opt(&mut t, self.cad_file.as_deref());
        push_opt(&mut t, self.service_tax_category.as_deref());
        for conv in &self.uom_conversions {
            push_opt(&mut t, conv.alloy.as_deref());
        }
        t
    }
}

// ============================================================================
// 7. ServiceItemRecord
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceRateKind {
    Hourly,
    Flat,
    PerUnit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceItemRecord {
    pub id: String,
    pub company: CompanyCode,
    pub code: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub rate_kind: ServiceRateKind,
    #[serde(with = "rust_decimal::serde::str")]
    pub rate: Decimal,
    pub unit: Unit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_crew_duration_minutes: Option<u32>,
    #[serde(default)]
    pub taxable_by_default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tax_category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue_account: Option<AccountCode>,
}

impl MasterEntity for ServiceItemRecord {
    const KIND: EntityKind = EntityKind::ServiceItem;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(&self.code)
    }

    fn display_name(&self) -> &str {
        &self.name
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![self.description.clone()];
        push_opt(&mut t, self.service_tax_category.as_deref());
        t
    }
}

// ============================================================================
// 8. BomRecord
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BomLineRecord {
    pub component_item_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_per: Decimal,
    /// Exact quantity for a single work order, independent of the order size and BOM base.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fixed_qty: bool,
    pub unit: Unit,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub component_scrap_pct: Decimal,
    #[serde(default)]
    pub is_phantom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_seq: Option<u32>,
    #[serde(default)]
    pub is_optional: bool,
    /// SAP `DATUV` component effectivity start date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_from: Option<NaiveDate>,
    /// SAP `VALID_TO` component effectivity end date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_to: Option<NaiveDate>,
    /// SAP `ALPGR` alternative item group code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_group: Option<String>,
    /// SAP `EWAHR` alternative item usage probability percentage (`0..=100`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub usage_probability_pct: Option<Decimal>,
    #[serde(default)]
    pub is_co_product: bool,
    #[serde(default)]
    pub is_by_product: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BomRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub parent_item_id: PartId,
    pub revision: Revision,
    #[serde(default)]
    pub alt_bom: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub base_qty: Decimal,
    #[serde(default)]
    pub lines: Vec<BomLineRecord>,
}

impl BomLineRecord {
    pub fn usage(&self, base_qty: Decimal) -> Decimal {
        if self.fixed_qty || base_qty <= Decimal::ZERO {
            self.qty_per
        } else {
            self.qty_per / base_qty
        }
    }

    pub fn requirement(&self, base_qty: Decimal, batch: Decimal) -> Decimal {
        if batch <= Decimal::ZERO {
            return Decimal::ZERO;
        }
        if self.fixed_qty {
            return self.qty_per;
        }
        let scrap = self.component_scrap_pct.max(Decimal::ZERO) / Decimal::from(100);
        self.usage(base_qty) * batch * (Decimal::ONE + scrap)
    }
}

impl MasterEntity for BomRecord {
    const KIND: EntityKind = EntityKind::Bom;

    fn validate_fields(&self) -> Result<(), ErpError> {
        for line in self.lines.iter().filter(|line| line.fixed_qty) {
            if !line.component_scrap_pct.is_zero() {
                return Err(ErpError::Validation(format!(
                    "{} has a fixed batch quantity. Include waste in that quantity and remove the scrap percentage.",
                    line.component_item_id
                )));
            }
            if line.qty_per <= Decimal::ZERO
                || line.qty_per.round_dp(4) != line.qty_per
                || line.is_by_product
                || line.is_optional
                || line
                    .alt_group
                    .as_ref()
                    .is_some_and(|v| !v.trim().is_empty())
            {
                return Err(ErpError::Validation(format!(
                    "{} needs a required component with a positive batch quantity of up to four decimal places.",
                    line.component_item_id
                )));
            }
        }
        Ok(())
    }

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(self.parent_item_id.as_str())
    }

    fn display_name(&self) -> &str {
        self.parent_item_id.as_str()
    }

    fn parent_id(&self) -> Option<&str> {
        Some(self.parent_item_id.as_str())
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![
            self.plant_id.as_str().to_string(),
            self.revision.as_str().to_string(),
            self.alt_bom.clone(),
        ];
        for line in &self.lines {
            t.push(line.component_item_id.as_str().to_string());
        }
        t
    }
}

// ============================================================================
// 9. RoutingRecord
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingOpRecord {
    pub op_seq: u32,
    pub name: String,
    pub work_center_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub setup_minutes: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub run_minutes_per_unit: Decimal,
    #[serde(default)]
    pub is_outside_process: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subcontract_vendor_id: Option<VendorId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub outside_min_lot_charge: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub outside_per_unit_charge: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inspection_plan_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub min_send_ahead: Option<Decimal>,
    #[serde(default)]
    pub auto_release_on_confirm: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub item_id: PartId,
    pub revision: Revision,
    #[serde(default)]
    pub ops: Vec<RoutingOpRecord>,
}

impl MasterEntity for RoutingRecord {
    const KIND: EntityKind = EntityKind::Routing;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(self.item_id.as_str())
    }

    fn display_name(&self) -> &str {
        self.item_id.as_str()
    }

    fn parent_id(&self) -> Option<&str> {
        Some(self.item_id.as_str())
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![
            self.plant_id.as_str().to_string(),
            self.revision.as_str().to_string(),
        ];
        for op in &self.ops {
            t.push(op.name.clone());
            t.push(op.work_center_id.clone());
        }
        t
    }
}

// ============================================================================
// 10. WorkCenterRecord
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkCenterRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub code: String,
    pub name: String,
    pub daily_capacity_minutes: u32,
    pub shifts_per_day: u8,
    /// Number of parallel machines/stations (`CRHD`/`KAKO.ANZHL`, default `1`).
    #[serde(default = "default_one_u32")]
    pub machine_count: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub labor_rate_per_hr: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub setup_rate_per_hr: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub machine_overhead_rate_per_hr: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alternate_wc_id: Option<String>,
    #[serde(default)]
    pub equipment_ids: Vec<String>,
}

impl MasterEntity for WorkCenterRecord {
    const KIND: EntityKind = EntityKind::WorkCenter;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(&self.code)
    }

    fn display_name(&self) -> &str {
        &self.name
    }

    fn parent_id(&self) -> Option<&str> {
        Some(self.plant_id.as_str())
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![self.plant_id.as_str().to_string()];
        t.extend(self.equipment_ids.iter().cloned());
        t
    }
}

// ============================================================================
// 11. SalesOrderRecord
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SalesOrderStatus {
    #[default]
    Draft,
    Confirmed,
    InProduction,
    PartiallyShipped,
    Shipped,
    Invoiced,
    Closed,
    Cancelled,
}

impl SalesOrderStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Confirmed => "confirmed",
            Self::InProduction => "in_production",
            Self::PartiallyShipped => "partially_shipped",
            Self::Shipped => "shipped",
            Self::Invoiced => "invoiced",
            Self::Closed => "closed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SalesOrderLineRecord {
    pub line_no: u32,
    pub item_id: PartId,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_ordered: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub qty_shipped: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration_json: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_sku: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_file_id: Option<String>,
    #[serde(default)]
    pub is_configured_mto: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_bom_json: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_routing_json: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesOrderPartners {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sold_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bill_to_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payer_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to_customer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bill_to_customer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payer_customer_id: Option<String>,
}

fn default_so_note_kind() -> String {
    "note".to_string()
}

fn default_note_status() -> String {
    "open".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesOrderNoteRecord {
    pub id: String,
    pub created_at: String,
    pub author: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub department: Option<String>,
    #[serde(default = "default_so_note_kind")]
    pub kind: String, // "note" | "escalation" | "workaround"
    pub body: String,
    #[serde(default)]
    pub resolved: bool,
    #[serde(default = "default_note_status")]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_blocker_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workaround_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SalesOrderRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub customer_id: CustomerId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_po: Option<String>,
    pub order_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_date: Option<NaiveDate>,
    pub currency: Currency,
    #[serde(default)]
    pub payment_terms_days: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bill_to: Option<PostalAddress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ship_to: Option<PostalAddress>,
    #[serde(default)]
    pub status: SalesOrderStatus,
    #[serde(default)]
    pub lines: Vec<SalesOrderLineRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_block: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing_block: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partners: Option<SalesOrderPartners>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<SalesOrderNoteRecord>,
}

impl MasterEntity for SalesOrderRecord {
    const KIND: EntityKind = EntityKind::SalesOrder;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(&self.id)
    }

    fn display_name(&self) -> &str {
        &self.id
    }

    fn parent_id(&self) -> Option<&str> {
        Some(self.customer_id.as_str())
    }

    fn status_str(&self) -> &str {
        self.status.as_str()
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![
            self.plant_id.as_str().to_string(),
            self.customer_id.as_str().to_string(),
        ];
        push_opt(&mut t, self.customer_po.as_deref());
        for line in &self.lines {
            t.push(line.item_id.as_str().to_string());
        }
        t
    }
}

// ============================================================================
// 12. QuoteEstimateRecord
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuoteMode {
    #[default]
    StandardLines,
    MutuallyExclusiveQtyBreaks,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuoteStatus {
    #[default]
    Draft,
    Sent,
    Approved,
    Converted,
    Declined,
}

impl QuoteStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Sent => "sent",
            Self::Approved => "approved",
            Self::Converted => "converted",
            Self::Declined => "declined",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteLineRecord {
    pub line_no: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<PartId>,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub line_total: Decimal,
    #[serde(default)]
    pub taxable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration_json: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_sku: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_file_id: Option<String>,
    #[serde(default)]
    pub is_configured_mto: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_bom_json: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_routing_json: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuoteQtyBreakOption {
    pub option_id: String,
    pub label: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub setup_fee: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_price: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lead_time_days: Option<u32>,
    #[serde(default)]
    pub selected: bool,
    /// The exact revision and its cost basis when this quantity requires a dedicated build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<QuoteLineRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuoteEstimateRecord {
    pub id: String,
    pub company: CompanyCode,
    pub customer_id: CustomerId,
    /// A revision keeps the quote's number; revisions count up from 1.
    #[serde(default = "first_revision")]
    pub revision: u32,
    pub quote_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_until: Option<NaiveDate>,
    pub title: String,
    #[serde(default)]
    pub mode: QuoteMode,
    #[serde(default)]
    pub lines: Vec<QuoteLineRecord>,
    #[serde(default)]
    pub qty_options: Vec<QuoteQtyBreakOption>,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub tax_amount: Decimal,
    #[serde(default)]
    pub status: QuoteStatus,
    #[serde(default)]
    pub converted_invoice_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converted_so_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// The copy the customer reads, when the quote was written as one: its seller, mailing
    /// address and, from the no-account tool, the editable copy with every revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_document: Option<CustomerDocument>,
}

fn first_revision() -> u32 {
    1
}

impl MasterEntity for QuoteEstimateRecord {
    const KIND: EntityKind = EntityKind::QuoteEstimate;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(&self.id)
    }

    fn display_name(&self) -> &str {
        &self.title
    }

    fn parent_id(&self) -> Option<&str> {
        Some(self.customer_id.as_str())
    }

    fn status_str(&self) -> &str {
        self.status.as_str()
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![self.customer_id.as_str().to_string()];
        push_opt(&mut t, self.converted_so_id.as_deref());
        push_opt(&mut t, self.notes.as_deref());
        for line in &self.lines {
            t.push(line.description.clone());
        }
        t
    }
}

// ============================================================================
// 13. WorkOrderRecord
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkOrderStatus {
    #[default]
    Planned,
    Released,
    InProgress,
    OnHold,
    Completed,
    Closed,
    Cancelled,
}

impl WorkOrderStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Released => "released",
            Self::InProgress => "in_progress",
            Self::OnHold => "on_hold",
            Self::Completed => "completed",
            Self::Closed => "closed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOrderComponentRecord {
    /// Portion of qty_required to reserve in full on each distinct production run.
    #[serde(default, with = "rust_decimal::serde::str", skip_serializing_if = "Decimal::is_zero")]
    pub qty_fixed: Decimal,
    pub part_id: PartId,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_required: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub qty_issued: Decimal,
    pub unit: Unit,
}

fn default_wo_priority() -> String {
    "normal".to_string()
}

/// Identifies whether Bomcad owns financial settlement for a work order (`Native`)
/// or executes shop-floor operations beside an external system of record (`ExternalErp`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ExecutionOwnership {
    #[default]
    Native,
    ExternalErp {
        system: String,
        external_order_id: String,
        #[serde(default)]
        suppress_local_gl: bool,
    },
}

impl ExecutionOwnership {
    pub fn suppress_local_gl(&self) -> bool {
        matches!(
            self,
            Self::ExternalErp {
                suppress_local_gl: true,
                ..
            }
        )
    }

    pub fn is_external(&self) -> bool {
        matches!(self, Self::ExternalErp { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkOrderRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub item_id: PartId,
    pub revision: Revision,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_ordered: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub qty_completed: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub qty_scrapped: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub qty_remake: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sales_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bom_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_id: Option<String>,
    pub start_date: NaiveDate,
    pub due_date: NaiveDate,
    #[serde(default)]
    pub status: WorkOrderStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cad_commit: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub quoted_total: Option<Decimal>,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub actual_material_cost: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub actual_labor_cost: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub actual_overhead_cost: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub actual_outside_cost: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub actual_scrap_cost: Decimal,
    #[serde(default = "default_wo_priority")]
    pub priority: String,
    #[serde(default)]
    pub is_rush: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<WorkOrderComponentRecord>,
    #[serde(default)]
    pub ownership: ExecutionOwnership,
}

impl MasterEntity for WorkOrderRecord {
    const KIND: EntityKind = EntityKind::WorkOrder;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(&self.id)
    }

    fn display_name(&self) -> &str {
        &self.id
    }

    fn parent_id(&self) -> Option<&str> {
        self.sales_order_id
            .as_deref()
            .or(Some(self.item_id.as_str()))
    }

    fn status_str(&self) -> &str {
        self.status.as_str()
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![
            self.plant_id.as_str().to_string(),
            self.item_id.as_str().to_string(),
            self.revision.as_str().to_string(),
        ];
        push_opt(&mut t, self.sales_order_id.as_deref());
        push_opt(&mut t, self.wbs_id.as_ref().map(WbsId::as_str));
        push_opt(&mut t, self.cad_commit.as_deref());
        t
    }
}

// ============================================================================
// 14. PurchaseOrderRecord
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PurchaseOrderStatus {
    #[default]
    Draft,
    Issued,
    PartiallyReceived,
    Received,
    Closed,
    Cancelled,
}

impl PurchaseOrderStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Issued => "issued",
            Self::PartiallyReceived => "partially_received",
            Self::Received => "received",
            Self::Closed => "closed",
            Self::Cancelled => "cancelled",
        }
    }
}

fn default_po_item_category() -> String {
    "stock".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoLineRecord {
    pub line_no: u32,
    pub item_id: PartId,
    pub description: String,
    /// 6-decimal-place exact unit cost (e.g. `"0.004250"` for fasteners/bar stock).
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_ordered: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub qty_received: Decimal,
    #[serde(default)]
    pub require_mtr_cert: bool,
    #[serde(default = "default_po_item_category")]
    pub item_category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expense_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_promise_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_confirmed_date: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoExpediteNoteRecord {
    pub id: String,
    pub created_at: String,
    pub author: String,
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchaseOrderRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub vendor_id: VendorId,
    pub order_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_date: Option<NaiveDate>,
    pub currency: Currency,
    #[serde(default)]
    pub is_subcontract: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_wo_id: Option<String>,
    #[serde(default)]
    pub status: PurchaseOrderStatus,
    #[serde(default)]
    pub lines: Vec<PoLineRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_confirmed_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_ack_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carrier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking_number: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expedite_notes: Vec<PoExpediteNoteRecord>,
}

impl MasterEntity for PurchaseOrderRecord {
    const KIND: EntityKind = EntityKind::PurchaseOrder;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(&self.id)
    }

    fn display_name(&self) -> &str {
        &self.id
    }

    fn parent_id(&self) -> Option<&str> {
        self.parent_wo_id
            .as_deref()
            .or(Some(self.vendor_id.as_str()))
    }

    fn status_str(&self) -> &str {
        self.status.as_str()
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![
            self.plant_id.as_str().to_string(),
            self.vendor_id.as_str().to_string(),
        ];
        push_opt(&mut t, self.parent_wo_id.as_deref());
        for line in &self.lines {
            t.push(line.item_id.as_str().to_string());
        }
        t
    }
}

// ============================================================================
// 15. PurchaseRequisitionRecord
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PurchaseRequisitionStatus {
    #[default]
    Open,
    Approved,
    Converted,
    Rejected,
    Cancelled,
}

impl PurchaseRequisitionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Approved => "approved",
            Self::Converted => "converted",
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchaseRequisitionRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub item_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub unit: Unit,
    pub needed_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_planned_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_vendor_id: Option<VendorId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buyer: Option<String>,
    #[serde(default)]
    pub status: PurchaseRequisitionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converted_po_id: Option<String>,
    #[serde(default = "default_po_item_category")]
    pub item_category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expense_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_order_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub estimated_unit_cost: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
}

impl MasterEntity for PurchaseRequisitionRecord {
    const KIND: EntityKind = EntityKind::PurchaseRequisition;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(&self.id)
    }

    fn display_name(&self) -> &str {
        &self.id
    }

    fn parent_id(&self) -> Option<&str> {
        self.source_planned_order_id
            .as_deref()
            .or(Some(self.item_id.as_str()))
    }

    fn status_str(&self) -> &str {
        self.status.as_str()
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![
            self.plant_id.as_str().to_string(),
            self.item_id.as_str().to_string(),
        ];
        push_opt(&mut t, self.preferred_vendor_id.as_ref().map(VendorId::as_str));
        push_opt(&mut t, self.buyer.as_deref());
        push_opt(&mut t, self.converted_po_id.as_deref());
        t
    }
}

// ============================================================================
// 16. PlannedOrderRecord
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlannedOrderKind {
    Make,
    Buy,
    Transfer,
    Subcontract,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlannedOrderStatus {
    #[default]
    Planned,
    Firmed,
    Converted,
    Cancelled,
}

impl PlannedOrderStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Firmed => "firmed",
            Self::Converted => "converted",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedOrderRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment: Option<String>,
    pub kind: PlannedOrderKind,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    pub start_date: NaiveDate,
    pub due_date: NaiveDate,
    #[serde(default)]
    pub firmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_pegging_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_plant: Option<PlantId>,
    #[serde(default)]
    pub status: PlannedOrderStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converted_ref: Option<String>,
}

impl MasterEntity for PlannedOrderRecord {
    const KIND: EntityKind = EntityKind::PlannedOrder;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(&self.id)
    }

    fn display_name(&self) -> &str {
        &self.id
    }

    fn parent_id(&self) -> Option<&str> {
        self.root_pegging_ref
            .as_deref()
            .or(Some(self.part_id.as_str()))
    }

    fn status_str(&self) -> &str {
        self.status.as_str()
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![
            self.plant_id.as_str().to_string(),
            self.part_id.as_str().to_string(),
        ];
        push_opt(&mut t, self.segment.as_deref());
        push_opt(&mut t, self.root_pegging_ref.as_deref());
        push_opt(&mut t, self.converted_ref.as_deref());
        t
    }
}

// ============================================================================
// 17. FixedAssetRecord
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepreciationMethod {
    StraightLine,
    Macrs5,
    Macrs7,
    Macrs10,
    Macrs15,
    Macrs20,
    Section179,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LivestockClass {
    #[default]
    None,
    RaisedBreeding,
    PurchasedBreeding,
    FeederResale,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixedAssetStatus {
    #[default]
    InService,
    FullyDepreciated,
    Disposed,
    Idle,
}

impl FixedAssetStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InService => "in_service",
            Self::FullyDepreciated => "fully_depreciated",
            Self::Disposed => "disposed",
            Self::Idle => "idle",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixedAssetRecord {
    pub id: String,
    pub company: CompanyCode,
    pub asset_tag: String,
    pub name: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    pub in_service_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub cost_basis: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub salvage_value: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub accumulated_depreciation: Decimal,
    pub asset_account: AccountCode,
    pub accum_depr_account: AccountCode,
    pub depr_expense_account: AccountCode,
    pub depreciation_method: DepreciationMethod,
    #[serde(default)]
    pub livestock_class: LivestockClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enterprise_tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disposed_date: Option<NaiveDate>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub disposal_proceeds: Option<Decimal>,
    #[serde(default)]
    pub status: FixedAssetStatus,
}

impl MasterEntity for FixedAssetRecord {
    const KIND: EntityKind = EntityKind::FixedAsset;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(&self.asset_tag)
    }

    fn display_name(&self) -> &str {
        &self.name
    }

    fn parent_id(&self) -> Option<&str> {
        self.enterprise_tag.as_deref()
    }

    fn status_str(&self) -> &str {
        self.status.as_str()
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![self.category.clone()];
        push_opt(&mut t, self.serial_no.as_ref().map(SerialNo::as_str));
        push_opt(&mut t, self.enterprise_tag.as_deref());
        t
    }
}

// ============================================================================
// 18. LoanRecord
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoanKind {
    TermLoan,
    OperatingLoc,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaymentFrequency {
    #[default]
    Monthly,
    Quarterly,
    SemiAnnual,
    Annual,
    OnDemand,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoanStatus {
    #[default]
    Active,
    PaidOff,
    Refinanced,
    Closed,
}

impl LoanStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::PaidOff => "paid_off",
            Self::Refinanced => "refinanced",
            Self::Closed => "closed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoanRecord {
    pub id: String,
    pub company: CompanyCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lender_vendor_id: Option<VendorId>,
    pub name: String,
    pub kind: LoanKind,
    pub liability_account: AccountCode,
    pub interest_expense_account: AccountCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub original_principal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub current_balance: Decimal,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub credit_limit: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str")]
    pub annual_interest_rate_pct: Decimal,
    pub origination_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maturity_date: Option<NaiveDate>,
    #[serde(default)]
    pub payment_frequency: PaymentFrequency,
    #[serde(default)]
    pub status: LoanStatus,
}

impl MasterEntity for LoanRecord {
    const KIND: EntityKind = EntityKind::Loan;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(&self.id)
    }

    fn display_name(&self) -> &str {
        &self.name
    }

    fn parent_id(&self) -> Option<&str> {
        self.lender_vendor_id.as_ref().map(VendorId::as_str)
    }

    fn status_str(&self) -> &str {
        self.status.as_str()
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![self.liability_account.as_str().to_string()];
        push_opt(&mut t, self.lender_vendor_id.as_ref().map(VendorId::as_str));
        t
    }
}

// ============================================================================
// 19. TaxProfileRecord
// ============================================================================

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaxFilingFrequency {
    Monthly,
    #[default]
    Quarterly,
    SemiAnnual,
    Annual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxRateOverride {
    pub jurisdiction: String,
    pub label: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub rate: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_from: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_to: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExemptionCertRecord {
    pub cert_no: String,
    pub customer_id: CustomerId,
    pub state: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issued_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_date: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxProfileRecord {
    pub id: String,
    pub company: CompanyCode,
    #[serde(default)]
    pub nexus_states: Vec<String>,
    #[serde(default)]
    pub filing_frequency: TaxFilingFrequency,
    pub default_origin_state: String,
    pub default_origin_zip: String,
    #[serde(default)]
    pub custom_rate_overrides: Vec<TaxRateOverride>,
    #[serde(default)]
    pub service_taxability_overrides: BTreeMap<String, bool>,
    #[serde(default)]
    pub exemption_certs: Vec<ExemptionCertRecord>,
}

impl MasterEntity for TaxProfileRecord {
    const KIND: EntityKind = EntityKind::TaxProfile;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(self.company.as_str())
    }

    fn display_name(&self) -> &str {
        &self.id
    }

    fn parent_id(&self) -> Option<&str> {
        Some(self.company.as_str())
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![
            self.default_origin_state.clone(),
            self.default_origin_zip.clone(),
        ];
        t.extend(self.nexus_states.iter().cloned());
        for cert in &self.exemption_certs {
            t.push(cert.cert_no.clone());
        }
        t
    }
}

// ============================================================================
// 20. RecurringScheduleRecord
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecurringScheduleKind {
    Invoice,
    Bill,
    Journal,
    ServiceJob,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecurringCadence {
    Weekly,
    Biweekly,
    Monthly,
    Quarterly,
    Annual,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecurringScheduleRecord {
    pub id: String,
    pub company: CompanyCode,
    pub schedule_kind: RecurringScheduleKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_id: Option<CustomerId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<VendorId>,
    pub cadence: RecurringCadence,
    pub day_of_week_or_month: u8,
    pub next_run_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_date: Option<NaiveDate>,
    #[serde(default)]
    pub auto_send: bool,
    #[serde(default)]
    pub auto_charge: bool,
    #[serde(default)]
    pub template_json: serde_json::Value,
    #[serde(default = "default_true")]
    pub active: bool,
}

impl MasterEntity for RecurringScheduleRecord {
    const KIND: EntityKind = EntityKind::RecurringSchedule;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(&self.id)
    }

    fn display_name(&self) -> &str {
        &self.name
    }

    fn parent_id(&self) -> Option<&str> {
        self.customer_id
            .as_ref()
            .map(CustomerId::as_str)
            .or_else(|| self.vendor_id.as_ref().map(VendorId::as_str))
    }

    fn status_str(&self) -> &str {
        if self.active { "active" } else { "inactive" }
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = Vec::new();
        push_opt(&mut t, self.customer_id.as_ref().map(CustomerId::as_str));
        push_opt(&mut t, self.property_id.as_deref());
        push_opt(&mut t, self.vendor_id.as_ref().map(VendorId::as_str));
        t
    }
}

// ============================================================================
// 21. BankConnectionRecord
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BankAccountKind {
    Checking,
    Savings,
    CreditCard,
    OperatingLoc,
    Loan,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BankFeedProvider {
    #[default]
    ManualCsvOfx,
    Plaid,
    Teller,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayeeRule {
    pub rule_id: String,
    pub match_contains: String,
    pub target_account: AccountCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<VendorId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_id: Option<CustomerId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memo_template: Option<String>,
    #[serde(default)]
    pub auto_apply: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankConnectionRecord {
    pub id: String,
    pub company: CompanyCode,
    pub account_code: AccountCode,
    pub institution_name: String,
    pub account_mask: String,
    pub account_kind: BankAccountKind,
    #[serde(default)]
    pub provider: BankFeedProvider,
    #[serde(default)]
    pub invert_ofx_signs: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub payee_rules: Vec<PayeeRule>,
}

impl MasterEntity for BankConnectionRecord {
    const KIND: EntityKind = EntityKind::BankConnection;

    fn entity_id(&self) -> &str {
        &self.id
    }

    fn company_code(&self) -> &str {
        self.company.as_str()
    }

    fn entity_code(&self) -> Option<&str> {
        Some(self.account_code.as_str())
    }

    fn display_name(&self) -> &str {
        &self.institution_name
    }

    fn parent_id(&self) -> Option<&str> {
        Some(self.account_code.as_str())
    }

    fn search_tokens(&self) -> Vec<String> {
        let mut t = vec![
            self.account_code.as_str().to_string(),
            self.account_mask.clone(),
        ];
        for rule in &self.payee_rules {
            t.push(rule.match_contains.clone());
        }
        t
    }
}

// ============================================================================
// Companion Transactional & MRP II Records (Persisted in Migration v2 Tables —
// NOT added to EntityKind, preserving the frozen 21-variant EntityKind catalog)
// ============================================================================

/// Inter-plant Stock Transfer Order (`SOBSL = 40`), persisted in `proj_stos`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockTransferOrderRecord {
    pub sto_id: String,
    pub company: CompanyCode,
    pub supplying_plant: PlantId,
    pub receiving_plant: PlantId,
    pub part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty_ordered: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub qty_in_transit: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub qty_received: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<NaiveDate>,
    #[serde(default = "default_sto_status")]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment: Option<String>,
}

fn default_sto_status() -> String {
    "open".to_string()
}

/// Planned Independent Requirement / Demand Forecast (`MD61`/`PBIM`/`PBED`), persisted in `mrp_pirs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForecastPirRecord {
    pub pir_id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub part_id: PartId,
    pub period_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub consumed_qty: Decimal,
    /// SAP `VRMOD` consumption mode (`"backward"`, `"backward_forward"`, `"forward"`).
    #[serde(default = "default_consumption_mode")]
    pub consumption_mode: String,
    /// SAP `VINT1` backward consumption interval in days.
    #[serde(default = "default_consumption_days")]
    pub bwd_days: u32,
    /// SAP `VINT2` forward consumption interval in days.
    #[serde(default = "default_consumption_days")]
    pub fwd_days: u32,
    #[serde(default = "default_pir_version")]
    pub version: String,
    #[serde(default = "default_true")]
    pub active: bool,
}

fn default_consumption_mode() -> String {
    "backward_forward".to_string()
}

fn default_consumption_days() -> u32 {
    30
}

fn default_pir_version() -> String {
    "00".to_string()
}

/// Purchasing Source List record (`EORD`), persisted in `mrp_source_lists`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceListRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub part_id: PartId,
    pub vendor_id: VendorId,
    pub valid_from: NaiveDate,
    pub valid_to: NaiveDate,
    #[serde(default)]
    pub fixed_vendor: bool,
    #[serde(default)]
    pub blocked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply_plant: Option<PlantId>,
}

/// Single vendor/plant allocation entry within a Quota Arrangement (`EQUP`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaAllocationItem {
    pub vendor_id: VendorId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply_plant: Option<PlantId>,
    #[serde(with = "rust_decimal::serde::str")]
    pub quota_pct: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub allocated_qty: Decimal,
    #[serde(default, with = "rust_decimal::serde::str")]
    pub base_qty: Decimal,
}

/// Purchasing Quota Arrangement (`EQUK`/`EQUP`), persisted in `mrp_quota_arrangements`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaArrangementRecord {
    pub id: String,
    pub company: CompanyCode,
    pub plant_id: PlantId,
    pub part_id: PartId,
    pub valid_from: NaiveDate,
    pub valid_to: NaiveDate,
    #[serde(default)]
    pub items: Vec<QuotaAllocationItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoBomChangeRecord {
    pub action: String, // "add" | "remove" | "change_qty" | "replace_part"
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_part_id: Option<PartId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub qty_per: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<Unit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoRoutingChangeRecord {
    pub action: String,
    pub seq: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_center: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub setup_min: Option<Decimal>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub run_min_per_unit: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Persisted Engineering Change Order (`ECM`), stored in `proj_ecos`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcoRecord {
    pub eco_id: String,
    pub company: CompanyCode,
    pub part_id: PartId,
    pub from_rev: Revision,
    pub to_rev: Revision,
    pub title: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default = "default_eco_status")]
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_file_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_file_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affected_op_seq: Option<u32>,
    #[serde(default)]
    pub held_work_orders: Vec<String>,
    #[serde(default)]
    pub stale_nc_programs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bom_changes: Vec<EcoBomChangeRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routing_changes: Vec<EcoRoutingChangeRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sales_order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ncr_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_capa_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_issue_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drafted_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes_requested_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
}

fn default_eco_status() -> String {
    "draft".to_string()
}
