//! SAP Business One (B1) regional-island strongly-typed table extracts and CSV/JSON codecs.
//!
//! Models autonomous regional sales/assembly subsidiaries (e.g. `MX01` / `MX-01`) running SAP
//! Business One independently from the corporate SAP R/3 / S/4HANA core:
//! - `OITM` (Item Master Data, including `U_CorpMatnr` corporate cross-reference UDF)
//! - `OITT` / `ITT1` (Product Tree / BOM Header & Lines)
//! - `OCRD` (Business Partners: Customers `C` / Vendors `S`, RFC `LicTradNum`, `U_IntercompanyCode`)
//! - `ORDR` / `RDR1` (Sales Order Header & Lines)
//! - `OPOR` / `POR1` (Purchase Order Header & Lines — including intercompany POs with `NumAtCard`)
//! - `OJDT` / `JDT1` (Journal Entry Header & Lines with local + foreign currency `FCCurrency`)
//! - `OITW` (Item Warehouse Balances: `OnHand`, `IsCommited`, `OnOrder`, `AvgPrice`)
//! - `OIGN` / `OIGE` (Inventory Goods Receipt & Goods Issue documents)

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{AccountCode, CompanyCode, Currency, PlantId};

use crate::error::SapBridgeResult;
use crate::s4::{map_sap_account_code, normalize_company_code};
use crate::serde_helpers::{
    default_one_decimal, parse_csv_rows, parse_json_rows, sap_date, sap_decimal, sap_decimal_one,
    sap_decimal_zero, sap_opt_date, sap_opt_decimal, sap_u32_zero, write_csv_rows, write_json_rows,
};

/// `OITM` — SAP B1 Item Master Data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OitmRow {
    #[serde(rename = "ItemCode")]
    pub item_code: String,
    #[serde(rename = "ItemName")]
    pub item_name: String,
    #[serde(rename = "InvntryUom")]
    pub invntry_uom: String,
    #[serde(rename = "BuyUnitMsr", default)]
    pub buy_unit_msr: String,
    #[serde(rename = "AvgPrice", default, with = "sap_decimal_zero")]
    pub avg_price: Decimal,
    #[serde(rename = "OnHand", default, with = "sap_decimal_zero")]
    pub on_hand: Decimal,
    /// User-Defined Field cross-referencing the corporate S/4 `MARA.MATNR`.
    #[serde(rename = "U_CorpMatnr", default)]
    pub u_corp_matnr: String,
}

/// `OITT` — SAP B1 Product Tree (BOM Header).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OittRow {
    /// Parent ItemCode (`Code` in B1 `OITT`; accepts `Father` alias for convenience).
    #[serde(rename = "Code", alias = "Father")]
    pub code: String,
    /// `P` = Production, `A` = Assembly, `S` = Sales, `T` = Template.
    #[serde(rename = "TreeType", default)]
    pub tree_type: String,
    /// Base quantity (accepts real B1 spelling `Qauntity` as alias).
    #[serde(
        rename = "Quantity",
        alias = "Qauntity",
        default = "default_one_decimal",
        with = "sap_decimal_one"
    )]
    pub quantity: Decimal,
    #[serde(rename = "ToWH", default)]
    pub to_wh: String,
}

/// `ITT1` — SAP B1 Product Tree (BOM Component Line).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Itt1Row {
    /// Parent ItemCode.
    #[serde(rename = "Father")]
    pub father: String,
    /// Child Component ItemCode.
    #[serde(rename = "Code")]
    pub code: String,
    #[serde(rename = "Quantity", with = "sap_decimal")]
    pub quantity: Decimal,
    #[serde(rename = "Warehouse", default)]
    pub warehouse: String,
    /// Issue Method (`"B"` = Backflush, `"M"` = Manual, `"P"` = Phantom).
    #[serde(rename = "IssueMthd", default)]
    pub issue_mthd: String,
}

impl Itt1Row {
    pub fn is_phantom(&self) -> bool {
        self.issue_mthd.trim().eq_ignore_ascii_case("P")
    }
}

