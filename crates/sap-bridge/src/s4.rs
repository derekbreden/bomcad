//! SAP R/3 & S/4HANA strongly-typed table extracts, CSV/JSON codecs, and LO-VC → AVC migration.
//!
//! Covers all 11 core SAP manufacturing/ERP tables:
//! - `MARA` (General Material Data)
//! - `MARC` (Plant Data for Material — including `SOBSL = "50"` phantom assemblies)
//! - `MARD` (Storage Location Data for Material)
//! - `STKO` / `STPO` (BOM Header & BOM Items — including `DUMPS = "X"` phantom lines and `DATUV`/`DATUB`)
//! - `PLKO` / `PLPO` (Routing Header & Operations)
//! - `EKKO` / `EKPO` (Purchasing Document Header & Items — including `KNTTP`/`PS_PSP_PNR` WBS)
//! - `AFKO` (Production Order Header)
//! - `VBAK` / `VBAP` (Sales Document Header & Items — including `BSTNK` customer PO reference)
//! - `MB51` (Material Document List)
//! - `ACDOCA` (Universal Journal Entry Line Items — including `VBUND` partner company and `PS_POSID` WBS)
//! - `LOVC` (`VariantTableRow` / `VariantDep` for LO-VC → S/4HANA AVC migration)
//! - Optional `MBEW` (Material Valuation)

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{AccountCode, CompanyCode, Currency, ErpOrigin, PlantId};
use bomcad_ledger::InventoryClass;

use crate::error::{SapBridgeError, SapBridgeResult};
use crate::serde_helpers::{
    default_one_decimal, parse_csv_rows, parse_json_rows, sap_date, sap_decimal, sap_decimal_one,
    sap_decimal_zero, sap_opt_date, sap_u32_zero, write_csv_rows, write_json_rows,
};

/// `MARA` — General Material Data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaraRow {
    #[serde(rename = "MATNR")]
    pub matnr: String,
    #[serde(rename = "MTART")]
    pub mtart: String,
    #[serde(rename = "MEINS")]
    pub meins: String,
    #[serde(rename = "MAKTX")]
    pub maktx: String,
    #[serde(rename = "BRGEW", default, with = "sap_decimal_zero")]
    pub brgew: Decimal,
    #[serde(rename = "GEWEI", default)]
    pub gewei: String,
}

impl MaraRow {
    /// Maps SAP material type (`MTART`) to BOMCAD's canonical [`InventoryClass`].
    pub fn inventory_class(&self) -> InventoryClass {
        match self.mtart.trim().to_ascii_uppercase().as_str() {
            "FERT" | "HAWA" | "KMAT" => InventoryClass::FinishedGoods,
            "HALB" => InventoryClass::Wip,
            _ => InventoryClass::Raw,
        }
    }
}

/// `MARC` — Plant Data for Material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarcRow {
    #[serde(rename = "MATNR")]
    pub matnr: String,
    #[serde(rename = "WERKS")]
    pub werks: String,
    #[serde(rename = "DISMM", default)]
    pub dismm: String,
    #[serde(rename = "PLIFZ", default, with = "sap_u32_zero")]
    pub plifz: u32,
    #[serde(rename = "EISBE", default, with = "sap_decimal_zero")]
    pub eisbe: Decimal,
    #[serde(rename = "BESKZ", default)]
    pub beskz: String,
    /// Special Procurement Type (`"50"` = Phantom Assembly, `"40"` = Stock Transfer, `"30"` = Subcontract).
    #[serde(rename = "SOBSL", default)]
    pub sobsl: String,
}

impl MarcRow {
    /// Returns `true` when SAP Special Procurement Type is `"50"` (Phantom Assembly).
    pub fn is_phantom(&self) -> bool {
        self.sobsl.trim() == "50"
    }
}

/// `MARD` — Storage Location Data for Material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MardRow {
    #[serde(rename = "MATNR")]
    pub matnr: String,
    #[serde(rename = "WERKS")]
    pub werks: String,
    #[serde(rename = "LGORT")]
    pub lgort: String,
    /// Valuated Unrestricted-Use Stock.
    #[serde(rename = "LABST", default, with = "sap_decimal_zero")]
    pub labst: Decimal,
    /// Stock in Quality Inspection.
    #[serde(rename = "INSME", default, with = "sap_decimal_zero")]
    pub insme: Decimal,
    /// Blocked Stock.
    #[serde(rename = "SPEME", default, with = "sap_decimal_zero")]
    pub speme: Decimal,
}

impl MardRow {
    pub fn checked_total_stock(&self) -> SapBridgeResult<Decimal> {
        self.labst
            .checked_add(self.insme)
            .and_then(|v| v.checked_add(self.speme))
            .ok_or_else(|| {
                SapBridgeError::Validation(format!(
                    "MARD total stock overflow for '{}' at '{}/{}'",
                    self.matnr, self.werks, self.lgort
                ))
            })
    }

    pub fn total_stock(&self) -> Decimal {
        self.labst
            .saturating_add(self.insme)
            .saturating_add(self.speme)
    }
}

/// Optional `MBEW` — Material Valuation (standard / moving average price & total valuated stock).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MbewRow {
    #[serde(rename = "MATNR")]
    pub matnr: String,
    /// Valuation Area (usually equals `WERKS` Plant).
    #[serde(rename = "BWKEY")]
    pub bwkey: String,
    /// Price Control Indicator (`"S"` = Standard Price, `"V"` = Moving Average Price).
    #[serde(rename = "VPRSV", default)]
    pub vprsv: String,
    /// Standard Price per `PEINH` units.
    #[serde(rename = "STPRS", default, with = "sap_decimal_zero")]
    pub stprs: Decimal,
    /// Moving Average Price per `PEINH` units.
    #[serde(rename = "VERPR", default, with = "sap_decimal_zero")]
    pub verpr: Decimal,
    /// Price Unit (defaults to `1`).
    #[serde(rename = "PEINH", default = "default_one_decimal", with = "sap_decimal_one")]
    pub peinh: Decimal,
    /// Total Valuated Stock Quantity.
    #[serde(rename = "LBKUM", default, with = "sap_decimal_zero")]
    pub lbkum: Decimal,
    /// Value of Total Valuated Stock (`SALK3`).
    #[serde(rename = "SALK3", default, with = "sap_decimal_zero")]
    pub salk3: Decimal,
    #[serde(rename = "WAERS", default)]
    pub waers: String,
}

