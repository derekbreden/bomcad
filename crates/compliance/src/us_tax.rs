//! US destination-based multi-state sales tax compliance pack (`jurisdiction_code = "US"`).
//!
//! Features:
//! - Multi-state physical & economic nexus registry ([`NexusConfig`])
//! - CSV jurisdiction rate-table loader ([`UsRateTable`]) pre-loaded with all 50 states + DC
//!   state-level baselines and verified city/ZIP districts (Omaha/Wahoo/Lincoln NE, Austin/Houston/
//!   Dallas TX, San Jose/San Francisco/Los Angeles CA, Columbus/Franklin County OH, Milwaukee WI,
//!   Chicago IL, Detroit MI, New York NY, Seattle WA, Denver CO, Phoenix AZ, Atlanta GA, Miami FL,
//!   Boston MA, Portland OR, Wilmington DE, Bozeman MT, Concord NH, Washington DC, Anchorage AK)
//! - Strict destination resolution with NO silent cross-city municipal fallback
//! - Product & service taxability rules ([`TaxableCategory`], [`evaluate_category_taxability`])
//! - Buyer exemption certificate validation (resale, industrial manufacturing, agricultural, etc.)
//! - Destination-based line tax calculation with shipping/freight taxability rules
//! - Structured period sales tax return aggregator ([`UsSalesTaxReturn`])
//! - Canonical JSON compliance artifact generation and strict validation.

use std::collections::BTreeMap;
use std::io::Read;

use bomcad_erp_core::{
    CompanyCode, ComplianceArtifact, CompliancePack, Currency, ErpError, ErpResult, InvoiceKind,
    TaxBreakdownLine, TaxCalculationResult, TaxInvoice, ValidationReport,
};
use chrono::NaiveDate;
use regex::Regex;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::xml_util::{checked_add_dec, checked_mul_dec, checked_sum_dec, round_tax};

/// Built-in default US rate table CSV covering:
/// 1. Verified city / ZIP-prefix destination districts (exact local state + county + city + special).
/// 2. Clean 50-state + DC baseline state-level rows (empty `zip_prefix` and `city = "STATE_BASELINE"`).
///
/// State-baseline rows are treated as verified local rates ONLY for uniform statewide-rate states
/// (`CT`, `DC`, `DE`, `IN`, `KY`, `MA`, `MD`, `ME`, `MI`, `MT`, `NH`, `OR`, `RI`). For local-option
/// states (`NE`, `CA`, `TX`, `OH`, `WI`, `WY`, etc.), unknown cities/ZIPs NEVER silently inherit
/// another city's municipal tax; instead [`UsRateTable::lookup`] returns `None` while
/// [`UsRateTable::lookup_detailed`] exposes the state baseline rate with `local_rate_verified = false`.
pub const DEFAULT_US_RATE_TABLE_CSV: &str = "\
state,county,city,zip_prefix,state_rate,county_rate,city_rate,special_rate,shipping_taxable
NE,Douglas,Omaha,681,0.0550,0.0000,0.0150,0.0000,true
NE,Saunders,Wahoo,68066,0.0550,0.0000,0.0000,0.0000,true
NE,Lancaster,Lincoln,685,0.0550,0.0000,0.0175,0.0000,true
KS,Johnson,Overland Park,662,0.0650,0.01475,0.01125,0.0000,true
KS,Johnson,Leawood,66209,0.0650,0.01475,0.01625,0.0000,true
KS,Johnson,Leawood,66206,0.0650,0.01475,0.01625,0.0000,true
KS,Johnson,Leawood,66211,0.0650,0.01475,0.01625,0.0000,true
KS,Johnson,Olathe,6606,0.0650,0.01475,0.0150,0.0000,true
KS,Johnson,Shawnee,66203,0.0650,0.01475,0.01625,0.0000,true
MO,Jackson,Kansas City,641,0.04225,0.01375,0.0325,0.0000,false
MO,St. Louis,St. Louis,631,0.04225,0.0000,0.05454,0.0000,false
IA,Polk,Des Moines,503,0.0600,0.0100,0.0000,0.0000,false
OH,Franklin,Columbus,432,0.0575,0.0125,0.0000,0.0050,true
OH,Franklin,Franklin County,430,0.0575,0.0125,0.0000,0.0050,true
CA,Santa Clara,San Jose,951,0.0600,0.0025,0.0100,0.02125,false
CA,San Francisco,San Francisco,941,0.0600,0.0025,0.0100,0.01375,false
CA,Los Angeles,Los Angeles,900,0.0600,0.0025,0.0100,0.0225,false
TX,Travis,Austin,787,0.0625,0.0000,0.0100,0.0100,true
TX,Harris,Houston,770,0.0625,0.0000,0.0100,0.0100,true
TX,Dallas,Dallas,752,0.0625,0.0000,0.0100,0.0100,true
WI,Milwaukee,Milwaukee,532,0.0500,0.0090,0.0200,0.0000,true
WI,Dane,Madison,537,0.0500,0.0050,0.0000,0.0000,true
WI,Waukesha,Waukesha,531,0.0500,0.0000,0.0000,0.0000,true
MN,Hennepin,Minneapolis,554,0.06875,0.0015,0.0050,0.0150,true
IN,Marion,Indianapolis,462,0.0700,0.0000,0.0000,0.0000,true
NC,Mecklenburg,Charlotte,282,0.0475,0.0200,0.0000,0.0050,true
PA,Philadelphia,Philadelphia,191,0.0600,0.0000,0.0200,0.0000,true
NJ,Essex,Newark,071,0.06625,0.0000,0.0000,0.0000,true
TN,Davidson,Nashville,372,0.0700,0.0225,0.0000,0.0000,true
UT,Salt Lake,Salt Lake City,841,0.0485,0.0125,0.0165,0.0000,false
VA,Richmond City,Richmond,232,0.0530,0.0000,0.0070,0.0000,false
IL,Cook,Chicago,606,0.0625,0.0175,0.0125,0.0100,false
MI,Wayne,Detroit,482,0.0600,0.0000,0.0000,0.0000,false
NY,New York,New York,100,0.0400,0.0000,0.0450,0.00375,true
WA,King,Seattle,981,0.0650,0.0000,0.0245,0.0140,true
CO,Denver,Denver,802,0.0290,0.0000,0.0481,0.0110,false
AZ,Maricopa,Phoenix,850,0.0560,0.0070,0.0230,0.0000,false
GA,Fulton,Atlanta,303,0.0400,0.0300,0.0190,0.0000,true
FL,Miami-Dade,Miami,331,0.0600,0.0100,0.0000,0.0000,false
MA,Suffolk,Boston,021,0.0625,0.0000,0.0000,0.0000,false
OR,Multnomah,Portland,972,0.0000,0.0000,0.0000,0.0000,false
DE,New Castle,Wilmington,198,0.0000,0.0000,0.0000,0.0000,false
MT,Gallatin,Bozeman,597,0.0000,0.0000,0.0000,0.0000,false
NH,Merrimack,Concord,033,0.0000,0.0000,0.0000,0.0000,false
DC,District of Columbia,Washington,200,0.0600,0.0000,0.0000,0.0000,true
AK,Anchorage,Anchorage,995,0.0000,0.0000,0.0000,0.0000,false
AL,,STATE_BASELINE,,0.0400,0.0000,0.0000,0.0000,false
AK,,STATE_BASELINE,,0.0000,0.0000,0.0000,0.0000,false
AZ,,STATE_BASELINE,,0.0560,0.0000,0.0000,0.0000,false
AR,,STATE_BASELINE,,0.0650,0.0000,0.0000,0.0000,true
CA,,STATE_BASELINE,,0.0725,0.0000,0.0000,0.0000,false
CO,,STATE_BASELINE,,0.0290,0.0000,0.0000,0.0000,false
CT,,STATE_BASELINE,,0.0635,0.0000,0.0000,0.0000,true
DC,,STATE_BASELINE,,0.0600,0.0000,0.0000,0.0000,true
DE,,STATE_BASELINE,,0.0000,0.0000,0.0000,0.0000,false
FL,,STATE_BASELINE,,0.0600,0.0000,0.0000,0.0000,false
GA,,STATE_BASELINE,,0.0400,0.0000,0.0000,0.0000,true
HI,,STATE_BASELINE,,0.0400,0.0000,0.0000,0.0000,true
ID,,STATE_BASELINE,,0.0600,0.0000,0.0000,0.0000,false
IL,,STATE_BASELINE,,0.0625,0.0000,0.0000,0.0000,false
IN,,STATE_BASELINE,,0.0700,0.0000,0.0000,0.0000,true
IA,,STATE_BASELINE,,0.0600,0.0000,0.0000,0.0000,false
KS,,STATE_BASELINE,,0.0650,0.0000,0.0000,0.0000,true
KY,,STATE_BASELINE,,0.0600,0.0000,0.0000,0.0000,true
LA,,STATE_BASELINE,,0.0500,0.0000,0.0000,0.0000,false
ME,,STATE_BASELINE,,0.0550,0.0000,0.0000,0.0000,false
MD,,STATE_BASELINE,,0.0600,0.0000,0.0000,0.0000,false
MA,,STATE_BASELINE,,0.0625,0.0000,0.0000,0.0000,false
MI,,STATE_BASELINE,,0.0600,0.0000,0.0000,0.0000,false
MN,,STATE_BASELINE,,0.06875,0.0000,0.0000,0.0000,true
MS,,STATE_BASELINE,,0.0700,0.0000,0.0000,0.0000,true
MO,,STATE_BASELINE,,0.04225,0.0000,0.0000,0.0000,false
MT,,STATE_BASELINE,,0.0000,0.0000,0.0000,0.0000,false
NE,,STATE_BASELINE,,0.0550,0.0000,0.0000,0.0000,true
NV,,STATE_BASELINE,,0.0685,0.0000,0.0000,0.0000,false
NH,,STATE_BASELINE,,0.0000,0.0000,0.0000,0.0000,false
NJ,,STATE_BASELINE,,0.06625,0.0000,0.0000,0.0000,true
NM,,STATE_BASELINE,,0.04875,0.0000,0.0000,0.0000,true
NY,,STATE_BASELINE,,0.0400,0.0000,0.0000,0.0000,true
NC,,STATE_BASELINE,,0.0475,0.0000,0.0000,0.0000,true
ND,,STATE_BASELINE,,0.0500,0.0000,0.0000,0.0000,true
OH,,STATE_BASELINE,,0.0575,0.0000,0.0000,0.0000,true
OK,,STATE_BASELINE,,0.0450,0.0000,0.0000,0.0000,false
OR,,STATE_BASELINE,,0.0000,0.0000,0.0000,0.0000,false
PA,,STATE_BASELINE,,0.0600,0.0000,0.0000,0.0000,true
RI,,STATE_BASELINE,,0.0700,0.0000,0.0000,0.0000,true
SC,,STATE_BASELINE,,0.0600,0.0000,0.0000,0.0000,true
SD,,STATE_BASELINE,,0.0420,0.0000,0.0000,0.0000,true
TN,,STATE_BASELINE,,0.0700,0.0000,0.0000,0.0000,true
TX,,STATE_BASELINE,,0.0625,0.0000,0.0000,0.0000,true
UT,,STATE_BASELINE,,0.0485,0.0000,0.0000,0.0000,false
VT,,STATE_BASELINE,,0.0600,0.0000,0.0000,0.0000,true
VA,,STATE_BASELINE,,0.0530,0.0000,0.0000,0.0000,false
WA,,STATE_BASELINE,,0.0650,0.0000,0.0000,0.0000,true
WV,,STATE_BASELINE,,0.0600,0.0000,0.0000,0.0000,true
WI,,STATE_BASELINE,,0.0500,0.0000,0.0000,0.0000,true
WY,,STATE_BASELINE,,0.0400,0.0000,0.0000,0.0000,false
";