/// `OCRD` — SAP B1 Business Partner Master Data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrdRow {
    #[serde(rename = "CardCode")]
    pub card_code: String,
    #[serde(rename = "CardName")]
    pub card_name: String,
    /// `"C"` = Customer, `"S"` = Supplier/Vendor, `"L"` = Lead.
    #[serde(rename = "CardType")]
    pub card_type: String,
    /// Regional Tax ID / Mexican SAT RFC.
    #[serde(rename = "LicTradNum", default)]
    pub lic_trad_num: String,
    #[serde(rename = "Currency", default)]
    pub currency: String,
    /// User-Defined Field tagging intercompany sister entities (e.g. `"US01"`, `"DE01"`).
    #[serde(rename = "U_IntercompanyCode", default)]
    pub u_intercompany_code: String,
}

impl OcrdRow {
    pub fn is_supplier(&self) -> bool {
        self.card_type.trim().eq_ignore_ascii_case("S")
    }

    pub fn is_customer(&self) -> bool {
        self.card_type.trim().eq_ignore_ascii_case("C")
    }

    pub fn intercompany_entity(&self) -> Option<&str> {
        let s = self.u_intercompany_code.trim();
        if s.is_empty() { None } else { Some(s) }
    }
}

/// `ORDR` — SAP B1 Sales Order Header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrdrRow {
    #[serde(rename = "DocEntry")]
    pub doc_entry: u64,
    #[serde(rename = "DocNum")]
    pub doc_num: String,
    #[serde(rename = "CardCode")]
    pub card_code: String,
    #[serde(rename = "DocDate", with = "sap_date")]
    pub doc_date: NaiveDate,
    #[serde(rename = "DocDueDate", with = "sap_date")]
    pub doc_due_date: NaiveDate,
    #[serde(rename = "DocCur")]
    pub doc_cur: String,
    /// `"O"` = Open (default), `"C"` = Closed.
    #[serde(rename = "DocStatus", default)]
    pub doc_status: String,
}

impl OrdrRow {
    pub fn is_open(&self) -> bool {
        !self.doc_status.trim().eq_ignore_ascii_case("C")
    }
}

/// `RDR1` — SAP B1 Sales Order Line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rdr1Row {
    #[serde(rename = "DocEntry")]
    pub doc_entry: u64,
    #[serde(rename = "LineNum", default, with = "sap_u32_zero")]
    pub line_num: u32,
    #[serde(rename = "ItemCode")]
    pub item_code: String,
    #[serde(rename = "Quantity", with = "sap_decimal")]
    pub quantity: Decimal,
    #[serde(rename = "Price", with = "sap_decimal")]
    pub price: Decimal,
    #[serde(rename = "WhsCode")]
    pub whs_code: String,
    #[serde(rename = "ShipDate", default, with = "sap_opt_date")]
    pub ship_date: Option<NaiveDate>,
    #[serde(rename = "OpenQty", default, with = "sap_opt_decimal")]
    pub open_qty: Option<Decimal>,
}

impl Rdr1Row {
    pub fn effective_open_qty(&self) -> Decimal {
        self.open_qty.unwrap_or(self.quantity).max(Decimal::ZERO)
    }
}

/// `OPOR` — SAP B1 Purchase Order Header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OporRow {
    #[serde(rename = "DocEntry")]
    pub doc_entry: u64,
    #[serde(rename = "DocNum")]
    pub doc_num: String,
    #[serde(rename = "CardCode")]
    pub card_code: String,
    #[serde(rename = "DocDate", with = "sap_date")]
    pub doc_date: NaiveDate,
    #[serde(rename = "DocDueDate", default, with = "sap_opt_date")]
    pub doc_due_date: Option<NaiveDate>,
    #[serde(rename = "DocCur")]
    pub doc_cur: String,
    /// Vendor Reference Number (often manually re-keyed S/4 `VBAK.VBELN` on intercompany POs).
    #[serde(rename = "NumAtCard", default)]
    pub num_at_card: String,
}