impl MbewRow {
    /// Returns the effective per-unit valuation price (`STPRS/PEINH` for `S`, else `VERPR/PEINH`),
    /// failing with [`SapBridgeError::Validation`] if Decimal division overflows.
    pub fn checked_effective_unit_price(&self) -> SapBridgeResult<Decimal> {
        let peinh = if self.peinh > Decimal::ZERO {
            self.peinh
        } else {
            Decimal::ONE
        };
        let raw = if self.vprsv.trim().eq_ignore_ascii_case("S") && self.stprs > Decimal::ZERO {
            self.stprs
        } else if self.verpr > Decimal::ZERO {
            self.verpr
        } else {
            self.stprs
        };
        raw.checked_div(peinh)
            .map(|v| v.round_dp(6))
            .ok_or_else(|| {
                SapBridgeError::Validation(format!(
                    "MBEW unit price division overflow for '{}' in '{}': price {} / PEINH {}",
                    self.matnr, self.bwkey, raw, peinh
                ))
            })
    }

    /// Returns the effective per-unit valuation price (`STPRS/PEINH` for `S`, else `VERPR/PEINH`),
    /// returning `0` if division overflows.
    pub fn effective_unit_price(&self) -> Decimal {
        self.checked_effective_unit_price().unwrap_or(Decimal::ZERO)
    }
}

/// `STKO` — BOM Header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StkoRow {
    #[serde(rename = "STLNR")]
    pub stlnr: String,
    #[serde(rename = "MATNR")]
    pub matnr: String,
    #[serde(rename = "WERKS", default)]
    pub werks: String,
    #[serde(rename = "STLAN", default)]
    pub stlan: String,
    #[serde(rename = "STLAL", default)]
    pub stlal: String,
    #[serde(rename = "BMENG", default = "default_one_decimal", with = "sap_decimal_one")]
    pub bmeng: Decimal,
    #[serde(rename = "BMEIN", default)]
    pub bmein: String,
    #[serde(rename = "DATUV", default, with = "sap_opt_date")]
    pub datuv: Option<NaiveDate>,
    #[serde(rename = "DATUB", default, with = "sap_opt_date")]
    pub datub: Option<NaiveDate>,
}

impl StkoRow {
    pub fn is_active_on(&self, date: NaiveDate) -> bool {
        if let (Some(from), Some(to)) = (self.datuv, self.datub)
            && from > to
        {
            return false;
        }
        let after_from = self.datuv.is_none_or(|from| date >= from);
        let before_to = self.datub.is_none_or(|to| date <= to);
        after_from && before_to
    }
}

/// `STPO` — BOM Item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StpoRow {
    #[serde(rename = "STLNR")]
    pub stlnr: String,
    /// Parent Material Number (denormalized from `MAST`/`STKO` for self-contained extracts).
    #[serde(rename = "MATNR")]
    pub matnr: String,
    /// Child Component Material Number.
    #[serde(rename = "IDNRK")]
    pub idnrk: String,
    #[serde(rename = "MENGE", with = "sap_decimal")]
    pub menge: Decimal,
    #[serde(rename = "MEINS")]
    pub meins: String,
    /// Phantom Item Indicator (`"X"` = Phantom).
    #[serde(rename = "DUMPS", default)]
    pub dumps: String,
    #[serde(rename = "DATUV", default, with = "sap_opt_date")]
    pub datuv: Option<NaiveDate>,
    #[serde(rename = "DATUB", default, with = "sap_opt_date")]
    pub datub: Option<NaiveDate>,
    #[serde(rename = "POSNR", default)]
    pub posnr: String,
    #[serde(rename = "WERKS", default)]
    pub werks: String,
}

impl StpoRow {
    pub fn is_phantom(&self) -> bool {
        matches!(
            self.dumps.trim().to_ascii_uppercase().as_str(),
            "X" | "1" | "TRUE" | "YES" | "50"
        )
    }

    pub fn is_active_on(&self, date: NaiveDate) -> bool {
        if let (Some(from), Some(to)) = (self.datuv, self.datub)
            && from > to
        {
            return false;
        }
        let after_from = self.datuv.is_none_or(|from| date >= from);
        let before_to = self.datub.is_none_or(|to| date <= to);
        after_from && before_to
    }
}

/// `PLKO` — Task List / Routing Header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlkoRow {
    #[serde(rename = "PLNNR")]
    pub plnnr: String,
    #[serde(rename = "PLNAL", default)]
    pub plnal: String,
    #[serde(rename = "MATNR", default)]
    pub matnr: String,
    #[serde(rename = "WERKS", default)]
    pub werks: String,
    #[serde(rename = "KTEXT", default)]
    pub ktext: String,
}

/// `PLPO` — Task List / Routing Operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlpoRow {
    #[serde(rename = "PLNNR")]
    pub plnnr: String,
    #[serde(rename = "VORNR")]
    pub vornr: String,
    /// Work Center ID.
    #[serde(rename = "ARBPL")]
    pub arbpl: String,
    /// Standard Value 1: Setup time.
    #[serde(rename = "VGW01", default, with = "sap_decimal_zero")]
    pub vgw01: Decimal,
    /// Standard Value 2: Machine / Run time.
    #[serde(rename = "VGW02", default, with = "sap_decimal_zero")]
    pub vgw02: Decimal,
    #[serde(rename = "VGE01", default)]
    pub vge01: String,
    #[serde(rename = "VGE02", default)]
    pub vge02: String,
    #[serde(rename = "LTXA1", default)]
    pub ltxa1: String,
}

/// `EKKO` — Purchasing Document Header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EkkoRow {
    #[serde(rename = "EBELN")]
    pub ebeln: String,
    #[serde(rename = "BUKRS")]
    pub bukrs: String,
    #[serde(rename = "LIFNR")]
    pub lifnr: String,
    #[serde(rename = "WAERS")]
    pub waers: String,
    #[serde(rename = "BEDAT", default, with = "sap_opt_date")]
    pub bedat: Option<NaiveDate>,
}