/// Returns `true` when the US state/district levies a uniform statewide sales tax rate
/// (including 0% sales-tax states) with no general county/municipal local-option add-ons.
pub fn is_uniform_statewide_tax_state(state: &str) -> bool {
    matches!(
        state.trim().to_ascii_uppercase().as_str(),
        "CT" | "DC" | "DE" | "IN" | "KY" | "MA" | "MD" | "ME" | "MI" | "MT" | "NH" | "OR" | "RI"
    )
}

/// Product / service taxability category driving state-specific US sales tax rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaxableCategory {
    #[default]
    TangibleGoods,
    LawnCareMaintenance,
    LandscapingInstall,
    CncMachiningManufacturing,
    AgriculturalInput,
    ProfessionalService,
    Shipping,
}

impl TaxableCategory {
    /// Parses a snake_case or uppercase `TaxInvoiceLine.tax_category` token into a [`TaxableCategory`].
    pub fn from_tax_category_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "TANGIBLE_GOODS" | "TANGIBLE" | "GOODS" | "MERCHANDISE" | "TAXABLE" => {
                Some(Self::TangibleGoods)
            }
            "LAWN_CARE_MAINTENANCE" | "LAWN_CARE" | "LAWN_MOWING" | "TURF_MAINTENANCE" => {
                Some(Self::LawnCareMaintenance)
            }
            "LANDSCAPING_INSTALL" | "LANDSCAPING" | "HARDSCAPING" => {
                Some(Self::LandscapingInstall)
            }
            "CNC_MACHINING_MANUFACTURING"
            | "CNC_MACHINING"
            | "MANUFACTURING"
            | "MFG_EXEMPT"
            | "INDUSTRIAL_MANUFACTURING" => Some(Self::CncMachiningManufacturing),
            "AGRICULTURAL_INPUT"
            | "AGRICULTURAL"
            | "AG_INPUT"
            | "AG_EXEMPT"
            | "FARM_EQUIPMENT" => Some(Self::AgriculturalInput),
            "PROFESSIONAL_SERVICE" | "PROFESSIONAL_SERVICES" | "CONSULTING" | "ENGINEERING" => {
                Some(Self::ProfessionalService)
            }
            "SHIPPING" | "FREIGHT" => Some(Self::Shipping),
            _ => None,
        }
    }

    /// Canonical uppercase `TaxInvoiceLine.tax_category` string representing this category.
    pub fn as_invoice_tax_category(self) -> &'static str {
        match self {
            Self::TangibleGoods => "TANGIBLE_GOODS",
            Self::LawnCareMaintenance => "LAWN_CARE_MAINTENANCE",
            Self::LandscapingInstall => "LANDSCAPING_INSTALL",
            Self::CncMachiningManufacturing => "CNC_MACHINING_MANUFACTURING",
            Self::AgriculturalInput => "AGRICULTURAL_INPUT",
            Self::ProfessionalService => "PROFESSIONAL_SERVICE",
            Self::Shipping => "SHIPPING",
        }
    }
}

/// Evaluated taxability outcome for one `(state, TaxableCategory)` pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategoryTaxability {
    pub taxable: bool,
    pub tax_category_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Evaluates state-specific US sales taxability for a product or service category.
///
/// Key statutory rules enforced:
/// - **California (`CA`)** lawn mowing / maintenance labor (`LawnCareMaintenance`, and lump-sum
///   real-property `LandscapingInstall` labor under CDTFA Reg. 1521): **EXEMPT (`0%`)**.
/// - **Ohio (`OH`)** (ORC § 5739.01(B)(3)(g)) & **Texas (`TX`)** (Tex. Tax Code § 151.0048) lawn
///   care and landscaping services: **TAXABLE**.
/// - **Nebraska (`NE`)** agricultural inputs and Form 13 farm/manufacturing equipment
///   (`AgriculturalInput`, `CncMachiningManufacturing` under Neb. Rev. Stat. §§ 77-2704.22/.36):
///   **EXEMPT (`0%`)**.
/// - **Wisconsin (`WI`)** manufacturing & resale (`CncMachiningManufacturing` under
///   Wis. Stat. § 77.54(2)/(6)): **EXEMPT (`0%`)**.
/// - **Shipping (`Shipping`)**: follows the jurisdiction's `shipping_taxable` flag.
/// - **Professional Services (`ProfessionalService`)**: exempt in most states, taxable in broad
///   gross-receipts / service-tax states (`HI`, `NM`, `SD`).
pub fn evaluate_category_taxability(
    state: &str,
    category: TaxableCategory,
    shipping_taxable: bool,
) -> CategoryTaxability {
    let st = state.trim().to_ascii_uppercase();
    match category {
        TaxableCategory::TangibleGoods => CategoryTaxability {
            taxable: true,
            tax_category_code: "TAXABLE".into(),
            reason: None,
        },
        TaxableCategory::Shipping => {
            if shipping_taxable {
                CategoryTaxability {
                    taxable: true,
                    tax_category_code: "TAXABLE".into(),
                    reason: None,
                }
            } else {
                CategoryTaxability {
                    taxable: false,
                    tax_category_code: "SHIPPING_EXEMPT".into(),
                    reason: Some(format!("Separately stated shipping/freight exempt in {st}")),
                }
            }
        }
        TaxableCategory::LawnCareMaintenance => {
            // States taxing routine lawn mowing / turf care services (notably OH, TX, WI, NY, PA, NJ, CT, WA, MN, IA, SD, NM, HI, WV, DC).
            // CA (CDTFA Reg. 1521/1506), IL, MI, GA, AZ, CO, FL (residential mowing), etc. exempt pure lawn maintenance labor.
            let taxable_states = [
                "OH", "TX", "WI", "NY", "PA", "NJ", "CT", "WA", "MN", "IA", "SD", "NM", "HI",
                "WV", "DC", "KS", "NC",
            ];
            if taxable_states.contains(&st.as_str()) {
                CategoryTaxability {
                    taxable: true,
                    tax_category_code: "TAXABLE".into(),
                    reason: None,
                }
            } else {
                CategoryTaxability {
                    taxable: false,
                    tax_category_code: "SERVICE_EXEMPT".into(),
                    reason: Some(format!(
                        "Lawn care/maintenance service labor is exempt from sales tax in {st}"
                    )),
                }
            }
        }
        TaxableCategory::LandscapingInstall => {
            // OH, TX, WI, NY, PA, NJ, CT, WA, MN, IA, SD, NM, HI, WV, DC, NE, KS, NC tax landscaping services;
            // CA treats lump-sum real-property landscape installation contractors as consumers of materials (labor exempt from retail sales tax).
            let taxable_states = [
                "OH", "TX", "WI", "NY", "PA", "NJ", "CT", "WA", "MN", "IA", "SD", "NM", "HI",
                "WV", "DC", "NE", "KS", "NC",
            ];
            if taxable_states.contains(&st.as_str()) {
                CategoryTaxability {
                    taxable: true,
                    tax_category_code: "TAXABLE".into(),
                    reason: None,
                }
            } else {
                CategoryTaxability {
                    taxable: false,
                    tax_category_code: "SERVICE_EXEMPT".into(),
                    reason: Some(format!(
                        "Real-property landscaping installation labor is exempt from retail sales tax in {st}"
                    )),
                }
            }
        }
        TaxableCategory::CncMachiningManufacturing => {
            // Manufacturing machinery, industrial processing, and contract fabrication/resale exemptions:
            // Explicitly exempt in WI (Wis. Stat. § 77.54), NE (Form 13), OH, TX, IL, MI, IN, IA, MN, NY, PA, etc.
            // California only offers a partial manufacturing exemption (not 0% full exemption) without a resale cert.
            let full_mfg_exempt_states = [
                "WI", "NE", "OH", "TX", "IL", "MI", "IN", "IA", "MN", "MO", "KS", "PA", "NY",
                "NC", "SC", "GA", "VA", "KY", "TN", "MA", "CT", "NJ", "MD", "ME", "RI", "UT",
                "CO", "AZ", "ID", "OK", "AR", "AL", "MS", "LA", "WA", "WV", "VT", "WY", "OR",
                "DE", "MT", "NH",
            ];
            if full_mfg_exempt_states.contains(&st.as_str()) {
                CategoryTaxability {
                    taxable: false,
                    tax_category_code: "MFG_EXEMPT".into(),
                    reason: Some(format!(
                        "Manufacturing / CNC industrial production & resale exempt in {st}"
                    )),
                }
            } else {
                CategoryTaxability {
                    taxable: true,
                    tax_category_code: "TAXABLE".into(),
                    reason: None,
                }
            }
        }
        TaxableCategory::AgriculturalInput => {
            // Commercial agricultural production inputs (seed, fertilizer, feed, farm equipment/machinery)
            // are statutorily exempt in NE (Form 13 / Neb. Rev. Stat. § 77-2704.36) and agricultural US states.
            let non_exempt_grt_states = ["HI"];
            if non_exempt_grt_states.contains(&st.as_str()) {
                CategoryTaxability {
                    taxable: true,
                    tax_category_code: "TAXABLE".into(),
                    reason: None,
                }
            } else {
                CategoryTaxability {
                    taxable: false,
                    tax_category_code: "AG_EXEMPT".into(),
                    reason: Some(format!(
                        "Agricultural production input / farm equipment exempt in {st} (Form 13 / statutory ag exemption)"
                    )),
                }
            }
        }
        TaxableCategory::ProfessionalService => {
            let taxable_service_states = ["HI", "NM", "SD"];
            if taxable_service_states.contains(&st.as_str()) {
                CategoryTaxability {
                    taxable: true,
                    tax_category_code: "TAXABLE".into(),
                    reason: None,
                }
            } else {
                CategoryTaxability {
                    taxable: false,
                    tax_category_code: "SERVICE_EXEMPT".into(),
                    reason: Some(format!(
                        "Professional services are exempt from sales tax in {st}"
                    )),
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NexusType {
    Physical,
    Economic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateNexus {
    pub state: String,
    pub nexus_type: NexusType,
    pub registration_id: String,
    pub effective_from: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_until: Option<NaiveDate>,
}

/// Multi-state sales tax nexus registry.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NexusConfig {
    states: BTreeMap<String, StateNexus>,
}

impl NexusConfig {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_nexus(&mut self, mut nexus: StateNexus) -> ErpResult<()> {
        let code = normalize_us_state(&nexus.state)?;
        if nexus.registration_id.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "nexus registration_id for state {code} cannot be empty"
            )));
        }
        nexus.state = code.clone();
        self.states.insert(code, nexus);
        Ok(())
    }

    pub fn get_nexus(&self, state: &str, on_date: NaiveDate) -> Option<&StateNexus> {
        let code = state.trim().to_ascii_uppercase();
        let entry = self.states.get(&code)?;
        if on_date < entry.effective_from {
            return None;
        }
        if let Some(until) = entry.effective_until {
            if on_date > until {
                return None;
            }
        }
        Some(entry)
    }

    pub fn has_nexus(&self, state: &str, on_date: NaiveDate) -> bool {
        self.get_nexus(state, on_date).is_some()
    }

    pub fn registered_states(&self) -> Vec<&StateNexus> {
        self.states.values().collect()
    }
}

/// A single destination jurisdiction sales tax rate record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsTaxRateEntry {
    pub state: String,
    pub county: String,
    pub city: String,
    pub zip_prefix: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub state_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub county_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub city_rate: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub special_rate: Decimal,
    pub shipping_taxable: bool,
}