/// `POR1` — SAP B1 Purchase Order Line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Por1Row {
    #[serde(rename = "DocEntry")]
    pub doc_entry: u64,
    #[serde(rename = "LineNum", default, with = "sap_u32_zero")]
    pub line_num: u32,
    #[serde(rename = "ItemCode")]
    pub item_code: String,
    #[serde(rename = "Quantity", with = "sap_decimal")]
    pub quantity: Decimal,
    #[serde(rename = "Price", with = "sap_decimal")]
    pub price: Decimal,
    #[serde(rename = "OpenQty", default, with = "sap_decimal_zero")]
    pub open_qty: Decimal,
    #[serde(rename = "WhsCode", default)]
    pub whs_code: String,
}

/// `OJDT` — SAP B1 Journal Entry Header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OjdtRow {
    #[serde(rename = "TransId")]
    pub trans_id: u64,
    #[serde(rename = "RefDate", with = "sap_date")]
    pub ref_date: NaiveDate,
    #[serde(rename = "Memo", default)]
    pub memo: String,
    #[serde(rename = "BaseRef", default)]
    pub base_ref: String,
}

/// `JDT1` — SAP B1 Journal Entry Line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Jdt1Row {
    #[serde(rename = "TransId")]
    pub trans_id: u64,
    #[serde(rename = "LineId", default, with = "sap_u32_zero")]
    pub line_id: u32,
    #[serde(rename = "Account")]
    pub account: String,
    /// Debit in local (functional) currency.
    #[serde(rename = "Debit", default, with = "sap_decimal_zero")]
    pub debit: Decimal,
    /// Credit in local (functional) currency.
    #[serde(rename = "Credit", default, with = "sap_decimal_zero")]
    pub credit: Decimal,
    /// Foreign currency code (when posted in foreign currency).
    #[serde(rename = "FCCurrency", default)]
    pub fc_currency: String,
    #[serde(rename = "FCDebit", default, with = "sap_decimal_zero")]
    pub fc_debit: Decimal,
    #[serde(rename = "FCCredit", default, with = "sap_decimal_zero")]
    pub fc_credit: Decimal,
    #[serde(rename = "LineMemo", default)]
    pub line_memo: String,
}

/// `OITW` — SAP B1 Item Warehouse Stock Balances.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OitwRow {
    #[serde(rename = "ItemCode")]
    pub item_code: String,
    #[serde(rename = "WhsCode")]
    pub whs_code: String,
    #[serde(rename = "OnHand", default, with = "sap_decimal_zero")]
    pub on_hand: Decimal,
    /// SAP B1's real column name is `IsCommited` (one 't'); accepts `IsCommitted` alias.
    #[serde(
        rename = "IsCommited",
        alias = "IsCommitted",
        default,
        with = "sap_decimal_zero"
    )]
    pub is_commited: Decimal,
    #[serde(rename = "OnOrder", default, with = "sap_decimal_zero")]
    pub on_order: Decimal,
    #[serde(rename = "AvgPrice", default, with = "sap_decimal_zero")]
    pub avg_price: Decimal,
}

/// `OIGN` — SAP B1 Inventory Goods Receipt Document Line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OignRow {
    #[serde(rename = "DocEntry")]
    pub doc_entry: u64,
    #[serde(rename = "DocNum")]
    pub doc_num: String,
    #[serde(rename = "DocDate", with = "sap_date")]
    pub doc_date: NaiveDate,
    #[serde(rename = "ItemCode")]
    pub item_code: String,
    #[serde(rename = "WhsCode")]
    pub whs_code: String,
    #[serde(rename = "Quantity", with = "sap_decimal")]
    pub quantity: Decimal,
    #[serde(rename = "Price", default, with = "sap_decimal_zero")]
    pub price: Decimal,
    #[serde(rename = "Currency", default)]
    pub currency: String,
    #[serde(rename = "Comments", default)]
    pub comments: String,
}

/// `OIGE` — SAP B1 Inventory Goods Issue Document Line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OigeRow {
    #[serde(rename = "DocEntry")]
    pub doc_entry: u64,
    #[serde(rename = "DocNum")]
    pub doc_num: String,
    #[serde(rename = "DocDate", with = "sap_date")]
    pub doc_date: NaiveDate,
    #[serde(rename = "ItemCode")]
    pub item_code: String,
    #[serde(rename = "WhsCode")]
    pub whs_code: String,
    #[serde(rename = "Quantity", with = "sap_decimal")]
    pub quantity: Decimal,
    #[serde(rename = "Price", default, with = "sap_decimal_zero")]
    pub price: Decimal,
    #[serde(rename = "Currency", default)]
    pub currency: String,
    #[serde(rename = "Comments", default)]
    pub comments: String,
}