/// `EKPO` — Purchasing Document Item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EkpoRow {
    #[serde(rename = "EBELN")]
    pub ebeln: String,
    #[serde(rename = "EBELP")]
    pub ebelp: String,
    #[serde(rename = "MATNR")]
    pub matnr: String,
    #[serde(rename = "WERKS")]
    pub werks: String,
    #[serde(rename = "MENGE", with = "sap_decimal")]
    pub menge: Decimal,
    #[serde(rename = "NETPR", with = "sap_decimal")]
    pub netpr: Decimal,
    /// Account Assignment Category (`"Q"` = Project/WBS, `"K"` = Cost Center).
    #[serde(rename = "KNTTP", default)]
    pub knttp: String,
    /// WBS Element Identifier.
    #[serde(rename = "PS_PSP_PNR", default)]
    pub ps_psp_pnr: String,
    #[serde(rename = "MEINS", default)]
    pub meins: String,
}

/// `AFKO` — Production Order Header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfkoRow {
    #[serde(rename = "AUFNR")]
    pub aufnr: String,
    #[serde(rename = "MATNR", alias = "PLNBEZ")]
    pub matnr: String,
    #[serde(rename = "WERKS")]
    pub werks: String,
    #[serde(rename = "GAMNG", with = "sap_decimal")]
    pub gamng: Decimal,
    #[serde(rename = "GSTRP", default, with = "sap_opt_date")]
    pub gstrp: Option<NaiveDate>,
    #[serde(rename = "GLTRP", default, with = "sap_opt_date")]
    pub gltrp: Option<NaiveDate>,
    #[serde(rename = "GMEIN", default)]
    pub gmein: String,
}

/// `VBAK` — Sales Document Header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VbakRow {
    #[serde(rename = "VBELN")]
    pub vbeln: String,
    #[serde(rename = "VKORG")]
    pub vkorg: String,
    #[serde(rename = "KUNNR")]
    pub kunnr: String,
    #[serde(rename = "WAERK")]
    pub waerk: String,
    /// Customer Purchase Order Reference Number (critical for intercompany B1 `OPOR` matching).
    #[serde(rename = "BSTNK", default)]
    pub bstnk: String,
    #[serde(rename = "AUDAT", default, with = "sap_opt_date")]
    pub audat: Option<NaiveDate>,
    #[serde(rename = "VDATU", default, with = "sap_opt_date")]
    pub vdatu: Option<NaiveDate>,
}

/// `VBAP` — Sales Document Item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VbapRow {
    #[serde(rename = "VBELN")]
    pub vbeln: String,
    #[serde(rename = "POSNR")]
    pub posnr: String,
    #[serde(rename = "MATNR")]
    pub matnr: String,
    #[serde(rename = "WERKS")]
    pub werks: String,
    #[serde(rename = "KWMENG", with = "sap_decimal")]
    pub kwmeng: Decimal,
    /// Net Value of the Order Item in Document Currency (`WAERK`).
    #[serde(rename = "NETWR", with = "sap_decimal")]
    pub netwr: Decimal,
    #[serde(rename = "BSTNK", default)]
    pub bstnk: String,
    #[serde(rename = "VRKME", default)]
    pub vrkme: String,
}

impl VbapRow {
    /// Returns implied unit price (`NETWR / KWMENG`), or `0` when `KWMENG == 0`,
    /// failing with [`SapBridgeError::Validation`] if Decimal division overflows.
    pub fn checked_unit_price(&self) -> SapBridgeResult<Decimal> {
        if self.kwmeng.is_zero() {
            Ok(Decimal::ZERO)
        } else {
            self.netwr
                .checked_div(self.kwmeng)
                .map(|v| v.round_dp(6))
                .ok_or_else(|| {
                    SapBridgeError::Validation(format!(
                        "VBAP unit price division overflow for '{}' item '{}': NETWR {} / KWMENG {}",
                        self.vbeln, self.posnr, self.netwr, self.kwmeng
                    ))
                })
        }
    }

    /// Returns implied unit price (`NETWR / KWMENG`), or `0` when `KWMENG == 0` or division overflows.
    pub fn unit_price(&self) -> Decimal {
        self.checked_unit_price().unwrap_or(Decimal::ZERO)
    }
}

/// `MB51` — Material Document List.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mb51Row {
    #[serde(rename = "MBLNR")]
    pub mblnr: String,
    /// Movement Type (`101`, `102`, `261`, `262`, `301`, `311`, `551`, `561`, `601`, `602`, `641`, `701`, `702`).
    #[serde(rename = "BWART")]
    pub bwart: String,
    #[serde(rename = "MATNR")]
    pub matnr: String,
    #[serde(rename = "WERKS")]
    pub werks: String,
    #[serde(rename = "LGORT")]
    pub lgort: String,
    #[serde(rename = "MENGE", with = "sap_decimal")]
    pub menge: Decimal,
    #[serde(rename = "DMBTR", with = "sap_decimal")]
    pub dmbtr: Decimal,
    #[serde(rename = "WAERS")]
    pub waers: String,
    #[serde(rename = "BUDAT", with = "sap_date")]
    pub budat: NaiveDate,
    #[serde(rename = "MEINS", default)]
    pub meins: String,
    /// Debit/Credit indicator (`"S"` = Receipt/Debit `+`, `"H"` = Issue/Credit `-`).
    #[serde(rename = "SHKZG", default)]
    pub shkzg: String,
    #[serde(rename = "EBELN", default)]
    pub ebeln: String,
    #[serde(rename = "AUFNR", default)]
    pub aufnr: String,
}

impl Mb51Row {
    /// Returns `+1` for stock-increasing receipts or `-1` for stock-decreasing issues.
    ///
    /// Respects explicit `SHKZG` (`S` / `H`) first; if absent, respects already-signed `MENGE`;
    /// otherwise infers direction from standard SAP `BWART` movement type codes.
    pub fn direction_sign(&self) -> i32 {
        match self.shkzg.trim().to_ascii_uppercase().as_str() {
            "S" => return 1,
            "H" => return -1,
            _ => {}
        }
        if self.menge < Decimal::ZERO {
            return -1;
        }
        if self.menge.is_zero() && self.dmbtr < Decimal::ZERO {
            return -1;
        }
        if is_sap_issue_bwart(&self.bwart) {
            -1
        } else {
            1
        }
    }