impl UsTaxRateEntry {
    pub fn combined_rate(&self) -> Decimal {
        self.state_rate + self.county_rate + self.city_rate + self.special_rate
    }

    /// Returns `true` when this row represents a state-level baseline rate rather than a verified
    /// city/ZIP local jurisdiction.
    pub fn is_state_baseline(&self) -> bool {
        self.zip_prefix.trim().is_empty()
            && (self.city.trim().is_empty()
                || self.city.trim().eq_ignore_ascii_case("STATE_BASELINE"))
    }
}

/// How a destination rate lookup matched (or why local rate verification failed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsRateMatchKind {
    ExactZip,
    ZipPrefix,
    City,
    UniformStatewide,
    StateBaselineUnverifiedLocal,
    NotFound,
}

/// Detailed lookup response distinguishing verified local districts from state-only baselines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsRateLookup {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<UsTaxRateEntry>,
    pub match_kind: UsRateMatchKind,
    pub local_rate_verified: bool,
    pub uniform_statewide: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub state_baseline_rate: Option<Decimal>,
}

/// Honest metadata describing the bounded coverage of a [`UsRateTable`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsRateTableMetadata {
    pub table_version: String,
    pub states_with_baselines: usize,
    pub verified_local_districts: usize,
    pub is_complete_zip_database: bool,
    pub advisory: String,
}

/// Economic nexus (*South Dakota v. Wayfair*) statutory threshold for one US state or DC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateEconomicNexusThreshold {
    pub state: &'static str,
    pub has_state_sales_tax: bool,
    pub sales_threshold_usd: u64,
    pub transaction_threshold: Option<u64>,
    pub notes: &'static str,
}