/// Complete SAP Business One (B1) regional-island extract for one subsidiary (e.g. `MX01` / `MX-01`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct B1Extract {
    pub company_code: CompanyCode,
    pub plant_id: PlantId,
    pub functional_currency: Currency,
    /// Optional mapping from regional B1 local GL account codes to canonical BOMCAD `AccountCode`.
    #[serde(default)]
    pub account_map: BTreeMap<String, AccountCode>,
    #[serde(default)]
    pub oitm: Vec<OitmRow>,
    #[serde(default)]
    pub oitt: Vec<OittRow>,
    #[serde(default)]
    pub itt1: Vec<Itt1Row>,
    #[serde(default)]
    pub ocrd: Vec<OcrdRow>,
    #[serde(default)]
    pub ordr: Vec<OrdrRow>,
    #[serde(default)]
    pub rdr1: Vec<Rdr1Row>,
    #[serde(default)]
    pub opor: Vec<OporRow>,
    #[serde(default)]
    pub por1: Vec<Por1Row>,
    #[serde(default)]
    pub ojdt: Vec<OjdtRow>,
    #[serde(default)]
    pub jdt1: Vec<Jdt1Row>,
    #[serde(default)]
    pub oitw: Vec<OitwRow>,
    #[serde(default)]
    pub oign: Vec<OignRow>,
    #[serde(default)]
    pub oige: Vec<OigeRow>,
}

impl B1Extract {
    pub fn new(
        company_code: impl Into<CompanyCode>,
        plant_id: impl Into<PlantId>,
        functional_currency: Currency,
    ) -> Self {
        let co = company_code.into();
        Self {
            company_code: normalize_company_code(co.as_str()),
            plant_id: plant_id.into(),
            functional_currency,
            account_map: BTreeMap::new(),
            oitm: Vec::new(),
            oitt: Vec::new(),
            itt1: Vec::new(),
            ocrd: Vec::new(),
            ordr: Vec::new(),
            rdr1: Vec::new(),
            opor: Vec::new(),
            por1: Vec::new(),
            ojdt: Vec::new(),
            jdt1: Vec::new(),
            oitw: Vec::new(),
            oign: Vec::new(),
            oige: Vec::new(),
        }
    }

    pub fn with_account_mapping(
        mut self,
        b1_account: impl Into<String>,
        canonical: impl Into<AccountCode>,
    ) -> Self {
        self.account_map
            .insert(b1_account.into(), canonical.into());
        self
    }

    /// Maps a local B1 G/L account code to canonical BOMCAD `AccountCode`.
    pub fn map_account(&self, raw_account: &str) -> AccountCode {
        map_sap_account_code(raw_account, &self.account_map)
    }

    // ---- Strongly-typed CSV codecs for every SAP Business One table ----