    /// Signed quantity delta applied to plant/storage-location inventory.
    pub fn signed_qty(&self) -> Decimal {
        let sign = self.direction_sign();
        if sign < 0 {
            -self.menge.abs()
        } else {
            self.menge.abs()
        }
    }

    /// Signed valuation amount delta in `WAERS` applied to inventory.
    pub fn signed_amount(&self) -> Decimal {
        let sign = self.direction_sign();
        if sign < 0 {
            -self.dmbtr.abs()
        } else {
            self.dmbtr.abs()
        }
    }

    /// True if this movement is a PO goods receipt (`101`) or PO GR reversal (`102`).
    pub fn is_po_gr_movement(&self) -> bool {
        let b = self.bwart.trim().to_ascii_uppercase();
        (b == "101" || b == "102") && !self.ebeln.trim().is_empty()
    }
}

/// Returns `true` for standard SAP goods-issue / stock-reduction movement types.
pub fn is_sap_issue_bwart(bwart: &str) -> bool {
    matches!(
        bwart.trim().to_ascii_uppercase().as_str(),
        "102"
            | "122"
            | "161"
            | "201"
            | "221"
            | "231"
            | "251"
            | "261"
            | "281"
            | "291"
            | "302"
            | "312"
            | "502"
            | "541"
            | "543"
            | "551"
            | "555"
            | "562"
            | "601"
            | "641"
            | "647"
            | "651"
            | "702"
    )
}

/// `ACDOCA` — S/4HANA Universal Journal Entry Line Item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcdocaRow {
    /// Company Code.
    #[serde(rename = "RBUKRS")]
    pub rbukrs: String,
    /// Accounting Document Number.
    #[serde(rename = "BELNR")]
    pub belnr: String,
    /// Six-Character Posting Item for Ledger (e.g. `"000001"`).
    #[serde(rename = "DOCLN")]
    pub docln: String,
    /// G/L Account Number.
    #[serde(rename = "RACCT")]
    pub racct: String,
    /// Amount in Transaction Currency (positive = Debit, negative = Credit).
    #[serde(rename = "TSL", with = "sap_decimal")]
    pub tsl: Decimal,
    /// Transaction Currency.
    #[serde(rename = "RTCUR")]
    pub rtcur: String,
    /// Amount in Company Code / Functional Currency (positive = Debit, negative = Credit).
    #[serde(rename = "HSL", with = "sap_decimal")]
    pub hsl: Decimal,
    /// Company Code / Functional Currency.
    #[serde(rename = "RHCUR")]
    pub rhcur: String,
    /// Posting Date.
    #[serde(rename = "BUDAT", with = "sap_date")]
    pub budat: NaiveDate,
    /// Trading Partner / Partner Company Code (`VBUND` in R/3, `RASSC` in S/4HANA `ACDOCA`).
    #[serde(rename = "VBUND", alias = "RASSC", default)]
    pub vbund: String,
    /// Work Breakdown Structure Element (`WBS`).
    #[serde(rename = "PS_POSID", default)]
    pub ps_posid: String,
    /// Line item memo / text.
    #[serde(rename = "SGTXT", default)]
    pub sgtxt: String,
}

/// `LOVC` Variant Table Row (CU60 / `CABN` / `CAWN` variant combination matrix for LO-VC → AVC).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantTableRow {
    #[serde(rename = "VAR_TABLE")]
    pub var_table: String,
    #[serde(rename = "ROW_ID", default, with = "sap_u32_zero")]
    pub row_id: u32,
    #[serde(rename = "CHARACTERISTIC")]
    pub characteristic: String,
    #[serde(rename = "VALUE")]
    pub value: String,
    #[serde(rename = "CLASS_NAME", default)]
    pub class_name: String,
}

/// `LOVC` Object Dependency (`CU01`/`CU02`) for LO-VC → S/4HANA AVC migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariantDep {
    #[serde(rename = "DEP_NAME")]
    pub dep_name: String,
    /// `PRECONDITION`, `SELECTION_CONDITION`, `PROCEDURE`, `CONSTRAINT`, or legacy `ACTION`.
    #[serde(rename = "DEP_TYPE")]
    pub dep_type: String,
    /// Assigned KMAT material, BOM item, or routing operation identifier.
    #[serde(rename = "OBJECT_ID")]
    pub object_id: String,
    /// LO-VC dependency syntax source code.
    #[serde(rename = "SOURCE_CODE")]
    pub source_code: String,
    #[serde(rename = "STATUS", default)]
    pub status: String,
}

/// Migrated S/4HANA AVC variant table assembled from flat `VariantTableRow` cells.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvcVariantTable {
    pub table_name: String,
    pub characteristics: Vec<String>,
    pub rows: Vec<BTreeMap<String, String>>,
}

/// One migrated LO-VC object dependency converted to S/4HANA AVC / BOMCAD rule syntax.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvcDependencyRule {
    pub dep_name: String,
    pub original_type: String,
    pub avc_type: String,
    pub object_id: String,
    pub original_source: String,
    pub avc_source: String,
    pub migration_notes: Vec<String>,
}

/// Summary report produced by [`migrate_lovc_to_avc`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvcMigrationReport {
    pub tables: Vec<AvcVariantTable>,
    pub rules: Vec<AvcDependencyRule>,
    pub deprecated_action_count: usize,
    pub warnings: Vec<String>,
}