/// Complete 50-state + DC economic nexus threshold baseline table (used by `/integrations/nexus/summary`).
pub const ALL_STATE_ECONOMIC_NEXUS_THRESHOLDS: &[StateEconomicNexusThreshold] = &[
    StateEconomicNexusThreshold { state: "AL", has_state_sales_tax: true, sales_threshold_usd: 250_000, transaction_threshold: None, notes: "Simplified Sellers Use Tax $250k" },
    StateEconomicNexusThreshold { state: "AK", has_state_sales_tax: false, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "No statewide sales tax; ARSSTC local municipalities $100k" },
    StateEconomicNexusThreshold { state: "AZ", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "TPT economic nexus $100k" },
    StateEconomicNexusThreshold { state: "AR", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "CA", has_state_sales_tax: true, sales_threshold_usd: 500_000, transaction_threshold: None, notes: "CDTFA $500k combined California sales" },
    StateEconomicNexusThreshold { state: "CO", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k retail sales" },
    StateEconomicNexusThreshold { state: "CT", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k AND 200 transactions" },
    StateEconomicNexusThreshold { state: "DC", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "DE", has_state_sales_tax: false, sales_threshold_usd: 0, transaction_threshold: None, notes: "No state sales tax" },
    StateEconomicNexusThreshold { state: "FL", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k taxable remote sales" },
    StateEconomicNexusThreshold { state: "GA", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "HI", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "GET $100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "ID", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k cumulative sales" },
    StateEconomicNexusThreshold { state: "IL", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k remote sales (200-tx threshold repealed 2026)" },
    StateEconomicNexusThreshold { state: "IN", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k gross revenue" },
    StateEconomicNexusThreshold { state: "IA", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k gross revenue" },
    StateEconomicNexusThreshold { state: "KS", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k gross receipts" },
    StateEconomicNexusThreshold { state: "KY", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "LA", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k gross sales" },
    StateEconomicNexusThreshold { state: "ME", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k gross sales" },
    StateEconomicNexusThreshold { state: "MD", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "MA", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k Massachusetts sales" },
    StateEconomicNexusThreshold { state: "MI", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "MN", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 retail sales" },
    StateEconomicNexusThreshold { state: "MS", has_state_sales_tax: true, sales_threshold_usd: 250_000, transaction_threshold: None, notes: "$250k consecutive 12-month sales" },
    StateEconomicNexusThreshold { state: "MO", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k gross receipts" },
    StateEconomicNexusThreshold { state: "MT", has_state_sales_tax: false, sales_threshold_usd: 0, transaction_threshold: None, notes: "No state sales tax" },
    StateEconomicNexusThreshold { state: "NE", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "NV", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "NH", has_state_sales_tax: false, sales_threshold_usd: 0, transaction_threshold: None, notes: "No state sales tax" },
    StateEconomicNexusThreshold { state: "NJ", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "NM", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "GRT $100k taxable gross receipts" },
    StateEconomicNexusThreshold { state: "NY", has_state_sales_tax: true, sales_threshold_usd: 500_000, transaction_threshold: Some(100), notes: "$500k AND 100 transactions" },
    StateEconomicNexusThreshold { state: "NC", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k gross sales" },
    StateEconomicNexusThreshold { state: "ND", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k taxable sales" },
    StateEconomicNexusThreshold { state: "OH", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "OK", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k taxable sales" },
    StateEconomicNexusThreshold { state: "OR", has_state_sales_tax: false, sales_threshold_usd: 0, transaction_threshold: None, notes: "No state sales tax" },
    StateEconomicNexusThreshold { state: "PA", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k gross sales" },
    StateEconomicNexusThreshold { state: "RI", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "SC", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k gross revenue" },
    StateEconomicNexusThreshold { state: "SD", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k gross revenue" },
    StateEconomicNexusThreshold { state: "TN", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k sales" },
    StateEconomicNexusThreshold { state: "TX", has_state_sales_tax: true, sales_threshold_usd: 500_000, transaction_threshold: None, notes: "$500k total Texas revenue" },
    StateEconomicNexusThreshold { state: "UT", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k gross revenue" },
    StateEconomicNexusThreshold { state: "VT", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "VA", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "WA", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k cumulative gross receipts" },
    StateEconomicNexusThreshold { state: "WV", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: Some(200), notes: "$100k or 200 transactions" },
    StateEconomicNexusThreshold { state: "WI", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k gross sales" },
    StateEconomicNexusThreshold { state: "WY", has_state_sales_tax: true, sales_threshold_usd: 100_000, transaction_threshold: None, notes: "$100k gross revenue" },
];

/// Looks up the statutory Wayfair economic nexus threshold for a 2-letter US state or DC.
pub fn economic_nexus_threshold(state: &str) -> Option<&'static StateEconomicNexusThreshold> {
    let norm = state.trim().to_ascii_uppercase();
    ALL_STATE_ECONOMIC_NEXUS_THRESHOLDS
        .iter()
        .find(|t| t.state == norm)
}

/// Destination-based US sales tax rate table loaded from CSV.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsRateTable {
    entries: Vec<UsTaxRateEntry>,
}

impl UsRateTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads the built-in 50-state + DC baseline & verified metro/ZIP US rate table.
    pub fn with_default_hubs() -> Self {
        Self::from_csv_str(DEFAULT_US_RATE_TABLE_CSV)
            .expect("built-in DEFAULT_US_RATE_TABLE_CSV must be valid")
    }

    pub fn from_csv_str(csv_data: &str) -> ErpResult<Self> {
        Self::from_csv_reader(csv_data.as_bytes())
    }

    pub fn from_csv_reader<R: Read>(reader: R) -> ErpResult<Self> {
        let mut rdr = csv::ReaderBuilder::new()
            .trim(csv::Trim::All)
            .from_reader(reader);
        let mut entries = Vec::new();
        for (idx, record) in rdr.deserialize::<UsTaxRateEntry>().enumerate() {
            let mut row = record.map_err(|e| {
                ErpError::Validation(format!("invalid US tax rate CSV row {}: {e}", idx + 2))
            })?;
            row.state = normalize_us_state(&row.state)?;
            if row.state_rate < Decimal::ZERO
                || row.county_rate < Decimal::ZERO
                || row.city_rate < Decimal::ZERO
                || row.special_rate < Decimal::ZERO
            {
                return Err(ErpError::Validation(format!(
                    "negative tax rate in CSV row {} for {}, {}",
                    idx + 2,
                    row.city,
                    row.state
                )));
            }
            if row.combined_rate() > Decimal::new(25, 2) {
                return Err(ErpError::Validation(format!(
                    "unreasonable combined tax rate {} in CSV row {}",
                    row.combined_rate(),
                    idx + 2
                )));
            }
            entries.push(row);
        }
        Ok(Self { entries })
    }

    pub fn add_entry(&mut self, mut entry: UsTaxRateEntry) -> ErpResult<()> {
        entry.state = normalize_us_state(&entry.state)?;
        if entry.state_rate < Decimal::ZERO
            || entry.county_rate < Decimal::ZERO
            || entry.city_rate < Decimal::ZERO
            || entry.special_rate < Decimal::ZERO
        {
            return Err(ErpError::Validation(format!(
                "negative tax rate for {}, {}",
                entry.city, entry.state
            )));
        }
        if entry.combined_rate() > Decimal::new(25, 2) {
            return Err(ErpError::Validation(format!(
                "unreasonable combined tax rate {} for {}, {}",
                entry.combined_rate(),
                entry.city,
                entry.state
            )));
        }
        self.entries.push(entry);
        Ok(())
    }

    pub fn entries(&self) -> &[UsTaxRateEntry] {
        &self.entries
    }

    /// Returns honest bounded-table coverage metadata for UI disclosures and compliance audits.
    pub fn metadata(&self) -> UsRateTableMetadata {
        let mut baseline_states = std::collections::BTreeSet::new();
        let mut verified_local = 0usize;
        for e in &self.entries {
            if e.is_state_baseline() {
                baseline_states.insert(e.state.as_str());
            } else {
                verified_local += 1;
            }
        }
        UsRateTableMetadata {
            table_version: "us-sales-tax-2026-q1".to_string(),
            states_with_baselines: baseline_states.len(),
            verified_local_districts: verified_local,
            is_complete_zip_database: false,
            advisory: "Bounded built-in 50-state+DC state baseline and verified metro/ZIP table; configure custom TaxRateOverride rows or a live tax API for unlisted local-option districts.".to_string(),
        }
    }

    /// Returns the explicit state-level baseline row (`is_state_baseline() == true`) for `state`, if any.
    pub fn state_baseline(&self, state: &str) -> Option<&UsTaxRateEntry> {
        let st = state.trim().to_ascii_uppercase();
        self.entries
            .iter()
            .rev()
            .find(|e| e.state == st && e.is_state_baseline())
    }

    /// Resolves a **verified** destination tax rate without ever fabricating another city's municipal tax:
    /// 1. Exact 5-digit ZIP + state
    /// 2. Longest matching non-empty ZIP prefix + state (later entries win ties for custom overrides)
    /// 3. Case-insensitive city + state (non-baseline local rows only)
    /// 4. State-level baseline row ONLY for uniform statewide-rate states (no local-option districts)
    ///
    /// Returns `None` for unlisted cities/ZIPs in local-option states so callers never silently
    /// charge Omaha's tax to Wahoo, San Jose's tax to San Francisco/LA, or Austin's tax to Houston.
    pub fn lookup(&self, state: &str, city: &str, postal_code: &str) -> Option<&UsTaxRateEntry> {
        let st = state.trim().to_ascii_uppercase();
        let zip5: String = postal_code
            .chars()
            .filter(|c| c.is_ascii_digit())
            .take(5)
            .collect();
        let city_norm = city.trim().to_ascii_lowercase();

        // 1 & 2: Longest non-empty ZIP prefix match in state (tie breaks to later entry for overrides).
        if !zip5.is_empty() {
            let mut best: Option<&UsTaxRateEntry> = None;
            for e in &self.entries {
                if e.state == st && !e.zip_prefix.is_empty() && zip5.starts_with(&e.zip_prefix) {
                    let take = match best {
                        None => true,
                        Some(prev) => e.zip_prefix.len() >= prev.zip_prefix.len(),
                    };
                    if take {
                        best = Some(e);
                    }
                }
            }
            if let Some(found) = best {
                return Some(found);
            }
        }

        // 3: Exact city + state on non-baseline local rows only.
        if !city_norm.is_empty() {
            if let Some(e) = self.entries.iter().rev().find(|e| {
                e.state == st
                    && !e.is_state_baseline()
                    && e.city.trim().to_ascii_lowercase() == city_norm
            }) {
                return Some(e);
            }
        }

        // 4: Uniform statewide-rate baseline ONLY (NEVER fall back to another city's municipal tax!).
        if is_uniform_statewide_tax_state(&st) {
            return self.state_baseline(&st);
        }

        None
    }

    /// Detailed lookup that also exposes the 50-state+DC state baseline rate with
    /// `local_rate_verified = false` when a local-option state's city/ZIP is not verified.
    pub fn lookup_detailed(&self, state: &str, city: &str, postal_code: &str) -> UsRateLookup {
        let st = state.trim().to_ascii_uppercase();
        let uniform = is_uniform_statewide_tax_state(&st);
        let zip5: String = postal_code
            .chars()
            .filter(|c| c.is_ascii_digit())
            .take(5)
            .collect();
        let city_norm = city.trim().to_ascii_lowercase();

        if !zip5.is_empty() {
            let mut best: Option<&UsTaxRateEntry> = None;
            for e in &self.entries {
                if e.state == st && !e.zip_prefix.is_empty() && zip5.starts_with(&e.zip_prefix) {
                    let take = match best {
                        None => true,
                        Some(prev) => e.zip_prefix.len() >= prev.zip_prefix.len(),
                    };
                    if take {
                        best = Some(e);
                    }
                }
            }
            if let Some(found) = best {
                let match_kind = if found.zip_prefix.len() == 5 && found.zip_prefix == zip5 {
                    UsRateMatchKind::ExactZip
                } else {
                    UsRateMatchKind::ZipPrefix
                };
                return UsRateLookup {
                    state_baseline_rate: Some(found.state_rate),
                    entry: Some(found.clone()),
                    match_kind,
                    local_rate_verified: true,
                    uniform_statewide: uniform,
                };
            }
        }

        if !city_norm.is_empty() {
            if let Some(found) = self.entries.iter().rev().find(|e| {
                e.state == st
                    && !e.is_state_baseline()
                    && e.city.trim().to_ascii_lowercase() == city_norm
            }) {
                return UsRateLookup {
                    state_baseline_rate: Some(found.state_rate),
                    entry: Some(found.clone()),
                    match_kind: UsRateMatchKind::City,
                    local_rate_verified: true,
                    uniform_statewide: uniform,
                };
            }
        }

        if let Some(baseline) = self.state_baseline(&st) {
            if uniform {
                return UsRateLookup {
                    state_baseline_rate: Some(baseline.state_rate),
                    entry: Some(baseline.clone()),
                    match_kind: UsRateMatchKind::UniformStatewide,
                    local_rate_verified: true,
                    uniform_statewide: true,
                };
            }
            return UsRateLookup {
                state_baseline_rate: Some(baseline.state_rate),
                entry: Some(baseline.clone()),
                match_kind: UsRateMatchKind::StateBaselineUnverifiedLocal,
                local_rate_verified: false,
                uniform_statewide: false,
            };
        }

        UsRateLookup {
            entry: None,
            match_kind: UsRateMatchKind::NotFound,
            local_rate_verified: false,
            uniform_statewide: uniform,
            state_baseline_rate: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExemptionKind {
    Resale,
    IndustrialManufacturing,
    Agricultural,
    DirectPay,
    Government,
    NonProfit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExemptionCertificate {
    pub certificate_id: String,
    pub buyer_tax_id: String,
    pub kind: ExemptionKind,
    /// Empty list means multi-state blanket certificate (e.g., MTC Uniform Certificate);
    /// non-empty list restricts validity to the listed 2-letter US state codes.
    pub states: Vec<String>,
    pub valid_from: NaiveDate,
    pub valid_until: NaiveDate,
    pub description: String,
}

impl ExemptionCertificate {
    pub fn is_valid_for(&self, buyer_tax_id: &str, state: &str, on_date: NaiveDate) -> bool {
        if on_date < self.valid_from || on_date > self.valid_until {
            return false;
        }
        let norm_buyer = buyer_tax_id.trim().to_ascii_uppercase();
        let norm_cert_buyer = self.buyer_tax_id.trim().to_ascii_uppercase();
        if !norm_cert_buyer.is_empty() && norm_buyer != norm_cert_buyer {
            return false;
        }
        if self.states.is_empty() {
            return true;
        }
        let st = state.trim().to_ascii_uppercase();
        self.states.iter().any(|s| s.eq_ignore_ascii_case(&st))
    }
}

/// Structured US sales tax return line for a single state/local jurisdiction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsJurisdictionFilingLine {
    pub state: String,
    pub county: String,
    pub city: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_sales: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub exempt_sales: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub taxable_sales: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub state_tax: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub county_tax: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub city_tax: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub special_tax: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_tax_due: Decimal,
    pub invoice_count: u64,
}

/// Structured multi-state US sales tax filing report for a reporting period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsSalesTaxReturn {
    pub company: CompanyCode,
    pub period: String,
    pub currency: Currency,
    pub lines: Vec<UsJurisdictionFilingLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_gross_sales: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_exempt_sales: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_out_of_nexus_sales: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_taxable_sales: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_tax_due: Decimal,
}

fn default_invoice_kind() -> InvoiceKind {
    InvoiceKind::Standard
}

fn is_standard_invoice_kind(kind: &InvoiceKind) -> bool {
    *kind == InvoiceKind::Standard
}

/// JSON artifact emitted by [`UsSalesTaxPack::generate_einvoice`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsSalesTaxArtifact {
    pub schema_version: String,
    pub invoice_id: String,
    #[serde(
        default = "default_invoice_kind",
        skip_serializing_if = "is_standard_invoice_kind"
    )]
    pub invoice_kind: InvoiceKind,
    pub company: CompanyCode,
    pub issue_date: NaiveDate,
    pub currency: Currency,
    pub seller_legal_name: String,
    pub seller_ein: String,
    pub buyer_legal_name: String,
    pub buyer_tax_id: String,
    pub ship_to_country: String,
    pub ship_to_state: String,
    pub ship_to_city: String,
    pub ship_to_postal_code: String,
    pub nexus_applicable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nexus_registration_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_certificate_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exempt_reason: Option<String>,
    pub breakdown: Vec<TaxBreakdownLine>,
    pub line_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub subtotal: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub tax_total: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub grand_total: Decimal,
    pub sha256_digest: String,
}

/// US destination-based sales tax compliance pack.
#[derive(Debug, Clone)]
pub struct UsSalesTaxPack {
    pub nexus: NexusConfig,
    pub rates: UsRateTable,
    exemptions: BTreeMap<String, ExemptionCertificate>,
}

impl UsSalesTaxPack {
    pub fn new(nexus: NexusConfig, rates: UsRateTable) -> Self {
        Self {
            nexus,
            rates,
            exemptions: BTreeMap::new(),
        }
    }

    /// Creates a pack pre-loaded with the built-in 50-state+DC & verified metro CSV rate table.
    pub fn with_default_rates(nexus: NexusConfig) -> Self {
        Self::new(nexus, UsRateTable::with_default_hubs())
    }

    pub fn register_exemption(&mut self, cert: ExemptionCertificate) -> ErpResult<()> {
        if cert.certificate_id.trim().is_empty() {
            return Err(ErpError::Validation(
                "exemption certificate_id cannot be empty".into(),
            ));
        }
        if cert.valid_until < cert.valid_from {
            return Err(ErpError::Validation(format!(
                "exemption certificate '{}' valid_until precedes valid_from",
                cert.certificate_id
            )));
        }
        let mut normalized = cert;
        for s in &mut normalized.states {
            *s = normalize_us_state(s)?;
        }
        self.exemptions
            .insert(normalized.certificate_id.clone(), normalized);
        Ok(())
    }

    pub fn get_exemption(&self, certificate_id: &str) -> Option<&ExemptionCertificate> {
        self.exemptions.get(certificate_id)
    }

    /// Builds a structured multi-state US sales tax filing report over a slice of calculated invoices.
    pub fn build_filing_return(
        &self,
        company: CompanyCode,
        period: impl Into<String>,
        invoices: &[TaxInvoice],
    ) -> ErpResult<UsSalesTaxReturn> {
        let mut grouped: BTreeMap<(String, String, String), UsJurisdictionFilingLine> =
            BTreeMap::new();
        let mut total_gross = Decimal::ZERO;
        let mut total_exempt = Decimal::ZERO;
        let mut total_out_of_nexus = Decimal::ZERO;
        let mut total_taxable = Decimal::ZERO;
        let mut total_tax_due = Decimal::ZERO;

        for inv in invoices {
            if inv.currency != Currency::USD {
                return Err(ErpError::CurrencyMismatch {
                    expected: Currency::USD,
                    actual: inv.currency,
                });
            }
            let is_credit_note = inv.kind == InvoiceKind::CreditNote;
            let subtotal = if is_credit_note {
                -round_tax(inv.subtotal.abs(), 2)
            } else {
                round_tax(inv.subtotal, 2)
            };
            let tax_total = if is_credit_note {
                -round_tax(inv.tax_total.abs(), 2)
            } else {
                round_tax(inv.tax_total, 2)
            };
            total_gross += subtotal;

            let country = inv.buyer.country_iso2.trim().to_ascii_uppercase();
            if country != "US" {
                total_exempt += subtotal;
                continue;
            }
            let state = normalize_us_state(&inv.buyer.state)?;
            let issue_date = inv.issue_datetime.date_naive();

            if !self.nexus.has_nexus(&state, issue_date) {
                total_out_of_nexus += subtotal;
                continue;
            }

            let rate_entry = self.rates.lookup(&state, &inv.buyer.city, &inv.buyer.postal_code);
            let (county, city) = match rate_entry {
                Some(r) if !r.is_state_baseline() => (r.county.clone(), r.city.clone()),
                _ => (String::new(), inv.buyer.city.clone()),
            };

            let key = (state.clone(), county.clone(), city.clone());
            let row = grouped
                .entry(key)
                .or_insert_with(|| UsJurisdictionFilingLine {
                    state: state.clone(),
                    county: county.clone(),
                    city: city.clone(),
                    gross_sales: Decimal::ZERO,
                    exempt_sales: Decimal::ZERO,
                    taxable_sales: Decimal::ZERO,
                    state_tax: Decimal::ZERO,
                    county_tax: Decimal::ZERO,
                    city_tax: Decimal::ZERO,
                    special_tax: Decimal::ZERO,
                    total_tax_due: Decimal::ZERO,
                    invoice_count: 0,
                });

            row.gross_sales += subtotal;
            row.invoice_count += 1;

            if tax_total.is_zero() {
                row.exempt_sales += subtotal;
                total_exempt += subtotal;
            } else {
                let raw_line_taxable: Decimal = inv
                    .lines
                    .iter()
                    .filter(|l| l.tax_rate > Decimal::ZERO)
                    .map(|l| {
                        let lt = if is_credit_note {
                            l.line_total.abs()
                        } else {
                            l.line_total
                        };
                        round_tax(lt, 2)
                    })
                    .sum();
                let line_taxable = if is_credit_note {
                    -raw_line_taxable
                } else {
                    raw_line_taxable
                };
                let line_exempt = subtotal - line_taxable;
                row.taxable_sales += line_taxable;
                row.exempt_sales += line_exempt;
                total_taxable += line_taxable;
                total_exempt += line_exempt;

                if let Some(r) = rate_entry {
                    let s_tax = round_tax(line_taxable * r.state_rate, 2);
                    let co_tax = round_tax(line_taxable * r.county_rate, 2);
                    let ci_tax = round_tax(line_taxable * r.city_rate, 2);
                    let sp_tax = tax_total - s_tax - co_tax - ci_tax;
                    row.state_tax += s_tax;
                    row.county_tax += co_tax;
                    row.city_tax += ci_tax;
                    row.special_tax += sp_tax;
                } else {
                    row.state_tax += tax_total;
                }
                row.total_tax_due += tax_total;
                total_tax_due += tax_total;
            }
        }

        Ok(UsSalesTaxReturn {
            company,
            period: period.into(),
            currency: Currency::USD,
            lines: grouped.into_values().collect(),
            total_gross_sales: round_tax(total_gross, 2),
            total_exempt_sales: round_tax(total_exempt, 2),
            total_out_of_nexus_sales: round_tax(total_out_of_nexus, 2),
            total_taxable_sales: round_tax(total_taxable, 2),
            total_tax_due: round_tax(total_tax_due, 2),
        })
    }

    fn compute_internal(&self, invoice: &mut TaxInvoice) -> ErpResult<TaxCalculationResult> {
        if invoice.currency != Currency::USD {
            return Err(ErpError::CurrencyMismatch {
                expected: Currency::USD,
                actual: invoice.currency,
            });
        }
        if invoice.lines.is_empty() {
            return Err(ErpError::Validation(
                "US tax invoice must have at least one line".into(),
            ));
        }

        let issue_date = invoice.issue_datetime.date_naive();
        let buyer_country = invoice.buyer.country_iso2.trim().to_ascii_uppercase();

        // Normalize negative CreditNote line quantities to canonical positive magnitude
        // (consistent with IT/EU/MX packs) so CreditNotes round-trip cleanly through both
        // generate_einvoice/validate_artifact and build_filing_return.
        if invoice.kind == InvoiceKind::CreditNote {
            for line in &mut invoice.lines {
                if line.quantity.is_sign_negative() {
                    line.quantity = line.quantity.abs();
                }
            }
        }

        // Recalculate exact line totals first.
        let mut subtotal = Decimal::ZERO;
        for line in &mut invoice.lines {
            line.line_total = round_tax(line.quantity * line.unit_price, 2);
            line.withholding_rate = Decimal::ZERO;
            line.withholding_amount = Decimal::ZERO;
            subtotal += line.line_total;
        }
        subtotal = round_tax(subtotal, 2);

        // Case 1: Export outside the US.
        if buyer_country != "US" {
            for line in &mut invoice.lines {
                line.tax_category = "EXPORT".into();
                line.tax_rate = Decimal::ZERO;
                line.tax_amount = Decimal::ZERO;
            }
            invoice.subtotal = subtotal;
            invoice.tax_total = Decimal::ZERO;
            invoice.withholding_total = Decimal::ZERO;
            invoice.grand_total = subtotal;
            return Ok(TaxCalculationResult {
                jurisdiction: format!("US-EXPORT-{buyer_country}"),
                breakdown: vec![TaxBreakdownLine {
                    jurisdiction: format!("US->{buyer_country}"),
                    tax_type: "SALES_TAX".into(),
                    category: "EXPORT".into(),
                    taxable_base: subtotal,
                    rate: Decimal::ZERO,
                    amount: Decimal::ZERO,
                    reverse_charge: false,
                }],
                total_tax: Decimal::ZERO,
                total_withholding: Decimal::ZERO,
                exempt_reason: Some(format!("Export outside US to {buyer_country}")),
            });
        }

        let dest_state = normalize_us_state(&invoice.buyer.state)?;

        // Case 2: No nexus in destination state.
        if !self.nexus.has_nexus(&dest_state, issue_date) {
            for line in &mut invoice.lines {
                line.tax_category = "NO_NEXUS".into();
                line.tax_rate = Decimal::ZERO;
                line.tax_amount = Decimal::ZERO;
            }
            invoice.subtotal = subtotal;
            invoice.tax_total = Decimal::ZERO;
            invoice.withholding_total = Decimal::ZERO;
            invoice.grand_total = subtotal;
            return Ok(TaxCalculationResult {
                jurisdiction: format!("US-{dest_state}"),
                breakdown: vec![TaxBreakdownLine {
                    jurisdiction: format!("US-{dest_state}"),
                    tax_type: "SALES_TAX".into(),
                    category: "NO_NEXUS".into(),
                    taxable_base: subtotal,
                    rate: Decimal::ZERO,
                    amount: Decimal::ZERO,
                    reverse_charge: false,
                }],
                total_tax: Decimal::ZERO,
                total_withholding: Decimal::ZERO,
                exempt_reason: Some(format!("No sales tax nexus in state {dest_state}")),
            });
        }

        // Case 3: Buyer exemption certificate check.
        if let Some(cert_id) = invoice.buyer.exemption_certificate.as_deref() {
            let trimmed = cert_id.trim();
            if !trimmed.is_empty() {
                let cert = self.exemptions.get(trimmed).ok_or_else(|| {
                    ErpError::Validation(format!(
                        "exemption certificate '{trimmed}' is not registered in UsSalesTaxPack"
                    ))
                })?;
                if !cert.is_valid_for(&invoice.buyer.tax_id, &dest_state, issue_date) {
                    return Err(ErpError::Validation(format!(
                        "exemption certificate '{trimmed}' is expired, mismatched, or not valid for state {dest_state} on {issue_date}"
                    )));
                }
                for line in &mut invoice.lines {
                    line.tax_category = "EXEMPT".into();
                    line.tax_rate = Decimal::ZERO;
                    line.tax_amount = Decimal::ZERO;
                }
                invoice.subtotal = subtotal;
                invoice.tax_total = Decimal::ZERO;
                invoice.withholding_total = Decimal::ZERO;
                invoice.grand_total = subtotal;
                let reason = format!(
                    "Exempt ({:?}): certificate {} ({})",
                    cert.kind, cert.certificate_id, cert.description
                );
                return Ok(TaxCalculationResult {
                    jurisdiction: format!("US-{dest_state}"),
                    breakdown: vec![TaxBreakdownLine {
                        jurisdiction: format!("US-{dest_state}"),
                        tax_type: "SALES_TAX".into(),
                        category: "EXEMPT".into(),
                        taxable_base: subtotal,
                        rate: Decimal::ZERO,
                        amount: Decimal::ZERO,
                        reverse_charge: false,
                    }],
                    total_tax: Decimal::ZERO,
                    total_withholding: Decimal::ZERO,
                    exempt_reason: Some(reason),
                });
            }
        }

        // Case 4: Resolve destination rate without ever silently falling back to another city.
        let verified_entry = self
            .rates
            .lookup(&dest_state, &invoice.buyer.city, &invoice.buyer.postal_code);

        // If local rate is not verified in a local-option state, check whether EVERY line is
        // statutorily exempt statewide under TaxableCategory (e.g., CA lawn mowing, NE Form 13 ag
        // inputs, WI manufacturing). If any line IS taxable, refuse to guess a local district rate!
        let rate_entry = match verified_entry {
            Some(entry) => entry,
            None => {
                let detailed = self.rates.lookup_detailed(
                    &dest_state,
                    &invoice.buyer.city,
                    &invoice.buyer.postal_code,
                );
                if let Some(baseline) = detailed.entry.as_ref() {
                    let all_exempt = invoice.lines.iter().all(|l| {
                        let cat = detect_line_category(l);
                        !evaluate_category_taxability(&dest_state, cat, baseline.shipping_taxable)
                            .taxable
                    });
                    if all_exempt {
                        let mut reasons: Vec<String> = Vec::new();
                        let mut final_cat = "EXEMPT".to_string();
                        for line in &mut invoice.lines {
                            let cat = detect_line_category(line);
                            let eval = evaluate_category_taxability(
                                &dest_state,
                                cat,
                                baseline.shipping_taxable,
                            );
                            final_cat = eval.tax_category_code.clone();
                            line.tax_category = eval.tax_category_code;
                            line.tax_rate = Decimal::ZERO;
                            line.tax_amount = Decimal::ZERO;
                            if let Some(r) = eval.reason {
                                if !reasons.contains(&r) {
                                    reasons.push(r);
                                }
                            }
                        }
                        invoice.subtotal = subtotal;
                        invoice.tax_total = Decimal::ZERO;
                        invoice.withholding_total = Decimal::ZERO;
                        invoice.grand_total = subtotal;
                        return Ok(TaxCalculationResult {
                            jurisdiction: format!("US-{dest_state}"),
                            breakdown: vec![TaxBreakdownLine {
                                jurisdiction: format!("US-{dest_state}"),
                                tax_type: "SALES_TAX".into(),
                                category: final_cat,
                                taxable_base: subtotal,
                                rate: Decimal::ZERO,
                                amount: Decimal::ZERO,
                                reverse_charge: false,
                            }],
                            total_tax: Decimal::ZERO,
                            total_withholding: Decimal::ZERO,
                            exempt_reason: Some(if reasons.is_empty() {
                                format!("Statutorily exempt category in {dest_state}")
                            } else {
                                reasons.join("; ")
                            }),
                        });
                    }
                    return Err(ErpError::NotFound(format!(
                        "local US sales tax rate unverified for {}, {} {} ({} state baseline is {}, local/county rates required)",
                        invoice.buyer.city,
                        dest_state,
                        invoice.buyer.postal_code,
                        dest_state,
                        baseline.state_rate
                    )));
                }
                return Err(ErpError::NotFound(format!(
                    "no US sales tax rate found for {}, {} {}",
                    invoice.buyer.city, dest_state, invoice.buyer.postal_code
                )));
            }
        };

        let combined_rate = rate_entry.combined_rate();
        let mut taxable_base = Decimal::ZERO;
        let mut category_exempt_reasons: Vec<String> = Vec::new();
        let mut last_exempt_code = "EXEMPT".to_string();

        for line in &mut invoice.lines {
            let line_cat = detect_line_category(line);
            let taxability =
                evaluate_category_taxability(&dest_state, line_cat, rate_entry.shipping_taxable);
            if !taxability.taxable {
                last_exempt_code = taxability.tax_category_code.clone();
                line.tax_category = taxability.tax_category_code;
                line.tax_rate = Decimal::ZERO;
                line.tax_amount = Decimal::ZERO;
                if let Some(reason) = taxability.reason {
                    if !category_exempt_reasons.contains(&reason) {
                        category_exempt_reasons.push(reason);
                    }
                }
            } else if combined_rate.is_zero() {
                last_exempt_code = "ZERO_RATE".to_string();
                line.tax_category = "ZERO_RATE".into();
                line.tax_rate = Decimal::ZERO;
                line.tax_amount = Decimal::ZERO;
            } else {
                line.tax_category = "TAXABLE".into();
                line.tax_rate = combined_rate;
                line.tax_amount = round_tax(line.line_total * combined_rate, 2);
                taxable_base += line.line_total;
            }
        }

        let jurisdiction_label = if rate_entry.is_state_baseline() {
            if invoice.buyer.city.trim().is_empty() {
                format!("US-{}", rate_entry.state)
            } else {
                format!("US-{}-{}", rate_entry.state, invoice.buyer.city.trim())
            }
        } else {
            format!("US-{}-{}", rate_entry.state, rate_entry.city)
        };

        taxable_base = round_tax(taxable_base, 2);

        // If every line was statutorily exempt or destination is a 0% sales-tax state (OR/DE/MT/NH/Anchorage AK):
        if taxable_base.is_zero() || combined_rate.is_zero() {
            let reason = if !category_exempt_reasons.is_empty() {
                category_exempt_reasons.join("; ")
            } else {
                format!("Zero sales tax jurisdiction ({jurisdiction_label})")
            };
            invoice.subtotal = subtotal;
            invoice.tax_total = Decimal::ZERO;
            invoice.withholding_total = Decimal::ZERO;
            invoice.grand_total = subtotal;
            return Ok(TaxCalculationResult {
                jurisdiction: jurisdiction_label.clone(),
                breakdown: vec![TaxBreakdownLine {
                    jurisdiction: jurisdiction_label,
                    tax_type: "SALES_TAX".into(),
                    category: last_exempt_code,
                    taxable_base: subtotal,
                    rate: Decimal::ZERO,
                    amount: Decimal::ZERO,
                    reverse_charge: false,
                }],
                total_tax: Decimal::ZERO,
                total_withholding: Decimal::ZERO,
                exempt_reason: Some(reason),
            });
        }

        let state_amt = round_tax(taxable_base * rate_entry.state_rate, 2);
        let county_amt = round_tax(taxable_base * rate_entry.county_rate, 2);
        let city_amt = round_tax(taxable_base * rate_entry.city_rate, 2);
        let special_amt = round_tax(taxable_base * rate_entry.special_rate, 2);

        // Reconcile component rounding penny differences onto the total so breakdown sums exactly.
        let component_sum = state_amt + county_amt + city_amt + special_amt;
        let tax_total = round_tax(component_sum, 2);

        // Ensure line tax sum matches breakdown sum cleanly on multi-line rounding if needed.
        let line_tax_sum: Decimal = invoice.lines.iter().map(|l| l.tax_amount).sum();
        if line_tax_sum != tax_total {
            if let Some(last_taxable) = invoice
                .lines
                .iter_mut()
                .rev()
                .find(|l| l.tax_rate > Decimal::ZERO)
            {
                last_taxable.tax_amount =
                    round_tax(last_taxable.tax_amount + (tax_total - line_tax_sum), 2);
            }
        }

        let mut breakdown = Vec::new();
        if rate_entry.state_rate > Decimal::ZERO {
            breakdown.push(TaxBreakdownLine {
                jurisdiction: format!("US-{}", rate_entry.state),
                tax_type: "STATE_SALES_TAX".into(),
                category: "TAXABLE".into(),
                taxable_base,
                rate: rate_entry.state_rate,
                amount: state_amt,
                reverse_charge: false,
            });
        }
        if rate_entry.county_rate > Decimal::ZERO {
            breakdown.push(TaxBreakdownLine {
                jurisdiction: format!("US-{}-COUNTY-{}", rate_entry.state, rate_entry.county),
                tax_type: "COUNTY_SALES_TAX".into(),
                category: "TAXABLE".into(),
                taxable_base,
                rate: rate_entry.county_rate,
                amount: county_amt,
                reverse_charge: false,
            });
        }
        if rate_entry.city_rate > Decimal::ZERO {
            breakdown.push(TaxBreakdownLine {
                jurisdiction: format!("US-{}-CITY-{}", rate_entry.state, rate_entry.city),
                tax_type: "CITY_SALES_TAX".into(),
                category: "TAXABLE".into(),
                taxable_base,
                rate: rate_entry.city_rate,
                amount: city_amt,
                reverse_charge: false,
            });
        }
        if rate_entry.special_rate > Decimal::ZERO {
            breakdown.push(TaxBreakdownLine {
                jurisdiction: format!("US-{}-SPECIAL-{}", rate_entry.state, rate_entry.city),
                tax_type: "SPECIAL_DISTRICT_TAX".into(),
                category: "TAXABLE".into(),
                taxable_base,
                rate: rate_entry.special_rate,
                amount: special_amt,
                reverse_charge: false,
            });
        }

        invoice.subtotal = subtotal;
        invoice.tax_total = tax_total;
        invoice.withholding_total = Decimal::ZERO;
        invoice.grand_total = round_tax(subtotal + tax_total, 2);

        Ok(TaxCalculationResult {
            jurisdiction: jurisdiction_label,
            breakdown,
            total_tax: tax_total,
            total_withholding: Decimal::ZERO,
            exempt_reason: None,
        })
    }
}

impl CompliancePack for UsSalesTaxPack {
    fn jurisdiction_code(&self) -> &str {
        "US"
    }

    fn calculate_tax(&self, invoice: &mut TaxInvoice) -> ErpResult<TaxCalculationResult> {
        self.compute_internal(invoice)
    }

    fn generate_einvoice(&self, invoice: &TaxInvoice) -> ErpResult<ComplianceArtifact> {
        let mut calculated = invoice.clone();
        let calc = self.compute_internal(&mut calculated)?;

        let issue_date = calculated.issue_datetime.date_naive();
        let dest_state = if calculated.buyer.country_iso2.eq_ignore_ascii_case("US") {
            normalize_us_state(&calculated.buyer.state)?
        } else {
            calculated.buyer.state.clone()
        };
        let nexus_entry = if calculated.buyer.country_iso2.eq_ignore_ascii_case("US") {
            self.nexus.get_nexus(&dest_state, issue_date)
        } else {
            None
        };

        let mut payload = UsSalesTaxArtifact {
            schema_version: "bomcad.us_sales_tax.v1".into(),
            invoice_id: calculated.invoice_id.clone(),
            invoice_kind: calculated.kind,
            company: calculated.company.clone(),
            issue_date,
            currency: calculated.currency,
            seller_legal_name: calculated.seller.legal_name.clone(),
            seller_ein: calculated.seller.tax_id.clone(),
            buyer_legal_name: calculated.buyer.legal_name.clone(),
            buyer_tax_id: calculated.buyer.tax_id.clone(),
            ship_to_country: calculated.buyer.country_iso2.to_ascii_uppercase(),
            ship_to_state: dest_state,
            ship_to_city: calculated.buyer.city.clone(),
            ship_to_postal_code: calculated.buyer.postal_code.clone(),
            nexus_applicable: nexus_entry.is_some(),
            nexus_registration_id: nexus_entry.map(|n| n.registration_id.clone()),
            exemption_certificate_id: calculated.buyer.exemption_certificate.clone(),
            exempt_reason: calc.exempt_reason,
            breakdown: calc.breakdown,
            line_count: calculated.lines.len(),
            subtotal: calculated.subtotal,
            tax_total: calculated.tax_total,
            grand_total: calculated.grand_total,
            sha256_digest: String::new(),
        };

        let digest = compute_us_artifact_digest(&payload)?;
        payload.sha256_digest = digest.clone();

        let content = serde_json::to_vec_pretty(&payload)?;
        let mut artifact = ComplianceArtifact {
            format: "us-sales-tax-json-v1".into(),
            filename: format!("{}-us-sales-tax.json", calculated.invoice_id),
            mime_type: "application/json".into(),
            content,
            fiscal_uuid: None,
            digital_signature: Some(digest),
            validation: None,
        };
        let report = self.validate_artifact(&artifact)?;
        artifact.validation = Some(report);
        Ok(artifact)
    }

    fn validate_artifact(&self, artifact: &ComplianceArtifact) -> ErpResult<ValidationReport> {
        let mut errors = Vec::new();
        let mut warnings = Vec::new();

        if artifact.format != "us-sales-tax-json-v1" {
            errors.push(format!(
                "unexpected US compliance artifact format '{}', expected 'us-sales-tax-json-v1'",
                artifact.format
            ));
        }

        let parsed: UsSalesTaxArtifact = match serde_json::from_slice(&artifact.content) {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("invalid US sales tax JSON payload: {e}"));
                return Ok(ValidationReport {
                    valid: false,
                    validator: "us-sales-tax-v1".into(),
                    errors,
                    warnings,
                });
            }
        };

        if parsed.schema_version != "bomcad.us_sales_tax.v1" {
            errors.push(format!("unsupported schema_version '{}'", parsed.schema_version));
        }
        if parsed.currency != Currency::USD {
            errors.push(format!(
                "US sales tax artifact currency must be USD, got {}",
                parsed.currency
            ));
        }
        if !is_valid_us_ein(&parsed.seller_ein) {
            errors.push(format!(
                "seller EIN '{}' does not match XX-XXXXXXX format",
                parsed.seller_ein
            ));
        }
        if parsed.line_count == 0 {
            errors.push("invoice must contain at least one line".into());
        }
        if parsed.subtotal < Decimal::ZERO || parsed.tax_total < Decimal::ZERO {
            errors.push("subtotal and tax_total cannot be negative".into());
        }
        if let Some(raw_grand) = checked_add_dec(
            parsed.subtotal,
            parsed.tax_total,
            "US-Math",
            "subtotal + tax_total",
            &mut errors,
        ) {
            let expected_grand = round_tax(raw_grand, 2);
            if parsed.grand_total != expected_grand {
                errors.push(format!(
                    "grand_total {} != subtotal ({}) + tax_total ({})",
                    parsed.grand_total, parsed.subtotal, parsed.tax_total
                ));
            }
        }

        for (idx, line) in parsed.breakdown.iter().enumerate() {
            if line.rate < Decimal::ZERO {
                errors.push(format!(
                    "breakdown[{idx}] ({}) has negative tax rate {}",
                    line.jurisdiction, line.rate
                ));
            }
            if line.taxable_base < Decimal::ZERO {
                errors.push(format!(
                    "breakdown[{idx}] ({}) has negative taxable_base {}",
                    line.jurisdiction, line.taxable_base
                ));
            }
            if line.amount < Decimal::ZERO {
                errors.push(format!(
                    "breakdown[{idx}] ({}) has negative tax amount {}",
                    line.jurisdiction, line.amount
                ));
            }
            if let Some(raw_amt) = checked_mul_dec(
                line.taxable_base,
                line.rate,
                "US-Math",
                &format!("breakdown[{idx}] ({}) taxable_base * rate", line.jurisdiction),
                &mut errors,
            ) {
                let expected_amt = round_tax(raw_amt, 2);
                if round_tax(line.amount, 2) != expected_amt {
                    errors.push(format!(
                        "breakdown[{idx}] ({}) amount {} != round(taxable_base {} * rate {}, 2) = {}",
                        line.jurisdiction, line.amount, line.taxable_base, line.rate, expected_amt
                    ));
                }
            }
        }

        if let Some(breakdown_sum) = checked_sum_dec(
            parsed.breakdown.iter().map(|b| b.amount),
            "US-Math",
            "sum(breakdown.amount)",
            &mut errors,
        ) && round_tax(breakdown_sum, 2) != round_tax(parsed.tax_total, 2)
        {
            errors.push(format!(
                "tax breakdown sum {} != tax_total {}",
                breakdown_sum, parsed.tax_total
            ));
        }

        if parsed.tax_total.is_zero() && parsed.exempt_reason.is_none() {
            warnings.push("zero tax applied with no exempt_reason recorded".into());
        }
        if parsed.nexus_applicable && parsed.nexus_registration_id.is_none() {
            errors.push("nexus_applicable is true but nexus_registration_id is missing".into());
        }

        // Verify SHA-256 payload integrity digest.
        let mut without_digest = parsed.clone();
        without_digest.sha256_digest.clear();
        let expected_digest = compute_us_artifact_digest(&without_digest)?;
        if parsed.sha256_digest != expected_digest {
            errors.push(format!(
                "SHA-256 digest mismatch: artifact has '{}', expected '{}'",
                parsed.sha256_digest, expected_digest
            ));
        }

        Ok(ValidationReport {
            valid: errors.is_empty(),
            validator: "us-sales-tax-v1".into(),
            errors,
            warnings,
        })
    }
}

fn compute_us_artifact_digest(artifact: &UsSalesTaxArtifact) -> ErpResult<String> {
    let mut clone = artifact.clone();
    clone.sha256_digest.clear();
    let canonical = serde_json::to_vec(&clone)?;
    let hash = Sha256::digest(&canonical);
    Ok(hex_encode(&hash))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn is_shipping_line(line: &bomcad_erp_core::TaxInvoiceLine) -> bool {
    let cat = line.tax_category.trim().to_ascii_uppercase();
    let part = line.part_id.as_str().trim().to_ascii_uppercase();
    cat == "FREIGHT"
        || cat == "SHIPPING"
        || part.starts_with("FREIGHT")
        || part.starts_with("SHIPPING")
}

fn detect_line_category(line: &bomcad_erp_core::TaxInvoiceLine) -> TaxableCategory {
    if is_shipping_line(line) {
        return TaxableCategory::Shipping;
    }
    TaxableCategory::from_tax_category_str(&line.tax_category)
        .unwrap_or(TaxableCategory::TangibleGoods)
}

/// Validates a US Federal Employer Identification Number (`XX-XXXXXXX`).
pub fn is_valid_us_ein(ein: &str) -> bool {
    let re = Regex::new(r"^\d{2}-\d{7}$").expect("valid EIN regex");
    re.is_match(ein.trim())
}

/// Validates and normalizes a 2-letter US state/territory code.
pub fn normalize_us_state(state: &str) -> ErpResult<String> {
    let code = state.trim().to_ascii_uppercase();
    const VALID_US_STATES: &[&str] = &[
        "AL", "AK", "AZ", "AR", "CA", "CO", "CT", "DE", "DC", "FL", "GA", "HI", "ID", "IL", "IN",
        "IA", "KS", "KY", "LA", "ME", "MD", "MA", "MI", "MN", "MS", "MO", "MT", "NE", "NV", "NH",
        "NJ", "NM", "NY", "NC", "ND", "OH", "OK", "OR", "PA", "RI", "SC", "SD", "TN", "TX", "UT",
        "VT", "VA", "WA", "WV", "WI", "WY", "PR",
    ];
    if VALID_US_STATES.contains(&code.as_str()) {
        Ok(code)
    } else {
        Err(ErpError::Validation(format!(
            "invalid US state code: '{state}'"
        )))
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use bomcad_erp_core::{PartId, PartyTaxInfo, TaxInvoiceLine, Unit};
    use chrono::TimeZone;

    use super::*;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str(s).expect("valid decimal")
    }

    fn all_nexus(states: &[&str]) -> NexusConfig {
        let mut n = NexusConfig::new();
        for st in states {
            n.add_nexus(StateNexus {
                state: (*st).into(),
                nexus_type: NexusType::Physical,
                registration_id: format!("REG-{st}-2026"),
                effective_from: NaiveDate::from_ymd_opt(2024, 1, 1).unwrap(),
                effective_until: None,
            })
            .unwrap();
        }
        n
    }

    fn sample_invoice(state: &str, city: &str, zip: &str, tax_category: &str, amount: &str) -> TaxInvoice {
        TaxInvoice {
            invoice_id: format!("INV-{state}-{zip}"),
            company: CompanyCode::from("US01"),
            series: "INV".into(),
            folio: "1".into(),
            kind: InvoiceKind::Standard,
            issue_datetime: chrono::Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap(),
            due_date: NaiveDate::from_ymd_opt(2026, 7, 15).unwrap(),
            currency: Currency::USD,
            fx_rate_to_functional: Decimal::ONE,
            seller: PartyTaxInfo {
                legal_name: "Test Seller LLC".into(),
                tax_id: "47-1234567".into(),
                country_iso2: "US".into(),
                postal_code: "68102".into(),
                state: "NE".into(),
                city: "Omaha".into(),
                street: "100 Main St".into(),
                tax_regime: None,
                email: None,
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            buyer: PartyTaxInfo {
                legal_name: "Test Buyer".into(),
                tax_id: "81-1111111".into(),
                country_iso2: "US".into(),
                postal_code: zip.into(),
                state: state.into(),
                city: city.into(),
                street: "200 Oak St".into(),
                tax_regime: None,
                email: None,
                electronic_address: None,
                electronic_scheme: None,
                exemption_certificate: None,
            },
            payment_terms: "Net 30".into(),
            payment_method: "ACH".into(),
            payment_form: "WIRE".into(),
            buyer_reference: None,
            export_code: None,
            lines: vec![TaxInvoiceLine {
                line_no: 1,
                part_id: PartId::from("SKU-01"),
                description: "Line item".into(),
                quantity: Decimal::ONE,
                unit: Unit::Ea,
                unit_price: dec(amount),
                line_total: Decimal::ZERO,
                commodity_code: None,
                tax_category: tax_category.into(),
                tax_rate: Decimal::ZERO,
                tax_amount: Decimal::ZERO,
                withholding_rate: Decimal::ZERO,
                withholding_amount: Decimal::ZERO,
            }],
            subtotal: Decimal::ZERO,
            tax_total: Decimal::ZERO,
            withholding_total: Decimal::ZERO,
            grand_total: Decimal::ZERO,
            reference_po: None,
            reference_so: None,
            wbs_id: None,
            partner_company: None,
        }
    }

    #[test]
    fn covers_all_50_states_plus_dc_baselines() {
        let table = UsRateTable::with_default_hubs();
        let all_51 = [
            "AL", "AK", "AZ", "AR", "CA", "CO", "CT", "DC", "DE", "FL", "GA", "HI", "ID", "IL",
            "IN", "IA", "KS", "KY", "LA", "ME", "MD", "MA", "MI", "MN", "MS", "MO", "MT", "NE",
            "NV", "NH", "NJ", "NM", "NY", "NC", "ND", "OH", "OK", "OR", "PA", "RI", "SC", "SD",
            "TN", "TX", "UT", "VT", "VA", "WA", "WV", "WI", "WY",
        ];
        for st in all_51 {
            assert!(
                table.state_baseline(st).is_some(),
                "missing baseline row for {st}"
            );
        }
    }

    #[test]
    fn no_silent_wrong_city_fallback_and_verified_major_cities() {
        let table = UsRateTable::with_default_hubs();

        // Wahoo NE (68066) = 5.5%, NOT Omaha 7.0%
        let wahoo = table.lookup("NE", "Wahoo", "68066").unwrap();
        assert_eq!(wahoo.city, "Wahoo");
        assert_eq!(wahoo.combined_rate(), dec("0.0550"));
        assert_eq!(wahoo.city_rate, Decimal::ZERO);

        // Omaha NE (68106) = 7.0%
        let omaha = table.lookup("NE", "Omaha", "68106").unwrap();
        assert_eq!(omaha.city, "Omaha");
        assert_eq!(omaha.combined_rate(), dec("0.0700"));

        // Unlisted NE town (Fremont 68025) MUST NOT silently charge Omaha 7.0%!
        assert!(table.lookup("NE", "Fremont", "68025").is_none());
        let fremont = table.lookup_detailed("NE", "Fremont", "68025");
        assert!(!fremont.local_rate_verified);
        assert_eq!(fremont.match_kind, UsRateMatchKind::StateBaselineUnverifiedLocal);
        assert_eq!(fremont.state_baseline_rate, Some(dec("0.0550")));

        // San Francisco CA (94107) = 8.625%, Los Angeles CA (90001) = 9.5%, San Jose CA (95113) = 9.375%
        assert_eq!(table.lookup("CA", "San Francisco", "94107").unwrap().combined_rate(), dec("0.08625"));
        assert_eq!(table.lookup("CA", "Los Angeles", "90001").unwrap().combined_rate(), dec("0.0950"));
        assert_eq!(table.lookup("CA", "San Jose", "95113").unwrap().combined_rate(), dec("0.09375"));

        // Unlisted CA town (Fresno 93721) MUST NOT silently charge San Jose 9.375%!
        assert!(table.lookup("CA", "Fresno", "93721").is_none());
        let fresno = table.lookup_detailed("CA", "Fresno", "93721");
        assert!(!fresno.local_rate_verified);
        assert_eq!(fresno.state_baseline_rate, Some(dec("0.0725")));

        // Houston TX (77001) = 8.25% Houston / Harris County (NOT Austin!)
        let houston = table.lookup("TX", "Houston", "77001").unwrap();
        assert_eq!(houston.city, "Houston");
        assert_eq!(houston.county, "Harris");
        assert_eq!(houston.combined_rate(), dec("0.0825"));

        // Columbus / Franklin County OH (432 & 430) = 7.5%
        assert_eq!(table.lookup("OH", "Columbus", "43215").unwrap().combined_rate(), dec("0.0750"));
        assert_eq!(table.lookup("OH", "Dublin", "43017").unwrap().combined_rate(), dec("0.0750"));

        // Milwaukee WI (532) = 7.9%
        assert_eq!(table.lookup("WI", "Milwaukee", "53202").unwrap().combined_rate(), dec("0.0790"));

        // Zero-sales-tax states (OR, DE, MT, NH) & uniform states work even for unlisted towns
        assert_eq!(table.lookup("OR", "Portland", "97201").unwrap().combined_rate(), Decimal::ZERO);
        assert_eq!(table.lookup("OR", "Bend", "97701").unwrap().combined_rate(), Decimal::ZERO);
        assert_eq!(table.lookup("DE", "Wilmington", "19801").unwrap().combined_rate(), Decimal::ZERO);
        assert_eq!(table.lookup("MT", "Bozeman", "59715").unwrap().combined_rate(), Decimal::ZERO);
        assert_eq!(table.lookup("NH", "Concord", "03301").unwrap().combined_rate(), Decimal::ZERO);

        // Local-option state WY (Cheyenne 82001) MUST return None on lookup (unverified local rate)
        assert!(table.lookup("WY", "Cheyenne", "82001").is_none());
        let wy = table.lookup_detailed("WY", "Cheyenne", "82001");
        assert!(!wy.local_rate_verified);
        assert_eq!(wy.state_baseline_rate, Some(dec("0.0400")));
    }

    #[test]
    fn service_vs_product_taxability_rules() {
        let pack = UsSalesTaxPack::with_default_rates(all_nexus(&["CA", "OH", "TX", "NE", "WI", "OR"]));

        // 1. CA lawn mowing labor = EXEMPT (0%)
        let mut ca_lawn = sample_invoice("CA", "San Francisco", "94107", "LAWN_CARE_MAINTENANCE", "500.00");
        let ca_res = pack.calculate_tax(&mut ca_lawn).unwrap();
        assert_eq!(ca_res.total_tax, Decimal::ZERO);
        assert_eq!(ca_lawn.tax_total, Decimal::ZERO);
        assert!(ca_res.exempt_reason.is_some());
        let ca_art = pack.generate_einvoice(&ca_lawn).unwrap();
        assert!(ca_art.validation.unwrap().valid);

        // 2. OH Columbus lawn care = TAXABLE (7.5%)
        let mut oh_lawn = sample_invoice("OH", "Columbus", "43215", "LAWN_CARE_MAINTENANCE", "500.00");
        let oh_res = pack.calculate_tax(&mut oh_lawn).unwrap();
        assert_eq!(oh_res.total_tax, dec("37.50"));

        // 3. TX Houston landscaping install = TAXABLE (8.25%, Houston NOT Austin)
        let mut tx_land = sample_invoice("TX", "Houston", "77001", "LANDSCAPING_INSTALL", "1000.00");
        let tx_res = pack.calculate_tax(&mut tx_land).unwrap();
        assert_eq!(tx_res.jurisdiction, "US-TX-Houston");
        assert_eq!(tx_res.total_tax, dec("82.50"));

        // 4. NE Wahoo agricultural input = EXEMPT (0%)
        let mut ne_ag = sample_invoice("NE", "Wahoo", "68066", "AGRICULTURAL_INPUT", "12000.00");
        let ne_ag_res = pack.calculate_tax(&mut ne_ag).unwrap();
        assert_eq!(ne_ag_res.total_tax, Decimal::ZERO);
        assert_eq!(ne_ag.lines[0].tax_category, "AG_EXEMPT");

        // 5. NE Wahoo tangible retail goods = 5.5% (NOT Omaha 7.0%)
        let mut ne_goods = sample_invoice("NE", "Wahoo", "68066", "TANGIBLE_GOODS", "1000.00");
        let ne_goods_res = pack.calculate_tax(&mut ne_goods).unwrap();
        assert_eq!(ne_goods_res.jurisdiction, "US-NE-Wahoo");
        assert_eq!(ne_goods_res.total_tax, dec("55.00"));

        // 6. WI Milwaukee CNC machining / manufacturing = EXEMPT (0%)
        let mut wi_mfg = sample_invoice("WI", "Milwaukee", "53202", "CNC_MACHINING_MANUFACTURING", "4500.00");
        let wi_mfg_res = pack.calculate_tax(&mut wi_mfg).unwrap();
        assert_eq!(wi_mfg_res.total_tax, Decimal::ZERO);
        assert_eq!(wi_mfg.lines[0].tax_category, "MFG_EXEMPT");

        // 7. WI Milwaukee retail tangible goods = 7.9%
        let mut wi_retail = sample_invoice("WI", "Milwaukee", "53202", "TANGIBLE_GOODS", "1000.00");
        let wi_retail_res = pack.calculate_tax(&mut wi_retail).unwrap();
        assert_eq!(wi_retail_res.total_tax, dec("79.00"));

        // 8. OR Portland zero sales tax artifact validates with zero warnings
        let mut or_sale = sample_invoice("OR", "Portland", "97201", "TANGIBLE_GOODS", "1000.00");
        let or_art = pack.generate_einvoice(&or_sale).unwrap();
        let or_val = or_art.validation.unwrap();
        assert!(or_val.valid);
        assert!(or_val.warnings.is_empty());
        let _ = pack.calculate_tax(&mut or_sale).unwrap();

        // 9. KS Overland Park lawn care = TAXABLE (9.10%) vs MO Kansas City mowing = EXEMPT (0%)
        let ks_mo_pack = UsSalesTaxPack::with_default_rates(all_nexus(&["KS", "MO"]));
        let mut ks_lawn = sample_invoice("KS", "Overland Park", "66212", "LAWN_CARE_MAINTENANCE", "1000.00");
        let ks_res = ks_mo_pack.calculate_tax(&mut ks_lawn).unwrap();
        assert_eq!(ks_res.jurisdiction, "US-KS-Overland Park");
        assert_eq!(ks_res.total_tax, dec("91.00"));
        let mut mo_lawn = sample_invoice("MO", "Kansas City", "64113", "LAWN_CARE_MAINTENANCE", "1000.00");
        let mo_res = ks_mo_pack.calculate_tax(&mut mo_lawn).unwrap();
        assert_eq!(mo_res.total_tax, Decimal::ZERO);

        // 10. Economic nexus thresholds cover all 50 states + DC and table metadata is honest
        assert_eq!(ALL_STATE_ECONOMIC_NEXUS_THRESHOLDS.len(), 51);
        assert_eq!(economic_nexus_threshold("CA").unwrap().sales_threshold_usd, 500_000);
        assert!(!economic_nexus_threshold("OR").unwrap().has_state_sales_tax);
        let meta = ks_mo_pack.rates.metadata();
        assert_eq!(meta.states_with_baselines, 51);
        assert!(!meta.is_complete_zip_database);
    }
}