    pub fn parse_oitm_csv(csv_str: &str) -> SapBridgeResult<Vec<OitmRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_oitm_csv(rows: &[OitmRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_oitt_csv(csv_str: &str) -> SapBridgeResult<Vec<OittRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_oitt_csv(rows: &[OittRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_itt1_csv(csv_str: &str) -> SapBridgeResult<Vec<Itt1Row>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_itt1_csv(rows: &[Itt1Row]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_ocrd_csv(csv_str: &str) -> SapBridgeResult<Vec<OcrdRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_ocrd_csv(rows: &[OcrdRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_ordr_csv(csv_str: &str) -> SapBridgeResult<Vec<OrdrRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_ordr_csv(rows: &[OrdrRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_rdr1_csv(csv_str: &str) -> SapBridgeResult<Vec<Rdr1Row>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_rdr1_csv(rows: &[Rdr1Row]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_opor_csv(csv_str: &str) -> SapBridgeResult<Vec<OporRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_opor_csv(rows: &[OporRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_por1_csv(csv_str: &str) -> SapBridgeResult<Vec<Por1Row>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_por1_csv(rows: &[Por1Row]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_ojdt_csv(csv_str: &str) -> SapBridgeResult<Vec<OjdtRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_ojdt_csv(rows: &[OjdtRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_jdt1_csv(csv_str: &str) -> SapBridgeResult<Vec<Jdt1Row>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_jdt1_csv(rows: &[Jdt1Row]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_oitw_csv(csv_str: &str) -> SapBridgeResult<Vec<OitwRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_oitw_csv(rows: &[OitwRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_oign_csv(csv_str: &str) -> SapBridgeResult<Vec<OignRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_oign_csv(rows: &[OignRow]) -> SapBridgeResult<String> {
        write_csv_rows(rows)
    }

    pub fn parse_oige_csv(csv_str: &str) -> SapBridgeResult<Vec<OigeRow>> {
        parse_csv_rows(csv_str)
    }
    pub fn write_oige_csv(rows: &[OigeRow]) -> SapBridgeResult<String> {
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
        let mut ext: Self = serde_json::from_str(cleaned)?;
        ext.company_code = normalize_company_code(ext.company_code.as_str());
        Ok(ext)
    }
}

/// All SAP Business One tables serialized as CSV strings for round-trip exchange.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct B1CsvBundle {
    pub oitm: String,
    pub oitt: String,
    pub itt1: String,
    pub ocrd: String,
    pub ordr: String,
    pub rdr1: String,
    pub opor: String,
    pub por1: String,
    pub ojdt: String,
    pub jdt1: String,
    pub oitw: String,
    pub oign: String,
    pub oige: String,
}

impl B1CsvBundle {
    pub fn from_extract(extract: &B1Extract) -> SapBridgeResult<Self> {
        Ok(Self {
            oitm: B1Extract::write_oitm_csv(&extract.oitm)?,
            oitt: B1Extract::write_oitt_csv(&extract.oitt)?,
            itt1: B1Extract::write_itt1_csv(&extract.itt1)?,
            ocrd: B1Extract::write_ocrd_csv(&extract.ocrd)?,
            ordr: B1Extract::write_ordr_csv(&extract.ordr)?,
            rdr1: B1Extract::write_rdr1_csv(&extract.rdr1)?,
            opor: B1Extract::write_opor_csv(&extract.opor)?,
            por1: B1Extract::write_por1_csv(&extract.por1)?,
            ojdt: B1Extract::write_ojdt_csv(&extract.ojdt)?,
            jdt1: B1Extract::write_jdt1_csv(&extract.jdt1)?,
            oitw: B1Extract::write_oitw_csv(&extract.oitw)?,
            oign: B1Extract::write_oign_csv(&extract.oign)?,
            oige: B1Extract::write_oige_csv(&extract.oige)?,
        })
    }

    pub fn to_extract(
        &self,
        company_code: impl Into<CompanyCode>,
        plant_id: impl Into<PlantId>,
        functional_currency: Currency,
    ) -> SapBridgeResult<B1Extract> {
        let mut ext = B1Extract::new(company_code, plant_id, functional_currency);
        ext.oitm = B1Extract::parse_oitm_csv(&self.oitm)?;
        ext.oitt = B1Extract::parse_oitt_csv(&self.oitt)?;
        ext.itt1 = B1Extract::parse_itt1_csv(&self.itt1)?;
        ext.ocrd = B1Extract::parse_ocrd_csv(&self.ocrd)?;
        ext.ordr = B1Extract::parse_ordr_csv(&self.ordr)?;
        ext.rdr1 = B1Extract::parse_rdr1_csv(&self.rdr1)?;
        ext.opor = B1Extract::parse_opor_csv(&self.opor)?;
        ext.por1 = B1Extract::parse_por1_csv(&self.por1)?;
        ext.ojdt = B1Extract::parse_ojdt_csv(&self.ojdt)?;
        ext.jdt1 = B1Extract::parse_jdt1_csv(&self.jdt1)?;
        ext.oitw = B1Extract::parse_oitw_csv(&self.oitw)?;
        ext.oign = B1Extract::parse_oign_csv(&self.oign)?;
        ext.oige = B1Extract::parse_oige_csv(&self.oige)?;
        Ok(ext)
    }
}