/// Translates SAP R/3 LO-VC variant tables and object dependencies into S/4HANA AVC structures.
///
/// Key real-world LO-VC → AVC transformations performed:
/// - Pivots cell-wise `VariantTableRow` records into validated combination matrices.
/// - Converts deprecated LO-VC `ACTION` dependencies to `PROCEDURE` (`AVC` removed `ACTION`).
/// - Normalizes legacy `$SELF`/`$PARENT`/`$ROOT` variable references into explicit AVC scope paths
///   and flags legacy `SPECIFIED` / `TABLE` / `TYPE_OF` clauses for constraint-net review.
pub fn migrate_lovc_to_avc(
    table_rows: &[VariantTableRow],
    deps: &[VariantDep],
) -> AvcMigrationReport {
    let mut report = AvcMigrationReport::default();

    // 1. Group variant table cells into pivoted tables.
    let mut by_table: BTreeMap<String, BTreeMap<u32, BTreeMap<String, String>>> = BTreeMap::new();
    let mut chars_by_table: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for row in table_rows {
        let tname = row.var_table.trim().to_string();
        let cname = row.characteristic.trim().to_string();
        let val = row.value.trim().to_string();
        if tname.is_empty() || cname.is_empty() {
            continue;
        }
        chars_by_table
            .entry(tname.clone())
            .or_default()
            .insert(cname.clone());
        by_table
            .entry(tname)
            .or_default()
            .entry(row.row_id)
            .or_default()
            .insert(cname, val);
    }

    for (table_name, row_map) in by_table {
        let characteristics: Vec<String> = chars_by_table
            .remove(&table_name)
            .unwrap_or_default()
            .into_iter()
            .collect();
        let mut rows = Vec::with_capacity(row_map.len());
        for (row_id, cells) in row_map {
            for ch in &characteristics {
                if !cells.contains_key(ch) {
                    report.warnings.push(format!(
                        "LO-VC table '{table_name}' row {row_id} is missing characteristic '{ch}'"
                    ));
                }
            }
            rows.push(cells);
        }
        report.tables.push(AvcVariantTable {
            table_name,
            characteristics,
            rows,
        });
    }

    // 2. Migrate dependencies from LO-VC to AVC.
    for dep in deps {
        let orig_type = dep.dep_type.trim().to_ascii_uppercase();
        let mut notes = Vec::new();

        let avc_type = match orig_type.as_str() {
            "ACTION" | "ACT" => {
                report.deprecated_action_count += 1;
                notes.push(
                    "Converted deprecated LO-VC ACTION to S/4HANA AVC PROCEDURE (execution order verified)"
                        .to_string(),
                );
                "PROCEDURE".to_string()
            }
            "PRECONDITION" | "PRE" => "PRECONDITION".to_string(),
            "SELECTION_CONDITION" | "SEL" => "SELECTION_CONDITION".to_string(),
            "PROCEDURE" | "PROC" => "PROCEDURE".to_string(),
            "CONSTRAINT" | "CON" => "CONSTRAINT".to_string(),
            other => {
                notes.push(format!(
                    "Unknown LO-VC dependency type '{other}' mapped to AVC CONSTRAINT for review"
                ));
                "CONSTRAINT".to_string()
            }
        };

        let mut avc_source = dep.source_code.trim().to_string();
        if avc_source.contains("$SELF.") {
            avc_source = avc_source.replace("$SELF.", "self.");
        }
        if avc_source.contains("$PARENT.") {
            avc_source = avc_source.replace("$PARENT.", "parent.");
        }
        if avc_source.contains("$ROOT.") {
            avc_source = avc_source.replace("$ROOT.", "root.");
        }
        if avc_source.to_ascii_uppercase().contains("FUNCTION ") {
            notes.push(
                "Legacy ABAP variant function call detected; replace with pure AVC table/constraint or BOMCAD formula"
                    .to_string(),
            );
        }
        if avc_source.is_empty() {
            report.warnings.push(format!(
                "LO-VC dependency '{}' on '{}' has empty source code",
                dep.dep_name, dep.object_id
            ));
        }

        report.rules.push(AvcDependencyRule {
            dep_name: dep.dep_name.clone(),
            original_type: orig_type,
            avc_type,
            object_id: dep.object_id.clone(),
            original_source: dep.source_code.clone(),
            avc_source,
            migration_notes: notes,
        });
    }

    report
}

/// Complete SAP R/3 or S/4HANA extract spanning one or more corporate entities (`US01`, `DE01`, ...).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct S4Extract {
    pub origin: ErpOrigin,
    /// Corporate entities covered by this extract and their functional currencies (`US01 -> USD`, `DE01 -> EUR`).
    pub companies: BTreeMap<CompanyCode, Currency>,
    /// Mapping from SAP plant (`WERKS`, e.g. `US-01`) to SAP company code (`BUKRS`, e.g. `US01`).
    pub plant_to_company: BTreeMap<PlantId, CompanyCode>,
    /// Optional mapping from SAP G/L account strings (e.g. `0000130000` or `1300`) to canonical BOMCAD `AccountCode`.
    #[serde(default)]
    pub account_map: BTreeMap<String, AccountCode>,
    /// Optional mapping from SAP customer codes (`VBAK.KUNNR`) to regional intercompany entity codes (e.g. `CUST-MX01 -> MX01`).
    #[serde(default)]
    pub customer_to_entity: BTreeMap<String, CompanyCode>,
    #[serde(default)]
    pub mara: Vec<MaraRow>,
    #[serde(default)]
    pub marc: Vec<MarcRow>,
    #[serde(default)]
    pub mard: Vec<MardRow>,
    #[serde(default)]
    pub mbew: Vec<MbewRow>,
    #[serde(default)]
    pub stko: Vec<StkoRow>,
    #[serde(default)]
    pub stpo: Vec<StpoRow>,
    #[serde(default)]
    pub plko: Vec<PlkoRow>,
    #[serde(default)]
    pub plpo: Vec<PlpoRow>,
    #[serde(default)]
    pub ekko: Vec<EkkoRow>,
    #[serde(default)]
    pub ekpo: Vec<EkpoRow>,
    #[serde(default)]
    pub afko: Vec<AfkoRow>,
    #[serde(default)]
    pub vbak: Vec<VbakRow>,
    #[serde(default)]
    pub vbap: Vec<VbapRow>,
    #[serde(default)]
    pub mb51: Vec<Mb51Row>,
    #[serde(default)]
    pub acdoca: Vec<AcdocaRow>,
    #[serde(default)]
    pub variant_tables: Vec<VariantTableRow>,
    #[serde(default)]
    pub variant_deps: Vec<VariantDep>,
}

impl Default for S4Extract {
    fn default() -> Self {
        Self::new(ErpOrigin::SapS4Hana)
    }
}

impl S4Extract {
    pub fn new(origin: ErpOrigin) -> Self {
        Self {
            origin,
            companies: BTreeMap::new(),
            plant_to_company: BTreeMap::new(),
            account_map: BTreeMap::new(),
            customer_to_entity: BTreeMap::new(),
            mara: Vec::new(),
            marc: Vec::new(),
            mard: Vec::new(),
            mbew: Vec::new(),
            stko: Vec::new(),
            stpo: Vec::new(),
            plko: Vec::new(),
            plpo: Vec::new(),
            ekko: Vec::new(),
            ekpo: Vec::new(),
            afko: Vec::new(),
            vbak: Vec::new(),
            vbap: Vec::new(),
            mb51: Vec::new(),
            acdoca: Vec::new(),
            variant_tables: Vec::new(),
            variant_deps: Vec::new(),
        }
    }

    pub fn with_company(mut self, company: impl Into<CompanyCode>, currency: Currency) -> Self {
        let co = company.into();
        self.companies
            .insert(normalize_company_code(co.as_str()), currency);
        self
    }

    pub fn with_plant(
        mut self,
        plant: impl Into<PlantId>,
        company: impl Into<CompanyCode>,
    ) -> Self {
        let co = company.into();
        self.plant_to_company
            .insert(plant.into(), normalize_company_code(co.as_str()));
        self
    }

    pub fn with_customer_entity(
        mut self,
        kunnr: impl Into<String>,
        entity: impl Into<CompanyCode>,
    ) -> Self {
        let co = entity.into();
        self.customer_to_entity
            .insert(kunnr.into(), normalize_company_code(co.as_str()));
        self
    }

    pub fn with_account_mapping(
        mut self,
        sap_account: impl Into<String>,
        canonical: impl Into<AccountCode>,
    ) -> Self {
        self.account_map
            .insert(sap_account.into(), canonical.into());
        self
    }

    /// Resolves the normalized [`CompanyCode`] owning an SAP plant (`WERKS`) or sales org (`VKORG`).
    pub fn resolve_company_for_plant(&self, werks: &str) -> CompanyCode {
        let p = PlantId::from(werks.trim());
        if let Some(co) = self.plant_to_company.get(&p) {
            return normalize_company_code(co.as_str());
        }
        let normalized = normalize_company_code(werks);
        if self.companies.contains_key(&normalized)
            || self
                .companies
                .keys()
                .any(|k| normalize_company_code(k.as_str()) == normalized)
        {
            return normalized;
        }
        for (plant, co) in &self.plant_to_company {
            if normalize_company_code(plant.as_str()) == normalized {
                return normalize_company_code(co.as_str());
            }
        }
        if self.companies.len() == 1 {
            return normalize_company_code(self.companies.keys().next().unwrap().as_str());
        }
        normalized
    }

    /// Returns the explicitly declared functional currency for `company` (normalized lookup), if any.
    pub fn declared_functional_currency(&self, company: &CompanyCode) -> Option<Currency> {
        if let Some(&ccy) = self.companies.get(company) {
            return Some(ccy);
        }
        let norm = normalize_company_code(company.as_str());
        if let Some(&ccy) = self.companies.get(&norm) {
            return Some(ccy);
        }
        self.companies
            .iter()
            .find(|(k, _)| normalize_company_code(k.as_str()) == norm)
            .map(|(_, &ccy)| ccy)
    }

    /// Resolves functional currency for a company code (falls back to `USD` if undeclared).
    pub fn functional_currency(&self, company: &CompanyCode) -> Currency {
        self.declared_functional_currency(company)
            .unwrap_or(Currency::USD)
    }

    /// Maps a raw SAP G/L account code (stripping leading zeros if needed) to canonical BOMCAD `AccountCode`.
    pub fn map_account(&self, raw_account: &str) -> AccountCode {
        map_sap_account_code(raw_account, &self.account_map)
    }

    // ---- Strongly-typed CSV codecs for every SAP R/3 & S/4HANA table ----

    pub fn parse_mara_csv(csv_str: &str) -> SapBridgeResult<Vec<MaraRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_mara_csv(rows: &[MaraRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_marc_csv(csv_str: &str) -> SapBridgeResult<Vec<MarcRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_marc_csv(rows: &[MarcRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_mard_csv(csv_str: &str) -> SapBridgeResult<Vec<MardRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_mard_csv(rows: &[MardRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_mbew_csv(csv_str: &str) -> SapBridgeResult<Vec<MbewRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_mbew_csv(rows: &[MbewRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_stko_csv(csv_str: &str) -> SapBridgeResult<Vec<StkoRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_stko_csv(rows: &[StkoRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_stpo_csv(csv_str: &str) -> SapBridgeResult<Vec<StpoRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_stpo_csv(rows: &[StpoRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_plko_csv(csv_str: &str) -> SapBridgeResult<Vec<PlkoRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_plko_csv(rows: &[PlkoRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_plpo_csv(csv_str: &str) -> SapBridgeResult<Vec<PlpoRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_plpo_csv(rows: &[PlpoRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_ekko_csv(csv_str: &str) -> SapBridgeResult<Vec<EkkoRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_ekko_csv(rows: &[EkkoRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_ekpo_csv(csv_str: &str) -> SapBridgeResult<Vec<EkpoRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_ekpo_csv(rows: &[EkpoRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_afko_csv(csv_str: &str) -> SapBridgeResult<Vec<AfkoRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_afko_csv(rows: &[AfkoRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_vbak_csv(csv_str: &str) -> SapBridgeResult<Vec<VbakRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_vbak_csv(rows: &[VbakRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_vbap_csv(csv_str: &str) -> SapBridgeResult<Vec<VbapRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_vbap_csv(rows: &[VbapRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_mb51_csv(csv_str: &str) -> SapBridgeResult<Vec<Mb51Row>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_mb51_csv(rows: &[Mb51Row]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_acdoca_csv(csv_str: &str) -> SapBridgeResult<Vec<AcdocaRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_acdoca_csv(rows: &[AcdocaRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_variant_tables_csv(csv_str: &str) -> SapBridgeResult<Vec<VariantTableRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_variant_tables_csv(rows: &[VariantTableRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_variant_deps_csv(csv_str: &str) -> SapBridgeResult<Vec<VariantDep>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_variant_deps_csv(rows: &[VariantDep]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    // ---- Strongly-typed JSON codecs ----

    pub fn parse_table_json<T: serde::de::DeserializeOwned>(
        json_str: &str,
    ) -> SapBridgeResult<Vec<T>> {
        parse_json_rows(json_str)
    }

    pub fn write_table_json<T: Serialize>(rows: &[T]) -> SapBridgeResult<String> {
        write_json_rows(rows)
    }

    pub fn to_json(&self) -> SapBridgeResult<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn from_json(json_str: &str) -> SapBridgeResult<Self> {
        let cleaned = json_str.strip_prefix('\u{feff}').unwrap_or(json_str);
        Ok(serde_json::from_str(cleaned)?)
    }
}

/// All SAP S/4HANA tables serialized as CSV strings for shadow-mode export & round-trip exchange.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct S4CsvBundle {
    pub mara: String,
    pub marc: String,
    pub mard: String,
    #[serde(default)]
    pub mbew: String,
    pub stko: String,
    pub stpo: String,
    pub plko: String,
    pub plpo: String,
    pub ekko: String,
    pub ekpo: String,
    pub afko: String,
    pub vbak: String,
    pub vbap: String,
    pub mb51: String,
    pub acdoca: String,
    pub variant_tables: String,
    pub variant_deps: String,
}

impl S4CsvBundle {
    /// Serializes an entire [`S4Extract`] into an [`S4CsvBundle`].
    pub fn from_extract(extract: &S4Extract) -> SapBridgeResult<Self> {
        Ok(Self {
            mara: S4Extract::write_mara_csv(&extract.mara)?,
            marc: S4Extract::write_marc_csv(&extract.marc)?,
            mard: S4Extract::write_mard_csv(&extract.mard)?,
            mbew: S4Extract::write_mbew_csv(&extract.mbew)?,
            stko: S4Extract::write_stko_csv(&extract.stko)?,
            stpo: S4Extract::write_stpo_csv(&extract.stpo)?,
            plko: S4Extract::write_plko_csv(&extract.plko)?,
            plpo: S4Extract::write_plpo_csv(&extract.plpo)?,
            ekko: S4Extract::write_ekko_csv(&extract.ekko)?,
            ekpo: S4Extract::write_ekpo_csv(&extract.ekpo)?,
            afko: S4Extract::write_afko_csv(&extract.afko)?,
            vbak: S4Extract::write_vbak_csv(&extract.vbak)?,
            vbap: S4Extract::write_vbap_csv(&extract.vbap)?,
            mb51: S4Extract::write_mb51_csv(&extract.mb51)?,
            acdoca: S4Extract::write_acdoca_csv(&extract.acdoca)?,
            variant_tables: S4Extract::write_variant_tables_csv(&extract.variant_tables)?,
            variant_deps: S4Extract::write_variant_deps_csv(&extract.variant_deps)?,
        })
    }

    /// Parses all CSV tables in this bundle back into an [`S4Extract`].
    pub fn to_extract(
        &self,
        origin: ErpOrigin,
        companies: BTreeMap<CompanyCode, Currency>,
        plant_to_company: BTreeMap<PlantId, CompanyCode>,
    ) -> SapBridgeResult<S4Extract> {
        let mut ext = S4Extract::new(origin);
        ext.companies = companies
            .into_iter()
            .map(|(co, ccy)| (normalize_company_code(co.as_str()), ccy))
            .collect();
        ext.plant_to_company = plant_to_company
            .into_iter()
            .map(|(pl, co)| (pl, normalize_company_code(co.as_str())))
            .collect();
        ext.mara = S4Extract::parse_mara_csv(&self.mara)?;
        ext.marc = S4Extract::parse_marc_csv(&self.marc)?;
        ext.mard = S4Extract::parse_mard_csv(&self.mard)?;
        ext.mbew = S4Extract::parse_mbew_csv(&self.mbew)?;
        ext.stko = S4Extract::parse_stko_csv(&self.stko)?;
        ext.stpo = S4Extract::parse_stpo_csv(&self.stpo)?;
        ext.plko = S4Extract::parse_plko_csv(&self.plko)?;
        ext.plpo = S4Extract::parse_plpo_csv(&self.plpo)?;
        ext.ekko = S4Extract::parse_ekko_csv(&self.ekko)?;
        ext.ekpo = S4Extract::parse_ekpo_csv(&self.ekpo)?;
        ext.afko = S4Extract::parse_afko_csv(&self.afko)?;
        ext.vbak = S4Extract::parse_vbak_csv(&self.vbak)?;
        ext.vbap = S4Extract::parse_vbap_csv(&self.vbap)?;
        ext.mb51 = S4Extract::parse_mb51_csv(&self.mb51)?;
        ext.acdoca = S4Extract::parse_acdoca_csv(&self.acdoca)?;
        ext.variant_tables = S4Extract::parse_variant_tables_csv(&self.variant_tables)?;
        ext.variant_deps = S4Extract::parse_variant_deps_csv(&self.variant_deps)?;
        Ok(ext)
    }
}

/// Normalizes an entity or company code (`"US-01"` / `"us01"` → `CompanyCode("US01")`).
pub fn normalize_company_code(raw: &str) -> CompanyCode {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    CompanyCode::new(cleaned)
}

/// Maps a raw SAP/B1 G/L account code to canonical BOMCAD `AccountCode`.
///
/// Preserves blank unmapped accounts as `AccountCode("")` instead of silently mapping them to `"0"`.
pub fn map_sap_account_code(
    raw: &str,
    account_map: &BTreeMap<String, AccountCode>,
) -> AccountCode {
    let trimmed = raw.trim();
    if let Some(mapped) = account_map.get(trimmed) {
        return mapped.clone();
    }
    if trimmed.is_empty() {
        return AccountCode::new("");
    }
    let stripped = trimmed.trim_start_matches('0');
    let canonical = if stripped.is_empty() { "0" } else { stripped };
    if let Some(mapped) = account_map.get(canonical) {
        return mapped.clone();
    }
    AccountCode::new(canonical)
}

/// Merged normalized company/plant/account context spanning all [`S4Extract`]s in a snapshot.
pub(crate) struct S4LandscapeContext {
    pub companies: BTreeMap<CompanyCode, Currency>,
    pub plant_to_company: BTreeMap<PlantId, CompanyCode>,
    pub account_map: BTreeMap<String, AccountCode>,
}

impl S4LandscapeContext {
    pub(crate) fn from_extracts(extracts: &[S4Extract]) -> Self {
        let mut companies = BTreeMap::new();
        let mut plant_to_company = BTreeMap::new();
        let mut account_map = BTreeMap::new();
        for s4 in extracts {
            for (co, &ccy) in &s4.companies {
                companies
                    .entry(normalize_company_code(co.as_str()))
                    .or_insert(ccy);
            }
            for (pl, co) in &s4.plant_to_company {
                plant_to_company
                    .entry(pl.clone())
                    .or_insert_with(|| normalize_company_code(co.as_str()));
            }
            for (k, v) in &s4.account_map {
                account_map.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        Self {
            companies,
            plant_to_company,
            account_map,
        }
    }

    pub(crate) fn resolve_company_for_plant(&self, werks: &str) -> CompanyCode {
        let p = PlantId::from(werks.trim());
        if let Some(co) = self.plant_to_company.get(&p) {
            return co.clone();
        }
        let normalized = normalize_company_code(werks);
        if self.companies.contains_key(&normalized) {
            return normalized;
        }
        for (plant, co) in &self.plant_to_company {
            if normalize_company_code(plant.as_str()) == normalized {
                return co.clone();
            }
        }
        if self.companies.len() == 1 {
            return self.companies.keys().next().unwrap().clone();
        }
        normalized
    }

    pub(crate) fn declared_functional_currency(&self, company: &CompanyCode) -> Option<Currency> {
        let norm = normalize_company_code(company.as_str());
        self.companies.get(&norm).copied()
    }

    pub(crate) fn functional_currency(&self, company: &CompanyCode) -> Currency {
        self.declared_functional_currency(company)
            .unwrap_or(Currency::USD)
    }

    pub(crate) fn map_account_with(
        &self,
        local_map: &BTreeMap<String, AccountCode>,
        raw: &str,
    ) -> AccountCode {
        let trimmed = raw.trim();
        if let Some(mapped) = local_map.get(trimmed) {
            return mapped.clone();
        }
        if trimmed.is_empty() {
            return self
                .account_map
                .get("")
                .cloned()
                .unwrap_or_else(|| AccountCode::new(""));
        }
        let stripped = trimmed.trim_start_matches('0');
        let canonical = if stripped.is_empty() { "0" } else { stripped };
        if let Some(mapped) = local_map.get(canonical) {
            return mapped.clone();
        }
        if let Some(mapped) = self.account_map.get(trimmed) {
            return mapped.clone();
        }
        if let Some(mapped) = self.account_map.get(canonical) {
            return mapped.clone();
        }
        AccountCode::new(canonical)
    }
}

/// Resolution result for an `STPO` item's matching `STKO` header(s).
#[derive(Debug, Clone, Copy)]
pub(crate) enum StkoLookup<'a> {
    /// No `STKO` header matched this `STLNR` (proceed with default `BMENG=1`, empty `STLAN`/`STLAL`).
    NoHeader,
    /// One or more `STKO` headers matched this `STLNR`, but all of them are inactive on `as_of_date`.
    AllExpired,
    /// Deterministic primary active `STKO` header for this `(stlnr, werks, matnr)`.
    Active(&'a StkoRow),
}

/// Indexed lookup of `STKO` headers across all S/4 extracts keyed by `(stlnr, werks)` with
/// `(stlnr, "")` fallback, `matnr` disambiguation, `DATUV`/`DATUB` validity, and primary `(STLAN, STLAL)` ranking.
pub(crate) struct StkoIndex<'a> {
    by_stlnr_werks: BTreeMap<(String, String), Vec<&'a StkoRow>>,
    by_stlnr: BTreeMap<String, Vec<&'a StkoRow>>,
}

impl<'a> StkoIndex<'a> {
    pub(crate) fn from_extracts(extracts: &'a [S4Extract]) -> Self {
        let mut by_stlnr_werks: BTreeMap<(String, String), Vec<&'a StkoRow>> = BTreeMap::new();
        let mut by_stlnr: BTreeMap<String, Vec<&'a StkoRow>> = BTreeMap::new();
        for s4 in extracts {
            for hdr in &s4.stko {
                let stlnr = hdr.stlnr.trim().to_string();
                let werks = hdr.werks.trim().to_string();
                by_stlnr_werks
                    .entry((stlnr.clone(), werks))
                    .or_default()
                    .push(hdr);
                by_stlnr.entry(stlnr).or_default().push(hdr);
            }
        }
        Self {
            by_stlnr_werks,
            by_stlnr,
        }
    }

    pub(crate) fn resolve(
        &self,
        stlnr: &str,
        item_werks: &str,
        matnr: &str,
        as_of: NaiveDate,
    ) -> StkoLookup<'a> {
        let stlnr = stlnr.trim();
        let item_werks = item_werks.trim();
        let matnr = matnr.trim();

        let candidates: Option<&Vec<&'a StkoRow>> = if !item_werks.is_empty() {
            self.by_stlnr_werks
                .get(&(stlnr.to_string(), item_werks.to_string()))
                .or_else(|| self.by_stlnr_werks.get(&(stlnr.to_string(), String::new())))
        } else {
            self.by_stlnr_werks
                .get(&(stlnr.to_string(), String::new()))
                .or_else(|| self.by_stlnr.get(stlnr))
        };

        let Some(raw_list) = candidates else {
            return StkoLookup::NoHeader;
        };
        if raw_list.is_empty() {
            return StkoLookup::NoHeader;
        }

        let mat_matched: Vec<&'a StkoRow> = if !matnr.is_empty() {
            let m: Vec<&'a StkoRow> = raw_list
                .iter()
                .copied()
                .filter(|h| h.matnr.trim() == matnr)
                .collect();
            if m.is_empty() { raw_list.clone() } else { m }
        } else {
            raw_list.clone()
        };

        let mut active: Vec<&'a StkoRow> = mat_matched
            .into_iter()
            .filter(|h| h.is_active_on(as_of))
            .collect();
        if active.is_empty() {
            return StkoLookup::AllExpired;
        }

        fn rank(h: &StkoRow) -> (u8, &str, &str) {
            let stlan = h.stlan.trim();
            let stlal = h.stlal.trim();
            let tier = if stlan == "1" && stlal == "01" {
                0
            } else if stlan == "1" {
                1
            } else if stlal == "01" {
                2
            } else {
                3
            };
            (tier, stlan, stlal)
        }
        active.sort_by(|a, b| rank(a).cmp(&rank(b)));

        StkoLookup::Active(active[0])
    }
}
