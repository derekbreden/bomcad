//! Real SAP IDoc Flat-File & XML Parser and Serializer.
//!
//! Supports authentic `EDI_DC40` control records and BOTH SAP pipe-structured flat files and
//! SAP PI/PO/WE60 IDoc XML for all 4 core industrial message types:
//! - **`MATMAS05`** (`E1MARAM`, `E1MAKTM`, `E1MARCM` <-> `MARA`/`MARC` material master + plant MRP)
//! - **`BOMMAT04`** (`E1STZUM`, `E1MASTM`, `E1STKOM`, `E1STPOM` <-> `STKO`/`STPO` multi-level BOMs)
//! - **`ORDERS05`** (`E1EDK01`, `E1EDK03`, `E1EDKA1`, `E1EDP01`, `E1EDP19`, `E1EDP20` <-> PO / Sales Order)
//! - **`INVOIC02`** (`E1EDK01`, `E1EDK04`, `E1EDP01`, `E1EDP26`, `E1EDS01` <-> canonical [`TaxInvoice`])

use std::collections::BTreeMap;
use std::io::Cursor;

use chrono::{Days, NaiveDate, NaiveTime, TimeZone, Utc};
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    Actor, CompanyCode, Currency, CustomerId, EventStore, InvoiceKind, PartId, PartyTaxInfo,
    PlantId, TaxInvoice, TaxInvoiceLine, Unit, VendorId, WbsId,
};
use bomcad_procure::{PoLine, PurchaseOrder};
use bomcad_sales::{SalesOrder, SalesOrderLine};
use bomcad_sap_bridge::{MaraRow, MarcRow, StkoRow, StpoRow};

use crate::error::{WireError, WireResult};
use crate::x12::PoImportDefaults;

// ============================================================================
// EDI_DC40 Control Record & Unified SapIdoc Enum
// ============================================================================

/// Authentic SAP `EDI_DC40` IDoc control record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdiDc40 {
    pub tabnam: String,
    pub mandt: String,
    pub docnum: String,
    pub idoctyp: String,
    pub mestyp: String,
    pub sndpor: String,
    pub sndprt: String,
    pub sndprn: String,
    pub rcvpor: String,
    pub rcvprt: String,
    pub rcvprn: String,
    pub credat: NaiveDate,
    pub cretim: String,
}

impl EdiDc40 {
    pub fn new(
        docnum: impl Into<String>,
        idoctyp: impl Into<String>,
        mestyp: impl Into<String>,
        credat: NaiveDate,
    ) -> Self {
        Self {
            tabnam: "EDI_DC40".to_string(),
            mandt: "100".to_string(),
            docnum: format!("{:0>16}", docnum.into().trim()),
            idoctyp: idoctyp.into(),
            mestyp: mestyp.into(),
            sndpor: "SAPS4H".to_string(),
            sndprt: "LS".to_string(),
            sndprn: "S4HCLNT100".to_string(),
            rcvpor: "BOMCAD".to_string(),
            rcvprt: "LS".to_string(),
            rcvprn: "BOMCAD01".to_string(),
            credat,
            cretim: "120000".to_string(),
        }
    }

    fn to_raw_segment(&self) -> RawSegment {
        let mut s = RawSegment::new("EDI_DC40");
        s.push("TABNAM", &self.tabnam);
        s.push("MANDT", &self.mandt);
        s.push("DOCNUM", &self.docnum);
        s.push("IDOCTYP", &self.idoctyp);
        s.push("MESTYP", &self.mestyp);
        s.push("SNDPOR", &self.sndpor);
        s.push("SNDPRT", &self.sndprt);
        s.push("SNDPRN", &self.sndprn);
        s.push("RCVPOR", &self.rcvpor);
        s.push("RCVPRT", &self.rcvprt);
        s.push("RCVPRN", &self.rcvprn);
        s.push("CREDAT", self.credat.format("%Y%m%d").to_string());
        s.push("CRETIM", &self.cretim);
        s
    }

    fn from_raw_segment(seg: &RawSegment) -> WireResult<Self> {
        if seg.name != "EDI_DC40" {
            return Err(WireError::IdocParse(format!(
                "expected EDI_DC40 control record, found '{}'",
                seg.name
            )));
        }
        reject_unexpected_children(seg)?;
        let tabnam = seg.get("TABNAM").unwrap_or("EDI_DC40").to_string();
        if tabnam != "EDI_DC40" {
            return Err(WireError::IdocParse(format!(
                "unsupported IDoc control table '{tabnam}' (expected EDI_DC40)"
            )));
        }
        let idoctyp = seg.req("IDOCTYP")?.to_string();
        let mestyp = seg.req("MESTYP")?.to_string();
        let credat = parse_sap_date(seg.req("CREDAT")?)?;
        Ok(Self {
            tabnam,
            mandt: seg.get("MANDT").unwrap_or("100").to_string(),
            docnum: seg.req("DOCNUM")?.to_string(),
            idoctyp,
            mestyp,
            sndpor: seg.get("SNDPOR").unwrap_or("").to_string(),
            sndprt: seg.get("SNDPRT").unwrap_or("LS").to_string(),
            sndprn: seg.get("SNDPRN").unwrap_or("").to_string(),
            rcvpor: seg.get("RCVPOR").unwrap_or("").to_string(),
            rcvprt: seg.get("RCVPRT").unwrap_or("LS").to_string(),
            rcvprn: seg.get("RCVPRN").unwrap_or("").to_string(),
            credat,
            cretim: seg.get("CRETIM").unwrap_or("000000").to_string(),
        })
    }
}

/// Unified typed SAP IDoc envelope covering all 4 supported enterprise industrial message types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "idoc_type", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SapIdoc {
    Matmas05(Matmas05Idoc),
    Bommat04(Bommat04Idoc),
    Orders05(Orders05Idoc),
    Invoic02(Invoic02Idoc),
}

impl SapIdoc {
    pub fn control(&self) -> &EdiDc40 {
        match self {
            Self::Matmas05(d) => &d.control,
            Self::Bommat04(d) => &d.control,
            Self::Orders05(d) => &d.control,
            Self::Invoic02(d) => &d.control,
        }
    }

    /// Auto-detects SAP IDoc XML (starts with `<`) vs SAP pipe flat-file and parses it.
    pub fn parse_auto(raw: &str) -> WireResult<Self> {
        let trimmed = raw.trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n']);
        if trimmed.starts_with('<') {
            Self::parse_xml(trimmed)
        } else {
            Self::parse_flat(trimmed)
        }
    }

    /// Parses an authentic SAP IDoc XML document (`<MATMAS05>`, `<BOMMAT04>`, `<ORDERS05>`, `<INVOIC02>`).
    pub fn parse_xml(xml: &str) -> WireResult<Self> {
        let (control_seg, data_segs) = parse_idoc_xml_tree(xml)?;
        Self::from_raw_tree(control_seg, data_segs)
    }

    /// Serializes this IDoc into authentic SAP IDoc XML (`<?xml ...?><IDOCTYP><IDOC BEGIN="1">...`).
    pub fn to_xml(&self) -> WireResult<String> {
        let (root_tag, control_seg, data_segs) = self.to_raw_tree();
        write_idoc_xml_tree(root_tag, &control_seg, &data_segs)
    }

    /// Parses an authentic SAP pipe-structured IDoc flat-file (`EDI_DC40|...` followed by data segments).
    pub fn parse_flat(flat: &str) -> WireResult<Self> {
        let (control_seg, data_segs) = parse_idoc_flat_tree(flat)?;
        Self::from_raw_tree(control_seg, data_segs)
    }

    /// Serializes this IDoc into SAP pipe-structured flat-file records (`EDI_DC40|...` + depth-first data segments).
    pub fn to_flat(&self) -> WireResult<String> {
        let (_, control_seg, data_segs) = self.to_raw_tree();
        Ok(write_idoc_flat_tree(&control_seg, &data_segs))
    }

    fn from_raw_tree(control_seg: RawSegment, data_segs: Vec<RawSegment>) -> WireResult<Self> {
        let control = EdiDc40::from_raw_segment(&control_seg)?;
        match control.idoctyp.trim().to_ascii_uppercase().as_str() {
            "MATMAS05" => Ok(Self::Matmas05(Matmas05Idoc::from_raw(control, data_segs)?)),
            "BOMMAT04" => Ok(Self::Bommat04(Bommat04Idoc::from_raw(control, data_segs)?)),
            "ORDERS05" => Ok(Self::Orders05(Orders05Idoc::from_raw(control, data_segs)?)),
            "INVOIC02" => Ok(Self::Invoic02(Invoic02Idoc::from_raw(control, data_segs)?)),
            other => Err(WireError::IdocParse(format!(
                "unsupported SAP IDOCTYP '{other}'"
            ))),
        }
    }

    fn to_raw_tree(&self) -> (&'static str, RawSegment, Vec<RawSegment>) {
        match self {
            Self::Matmas05(d) => ("MATMAS05", d.control.to_raw_segment(), d.to_raw_segments()),
            Self::Bommat04(d) => ("BOMMAT04", d.control.to_raw_segment(), d.to_raw_segments()),
            Self::Orders05(d) => ("ORDERS05", d.control.to_raw_segment(), d.to_raw_segments()),
            Self::Invoic02(d) => ("INVOIC02", d.control.to_raw_segment(), d.to_raw_segments()),
        }
    }
}

// ============================================================================
// MATMAS05 — Material Master (E1MARAM, E1MAKTM, E1MARCM)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Maktm {
    pub msgfn: String,
    pub spras: String,
    pub maktx: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spras_iso: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Marcm {
    pub msgfn: String,
    pub werks: String,
    pub dismm: String,
    pub dispo: String,
    pub plifz: u32,
    pub dzeit: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub eisbe: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub bstmi: Decimal,
    pub beskz: String,
    pub sobsl: String,
    pub lgpro: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Maram {
    pub msgfn: String,
    pub matnr: String,
    pub mtart: String,
    pub mbrsh: String,
    pub matkl: String,
    pub meins: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub brgew: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub ntgew: Decimal,
    pub gewei: String,
    pub descriptions: Vec<E1Maktm>,
    pub plants: Vec<E1Marcm>,
}

/// SAP `MATMAS05` IDoc carrying material master (`E1MARAM`), multilingual descriptions (`E1MAKTM`),
/// and plant MRP data (`E1MARCM`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Matmas05Idoc {
    pub control: EdiDc40,
    pub materials: Vec<E1Maram>,
}

impl Matmas05Idoc {
    /// Builds a `MATMAS05` IDoc directly from `bomcad-sap-bridge` `MARA` and `MARC` rows.
    pub fn from_s4_rows(control: EdiDc40, mara: &[MaraRow], marc: &[MarcRow]) -> Self {
        let mut marc_by_mat: BTreeMap<&str, Vec<&MarcRow>> = BTreeMap::new();
        for r in marc {
            marc_by_mat.entry(r.matnr.as_str()).or_default().push(r);
        }

        let materials = mara
            .iter()
            .map(|m| {
                let plants = marc_by_mat
                    .get(m.matnr.as_str())
                    .map(|rows| {
                        rows.iter()
                            .map(|c| E1Marcm {
                                msgfn: "005".to_string(),
                                werks: c.werks.clone(),
                                dismm: c.dismm.clone(),
                                dispo: "001".to_string(),
                                plifz: c.plifz,
                                dzeit: 0,
                                eisbe: c.eisbe,
                                bstmi: Decimal::ONE,
                                beskz: c.beskz.clone(),
                                sobsl: c.sobsl.clone(),
                                lgpro: String::new(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                E1Maram {
                    msgfn: "005".to_string(),
                    matnr: m.matnr.clone(),
                    mtart: m.mtart.clone(),
                    mbrsh: "M".to_string(),
                    matkl: "GEN".to_string(),
                    meins: m.meins.clone(),
                    brgew: m.brgew,
                    ntgew: m.brgew,
                    gewei: if m.gewei.is_empty() {
                        "KG".to_string()
                    } else {
                        m.gewei.clone()
                    },
                    descriptions: vec![E1Maktm {
                        msgfn: "005".to_string(),
                        spras: "E".to_string(),
                        maktx: m.maktx.clone(),
                        spras_iso: Some("EN".to_string()),
                    }],
                    plants,
                }
            })
            .collect();

        Self { control, materials }
    }

    /// Converts this `MATMAS05` IDoc into canonical `bomcad-sap-bridge` `MaraRow` + `MarcRow` tables.
    pub fn to_s4_rows(&self) -> (Vec<MaraRow>, Vec<MarcRow>) {
        let mut mara = Vec::with_capacity(self.materials.len());
        let mut marc = Vec::new();
        for m in &self.materials {
            let maktx = m
                .descriptions
                .iter()
                .find(|d| d.spras.eq_ignore_ascii_case("E"))
                .or_else(|| m.descriptions.first())
                .map(|d| d.maktx.clone())
                .unwrap_or_default();
            mara.push(MaraRow {
                matnr: m.matnr.clone(),
                mtart: m.mtart.clone(),
                meins: m.meins.clone(),
                maktx,
                brgew: m.brgew,
                gewei: m.gewei.clone(),
            });
            for c in &m.plants {
                marc.push(MarcRow {
                    matnr: m.matnr.clone(),
                    werks: c.werks.clone(),
                    dismm: c.dismm.clone(),
                    plifz: c.plifz,
                    eisbe: c.eisbe,
                    beskz: c.beskz.clone(),
                    sobsl: c.sobsl.clone(),
                });
            }
        }
        (mara, marc)
    }

    pub fn to_xml(&self) -> WireResult<String> {
        SapIdoc::Matmas05(self.clone()).to_xml()
    }

    pub fn to_flat(&self) -> WireResult<String> {
        SapIdoc::Matmas05(self.clone()).to_flat()
    }

    pub fn parse_xml(xml: &str) -> WireResult<Self> {
        match SapIdoc::parse_xml(xml)? {
            SapIdoc::Matmas05(d) => Ok(d),
            other => Err(WireError::IdocParse(format!(
                "expected MATMAS05, got {}",
                other.control().idoctyp
            ))),
        }
    }

    pub fn parse_flat(flat: &str) -> WireResult<Self> {
        match SapIdoc::parse_flat(flat)? {
            SapIdoc::Matmas05(d) => Ok(d),
            other => Err(WireError::IdocParse(format!(
                "expected MATMAS05, got {}",
                other.control().idoctyp
            ))),
        }
    }

    fn to_raw_segments(&self) -> Vec<RawSegment> {
        self.materials
            .iter()
            .map(|m| {
                let mut seg = RawSegment::new("E1MARAM");
                seg.push("MSGFN", &m.msgfn);
                seg.push("MATNR", &m.matnr);
                seg.push("MTART", &m.mtart);
                seg.push("MBRSH", &m.mbrsh);
                seg.push("MATKL", &m.matkl);
                seg.push("MEINS", &m.meins);
                seg.push("BRGEW", m.brgew.normalize().to_string());
                seg.push("NTGEW", m.ntgew.normalize().to_string());
                seg.push("GEWEI", &m.gewei);

                for d in &m.descriptions {
                    let mut ds = RawSegment::new("E1MAKTM");
                    ds.push("MSGFN", &d.msgfn);
                    ds.push("SPRAS", &d.spras);
                    ds.push("MAKTX", &d.maktx);
                    if let Some(ref iso) = d.spras_iso {
                        ds.push("SPRAS_ISO", iso);
                    }
                    seg.children.push(ds);
                }

                for c in &m.plants {
                    let mut cs = RawSegment::new("E1MARCM");
                    cs.push("MSGFN", &c.msgfn);
                    cs.push("WERKS", &c.werks);
                    cs.push("DISMM", &c.dismm);
                    cs.push("DISPO", &c.dispo);
                    cs.push("PLIFZ", c.plifz.to_string());
                    cs.push("DZEIT", c.dzeit.to_string());
                    cs.push("EISBE", c.eisbe.normalize().to_string());
                    cs.push("BSTMI", c.bstmi.normalize().to_string());
                    cs.push("BESKZ", &c.beskz);
                    if !c.sobsl.is_empty() {
                        cs.push("SOBSL", &c.sobsl);
                    }
                    if !c.lgpro.is_empty() {
                        cs.push("LGPRO", &c.lgpro);
                    }
                    seg.children.push(cs);
                }

                seg
            })
            .collect()
    }

    fn from_raw(control: EdiDc40, data_segs: Vec<RawSegment>) -> WireResult<Self> {
        let mut materials = Vec::new();
        for seg in data_segs {
            if seg.name != "E1MARAM" {
                continue;
            }
            let mut descriptions = Vec::new();
            let mut plants = Vec::new();
            for ch in &seg.children {
                match ch.name.as_str() {
                    "E1MAKTM" => {
                        descriptions.push(E1Maktm {
                            msgfn: ch.get("MSGFN").unwrap_or("005").to_string(),
                            spras: ch.get("SPRAS").unwrap_or("E").to_string(),
                            maktx: ch.get("MAKTX").unwrap_or("").to_string(),
                            spras_iso: ch.get("SPRAS_ISO").map(ToOwned::to_owned),
                        });
                    }
                    "E1MARCM" => {
                        plants.push(E1Marcm {
                            msgfn: ch.get("MSGFN").unwrap_or("005").to_string(),
                            werks: ch.req("WERKS")?.to_string(),
                            dismm: ch.get("DISMM").unwrap_or("").to_string(),
                            dispo: ch.get("DISPO").unwrap_or("").to_string(),
                            plifz: parse_u32_opt(ch.get("PLIFZ"))?,
                            dzeit: parse_u32_opt(ch.get("DZEIT"))?,
                            eisbe: parse_dec_opt(ch.get("EISBE"))?,
                            bstmi: parse_dec_opt(ch.get("BSTMI"))?,
                            beskz: ch.get("BESKZ").unwrap_or("").to_string(),
                            sobsl: ch.get("SOBSL").unwrap_or("").to_string(),
                            lgpro: ch.get("LGPRO").unwrap_or("").to_string(),
                        });
                    }
                    _ => {}
                }
            }
            materials.push(E1Maram {
                msgfn: seg.get("MSGFN").unwrap_or("005").to_string(),
                matnr: seg.req("MATNR")?.to_string(),
                mtart: seg.get("MTART").unwrap_or("ROH").to_string(),
                mbrsh: seg.get("MBRSH").unwrap_or("M").to_string(),
                matkl: seg.get("MATKL").unwrap_or("").to_string(),
                meins: seg.get("MEINS").unwrap_or("EA").to_string(),
                brgew: parse_dec_opt(seg.get("BRGEW"))?,
                ntgew: parse_dec_opt(seg.get("NTGEW"))?,
                gewei: seg.get("GEWEI").unwrap_or("KG").to_string(),
                descriptions,
                plants,
            });
        }
        if materials.is_empty() {
            return Err(WireError::IdocParse(
                "MATMAS05 IDoc contains no E1MARAM segments".into(),
            ));
        }
        Ok(Self { control, materials })
    }
}

// ============================================================================
// BOMMAT04 — Material BOM (E1STZUM, E1MASTM, E1STKOM, E1STPOM)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Mastm {
    pub msgfn: String,
    pub matnr: String,
    pub werks: String,
    pub stlan: String,
    pub stlnr: String,
    pub stlal: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Stkom {
    pub msgfn: String,
    pub stlal: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub bmeng: Decimal,
    pub bmein: String,
    pub stlst: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datuv: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datub: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Stpom {
    pub msgfn: String,
    pub posnr: String,
    pub postp: String,
    pub idnrk: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub menge: Decimal,
    pub meins: String,
    pub dumps: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datuv: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datub: Option<NaiveDate>,
    #[serde(with = "rust_decimal::serde::str")]
    pub ausch: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Stzum {
    pub msgfn: String,
    pub stlty: String,
    pub stlnr: String,
    pub stlan: String,
    pub mat_links: Vec<E1Mastm>,
    pub headers: Vec<E1Stkom>,
    pub items: Vec<E1Stpom>,
}

/// SAP `BOMMAT04` IDoc representing one or more multi-level Material BOMs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bommat04Idoc {
    pub control: EdiDc40,
    pub boms: Vec<E1Stzum>,
}

impl Bommat04Idoc {
    /// Builds a `BOMMAT04` IDoc from `bomcad-sap-bridge` `STKO` and `STPO` tables.
    pub fn from_s4_rows(control: EdiDc40, stko: &[StkoRow], stpo: &[StpoRow]) -> Self {
        let mut items_by_bom: BTreeMap<&str, Vec<&StpoRow>> = BTreeMap::new();
        for p in stpo {
            items_by_bom.entry(p.stlnr.as_str()).or_default().push(p);
        }

        let boms = stko
            .iter()
            .map(|h| {
                let stlan = if h.stlan.is_empty() {
                    "1".to_string()
                } else {
                    h.stlan.clone()
                };
                let stlal = if h.stlal.is_empty() {
                    "01".to_string()
                } else {
                    h.stlal.clone()
                };
                let items = items_by_bom
                    .get(h.stlnr.as_str())
                    .map(|rows| {
                        rows.iter()
                            .enumerate()
                            .map(|(idx, p)| E1Stpom {
                                msgfn: "005".to_string(),
                                posnr: if p.posnr.is_empty() {
                                    format!("{:04}", (idx + 1) * 10)
                                } else {
                                    p.posnr.clone()
                                },
                                postp: "L".to_string(),
                                idnrk: p.idnrk.clone(),
                                menge: p.menge,
                                meins: p.meins.clone(),
                                dumps: p.dumps.clone(),
                                datuv: p.datuv,
                                datub: p.datub,
                                ausch: Decimal::ZERO,
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                E1Stzum {
                    msgfn: "005".to_string(),
                    stlty: "M".to_string(),
                    stlnr: h.stlnr.clone(),
                    stlan: stlan.clone(),
                    mat_links: vec![E1Mastm {
                        msgfn: "005".to_string(),
                        matnr: h.matnr.clone(),
                        werks: h.werks.clone(),
                        stlan,
                        stlnr: h.stlnr.clone(),
                        stlal: stlal.clone(),
                    }],
                    headers: vec![E1Stkom {
                        msgfn: "005".to_string(),
                        stlal,
                        bmeng: h.bmeng,
                        bmein: if h.bmein.is_empty() {
                            "EA".to_string()
                        } else {
                            h.bmein.clone()
                        },
                        stlst: "01".to_string(),
                        datuv: h.datuv,
                        datub: h.datub,
                    }],
                    items,
                }
            })
            .collect();

        Self { control, boms }
    }

    /// Converts this `BOMMAT04` IDoc into canonical `bomcad-sap-bridge` `StkoRow` + `StpoRow` tables.
    pub fn to_s4_rows(&self) -> (Vec<StkoRow>, Vec<StpoRow>) {
        let mut stko = Vec::new();
        let mut stpo = Vec::new();
        for bom in &self.boms {
            let link = bom.mat_links.first();
            let parent_mat = link.map(|l| l.matnr.clone()).unwrap_or_default();
            let plant = link.map(|l| l.werks.clone()).unwrap_or_default();

            for hdr in &bom.headers {
                stko.push(StkoRow {
                    stlnr: bom.stlnr.clone(),
                    matnr: parent_mat.clone(),
                    werks: plant.clone(),
                    stlan: bom.stlan.clone(),
                    stlal: hdr.stlal.clone(),
                    bmeng: hdr.bmeng,
                    bmein: hdr.bmein.clone(),
                    datuv: hdr.datuv,
                    datub: hdr.datub,
                });
            }
            for item in &bom.items {
                stpo.push(StpoRow {
                    stlnr: bom.stlnr.clone(),
                    matnr: parent_mat.clone(),
                    idnrk: item.idnrk.clone(),
                    menge: item.menge,
                    meins: item.meins.clone(),
                    dumps: item.dumps.clone(),
                    datuv: item.datuv,
                    datub: item.datub,
                    posnr: item.posnr.clone(),
                    werks: plant.clone(),
                });
            }
        }
        (stko, stpo)
    }

    pub fn to_xml(&self) -> WireResult<String> {
        SapIdoc::Bommat04(self.clone()).to_xml()
    }

    pub fn to_flat(&self) -> WireResult<String> {
        SapIdoc::Bommat04(self.clone()).to_flat()
    }

    pub fn parse_xml(xml: &str) -> WireResult<Self> {
        match SapIdoc::parse_xml(xml)? {
            SapIdoc::Bommat04(d) => Ok(d),
            other => Err(WireError::IdocParse(format!(
                "expected BOMMAT04, got {}",
                other.control().idoctyp
            ))),
        }
    }

    pub fn parse_flat(flat: &str) -> WireResult<Self> {
        match SapIdoc::parse_flat(flat)? {
            SapIdoc::Bommat04(d) => Ok(d),
            other => Err(WireError::IdocParse(format!(
                "expected BOMMAT04, got {}",
                other.control().idoctyp
            ))),
        }
    }

    fn to_raw_segments(&self) -> Vec<RawSegment> {
        self.boms
            .iter()
            .map(|b| {
                let mut seg = RawSegment::new("E1STZUM");
                seg.push("MSGFN", &b.msgfn);
                seg.push("STLTY", &b.stlty);
                seg.push("STLNR", &b.stlnr);
                seg.push("STLAN", &b.stlan);

                for m in &b.mat_links {
                    let mut ms = RawSegment::new("E1MASTM");
                    ms.push("MSGFN", &m.msgfn);
                    ms.push("MATNR", &m.matnr);
                    ms.push("WERKS", &m.werks);
                    ms.push("STLAN", &m.stlan);
                    ms.push("STLNR", &m.stlnr);
                    ms.push("STLAL", &m.stlal);
                    seg.children.push(ms);
                }
                for h in &b.headers {
                    let mut hs = RawSegment::new("E1STKOM");
                    hs.push("MSGFN", &h.msgfn);
                    hs.push("STLAL", &h.stlal);
                    hs.push("BMENG", h.bmeng.normalize().to_string());
                    hs.push("BMEIN", &h.bmein);
                    hs.push("STLST", &h.stlst);
                    if let Some(d) = h.datuv {
                        hs.push("DATUV", d.format("%Y%m%d").to_string());
                    }
                    if let Some(d) = h.datub {
                        hs.push("DATUB", d.format("%Y%m%d").to_string());
                    }
                    seg.children.push(hs);
                }
                for p in &b.items {
                    let mut ps = RawSegment::new("E1STPOM");
                    ps.push("MSGFN", &p.msgfn);
                    ps.push("POSNR", &p.posnr);
                    ps.push("POSTP", &p.postp);
                    ps.push("IDNRK", &p.idnrk);
                    ps.push("MENGE", p.menge.normalize().to_string());
                    ps.push("MEINS", &p.meins);
                    if !p.dumps.is_empty() {
                        ps.push("DUMPS", &p.dumps);
                    }
                    if let Some(d) = p.datuv {
                        ps.push("DATUV", d.format("%Y%m%d").to_string());
                    }
                    if let Some(d) = p.datub {
                        ps.push("DATUB", d.format("%Y%m%d").to_string());
                    }
                    if !p.ausch.is_zero() {
                        ps.push("AUSCH", p.ausch.normalize().to_string());
                    }
                    seg.children.push(ps);
                }

                seg
            })
            .collect()
    }

    fn from_raw(control: EdiDc40, data_segs: Vec<RawSegment>) -> WireResult<Self> {
        let mut boms = Vec::new();
        for seg in data_segs {
            if seg.name != "E1STZUM" {
                continue;
            }
            let mut mat_links = Vec::new();
            let mut headers = Vec::new();
            let mut items = Vec::new();
            for ch in &seg.children {
                match ch.name.as_str() {
                    "E1MASTM" => mat_links.push(E1Mastm {
                        msgfn: ch.get("MSGFN").unwrap_or("005").to_string(),
                        matnr: ch.req("MATNR")?.to_string(),
                        werks: ch.get("WERKS").unwrap_or("").to_string(),
                        stlan: ch.get("STLAN").unwrap_or("1").to_string(),
                        stlnr: ch
                            .get("STLNR")
                            .or_else(|| seg.get("STLNR"))
                            .unwrap_or("")
                            .to_string(),
                        stlal: ch.get("STLAL").unwrap_or("01").to_string(),
                    }),
                    "E1STKOM" => headers.push(E1Stkom {
                        msgfn: ch.get("MSGFN").unwrap_or("005").to_string(),
                        stlal: ch.get("STLAL").unwrap_or("01").to_string(),
                        bmeng: parse_dec_default(ch.get("BMENG"), Decimal::ONE)?,
                        bmein: ch.get("BMEIN").unwrap_or("EA").to_string(),
                        stlst: ch.get("STLST").unwrap_or("01").to_string(),
                        datuv: parse_opt_sap_date(ch.get("DATUV"))?,
                        datub: parse_opt_sap_date(ch.get("DATUB"))?,
                    }),
                    "E1STPOM" => items.push(E1Stpom {
                        msgfn: ch.get("MSGFN").unwrap_or("005").to_string(),
                        posnr: ch.get("POSNR").unwrap_or("0010").to_string(),
                        postp: ch.get("POSTP").unwrap_or("L").to_string(),
                        idnrk: ch.req("IDNRK")?.to_string(),
                        menge: parse_dec_default(ch.get("MENGE"), Decimal::ONE)?,
                        meins: ch.get("MEINS").unwrap_or("EA").to_string(),
                        dumps: ch.get("DUMPS").unwrap_or("").to_string(),
                        datuv: parse_opt_sap_date(ch.get("DATUV"))?,
                        datub: parse_opt_sap_date(ch.get("DATUB"))?,
                        ausch: parse_dec_opt(ch.get("AUSCH"))?,
                    }),
                    _ => {}
                }
            }
            boms.push(E1Stzum {
                msgfn: seg.get("MSGFN").unwrap_or("005").to_string(),
                stlty: seg.get("STLTY").unwrap_or("M").to_string(),
                stlnr: seg.req("STLNR")?.to_string(),
                stlan: seg.get("STLAN").unwrap_or("1").to_string(),
                mat_links,
                headers,
                items,
            });
        }
        if boms.is_empty() {
            return Err(WireError::IdocParse(
                "BOMMAT04 IDoc contains no E1STZUM segments".into(),
            ));
        }
        Ok(Self { control, boms })
    }
}

// ============================================================================
// Shared Order & Invoice Segments (E1EDK01, E1EDK02, E1EDK03, E1EDK04, E1EDKA1, E1EDP01...)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Edk01 {
    pub action: String,
    pub curcy: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub wkurs: Option<Decimal>,
    pub zterm: String,
    pub belnr: String,
    /// `"NB"` Purchase Order, `"OR"`/`"TA"` Sales Order, `"INVO"` Invoice, `"CRME"` Credit Memo.
    pub bsart: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipnt_no: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empst: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kundeuinr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eigenuinr: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Edk02 {
    /// `"001"` PO, `"002"` SO, `"009"` Folio/Invoice, `"010"` Series, `"021"` WBS.
    pub qualf: String,
    pub belnr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datum: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Edk03 {
    /// `"002"` Requested Delivery, `"012"` Document/Invoice Date, `"015"` Due Date, `"022"` PO Date.
    pub iddat: String,
    pub datum: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uzeit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Edk04 {
    pub mwskz: String,
    /// Tax rate percentage (e.g. `19` for 19%, `16` for 16%).
    #[serde(with = "rust_decimal::serde::str")]
    pub msatz: Decimal,
    /// Monetary tax amount.
    #[serde(with = "rust_decimal::serde::str")]
    pub mwsbt: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub txjcd: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Edka1 {
    /// `"AG"` Buyer/Sold-to, `"LF"` Vendor, `"WE"` Ship-to/Plant, `"RE"` Bill-to, `"RS"` Invoicing Party, `"BK"` Company Code.
    pub parvw: String,
    pub partn: String,
    pub name1: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stras: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ort01: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pstlz: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub land1: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub regio: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ihrez: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Edp19 {
    /// `"001"` Buyer Material, `"002"` Vendor Material.
    pub qualf: String,
    pub idtnr: String,
    pub ktext: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Edp20 {
    #[serde(with = "rust_decimal::serde::str")]
    pub wmeng: Decimal,
    pub edatu: NaiveDate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Edp26 {
    /// `"001"` Gross price, `"002"` Gross value, `"003"` Net value, `"004"` Tax amount, `"005"` Withholding.
    pub qualf: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub betrg: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Edp01 {
    pub posex: String,
    pub action: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub menge: Decimal,
    pub menee: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub vprei: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub peinh: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub netwr: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub werks: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ps_psp_pnr: Option<String>,
    pub object_ids: Vec<E1Edp19>,
    pub schedules: Vec<E1Edp20>,
    pub amounts: Vec<E1Edp26>,
    pub taxes: Vec<E1Edk04>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Eds01 {
    /// `"001"` Line count, `"005"` Tax total, `"010"` Net subtotal, `"011"` Billed grand total, `"012"` Withholding total.
    pub sumid: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub summe: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sunit: Option<String>,
}

// ============================================================================
// ORDERS05 — Purchase Order & Sales Order
// ============================================================================

/// Defaults supplied when importing an `ORDERS05` IDoc into a BOMCAD [`SalesOrder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoImportDefaults {
    pub company: CompanyCode,
    pub plant: PlantId,
    pub customer_id: CustomerId,
    pub functional_currency: Currency,
    pub fx_rate_to_functional: Decimal,
}

/// SAP `ORDERS05` IDoc supporting Purchase Orders (`BSART="NB"`) and Sales Orders (`BSART="OR"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Orders05Idoc {
    pub control: EdiDc40,
    pub header: E1Edk01,
    pub refs: Vec<E1Edk02>,
    pub dates: Vec<E1Edk03>,
    pub partners: Vec<E1Edka1>,
    pub items: Vec<E1Edp01>,
}

impl Orders05Idoc {
    /// Converts a BOMCAD [`PurchaseOrder`] into an authentic SAP `ORDERS05` IDoc (`BSART="NB"`).
    pub fn from_purchase_order(po: &PurchaseOrder, control: EdiDc40) -> Self {
        let mut refs = Vec::new();
        if let Some(ref rfq) = po.rfq_id {
            refs.push(E1Edk02 {
                qualf: "004".to_string(),
                belnr: rfq.clone(),
                datum: None,
            });
        }
        let mut dates = vec![E1Edk03 {
            iddat: "022".to_string(),
            datum: po.created_at.date_naive(),
            uzeit: None,
        }];
        if let Some(min_deliv) = po.lines.iter().filter_map(|l| l.expected_delivery).min() {
            dates.push(E1Edk03 {
                iddat: "002".to_string(),
                datum: min_deliv,
                uzeit: None,
            });
        }

        let partners = vec![
            E1Edka1 {
                parvw: "BK".to_string(),
                partn: po.company.as_str().to_string(),
                name1: po.company.as_str().to_string(),
                stras: None,
                ort01: None,
                pstlz: None,
                land1: None,
                regio: None,
                ihrez: None,
            },
            E1Edka1 {
                parvw: "LF".to_string(),
                partn: po.vendor_id.as_str().to_string(),
                name1: po.vendor_id.as_str().to_string(),
                stras: None,
                ort01: None,
                pstlz: None,
                land1: None,
                regio: None,
                ihrez: None,
            },
            E1Edka1 {
                parvw: "WE".to_string(),
                partn: po.plant.as_str().to_string(),
                name1: po.plant.as_str().to_string(),
                stras: None,
                ort01: None,
                pstlz: None,
                land1: None,
                regio: None,
                ihrez: None,
            },
        ];

        let items = po
            .lines
            .iter()
            .map(|l| {
                let netwr = (l.ordered_qty * l.unit_price)
                    .round_dp_with_strategy(po.currency.minor_units(), RoundingStrategy::MidpointNearestEven);
                let schedules = l
                    .expected_delivery
                    .map(|d| {
                        vec![E1Edp20 {
                            wmeng: l.ordered_qty,
                            edatu: d,
                        }]
                    })
                    .unwrap_or_default();
                E1Edp01 {
                    posex: l.line_no.to_string(),
                    action: "001".to_string(),
                    menge: l.ordered_qty,
                    menee: l.unit.un_cefact_code().to_string(),
                    vprei: l.unit_price,
                    peinh: Decimal::ONE,
                    netwr,
                    werks: Some(po.plant.as_str().to_string()),
                    ps_psp_pnr: l.wbs_id.as_ref().map(|w| w.as_str().to_string()),
                    object_ids: vec![E1Edp19 {
                        qualf: "001".to_string(),
                        idtnr: l.part_id.as_str().to_string(),
                        ktext: l.description.clone(),
                    }],
                    schedules,
                    amounts: Vec::new(),
                    taxes: Vec::new(),
                }
            })
            .collect();

        Self {
            control,
            header: E1Edk01 {
                action: "000".to_string(),
                curcy: po.currency,
                wkurs: Some(po.fx_rate_to_functional),
                zterm: "NET30".to_string(),
                belnr: po.id.clone(),
                bsart: "NB".to_string(),
                recipnt_no: Some(po.vendor_id.as_str().to_string()),
                empst: Some(po.plant.as_str().to_string()),
                kundeuinr: None,
                eigenuinr: None,
            },
            refs,
            dates,
            partners,
            items,
        }
    }

    /// Converts a BOMCAD [`SalesOrder`] into an authentic SAP `ORDERS05` IDoc (`BSART="OR"`).
    pub fn from_sales_order(so: &SalesOrder, control: EdiDc40) -> Self {
        let mut refs = Vec::new();
        if let Some(ref cpo) = so.customer_po {
            refs.push(E1Edk02 {
                qualf: "001".to_string(),
                belnr: cpo.clone(),
                datum: Some(so.order_date),
            });
        }
        let dates = vec![
            E1Edk03 {
                iddat: "012".to_string(),
                datum: so.order_date,
                uzeit: None,
            },
            E1Edk03 {
                iddat: "002".to_string(),
                datum: so.requested_delivery_date,
                uzeit: None,
            },
        ];
        let partners = vec![
            E1Edka1 {
                parvw: "BK".to_string(),
                partn: so.company.as_str().to_string(),
                name1: so.company.as_str().to_string(),
                stras: None,
                ort01: None,
                pstlz: None,
                land1: None,
                regio: None,
                ihrez: None,
            },
            E1Edka1 {
                parvw: "AG".to_string(),
                partn: so.customer_id.as_str().to_string(),
                name1: so.customer_id.as_str().to_string(),
                stras: None,
                ort01: None,
                pstlz: None,
                land1: None,
                regio: None,
                ihrez: so.customer_po.clone(),
            },
            E1Edka1 {
                parvw: "WE".to_string(),
                partn: so.plant.as_str().to_string(),
                name1: so.plant.as_str().to_string(),
                stras: None,
                ort01: None,
                pstlz: None,
                land1: None,
                regio: None,
                ihrez: None,
            },
        ];

        let items = so
            .lines
            .iter()
            .map(|l| E1Edp01 {
                posex: l.line_no.to_string(),
                action: "001".to_string(),
                menge: l.ordered_qty,
                menee: l.unit.un_cefact_code().to_string(),
                vprei: l.net_unit_price,
                peinh: Decimal::ONE,
                netwr: l.line_total,
                werks: Some(
                    l.source_plant
                        .as_ref()
                        .unwrap_or(&so.plant)
                        .as_str()
                        .to_string(),
                ),
                ps_psp_pnr: l.wbs_id.as_ref().map(|w| w.as_str().to_string()),
                object_ids: vec![E1Edp19 {
                    qualf: "001".to_string(),
                    idtnr: l.part_id.as_str().to_string(),
                    ktext: l.description.clone(),
                }],
                schedules: vec![E1Edp20 {
                    wmeng: l.ordered_qty,
                    edatu: l.promised_date.unwrap_or(so.requested_delivery_date),
                }],
                amounts: Vec::new(),
                taxes: Vec::new(),
            })
            .collect();

        Self {
            control,
            header: E1Edk01 {
                action: "000".to_string(),
                curcy: so.currency,
                wkurs: Some(so.fx_rate_to_functional),
                zterm: "NET30".to_string(),
                belnr: so.id.clone(),
                bsart: "OR".to_string(),
                recipnt_no: Some(so.customer_id.as_str().to_string()),
                empst: Some(so.plant.as_str().to_string()),
                kundeuinr: None,
                eigenuinr: None,
            },
            refs,
            dates,
            partners,
            items,
        }
    }

    /// Imports this `ORDERS05` IDoc into a live BOMCAD [`PurchaseOrder`] persisted in `store`.
    pub fn to_purchase_order(
        &self,
        defaults: &PoImportDefaults,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> WireResult<PurchaseOrder> {
        let company = self
            .partners
            .iter()
            .find(|p| p.parvw == "BK")
            .map(|p| CompanyCode::new(p.partn.clone()))
            .unwrap_or_else(|| defaults.company.clone());
        let plant = self
            .partners
            .iter()
            .find(|p| p.parvw == "WE")
            .map(|p| PlantId::new(p.partn.clone()))
            .or_else(|| self.header.empst.clone().map(PlantId::new))
            .unwrap_or_else(|| defaults.plant.clone());
        let vendor = self
            .partners
            .iter()
            .find(|p| p.parvw == "LF")
            .map(|p| VendorId::new(p.partn.clone()))
            .or_else(|| self.header.recipnt_no.clone().map(VendorId::new))
            .unwrap_or_else(|| defaults.vendor_id.clone());
        let rfq_id = self
            .refs
            .iter()
            .find(|r| r.qualf == "004")
            .map(|r| r.belnr.clone());
        let header_deliv = self
            .dates
            .iter()
            .find(|d| d.iddat == "002")
            .map(|d| d.datum);

        let dp = self.header.curcy.minor_units();
        let mut lines = Vec::with_capacity(self.items.len());
        let mut running_subtotal = Decimal::ZERO;
        for (idx, it) in self.items.iter().enumerate() {
            let line_no = it.posex.parse::<u32>().unwrap_or((idx + 1) as u32);
            let obj = it
                .object_ids
                .iter()
                .find(|o| o.qualf == "001")
                .or_else(|| it.object_ids.first())
                .ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "ORDERS05 item '{}' missing E1EDP19 material ID",
                        it.posex
                    ))
                })?;
            let unit = Unit::parse(&it.menee)?;
            if it.menge <= Decimal::ZERO {
                return Err(WireError::IdocParse(format!(
                    "ORDERS05 item '{}' quantity MENGE must be positive, got {}",
                    it.posex, it.menge
                )));
            }
            if it.peinh <= Decimal::ZERO {
                return Err(WireError::IdocParse(format!(
                    "ORDERS05 item '{}' PEINH must be strictly positive, got {}",
                    it.posex, it.peinh
                )));
            }
            let peinh = it.peinh;
            let unit_price = it
                .vprei
                .checked_div(peinh)
                .ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "ORDERS05 item '{}' unit price division overflow (VPREI {} / PEINH {})",
                        it.posex, it.vprei, peinh
                    ))
                })?
                .normalize();
            if unit_price < Decimal::ZERO {
                return Err(WireError::IdocParse(format!(
                    "ORDERS05 item '{}' unit price cannot be negative, got {}",
                    it.posex, unit_price
                )));
            }
            if it.netwr < Decimal::ZERO {
                return Err(WireError::IdocParse(format!(
                    "ORDERS05 item '{}' NETWR cannot be negative, got {}",
                    it.posex, it.netwr
                )));
            }
            let computed_total = it
                .menge
                .checked_mul(unit_price)
                .ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "ORDERS05 item '{}' line amount overflow (MENGE * VPREI)",
                        it.posex
                    ))
                })?
                .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
            let line_total = if !it.netwr.is_zero() {
                let rounded_netwr = it
                    .netwr
                    .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
                let diff = rounded_netwr.checked_sub(computed_total).ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "ORDERS05 item '{}' NETWR reconciliation overflow",
                        it.posex
                    ))
                })?;
                if diff.abs() > Decimal::new(1, dp) {
                    return Err(WireError::IdocParse(format!(
                        "ORDERS05 item '{}' NETWR ({rounded_netwr}) does not reconcile with MENGE * VPREI ({computed_total})",
                        it.posex
                    )));
                }
                rounded_netwr
            } else {
                computed_total
            };
            running_subtotal = running_subtotal.checked_add(line_total).ok_or_else(|| {
                WireError::IdocParse(format!(
                    "ORDERS05 subtotal numeric overflow at item '{}'",
                    it.posex
                ))
            })?;
            lines.push(PoLine {
                line_no,
                part_id: PartId::new(obj.idtnr.clone()),
                description: obj.ktext.clone(),
                ordered_qty: it.menge,
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit,
                unit_price,
                weight_kg_per_unit: None,
                wbs_id: it.ps_psp_pnr.clone().map(WbsId::new),
                expected_delivery: it.schedules.first().map(|s| s.edatu).or(header_deliv),
            });
        }
        let _ = running_subtotal;

        if let Some(w) = self.header.wkurs
            && w <= Decimal::ZERO
        {
            return Err(WireError::IdocParse(format!(
                "ORDERS05 WKURS FX rate must be strictly positive, got {w}"
            )));
        }
        let fx = if self.header.curcy == defaults.functional_currency {
            if let Some(w) = self.header.wkurs
                && w != Decimal::ONE
            {
                return Err(WireError::IdocParse(format!(
                    "ORDERS05 currency {} matches functional currency but explicit WKURS FX rate is {w} (expected 1)",
                    self.header.curcy
                )));
            }
            Decimal::ONE
        } else {
            self.header.wkurs.unwrap_or(defaults.fx_rate_to_functional)
        };

        Ok(PurchaseOrder::draft(
            self.header.belnr.clone(),
            company,
            plant,
            vendor,
            self.header.curcy,
            defaults.functional_currency,
            fx,
            rfq_id,
            lines,
            actor,
            store,
            writer_id,
        )?)
    }

    /// Imports this `ORDERS05` IDoc into a live BOMCAD [`SalesOrder`] persisted in `store`.
    pub fn to_sales_order(
        &self,
        defaults: &SoImportDefaults,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> WireResult<SalesOrder> {
        let company = self
            .partners
            .iter()
            .find(|p| p.parvw == "BK")
            .map(|p| CompanyCode::new(p.partn.clone()))
            .unwrap_or_else(|| defaults.company.clone());
        let plant = self
            .partners
            .iter()
            .find(|p| p.parvw == "WE")
            .map(|p| PlantId::new(p.partn.clone()))
            .or_else(|| self.header.empst.clone().map(PlantId::new))
            .unwrap_or_else(|| defaults.plant.clone());
        let customer_id = self
            .partners
            .iter()
            .find(|p| p.parvw == "AG")
            .map(|p| CustomerId::new(p.partn.clone()))
            .or_else(|| self.header.recipnt_no.clone().map(CustomerId::new))
            .unwrap_or_else(|| defaults.customer_id.clone());
        let customer_po = self
            .refs
            .iter()
            .find(|r| r.qualf == "001")
            .map(|r| r.belnr.clone())
            .or_else(|| {
                self.partners
                    .iter()
                    .find(|p| p.parvw == "AG")
                    .and_then(|p| p.ihrez.clone())
            });
        let order_date = self
            .dates
            .iter()
            .find(|d| matches!(d.iddat.as_str(), "012" | "022"))
            .map(|d| d.datum)
            .unwrap_or(self.control.credat);
        let req_deliv = match self.dates.iter().find(|d| d.iddat == "002").map(|d| d.datum) {
            Some(d) => d,
            None => order_date
                .checked_add_days(Days::new(14))
                .ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "ORDERS05 requested delivery date overflow from {order_date}"
                    ))
                })?,
        };

        let dp = self.header.curcy.minor_units();
        let mut lines = Vec::with_capacity(self.items.len());
        let mut running_subtotal = Decimal::ZERO;
        for (idx, it) in self.items.iter().enumerate() {
            let line_no = it.posex.parse::<u32>().unwrap_or((idx + 1) as u32);
            let obj = it
                .object_ids
                .iter()
                .find(|o| o.qualf == "001")
                .or_else(|| it.object_ids.first())
                .ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "ORDERS05 item '{}' missing E1EDP19 material ID",
                        it.posex
                    ))
                })?;
            let unit = Unit::parse(&it.menee)?;
            if it.menge <= Decimal::ZERO {
                return Err(WireError::IdocParse(format!(
                    "ORDERS05 item '{}' quantity MENGE must be positive, got {}",
                    it.posex, it.menge
                )));
            }
            if it.peinh <= Decimal::ZERO {
                return Err(WireError::IdocParse(format!(
                    "ORDERS05 item '{}' PEINH must be strictly positive, got {}",
                    it.posex, it.peinh
                )));
            }
            let peinh = it.peinh;
            let unit_price = it
                .vprei
                .checked_div(peinh)
                .ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "ORDERS05 item '{}' unit price division overflow (VPREI {} / PEINH {})",
                        it.posex, it.vprei, peinh
                    ))
                })?
                .normalize();
            if unit_price < Decimal::ZERO {
                return Err(WireError::IdocParse(format!(
                    "ORDERS05 item '{}' unit price cannot be negative, got {}",
                    it.posex, unit_price
                )));
            }
            let computed_total = it
                .menge
                .checked_mul(unit_price)
                .ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "ORDERS05 item '{}' line amount overflow (MENGE * VPREI)",
                        it.posex
                    ))
                })?
                .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
            let line_total = if !it.netwr.is_zero() {
                if it.netwr < Decimal::ZERO {
                    return Err(WireError::IdocParse(format!(
                        "ORDERS05 item '{}' NETWR cannot be negative, got {}",
                        it.posex, it.netwr
                    )));
                }
                let rounded_netwr = it
                    .netwr
                    .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
                let diff = rounded_netwr.checked_sub(computed_total).ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "ORDERS05 item '{}' NETWR reconciliation overflow",
                        it.posex
                    ))
                })?;
                if diff.abs() > Decimal::new(1, dp) {
                    return Err(WireError::IdocParse(format!(
                        "ORDERS05 item '{}' NETWR ({rounded_netwr}) does not reconcile with MENGE * VPREI ({computed_total})",
                        it.posex
                    )));
                }
                rounded_netwr
            } else {
                computed_total
            };
            running_subtotal = running_subtotal.checked_add(line_total).ok_or_else(|| {
                WireError::IdocParse(format!(
                    "ORDERS05 subtotal numeric overflow at item '{}'",
                    it.posex
                ))
            })?;
            lines.push(SalesOrderLine {
                line_no,
                part_id: PartId::new(obj.idtnr.clone()),
                description: obj.ktext.clone(),
                ordered_qty: it.menge,
                allocated_qty: Decimal::ZERO,
                shipped_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit,
                list_unit_price: unit_price,
                discount_pct: Decimal::ZERO,
                net_unit_price: unit_price,
                line_total,
                commodity_code: None,
                wbs_id: it.ps_psp_pnr.clone().map(WbsId::new),
                source_plant: it.werks.clone().map(PlantId::new),
                fulfillment_path: None,
                promised_date: it.schedules.first().map(|s| s.edatu),
            });
        }
        let _ = running_subtotal;

        if let Some(w) = self.header.wkurs
            && w <= Decimal::ZERO
        {
            return Err(WireError::IdocParse(format!(
                "ORDERS05 WKURS FX rate must be strictly positive, got {w}"
            )));
        }
        let fx = if self.header.curcy == defaults.functional_currency {
            if let Some(w) = self.header.wkurs
                && w != Decimal::ONE
            {
                return Err(WireError::IdocParse(format!(
                    "ORDERS05 currency {} matches functional currency but explicit WKURS FX rate is {w} (expected 1)",
                    self.header.curcy
                )));
            }
            Decimal::ONE
        } else {
            self.header.wkurs.unwrap_or(defaults.fx_rate_to_functional)
        };

        Ok(SalesOrder::create(
            self.header.belnr.clone(),
            company,
            plant,
            customer_id,
            None,
            customer_po,
            self.header.curcy,
            defaults.functional_currency,
            fx,
            order_date,
            req_deliv,
            lines,
            None,
            actor,
            store,
            writer_id,
        )?)
    }

    pub fn to_xml(&self) -> WireResult<String> {
        SapIdoc::Orders05(self.clone()).to_xml()
    }

    pub fn to_flat(&self) -> WireResult<String> {
        SapIdoc::Orders05(self.clone()).to_flat()
    }

    pub fn parse_xml(xml: &str) -> WireResult<Self> {
        match SapIdoc::parse_xml(xml)? {
            SapIdoc::Orders05(d) => Ok(d),
            other => Err(WireError::IdocParse(format!(
                "expected ORDERS05, got {}",
                other.control().idoctyp
            ))),
        }
    }

    pub fn parse_flat(flat: &str) -> WireResult<Self> {
        match SapIdoc::parse_flat(flat)? {
            SapIdoc::Orders05(d) => Ok(d),
            other => Err(WireError::IdocParse(format!(
                "expected ORDERS05, got {}",
                other.control().idoctyp
            ))),
        }
    }

    fn to_raw_segments(&self) -> Vec<RawSegment> {
        let mut out = Vec::new();
        out.push(emit_e1edk01(&self.header));
        for r in &self.refs {
            out.push(emit_e1edk02(r));
        }
        for d in &self.dates {
            out.push(emit_e1edk03(d));
        }
        for p in &self.partners {
            out.push(emit_e1edka1(p));
        }
        for it in &self.items {
            out.push(emit_e1edp01(it));
        }
        out
    }

    fn from_raw(control: EdiDc40, data_segs: Vec<RawSegment>) -> WireResult<Self> {
        let mut header: Option<E1Edk01> = None;
        let mut refs = Vec::new();
        let mut dates = Vec::new();
        let mut partners = Vec::new();
        let mut items = Vec::new();

        for seg in &data_segs {
            match seg.name.as_str() {
                "E1EDK01" => {
                    if header.is_some() {
                        return Err(WireError::IdocParse(
                            "ORDERS05 IDoc contains duplicate E1EDK01 header segment".into(),
                        ));
                    }
                    header = Some(parse_e1edk01(seg, "NB")?);
                }
                "E1EDK02" => refs.push(parse_e1edk02(seg)?),
                "E1EDK03" => dates.push(parse_e1edk03(seg)?),
                "E1EDK05" | "E1EDP05" => reject_nonzero_idoc_condition(seg)?,
                "E1EDKA1" => partners.push(parse_e1edka1(seg)?),
                "E1EDP01" => items.push(parse_e1edp01(seg)?),
                _ => {}
            }
        }

        let header = header.ok_or_else(|| {
            WireError::IdocParse("ORDERS05 IDoc missing mandatory E1EDK01 header".into())
        })?;
        Ok(Self {
            control,
            header,
            refs,
            dates,
            partners,
            items,
        })
    }
}

// ============================================================================
// INVOIC02 — Invoice <-> Canonical bomcad_erp_core::TaxInvoice
// ============================================================================

/// SAP `INVOIC02` IDoc (`E1EDK01`, `E1EDK04`, `E1EDP01`, `E1EDP26`, `E1EDS01`) mapping directly
/// to and from canonical [`bomcad_erp_core::TaxInvoice`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invoic02Idoc {
    pub control: EdiDc40,
    pub header: E1Edk01,
    pub refs: Vec<E1Edk02>,
    pub dates: Vec<E1Edk03>,
    pub taxes: Vec<E1Edk04>,
    pub partners: Vec<E1Edka1>,
    pub items: Vec<E1Edp01>,
    pub totals: Vec<E1Eds01>,
}

impl Invoic02Idoc {
    /// Builds an authentic SAP `INVOIC02` IDoc from a canonical [`bomcad_erp_core::TaxInvoice`].
    pub fn from_tax_invoice(inv: &TaxInvoice, control: EdiDc40) -> Self {
        let bsart = match inv.kind {
            InvoiceKind::CreditNote => "CRME".to_string(),
            InvoiceKind::Standard | InvoiceKind::Intercompany => "INVO".to_string(),
        };
        let header = E1Edk01 {
            action: "000".to_string(),
            curcy: inv.currency,
            wkurs: Some(inv.fx_rate_to_functional),
            zterm: inv.payment_terms.clone(),
            belnr: inv.invoice_id.clone(),
            bsart,
            recipnt_no: None,
            empst: None,
            kundeuinr: non_empty(&inv.buyer.tax_id),
            eigenuinr: non_empty(&inv.seller.tax_id),
        };

        let mut refs = vec![
            E1Edk02 {
                qualf: "009".to_string(),
                belnr: inv.folio.clone(),
                datum: None,
            },
            E1Edk02 {
                qualf: "010".to_string(),
                belnr: inv.series.clone(),
                datum: None,
            },
        ];
        if let Some(ref po) = inv.reference_po {
            refs.push(E1Edk02 {
                qualf: "001".to_string(),
                belnr: po.clone(),
                datum: None,
            });
        }
        if let Some(ref so) = inv.reference_so {
            refs.push(E1Edk02 {
                qualf: "002".to_string(),
                belnr: so.clone(),
                datum: None,
            });
        }
        if let Some(ref wbs) = inv.wbs_id {
            refs.push(E1Edk02 {
                qualf: "021".to_string(),
                belnr: wbs.as_str().to_string(),
                datum: None,
            });
        }

        let dates = vec![
            E1Edk03 {
                iddat: "012".to_string(),
                datum: inv.issue_datetime.date_naive(),
                uzeit: None,
            },
            E1Edk03 {
                iddat: "015".to_string(),
                datum: inv.due_date,
                uzeit: None,
            },
        ];

        let mut taxes = Vec::new();
        if !inv.tax_total.is_zero() {
            let mut grouped: BTreeMap<(String, Decimal), Decimal> = BTreeMap::new();
            for l in &inv.lines {
                if !l.tax_amount.is_zero() || !l.tax_rate.is_zero() {
                    let key = (l.tax_category.clone(), l.tax_rate.normalize());
                    *grouped.entry(key).or_insert(Decimal::ZERO) += l.tax_amount;
                }
            }
            if grouped.is_empty() {
                taxes.push(E1Edk04 {
                    mwskz: "S".to_string(),
                    msatz: Decimal::ZERO,
                    mwsbt: inv.tax_total,
                    txjcd: None,
                });
            } else {
                for ((cat, rate), amt) in grouped {
                    taxes.push(E1Edk04 {
                        mwskz: cat,
                        msatz: (rate * Decimal::from(100)).normalize(),
                        mwsbt: amt,
                        txjcd: None,
                    });
                }
            }
        }

        let partners = vec![
            E1Edka1 {
                parvw: "BK".to_string(),
                partn: inv.company.as_str().to_string(),
                name1: inv.company.as_str().to_string(),
                stras: None,
                ort01: None,
                pstlz: None,
                land1: None,
                regio: None,
                ihrez: None,
            },
            party_to_e1edka1("RS", &inv.seller),
            party_to_e1edka1("RE", &inv.buyer),
        ];

        let items = inv
            .lines
            .iter()
            .map(|l| {
                let mut amounts = vec![
                    E1Edp26 {
                        qualf: "001".to_string(),
                        betrg: l.unit_price,
                    },
                    E1Edp26 {
                        qualf: "003".to_string(),
                        betrg: l.line_total,
                    },
                ];
                if !l.tax_amount.is_zero() {
                    amounts.push(E1Edp26 {
                        qualf: "004".to_string(),
                        betrg: l.tax_amount,
                    });
                }
                if !l.withholding_amount.is_zero() {
                    amounts.push(E1Edp26 {
                        qualf: "005".to_string(),
                        betrg: l.withholding_amount,
                    });
                }
                let has_non_default_tax_cat = !l.tax_category.trim().is_empty()
                    && !l.tax_category.trim().eq_ignore_ascii_case("Z");
                let line_taxes = if !l.tax_amount.is_zero()
                    || !l.tax_rate.is_zero()
                    || has_non_default_tax_cat
                {
                    vec![E1Edk04 {
                        mwskz: l.tax_category.clone(),
                        msatz: (l.tax_rate * Decimal::from(100)).normalize(),
                        mwsbt: l.tax_amount,
                        txjcd: None,
                    }]
                } else {
                    Vec::new()
                };
                E1Edp01 {
                    posex: l.line_no.to_string(),
                    action: "001".to_string(),
                    menge: l.quantity,
                    menee: l.unit.un_cefact_code().to_string(),
                    vprei: l.unit_price,
                    peinh: Decimal::ONE,
                    netwr: l.line_total,
                    werks: None,
                    ps_psp_pnr: inv.wbs_id.as_ref().map(|w| w.as_str().to_string()),
                    object_ids: vec![E1Edp19 {
                        qualf: "001".to_string(),
                        idtnr: l.part_id.as_str().to_string(),
                        ktext: l.description.clone(),
                    }],
                    schedules: Vec::new(),
                    amounts,
                    taxes: line_taxes,
                }
            })
            .collect();

        let mut totals = vec![
            E1Eds01 {
                sumid: "001".to_string(),
                summe: Decimal::from(inv.lines.len() as i64),
                sunit: None,
            },
            E1Eds01 {
                sumid: "010".to_string(),
                summe: inv.subtotal,
                sunit: Some(inv.currency.as_str().to_string()),
            },
            E1Eds01 {
                sumid: "005".to_string(),
                summe: inv.tax_total,
                sunit: Some(inv.currency.as_str().to_string()),
            },
            E1Eds01 {
                sumid: "011".to_string(),
                summe: inv.grand_total,
                sunit: Some(inv.currency.as_str().to_string()),
            },
        ];
        if !inv.withholding_total.is_zero() {
            totals.push(E1Eds01 {
                sumid: "012".to_string(),
                summe: inv.withholding_total,
                sunit: Some(inv.currency.as_str().to_string()),
            });
        }

        Self {
            control,
            header,
            refs,
            dates,
            taxes,
            partners,
            items,
            totals,
        }
    }

    /// Converts this parsed `INVOIC02` IDoc directly into a canonical [`bomcad_erp_core::TaxInvoice`]
    /// with full `E1EDS01` summary reconciliation.
    pub fn to_tax_invoice(&self, default_company: CompanyCode) -> WireResult<TaxInvoice> {
        let dp = self.header.curcy.minor_units();
        let company = self
            .partners
            .iter()
            .find(|p| p.parvw == "BK")
            .map(|p| CompanyCode::new(p.partn.clone()))
            .unwrap_or(default_company);

        let reference_po = self
            .refs
            .iter()
            .find(|r| r.qualf == "001")
            .map(|r| r.belnr.clone());
        let reference_so = self
            .refs
            .iter()
            .find(|r| r.qualf == "002")
            .map(|r| r.belnr.clone());
        let folio = self
            .refs
            .iter()
            .find(|r| r.qualf == "009")
            .map(|r| r.belnr.clone())
            .unwrap_or_else(|| self.header.belnr.clone());
        let series = self
            .refs
            .iter()
            .find(|r| r.qualf == "010")
            .map(|r| r.belnr.clone())
            .unwrap_or_else(|| "IDOC".to_string());
        let wbs_id = self
            .refs
            .iter()
            .find(|r| r.qualf == "021")
            .map(|r| WbsId::new(r.belnr.clone()));

        let mut seller = self
            .partners
            .iter()
            .find(|p| matches!(p.parvw.as_str(), "RS" | "LF"))
            .map(|p| e1edka1_to_party(p, "Seller"))
            .unwrap_or_else(|| empty_party("Seller"));
        if seller.tax_id.is_empty()
            && let Some(ref vat) = self.header.eigenuinr
        {
            seller.tax_id = vat.clone();
        }

        let mut buyer = self
            .partners
            .iter()
            .find(|p| matches!(p.parvw.as_str(), "RE" | "AG"))
            .map(|p| e1edka1_to_party(p, "Buyer"))
            .unwrap_or_else(|| empty_party("Buyer"));
        if buyer.tax_id.is_empty()
            && let Some(ref vat) = self.header.kundeuinr
        {
            buyer.tax_id = vat.clone();
        }

        // Reject duplicate E1EDS01 summary segments for singleton SUMID codes.
        for singleton_sumid in ["001", "010", "005", "011"] {
            let count = self
                .totals
                .iter()
                .filter(|t| t.sumid == singleton_sumid)
                .count();
            if count > 1 {
                return Err(WireError::IdocParse(format!(
                    "INVOIC02 contains duplicate E1EDS01(SUMID={singleton_sumid}) summary segments ({count} found)"
                )));
            }
        }

        // Verify optional E1EDS01 line-count summary ("001").
        if let Some(cnt) = self.totals.iter().find(|t| t.sumid == "001") {
            let expected = cnt.summe.trunc();
            if expected != Decimal::from(self.items.len() as i64) {
                return Err(WireError::IdocParse(format!(
                    "INVOIC02 E1EDS01(001) line count mismatch: declared {expected}, actual {}",
                    self.items.len()
                )));
            }
        }

        // Validate monetary E1EDS01 currency SUNIT (when present) matches header CURCY.
        for t in &self.totals {
            if t.sumid.trim() != "001"
                && let Some(raw_unit) = t
                    .sunit
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                let summary_ccy = Currency::new(raw_unit)?;
                if summary_ccy != self.header.curcy {
                    return Err(WireError::IdocParse(format!(
                        "INVOIC02 E1EDS01(SUMID={}) currency SUNIT='{}' conflicts with header CURCY='{}'",
                        t.sumid, summary_ccy, self.header.curcy
                    )));
                }
            }
        }

        if self.items.is_empty() {
            return Err(WireError::IdocParse(
                "INVOIC02 invoice must contain at least one E1EDP01 line item".into(),
            ));
        }

        let invoice_kind = classify_invoic02_kind(&self.header)?;
        let is_credit_note = invoice_kind == InvoiceKind::CreditNote;
        let recon_tol = Decimal::new(1, dp);
        let mut subtotal = Decimal::ZERO;
        let mut line_tax_sum = Decimal::ZERO;
        let mut line_wh_sum = Decimal::ZERO;
        let mut has_line_tax = false;
        let mut has_line_wh = false;
        let mut lines = Vec::with_capacity(self.items.len());

        for (idx, it) in self.items.iter().enumerate() {
            let line_no = it.posex.parse::<u32>().unwrap_or((idx + 1) as u32);
            let obj = it
                .object_ids
                .iter()
                .find(|o| o.qualf == "001")
                .or_else(|| it.object_ids.first())
                .ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "INVOIC02 item '{}' missing E1EDP19 material ID",
                        it.posex
                    ))
                })?;
            let unit = Unit::parse(&it.menee)?;
            if it.peinh <= Decimal::ZERO {
                return Err(WireError::IdocParse(format!(
                    "INVOIC02 item '{}' PEINH must be strictly positive, got {}",
                    it.posex, it.peinh
                )));
            }
            let peinh = it.peinh;
            let unit_price = if !it.vprei.is_zero() {
                it.vprei
                    .checked_div(peinh)
                    .ok_or_else(|| {
                        WireError::IdocParse(format!(
                            "INVOIC02 item '{}' unit price division overflow (VPREI {} / PEINH {})",
                            it.posex, it.vprei, peinh
                        ))
                    })?
                    .normalize()
            } else if let Some(p) = it.amounts.iter().find(|a| a.qualf == "001") {
                p.betrg
                    .checked_div(peinh)
                    .ok_or_else(|| {
                        WireError::IdocParse(format!(
                            "INVOIC02 item '{}' E1EDP26(001) unit price division overflow ({} / PEINH {})",
                            it.posex, p.betrg, peinh
                        ))
                    })?
                    .normalize()
            } else {
                Decimal::ZERO
            };
            if !is_credit_note {
                if it.menge <= Decimal::ZERO {
                    return Err(WireError::IdocParse(format!(
                        "INVOIC02 item '{}' quantity must be positive on standard invoice, got {}",
                        it.posex, it.menge
                    )));
                }
                if unit_price < Decimal::ZERO {
                    return Err(WireError::IdocParse(format!(
                        "INVOIC02 item '{}' unit price cannot be negative on standard invoice, got {}",
                        it.posex, unit_price
                    )));
                }
            }
            let computed_line_total = it
                .menge
                .checked_mul(unit_price)
                .ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "INVOIC02 item '{}' line amount overflow (MENGE * VPREI)",
                        it.posex
                    ))
                })?
                .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
            let p26_003: Vec<Decimal> = it
                .amounts
                .iter()
                .filter(|a| a.qualf == "003")
                .map(|a| a.betrg)
                .collect();
            if p26_003.len() > 1 {
                return Err(WireError::IdocParse(format!(
                    "INVOIC02 item '{}' contains duplicate E1EDP26(003) line net amount segments ({} found)",
                    it.posex,
                    p26_003.len()
                )));
            }
            let explicit_line_total = match p26_003.first().copied() {
                Some(p26_net) => {
                    if !it.netwr.is_zero() {
                        let rounded_p26 = p26_net
                            .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
                        let rounded_netwr = it
                            .netwr
                            .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
                        if rounded_p26 != rounded_netwr {
                            return Err(WireError::IdocParse(format!(
                                "INVOIC02 item '{}' E1EDP26(003) net amount ({rounded_p26}) conflicts with E1EDP01.NETWR ({rounded_netwr})",
                                it.posex
                            )));
                        }
                    }
                    Some(p26_net)
                }
                None => (!it.netwr.is_zero()).then_some(it.netwr),
            };
            let line_total = match explicit_line_total {
                Some(explicit) => {
                    if !is_credit_note && explicit < Decimal::ZERO {
                        return Err(WireError::IdocParse(format!(
                            "INVOIC02 item '{}' line net amount cannot be negative on standard invoice, got {}",
                            it.posex, explicit
                        )));
                    }
                    let rounded_explicit =
                        explicit.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
                    if is_credit_note && it.menge.is_zero() && !rounded_explicit.is_zero() {
                        return Err(WireError::IdocParse(format!(
                            "INVOIC02 credit memo item '{}' has zero quantity but non-zero net amount ({rounded_explicit})",
                            it.posex
                        )));
                    }
                    let diff = if is_credit_note {
                        rounded_explicit
                            .abs()
                            .checked_sub(computed_line_total.abs())
                    } else {
                        rounded_explicit.checked_sub(computed_line_total)
                    }
                    .ok_or_else(|| {
                        WireError::IdocParse(format!(
                            "INVOIC02 item '{}' line net amount comparison overflow",
                            it.posex
                        ))
                    })?;
                    if diff.abs() > Decimal::new(1, dp) {
                        return Err(WireError::IdocParse(format!(
                            "INVOIC02 item '{}' explicit net amount ({rounded_explicit}) does not reconcile with MENGE * unit_price ({computed_line_total})",
                            it.posex
                        )));
                    }
                    rounded_explicit
                }
                None => computed_line_total,
            };
            subtotal = subtotal.checked_add(line_total).ok_or_else(|| {
                WireError::IdocParse("INVOIC02 subtotal overflow".into())
            })?;

            if !is_credit_note {
                for t in &it.taxes {
                    if t.mwsbt < Decimal::ZERO {
                        return Err(WireError::IdocParse(format!(
                            "INVOIC02 item '{}' E1EDP04 tax amount cannot be negative on standard invoice, got {}",
                            it.posex, t.mwsbt
                        )));
                    }
                    if t.msatz < Decimal::ZERO {
                        return Err(WireError::IdocParse(format!(
                            "INVOIC02 item '{}' E1EDP04 tax rate cannot be negative on standard invoice, got {}",
                            it.posex, t.msatz
                        )));
                    }
                }
            }
            let taxes_sum = if it.taxes.is_empty() {
                None
            } else {
                Some(
                    it.taxes
                        .iter()
                        .try_fold(Decimal::ZERO, |acc, t| acc.checked_add(t.mwsbt))
                        .ok_or_else(|| {
                            WireError::IdocParse(format!(
                                "INVOIC02 item '{}' E1EDP04 tax amount sum overflow",
                                it.posex
                            ))
                        })?
                        .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven),
                )
            };
            let mut e1edp26_tax_sum: Option<Decimal> = None;
            for amt in it.amounts.iter().filter(|a| a.qualf == "004") {
                if !is_credit_note && amt.betrg < Decimal::ZERO {
                    return Err(WireError::IdocParse(format!(
                        "INVOIC02 item '{}' E1EDP26(004) tax amount cannot be negative on standard invoice, got {}",
                        it.posex, amt.betrg
                    )));
                }
                e1edp26_tax_sum = Some(
                    e1edp26_tax_sum
                        .unwrap_or(Decimal::ZERO)
                        .checked_add(amt.betrg)
                        .ok_or_else(|| {
                            WireError::IdocParse(format!(
                                "INVOIC02 item '{}' E1EDP26(004) tax amount sum overflow",
                                it.posex
                            ))
                        })?,
                );
            }
            let e1edp26_tax_sum = e1edp26_tax_sum
                .map(|v| v.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven));
            if let (Some(p26_tax), Some(p04_tax)) = (e1edp26_tax_sum, taxes_sum) {
                let diff = p26_tax.checked_sub(p04_tax).ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "INVOIC02 item '{}' E1EDP26(004)/E1EDP04 tax comparison overflow",
                        it.posex
                    ))
                })?;
                if diff.abs() > recon_tol {
                    return Err(WireError::IdocParse(format!(
                        "INVOIC02 item '{}' E1EDP26(004) tax ({p26_tax}) conflicts with E1EDP04 tax ({p04_tax})",
                        it.posex
                    )));
                }
            }
            let line_tax_amt = e1edp26_tax_sum.or(taxes_sum).unwrap_or(Decimal::ZERO);
            if !is_credit_note && line_tax_amt < Decimal::ZERO {
                return Err(WireError::IdocParse(format!(
                    "INVOIC02 item '{}' tax amount cannot be negative on standard invoice, got {}",
                    it.posex, line_tax_amt
                )));
            }
            let mut line_wh_amt = Decimal::ZERO;
            for amt in it.amounts.iter().filter(|a| a.qualf == "005") {
                has_line_wh = true;
                if !is_credit_note && amt.betrg < Decimal::ZERO {
                    return Err(WireError::IdocParse(format!(
                        "INVOIC02 item '{}' E1EDP26(005) withholding amount cannot be negative on standard invoice, got {}",
                        it.posex, amt.betrg
                    )));
                }
                line_wh_amt = line_wh_amt.checked_add(amt.betrg).ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "INVOIC02 item '{}' E1EDP26(005) withholding sum overflow",
                        it.posex
                    ))
                })?;
            }
            line_wh_amt =
                line_wh_amt.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);

            let (tax_cat, tax_rate) = if !it.taxes.is_empty() {
                has_line_tax = true;
                let pct_sum = it
                    .taxes
                    .iter()
                    .try_fold(Decimal::ZERO, |acc, t| acc.checked_add(t.msatz))
                    .ok_or_else(|| {
                        WireError::IdocParse(format!(
                            "INVOIC02 item '{}' E1EDP04 tax percent sum overflow",
                            it.posex
                        ))
                    })?;
                let rate = pct_sum
                    .checked_div(Decimal::from(100))
                    .ok_or_else(|| {
                        WireError::IdocParse(format!(
                            "INVOIC02 item '{}' tax percent division overflow",
                            it.posex
                        ))
                    })?
                    .normalize();
                (it.taxes[0].mwskz.clone(), rate)
            } else if !line_tax_amt.is_zero() {
                has_line_tax = true;
                let rate = if line_total.is_zero() {
                    Decimal::ZERO
                } else {
                    line_tax_amt
                        .checked_div(line_total)
                        .ok_or_else(|| {
                            WireError::IdocParse(format!(
                                "INVOIC02 item '{}' tax rate division overflow ({line_tax_amt} / {line_total})",
                                it.posex
                            ))
                        })?
                        .round_dp(6)
                };
                ("S".to_string(), rate)
            } else {
                ("Z".to_string(), Decimal::ZERO)
            };

            let wh_rate = if !line_wh_amt.is_zero() && !line_total.is_zero() {
                line_wh_amt
                    .checked_div(line_total)
                    .ok_or_else(|| {
                        WireError::IdocParse(format!(
                            "INVOIC02 item '{}' withholding rate division overflow ({line_wh_amt} / {line_total})",
                            it.posex
                        ))
                    })?
                    .round_dp(6)
            } else {
                Decimal::ZERO
            };

            line_tax_sum = line_tax_sum.checked_add(line_tax_amt).ok_or_else(|| {
                WireError::IdocParse("INVOIC02 line tax sum overflow".into())
            })?;
            line_wh_sum = line_wh_sum.checked_add(line_wh_amt).ok_or_else(|| {
                WireError::IdocParse("INVOIC02 line withholding sum overflow".into())
            })?;

            lines.push(TaxInvoiceLine {
                line_no,
                part_id: PartId::new(obj.idtnr.clone()),
                description: obj.ktext.clone(),
                quantity: it.menge,
                unit,
                unit_price,
                line_total,
                commodity_code: None,
                tax_category: tax_cat,
                tax_rate,
                tax_amount: line_tax_amt,
                withholding_rate: wh_rate,
                withholding_amount: line_wh_amt,
            });
        }

        if let Some(s10) = self.totals.iter().find(|t| t.sumid == "010") {
            let declared_sub = s10
                .summe
                .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
            let diff = declared_sub
                .checked_sub(subtotal)
                .ok_or_else(|| WireError::IdocParse("INVOIC02 subtotal comparison overflow".into()))?;
            if diff.abs() > recon_tol {
                return Err(WireError::IdocParse(format!(
                    "INVOIC02 E1EDS01(010) net subtotal ({declared_sub}) does not match summed line totals ({subtotal})"
                )));
            }
        }

        if !is_credit_note {
            for t in &self.taxes {
                if t.mwsbt < Decimal::ZERO {
                    return Err(WireError::IdocParse(format!(
                        "INVOIC02 header E1EDK04 tax amount cannot be negative on standard invoice, got {}",
                        t.mwsbt
                    )));
                }
                if t.msatz < Decimal::ZERO {
                    return Err(WireError::IdocParse(format!(
                        "INVOIC02 header E1EDK04 tax rate cannot be negative on standard invoice, got {}",
                        t.msatz
                    )));
                }
            }
        }

        let header_tax_total = self
            .taxes
            .iter()
            .try_fold(Decimal::ZERO, |acc, t| acc.checked_add(t.mwsbt))
            .ok_or_else(|| WireError::IdocParse("INVOIC02 header tax sum overflow".into()))?
            .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
        let raw_summary_tax = self.totals.iter().find(|t| t.sumid == "005").map(|t| t.summe);
        let mut summary_wh: Option<Decimal> = None;
        for t in self.totals.iter().filter(|t| t.sumid == "012") {
            if !is_credit_note && t.summe < Decimal::ZERO {
                return Err(WireError::IdocParse(format!(
                    "INVOIC02 E1EDS01(012) withholding total cannot be negative on standard invoice, got {}",
                    t.summe
                )));
            }
            summary_wh = Some(
                summary_wh
                    .unwrap_or(Decimal::ZERO)
                    .checked_add(t.summe)
                    .ok_or_else(|| {
                        WireError::IdocParse("INVOIC02 E1EDS01(012) withholding sum overflow".into())
                    })?,
            );
        }
        let summary_wh =
            summary_wh.map(|v| v.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven));

        if !is_credit_note
            && let Some(st) = raw_summary_tax
            && st < Decimal::ZERO
        {
            return Err(WireError::IdocParse(format!(
                "INVOIC02 E1EDS01(005) tax total cannot be negative on standard invoice, got {st}"
            )));
        }
        let summary_tax = raw_summary_tax
            .map(|v| v.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven));

        let has_header_tax = !self.taxes.is_empty();
        if has_line_tax && has_header_tax {
            let diff = header_tax_total
                .checked_sub(line_tax_sum)
                .ok_or_else(|| {
                    WireError::IdocParse("INVOIC02 header/line tax comparison overflow".into())
                })?;
            if diff.abs() > recon_tol {
                return Err(WireError::IdocParse(format!(
                    "INVOIC02 header E1EDK04 tax total ({header_tax_total}) does not match summed line taxes ({line_tax_sum})"
                )));
            }
        }
        if let Some(st) = summary_tax {
            if has_line_tax {
                let diff = st.checked_sub(line_tax_sum).ok_or_else(|| {
                    WireError::IdocParse("INVOIC02 summary/line tax comparison overflow".into())
                })?;
                if diff.abs() > recon_tol {
                    return Err(WireError::IdocParse(format!(
                        "INVOIC02 E1EDS01(005) tax total ({st}) does not match summed line taxes ({line_tax_sum})"
                    )));
                }
            }
            if has_header_tax {
                let diff = st.checked_sub(header_tax_total).ok_or_else(|| {
                    WireError::IdocParse("INVOIC02 summary/header tax comparison overflow".into())
                })?;
                if diff.abs() > recon_tol {
                    return Err(WireError::IdocParse(format!(
                        "INVOIC02 E1EDS01(005) tax total ({st}) does not match header E1EDK04 tax total ({header_tax_total})"
                    )));
                }
            }
        }

        let tax_total = if let Some(st) = summary_tax {
            st
        } else if has_header_tax {
            header_tax_total
        } else {
            line_tax_sum
        };
        if !is_credit_note && tax_total < Decimal::ZERO {
            return Err(WireError::IdocParse(format!(
                "INVOIC02 tax total cannot be negative on standard invoice, got {tax_total}"
            )));
        }
        if has_line_tax && tax_total != line_tax_sum {
            let delta = tax_total.checked_sub(line_tax_sum).ok_or_else(|| {
                WireError::IdocParse("INVOIC02 line tax rounding adjustment overflow".into())
            })?;
            apply_line_tax_rounding_delta(&mut lines, delta, is_credit_note)?;
        }

        if let Some(sw) = summary_wh
            && has_line_wh
        {
            let diff = sw.checked_sub(line_wh_sum).ok_or_else(|| {
                WireError::IdocParse("INVOIC02 summary/line withholding comparison overflow".into())
            })?;
            if diff.abs() > recon_tol {
                return Err(WireError::IdocParse(format!(
                    "INVOIC02 E1EDS01(012) withholding total ({sw}) does not match summed line withholdings ({line_wh_sum})"
                )));
            }
        }
        let withholding_total = summary_wh.unwrap_or(line_wh_sum);
        if !is_credit_note && withholding_total < Decimal::ZERO {
            return Err(WireError::IdocParse(format!(
                "INVOIC02 withholding total cannot be negative on standard invoice, got {withholding_total}"
            )));
        }
        if has_line_wh && withholding_total != line_wh_sum {
            let delta = withholding_total.checked_sub(line_wh_sum).ok_or_else(|| {
                WireError::IdocParse("INVOIC02 line withholding rounding adjustment overflow".into())
            })?;
            apply_line_wh_rounding_delta(&mut lines, delta, is_credit_note)?;
        }

        // If withholding existed only at summary level (E1EDS01(012)), allocate across lines.
        if !has_line_wh && !withholding_total.is_zero() && !lines.is_empty() {
            if subtotal.is_zero() {
                if lines.len() == 1 {
                    lines[0].withholding_rate = Decimal::ZERO;
                    lines[0].withholding_amount = withholding_total;
                } else {
                    return Err(WireError::IdocParse(
                        "INVOIC02 summary-only E1EDS01(012) withholding cannot be allocated across multiple lines when subtotal is zero; provide line-level E1EDP26(005)".into(),
                    ));
                }
            } else {
                let eff_wh_rate = withholding_total
                    .checked_div(subtotal)
                    .ok_or_else(|| {
                        WireError::IdocParse(format!(
                            "INVOIC02 summary withholding rate division overflow ({withholding_total} / {subtotal})"
                        ))
                    })?
                    .round_dp(6);
                let mut rem = withholding_total;
                let mut cum_base = Decimal::ZERO;
                let mut prev_cum_wh = Decimal::ZERO;
                let last_idx = lines.len() - 1;
                for (i, l) in lines.iter_mut().enumerate() {
                    l.withholding_rate = eff_wh_rate;
                    if i == last_idx {
                        l.withholding_amount = rem;
                    } else {
                        cum_base = cum_base.checked_add(l.line_total).ok_or_else(|| {
                            WireError::IdocParse(
                                "INVOIC02 summary withholding base accumulation overflow".into(),
                            )
                        })?;
                        let cum_wh_raw = match cum_base.checked_mul(withholding_total) {
                            Some(prod) => prod.checked_div(subtotal),
                            None => cum_base
                                .checked_div(subtotal)
                                .and_then(|ratio| ratio.checked_mul(withholding_total)),
                        }
                        .ok_or_else(|| {
                            WireError::IdocParse(
                                "INVOIC02 summary withholding allocation overflow".into(),
                            )
                        })?;
                        let next_cum_wh = cum_wh_raw
                            .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
                        let alloc = next_cum_wh.checked_sub(prev_cum_wh).ok_or_else(|| {
                            WireError::IdocParse(
                                "INVOIC02 summary withholding allocation overflow".into(),
                            )
                        })?;
                        prev_cum_wh = next_cum_wh;
                        l.withholding_amount = alloc;
                        rem = rem.checked_sub(alloc).ok_or_else(|| {
                            WireError::IdocParse(
                                "INVOIC02 summary withholding remainder overflow".into(),
                            )
                        })?;
                    }
                }
            }
        }

        // If tax existed only at header/summary level, allocate across lines.
        if !has_line_tax && !tax_total.is_zero() && !lines.is_empty() {
            let hdr_cat = self
                .taxes
                .first()
                .map(|t| t.mwskz.clone())
                .unwrap_or_else(|| "S".to_string());
            if subtotal.is_zero() {
                if lines.len() == 1 {
                    let hdr_rate = if !self.taxes.is_empty() {
                        let pct_sum = self
                            .taxes
                            .iter()
                            .try_fold(Decimal::ZERO, |acc, t| acc.checked_add(t.msatz))
                            .ok_or_else(|| {
                                WireError::IdocParse(
                                    "INVOIC02 header E1EDK04 tax percent sum overflow".into(),
                                )
                            })?;
                        pct_sum
                            .checked_div(Decimal::from(100))
                            .ok_or_else(|| {
                                WireError::IdocParse(
                                    "INVOIC02 header tax percent division overflow".into(),
                                )
                            })?
                            .normalize()
                    } else {
                        Decimal::ZERO
                    };
                    lines[0].tax_category = hdr_cat;
                    lines[0].tax_rate = hdr_rate;
                    lines[0].tax_amount = tax_total;
                } else {
                    return Err(WireError::IdocParse(
                        "INVOIC02 header/summary-only tax cannot be allocated across multiple lines when subtotal is zero; provide line-level E1EDP04".into(),
                    ));
                }
            } else {
                let effective_rate = tax_total
                    .checked_div(subtotal)
                    .ok_or_else(|| {
                        WireError::IdocParse(format!(
                            "INVOIC02 header tax rate division overflow ({tax_total} / {subtotal})"
                        ))
                    })?
                    .round_dp(6);
                let uniform_pct_rate = if !self.taxes.is_empty() {
                    let pct_sum = self
                        .taxes
                        .iter()
                        .try_fold(Decimal::ZERO, |acc, t| acc.checked_add(t.msatz))
                        .ok_or_else(|| {
                            WireError::IdocParse(
                                "INVOIC02 header E1EDK04 tax percent sum overflow".into(),
                            )
                        })?;
                    let pct_rate = pct_sum
                        .checked_div(Decimal::from(100))
                        .ok_or_else(|| {
                            WireError::IdocParse(
                                "INVOIC02 header tax percent division overflow".into(),
                            )
                        })?
                        .normalize();
                    let matches_uniform_base = subtotal
                        .checked_mul(pct_rate)
                        .and_then(|expected| expected.checked_sub(tax_total))
                        .is_some_and(|diff| diff.abs() <= Decimal::new(1, dp));
                    matches_uniform_base.then_some(pct_rate)
                } else {
                    None
                };
                let hdr_rate = uniform_pct_rate.unwrap_or(effective_rate);
                let mut rem = tax_total;
                let mut cum_base = Decimal::ZERO;
                let mut prev_cum_tax = Decimal::ZERO;
                let last_idx = lines.len() - 1;
                for (i, l) in lines.iter_mut().enumerate() {
                    l.tax_category = hdr_cat.clone();
                    l.tax_rate = hdr_rate;
                    if i == last_idx {
                        l.tax_amount = rem;
                    } else {
                        cum_base = cum_base.checked_add(l.line_total).ok_or_else(|| {
                            WireError::IdocParse(
                                "INVOIC02 header tax base accumulation overflow".into(),
                            )
                        })?;
                        let cum_tax_raw = match cum_base.checked_mul(tax_total) {
                            Some(prod) => prod.checked_div(subtotal),
                            None => cum_base
                                .checked_div(subtotal)
                                .and_then(|ratio| ratio.checked_mul(tax_total)),
                        }
                        .ok_or_else(|| {
                            WireError::IdocParse("INVOIC02 header tax allocation overflow".into())
                        })?;
                        let next_cum_tax = cum_tax_raw
                            .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
                        let alloc = next_cum_tax.checked_sub(prev_cum_tax).ok_or_else(|| {
                            WireError::IdocParse("INVOIC02 header tax allocation overflow".into())
                        })?;
                        prev_cum_tax = next_cum_tax;
                        l.tax_amount = alloc;
                        rem = rem.checked_sub(alloc).ok_or_else(|| {
                            WireError::IdocParse("INVOIC02 header tax remainder overflow".into())
                        })?;
                    }
                }
            }
        }

        let computed_grand = subtotal
            .checked_add(tax_total)
            .and_then(|v| v.checked_sub(withholding_total))
            .ok_or_else(|| WireError::IdocParse("INVOIC02 grand total overflow".into()))?
            .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
        let grand_total = if let Some(s11) = self.totals.iter().find(|t| t.sumid == "011") {
            let declared = s11
                .summe
                .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
            if declared != computed_grand {
                return Err(WireError::IdocParse(format!(
                    "INVOIC02 E1EDS01(011) grand total ({declared}) does not match computed ({computed_grand})"
                )));
            }
            declared
        } else {
            computed_grand
        };
        if !is_credit_note && grand_total < Decimal::ZERO {
            return Err(WireError::IdocParse(format!(
                "INVOIC02 grand total cannot be negative on standard invoice, got {grand_total}"
            )));
        }

        let invoice_date = self
            .dates
            .iter()
            .find(|d| d.iddat == "012")
            .map(|d| d.datum)
            .unwrap_or(self.control.credat);
        let due_date = match self.dates.iter().find(|d| d.iddat == "015").map(|d| d.datum) {
            Some(d) => d,
            None => invoice_date
                .checked_add_days(Days::new(30))
                .ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "INVOIC02 due_date overflow adding 30 days to {invoice_date}"
                    ))
                })?,
        };

        let issue_datetime = Utc.from_utc_datetime(
            &invoice_date.and_time(NaiveTime::from_hms_opt(0, 0, 0).expect("valid midnight")),
        );
        let kind = invoice_kind;

        let fx_rate_to_functional = match self.header.wkurs {
            Some(w) if w <= Decimal::ZERO => {
                return Err(WireError::IdocParse(format!(
                    "INVOIC02 WKURS FX rate must be strictly positive, got {w}"
                )));
            }
            Some(w) => w,
            None => Decimal::ONE,
        };

        Ok(TaxInvoice {
            invoice_id: self.header.belnr.clone(),
            company,
            series,
            folio,
            kind,
            issue_datetime,
            due_date,
            currency: self.header.curcy,
            fx_rate_to_functional,
            seller,
            buyer,
            payment_terms: if self.header.zterm.is_empty() {
                "NET30".to_string()
            } else {
                self.header.zterm.clone()
            },
            payment_method: "IDOC_INVOIC02".to_string(),
            payment_form: "30".to_string(),
            buyer_reference: reference_po.clone(),
            export_code: None,
            lines,
            subtotal,
            tax_total,
            withholding_total,
            grand_total,
            reference_po,
            reference_so,
            wbs_id,
            partner_company: None,
        })
    }

    pub fn to_xml(&self) -> WireResult<String> {
        SapIdoc::Invoic02(self.clone()).to_xml()
    }

    pub fn to_flat(&self) -> WireResult<String> {
        SapIdoc::Invoic02(self.clone()).to_flat()
    }

    pub fn parse_xml(xml: &str) -> WireResult<Self> {
        match SapIdoc::parse_xml(xml)? {
            SapIdoc::Invoic02(d) => Ok(d),
            other => Err(WireError::IdocParse(format!(
                "expected INVOIC02, got {}",
                other.control().idoctyp
            ))),
        }
    }

    pub fn parse_flat(flat: &str) -> WireResult<Self> {
        match SapIdoc::parse_flat(flat)? {
            SapIdoc::Invoic02(d) => Ok(d),
            other => Err(WireError::IdocParse(format!(
                "expected INVOIC02, got {}",
                other.control().idoctyp
            ))),
        }
    }

    fn to_raw_segments(&self) -> Vec<RawSegment> {
        let mut out = Vec::new();
        out.push(emit_e1edk01(&self.header));
        for r in &self.refs {
            out.push(emit_e1edk02(r));
        }
        for d in &self.dates {
            out.push(emit_e1edk03(d));
        }
        for t in &self.taxes {
            out.push(emit_e1edk04("E1EDK04", t));
        }
        for p in &self.partners {
            out.push(emit_e1edka1(p));
        }
        for it in &self.items {
            out.push(emit_e1edp01(it));
        }
        for tot in &self.totals {
            let mut s = RawSegment::new("E1EDS01");
            s.push("SUMID", &tot.sumid);
            s.push("SUMME", tot.summe.normalize().to_string());
            if let Some(ref u) = tot.sunit {
                s.push("SUNIT", u);
            }
            out.push(s);
        }
        out
    }

    fn from_raw(control: EdiDc40, data_segs: Vec<RawSegment>) -> WireResult<Self> {
        let mut header: Option<E1Edk01> = None;
        let mut refs = Vec::new();
        let mut dates = Vec::new();
        let mut taxes = Vec::new();
        let mut partners = Vec::new();
        let mut items = Vec::new();
        let mut totals = Vec::new();

        for seg in &data_segs {
            match seg.name.as_str() {
                "E1EDK01" => {
                    if header.is_some() {
                        return Err(WireError::IdocParse(
                            "INVOIC02 IDoc contains duplicate E1EDK01 header segment".into(),
                        ));
                    }
                    reject_unexpected_children(seg)?;
                    header = Some(parse_e1edk01(seg, "")?);
                }
                "E1EDK02" => {
                    reject_unexpected_children(seg)?;
                    refs.push(parse_e1edk02(seg)?);
                }
                "E1EDK03" => {
                    reject_unexpected_children(seg)?;
                    dates.push(parse_e1edk03(seg)?);
                }
                "E1EDK04" => {
                    reject_unexpected_children(seg)?;
                    taxes.push(parse_e1edk04(seg)?);
                }
                "E1EDK05" | "E1EDP05" => {
                    reject_nonzero_idoc_condition(seg)?;
                    reject_unexpected_children(seg)?;
                }
                "E1EDKA1" => {
                    reject_unexpected_children(seg)?;
                    partners.push(parse_e1edka1(seg)?);
                }
                "E1EDP01" => items.push(parse_e1edp01(seg)?),
                "E1EDS01" => {
                    reject_unexpected_children(seg)?;
                    totals.push(E1Eds01 {
                        sumid: seg.req("SUMID")?.to_string(),
                        summe: parse_dec_opt(seg.get("SUMME"))?,
                        sunit: seg.get("SUNIT").map(ToOwned::to_owned),
                    });
                }
                _ => reject_smuggled_idoc_descendants(seg)?,
            }
        }

        let header = header.ok_or_else(|| {
            WireError::IdocParse("INVOIC02 IDoc missing mandatory E1EDK01 header".into())
        })?;
        Ok(Self {
            control,
            header,
            refs,
            dates,
            taxes,
            partners,
            items,
            totals,
        })
    }
}

// ============================================================================
// Raw Segment Tree + Dual Codec (SAP IDoc XML via quick-xml & Pipe Flat-File)
// ============================================================================

#[derive(Debug, Clone)]
struct RawSegment {
    name: String,
    fields: Vec<(String, String)>,
    children: Vec<RawSegment>,
}

impl Drop for RawSegment {
    fn drop(&mut self) {
        let mut stack = std::mem::take(&mut self.children);
        while let Some(mut seg) = stack.pop() {
            stack.append(&mut seg.children);
        }
    }
}

const MAX_IDOC_XML_SEGMENT_DEPTH: usize = 16;
const MAX_IDOC_XML_TAG_DEPTH: usize = 64;
const MAX_IDOC_SEGMENTS: usize = 50_000;

impl RawSegment {
    fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            fields: Vec::new(),
            children: Vec::new(),
        }
    }

    fn push(&mut self, key: impl Into<String>, val: impl Into<String>) {
        self.fields.push((key.into(), val.into()));
    }

    fn push_unique(&mut self, key: impl Into<String>, val: impl Into<String>) -> WireResult<()> {
        let key = key.into();
        if self.fields.iter().any(|(k, _)| k.eq_ignore_ascii_case(&key)) {
            return Err(WireError::IdocParse(format!(
                "IDoc segment '{}' contains duplicate field '{}'",
                self.name, key
            )));
        }
        self.fields.push((key, val.into()));
        Ok(())
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    fn req(&self, key: &str) -> WireResult<&str> {
        self.get(key)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                WireError::IdocParse(format!(
                    "IDoc segment '{}' missing required field '{}'",
                    self.name, key
                ))
            })
    }
}

fn is_known_segment_tag(tag: &str) -> bool {
    matches!(
        tag,
        "EDI_DC40"
            | "E1MARAM"
            | "E1MAKTM"
            | "E1MARCM"
            | "E1STZUM"
            | "E1MASTM"
            | "E1STKOM"
            | "E1STPOM"
            | "E1EDK01"
            | "E1EDK02"
            | "E1EDK03"
            | "E1EDK04"
            | "E1EDK05"
            | "E1EDKA1"
            | "E1EDP01"
            | "E1EDP04"
            | "E1EDP05"
            | "E1EDP19"
            | "E1EDP20"
            | "E1EDP26"
            | "E1EDS01"
    )
}

fn flat_parent_of(seg_name: &str) -> Option<&'static str> {
    match seg_name {
        "E1MAKTM" | "E1MARCM" => Some("E1MARAM"),
        "E1MASTM" | "E1STKOM" | "E1STPOM" => Some("E1STZUM"),
        "E1EDP04" | "E1EDP05" | "E1EDP19" | "E1EDP20" | "E1EDP26" => Some("E1EDP01"),
        _ => None,
    }
}

fn parse_idoc_xml_tree(xml: &str) -> WireResult<(RawSegment, Vec<RawSegment>)> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    reader.config_mut().check_end_names = true;

    let mut tag_stack: Vec<String> = Vec::new();
    let mut seg_stack: Vec<RawSegment> = Vec::new();
    let mut top_segments: Vec<RawSegment> = Vec::new();
    let mut current_field: Option<(String, String)> = None;
    let mut in_idoc = false;
    let mut seen_idoc = false;
    let mut total_segments: usize = 0;
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf)? {
            Event::Start(e) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if let Some((ref open_field, _)) = current_field {
                    return Err(WireError::IdocParse(format!(
                        "unexpected nested tag '<{tag}>' inside IDoc field element '<{open_field}>'"
                    )));
                }
                if tag_stack.len() >= MAX_IDOC_XML_TAG_DEPTH {
                    return Err(WireError::IdocParse(format!(
                        "IDoc XML element nesting depth exceeds maximum of {MAX_IDOC_XML_TAG_DEPTH}"
                    )));
                }
                tag_stack.push(tag.clone());
                let has_seg_attr = e.attributes().flatten().any(|a| {
                    a.key.as_ref().eq_ignore_ascii_case(b"SEGMENT") && a.value.as_ref() == b"1"
                });
                if tag == "IDOC" {
                    if in_idoc {
                        return Err(WireError::IdocParse(
                            "unexpected nested <IDOC> element inside <IDOC>".into(),
                        ));
                    }
                    if seen_idoc {
                        return Err(WireError::IdocParse(
                            "IDoc XML contains multiple <IDOC> blocks; only a single <IDOC> per document is supported"
                                .into(),
                        ));
                    }
                    in_idoc = true;
                    seen_idoc = true;
                } else if in_idoc && (has_seg_attr || is_known_segment_tag(&tag)) {
                    if seg_stack.len() >= MAX_IDOC_XML_SEGMENT_DEPTH {
                        return Err(WireError::IdocParse(format!(
                            "IDoc XML segment nesting depth exceeds maximum of {MAX_IDOC_XML_SEGMENT_DEPTH}"
                        )));
                    }
                    total_segments += 1;
                    if total_segments > MAX_IDOC_SEGMENTS {
                        return Err(WireError::IdocParse(format!(
                            "IDoc XML segment count exceeds maximum of {MAX_IDOC_SEGMENTS}"
                        )));
                    }
                    seg_stack.push(RawSegment::new(tag));
                } else if !seg_stack.is_empty() {
                    current_field = Some((tag, String::new()));
                }
            }
            Event::Empty(e) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if let Some((ref open_field, _)) = current_field {
                    return Err(WireError::IdocParse(format!(
                        "unexpected nested empty tag '<{tag}/>' inside IDoc field element '<{open_field}>'"
                    )));
                }
                let has_seg_attr = e.attributes().flatten().any(|a| {
                    a.key.as_ref().eq_ignore_ascii_case(b"SEGMENT") && a.value.as_ref() == b"1"
                });
                if tag == "IDOC" {
                    if in_idoc {
                        return Err(WireError::IdocParse(
                            "unexpected nested empty <IDOC/> element inside <IDOC>".into(),
                        ));
                    }
                    if seen_idoc {
                        return Err(WireError::IdocParse(
                            "IDoc XML contains multiple <IDOC> blocks; only a single <IDOC> per document is supported"
                                .into(),
                        ));
                    }
                    seen_idoc = true;
                } else if in_idoc && (has_seg_attr || is_known_segment_tag(&tag)) {
                    total_segments += 1;
                    if total_segments > MAX_IDOC_SEGMENTS {
                        return Err(WireError::IdocParse(format!(
                            "IDoc XML segment count exceeds maximum of {MAX_IDOC_SEGMENTS}"
                        )));
                    }
                    let empty_seg = RawSegment::new(tag);
                    if let Some(parent) = seg_stack.last_mut() {
                        parent.children.push(empty_seg);
                    } else {
                        top_segments.push(empty_seg);
                    }
                } else if let Some(top) = seg_stack.last_mut() {
                    top.push_unique(tag, String::new())?;
                }
            }
            Event::Text(t) => {
                if let Some((_, ref mut acc)) = current_field {
                    let text = t.unescape()?;
                    acc.push_str(&text);
                }
            }
            Event::CData(c) => {
                if let Some((_, ref mut acc)) = current_field {
                    acc.push_str(&String::from_utf8_lossy(c.as_ref()));
                }
            }
            Event::End(e) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).to_string();
                match tag_stack.pop() {
                    Some(open) if open == tag => {}
                    Some(open) => {
                        return Err(WireError::IdocParse(format!(
                            "mismatched closing tag '</{tag}>' (expected '</{open}>')"
                        )));
                    }
                    None => {
                        return Err(WireError::IdocParse(format!(
                            "unexpected closing tag '</{tag}>' with no matching open tag"
                        )));
                    }
                }
                if current_field.as_ref().is_some_and(|(f, _)| f == &tag) {
                    if let (Some((field, val)), Some(top)) =
                        (current_field.take(), seg_stack.last_mut())
                    {
                        top.push_unique(field, val.trim().to_string())?;
                    }
                } else if seg_stack.last().is_some_and(|s| s.name == tag) {
                    let finished = seg_stack.pop().expect("checked non-empty");
                    if let Some(parent) = seg_stack.last_mut() {
                        parent.children.push(finished);
                    } else {
                        top_segments.push(finished);
                    }
                } else if tag == "IDOC" {
                    in_idoc = false;
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }

    if current_field.is_some() || !seg_stack.is_empty() || in_idoc || !tag_stack.is_empty() {
        return Err(WireError::IdocParse(format!(
            "truncated or unclosed IDoc XML document (unclosed tags: {tag_stack:?})"
        )));
    }

    let mut control: Option<RawSegment> = None;
    let mut data = Vec::new();
    for seg in top_segments {
        if seg.name == "EDI_DC40" {
            if control.is_some() {
                return Err(WireError::IdocParse(
                    "IDoc XML contains duplicate EDI_DC40 control record".into(),
                ));
            }
            control = Some(seg);
        } else {
            data.push(seg);
        }
    }

    let control = control
        .ok_or_else(|| WireError::IdocParse("IDoc XML missing EDI_DC40 control record".into()))?;
    Ok((control, data))
}

fn write_idoc_xml_tree(
    root_tag: &str,
    control: &RawSegment,
    data_segs: &[RawSegment],
) -> WireResult<String> {
    let mut writer = Writer::new_with_indent(Cursor::new(Vec::new()), b' ', 2);
    writer.write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))?;

    writer.write_event(Event::Start(BytesStart::new(root_tag)))?;
    let mut idoc_start = BytesStart::new("IDOC");
    idoc_start.push_attribute(("BEGIN", "1"));
    writer.write_event(Event::Start(idoc_start))?;

    write_xml_segment(&mut writer, control)?;
    for seg in data_segs {
        write_xml_segment(&mut writer, seg)?;
    }

    writer.write_event(Event::End(BytesEnd::new("IDOC")))?;
    writer.write_event(Event::End(BytesEnd::new(root_tag)))?;

    let bytes = writer.into_inner().into_inner();
    String::from_utf8(bytes)
        .map_err(|e| WireError::IdocSerialize(format!("UTF-8 error in IDoc XML: {e}")))
}

fn write_xml_segment(writer: &mut Writer<Cursor<Vec<u8>>>, seg: &RawSegment) -> WireResult<()> {
    let mut start = BytesStart::new(seg.name.as_str());
    start.push_attribute(("SEGMENT", "1"));
    writer.write_event(Event::Start(start))?;

    for (k, v) in &seg.fields {
        writer.write_event(Event::Start(BytesStart::new(k.as_str())))?;
        if !v.is_empty() {
            writer.write_event(Event::Text(BytesText::new(v)))?;
        }
        writer.write_event(Event::End(BytesEnd::new(k.as_str())))?;
    }
    for ch in &seg.children {
        write_xml_segment(writer, ch)?;
    }

    writer.write_event(Event::End(BytesEnd::new(seg.name.as_str())))?;
    Ok(())
}

fn write_idoc_flat_tree(control: &RawSegment, data_segs: &[RawSegment]) -> String {
    let mut lines = Vec::new();
    emit_flat_segment(control, &mut lines);
    for seg in data_segs {
        emit_flat_segment(seg, &mut lines);
    }
    lines.join("\n") + "\n"
}

fn emit_flat_segment(seg: &RawSegment, out: &mut Vec<String>) {
    let mut line = seg.name.clone();
    for (k, v) in &seg.fields {
        line.push('|');
        line.push_str(k);
        line.push('=');
        line.push_str(&escape_flat(v));
    }
    out.push(line);
    for ch in &seg.children {
        emit_flat_segment(ch, out);
    }
}

fn parse_idoc_flat_tree(flat: &str) -> WireResult<(RawSegment, Vec<RawSegment>)> {
    let mut control: Option<RawSegment> = None;
    let mut data: Vec<RawSegment> = Vec::new();
    let mut total_segments: usize = 0;

    for (line_idx, raw_line) in flat.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        total_segments += 1;
        if total_segments > MAX_IDOC_SEGMENTS {
            return Err(WireError::IdocParse(format!(
                "IDoc flat-file segment count exceeds maximum of {MAX_IDOC_SEGMENTS}"
            )));
        }
        let tokens = split_flat_escaped(line);
        let seg_name = tokens
            .first()
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                WireError::IdocParse(format!("line {}: empty IDoc segment name", line_idx + 1))
            })?;
        let mut seg = RawSegment::new(seg_name.clone());
        for kv in tokens.iter().skip(1) {
            if let Some((k, v)) = kv.split_once('=') {
                let key = k.trim().to_ascii_uppercase();
                if key.is_empty() {
                    return Err(WireError::IdocParse(format!(
                        "line {}: empty field name in flat-file segment '{}'",
                        line_idx + 1,
                        seg.name
                    )));
                }
                seg.push_unique(key, unescape_flat(v))?;
            } else if !kv.trim().is_empty() {
                return Err(WireError::IdocParse(format!(
                    "line {}: malformed flat-file field '{kv}' (expected KEY=VALUE)",
                    line_idx + 1
                )));
            }
        }

        if seg.name == "EDI_DC40" {
            if control.is_some() {
                return Err(WireError::IdocParse(
                    "multiple EDI_DC40 control records in single flat-file IDoc".into(),
                ));
            }
            control = Some(seg);
        } else if let Some(parent_tag) = flat_parent_of(&seg.name) {
            let parent = data
                .iter_mut()
                .rev()
                .find(|s| s.name == parent_tag)
                .ok_or_else(|| {
                    WireError::IdocParse(format!(
                        "line {}: child segment '{}' encountered before parent '{}'",
                        line_idx + 1,
                        seg.name,
                        parent_tag
                    ))
                })?;
            parent.children.push(seg);
        } else {
            data.push(seg);
        }
    }

    let control = control.ok_or_else(|| {
        WireError::IdocParse("IDoc flat-file missing EDI_DC40 control record".into())
    })?;
    Ok((control, data))
}

fn escape_flat(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\|"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

fn unescape_flat(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('|') => out.push('|'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn split_flat_escaped(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut escaped = false;
    for ch in line.chars() {
        if escaped {
            cur.push('\\');
            cur.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '|' {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    if escaped {
        cur.push('\\');
    }
    out.push(cur);
    out
}

// ============================================================================
// Segment Emitters & Parsers (Shared between ORDERS05 and INVOIC02)
// ============================================================================

fn emit_e1edk01(h: &E1Edk01) -> RawSegment {
    let mut s = RawSegment::new("E1EDK01");
    s.push("ACTION", &h.action);
    s.push("CURCY", h.curcy.as_str());
    if let Some(w) = h.wkurs {
        s.push("WKURS", w.normalize().to_string());
    }
    s.push("ZTERM", &h.zterm);
    s.push("BELNR", &h.belnr);
    s.push("BSART", &h.bsart);
    if let Some(ref v) = h.recipnt_no {
        s.push("RECIPNT_NO", v);
    }
    if let Some(ref v) = h.empst {
        s.push("EMPST", v);
    }
    if let Some(ref v) = h.kundeuinr {
        s.push("KUNDEUINR", v);
    }
    if let Some(ref v) = h.eigenuinr {
        s.push("EIGENUINR", v);
    }
    s
}

fn parse_e1edk01(seg: &RawSegment, default_bsart: &str) -> WireResult<E1Edk01> {
    let wkurs = match seg.get("WKURS").and_then(non_empty) {
        Some(raw) => {
            let val: Decimal = raw.parse()?;
            if val <= Decimal::ZERO {
                return Err(WireError::IdocParse(format!(
                    "E1EDK01 WKURS FX rate must be strictly positive, got {val}"
                )));
            }
            Some(val)
        }
        None => None,
    };
    Ok(E1Edk01 {
        action: seg.get("ACTION").unwrap_or("000").to_string(),
        curcy: Currency::new(seg.get("CURCY").unwrap_or("USD"))?,
        wkurs,
        zterm: seg.get("ZTERM").unwrap_or("").to_string(),
        belnr: seg.req("BELNR")?.to_string(),
        bsart: seg.get("BSART").unwrap_or(default_bsart).to_string(),
        recipnt_no: seg.get("RECIPNT_NO").and_then(non_empty),
        empst: seg.get("EMPST").and_then(non_empty),
        kundeuinr: seg.get("KUNDEUINR").and_then(non_empty),
        eigenuinr: seg.get("EIGENUINR").and_then(non_empty),
    })
}

fn emit_e1edk02(r: &E1Edk02) -> RawSegment {
    let mut s = RawSegment::new("E1EDK02");
    s.push("QUALF", &r.qualf);
    s.push("BELNR", &r.belnr);
    if let Some(d) = r.datum {
        s.push("DATUM", d.format("%Y%m%d").to_string());
    }
    s
}

fn parse_e1edk02(seg: &RawSegment) -> WireResult<E1Edk02> {
    Ok(E1Edk02 {
        qualf: seg.req("QUALF")?.to_string(),
        belnr: seg.req("BELNR")?.to_string(),
        datum: parse_opt_sap_date(seg.get("DATUM"))?,
    })
}

fn emit_e1edk03(d: &E1Edk03) -> RawSegment {
    let mut s = RawSegment::new("E1EDK03");
    s.push("IDDAT", &d.iddat);
    s.push("DATUM", d.datum.format("%Y%m%d").to_string());
    if let Some(ref t) = d.uzeit {
        s.push("UZEIT", t);
    }
    s
}

fn parse_e1edk03(seg: &RawSegment) -> WireResult<E1Edk03> {
    Ok(E1Edk03 {
        iddat: seg.req("IDDAT")?.to_string(),
        datum: parse_sap_date(seg.req("DATUM")?)?,
        uzeit: seg.get("UZEIT").and_then(non_empty),
    })
}

fn emit_e1edk04(tag: &str, t: &E1Edk04) -> RawSegment {
    let mut s = RawSegment::new(tag);
    s.push("MWSKZ", &t.mwskz);
    s.push("MSATZ", t.msatz.normalize().to_string());
    s.push("MWSBT", t.mwsbt.normalize().to_string());
    if let Some(ref j) = t.txjcd {
        s.push("TXJCD", j);
    }
    s
}

fn parse_e1edk04(seg: &RawSegment) -> WireResult<E1Edk04> {
    Ok(E1Edk04 {
        mwskz: seg.get("MWSKZ").unwrap_or("S").to_string(),
        msatz: parse_dec_opt(seg.get("MSATZ"))?,
        mwsbt: parse_dec_opt(seg.get("MWSBT"))?,
        txjcd: seg.get("TXJCD").and_then(non_empty),
    })
}

fn emit_e1edka1(p: &E1Edka1) -> RawSegment {
    let mut s = RawSegment::new("E1EDKA1");
    s.push("PARVW", &p.parvw);
    s.push("PARTN", &p.partn);
    s.push("NAME1", &p.name1);
    if let Some(ref v) = p.stras {
        s.push("STRAS", v);
    }
    if let Some(ref v) = p.ort01 {
        s.push("ORT01", v);
    }
    if let Some(ref v) = p.pstlz {
        s.push("PSTLZ", v);
    }
    if let Some(ref v) = p.land1 {
        s.push("LAND1", v);
    }
    if let Some(ref v) = p.regio {
        s.push("REGIO", v);
    }
    if let Some(ref v) = p.ihrez {
        s.push("IHREZ", v);
    }
    s
}

fn parse_e1edka1(seg: &RawSegment) -> WireResult<E1Edka1> {
    Ok(E1Edka1 {
        parvw: seg.req("PARVW")?.to_string(),
        partn: seg.get("PARTN").unwrap_or("").to_string(),
        name1: seg.get("NAME1").unwrap_or("").to_string(),
        stras: seg.get("STRAS").and_then(non_empty),
        ort01: seg.get("ORT01").and_then(non_empty),
        pstlz: seg.get("PSTLZ").and_then(non_empty),
        land1: seg.get("LAND1").and_then(non_empty),
        regio: seg.get("REGIO").and_then(non_empty),
        ihrez: seg.get("IHREZ").and_then(non_empty),
    })
}

fn emit_e1edp01(it: &E1Edp01) -> RawSegment {
    let mut s = RawSegment::new("E1EDP01");
    s.push("POSEX", &it.posex);
    s.push("ACTION", &it.action);
    s.push("MENGE", it.menge.normalize().to_string());
    s.push("MENEE", &it.menee);
    s.push("VPREI", it.vprei.normalize().to_string());
    s.push("PEINH", it.peinh.normalize().to_string());
    s.push("NETWR", it.netwr.normalize().to_string());
    if let Some(ref w) = it.werks {
        s.push("WERKS", w);
    }
    if let Some(ref wbs) = it.ps_psp_pnr {
        s.push("PS_PSP_PNR", wbs);
    }
    for o in &it.object_ids {
        let mut os = RawSegment::new("E1EDP19");
        os.push("QUALF", &o.qualf);
        os.push("IDTNR", &o.idtnr);
        os.push("KTEXT", &o.ktext);
        s.children.push(os);
    }
    for sch in &it.schedules {
        let mut ss = RawSegment::new("E1EDP20");
        ss.push("WMENG", sch.wmeng.normalize().to_string());
        ss.push("EDATU", sch.edatu.format("%Y%m%d").to_string());
        s.children.push(ss);
    }
    for amt in &it.amounts {
        let mut a = RawSegment::new("E1EDP26");
        a.push("QUALF", &amt.qualf);
        a.push("BETRG", amt.betrg.normalize().to_string());
        s.children.push(a);
    }
    for t in &it.taxes {
        s.children.push(emit_e1edk04("E1EDP04", t));
    }
    s
}

fn parse_e1edp01(seg: &RawSegment) -> WireResult<E1Edp01> {
    let mut object_ids = Vec::new();
    let mut schedules = Vec::new();
    let mut amounts = Vec::new();
    let mut taxes = Vec::new();

    for ch in &seg.children {
        match ch.name.as_str() {
            "E1EDP19" => {
                reject_unexpected_children(ch)?;
                object_ids.push(E1Edp19 {
                    qualf: ch.get("QUALF").unwrap_or("001").to_string(),
                    idtnr: ch.req("IDTNR")?.to_string(),
                    ktext: ch.get("KTEXT").unwrap_or("").to_string(),
                });
            }
            "E1EDP20" => {
                reject_unexpected_children(ch)?;
                schedules.push(E1Edp20 {
                    wmeng: parse_dec_opt(ch.get("WMENG"))?,
                    edatu: parse_sap_date(ch.req("EDATU")?)?,
                });
            }
            "E1EDP26" => {
                reject_unexpected_children(ch)?;
                amounts.push(E1Edp26 {
                    qualf: ch.req("QUALF")?.to_string(),
                    betrg: parse_dec_opt(ch.get("BETRG"))?,
                });
            }
            "E1EDP04" => {
                reject_unexpected_children(ch)?;
                taxes.push(parse_e1edk04(ch)?);
            }
            "E1EDP05" => {
                reject_nonzero_idoc_condition(ch)?;
                reject_unexpected_children(ch)?;
            }
            "E1EDK05" | "E1EDS01" | "E1EDK01" | "E1EDK04" | "E1EDP01" => {
                return Err(WireError::IdocParse(format!(
                    "unexpected nested segment '{}' inside 'E1EDP01'",
                    ch.name
                )));
            }
            _ => reject_smuggled_idoc_descendants(ch)?,
        }
    }

    let posex = seg.get("POSEX").unwrap_or("1").to_string();
    let peinh = match seg.get("PEINH").and_then(non_empty) {
        Some(raw) => {
            let val: Decimal = raw.parse()?;
            if val <= Decimal::ZERO {
                return Err(WireError::IdocParse(format!(
                    "E1EDP01 item '{posex}' PEINH must be strictly positive, got {val}"
                )));
            }
            val
        }
        None => Decimal::ONE,
    };

    Ok(E1Edp01 {
        posex,
        action: seg.get("ACTION").unwrap_or("001").to_string(),
        menge: parse_dec_opt(seg.get("MENGE"))?,
        menee: seg.get("MENEE").unwrap_or("EA").to_string(),
        vprei: parse_dec_opt(seg.get("VPREI"))?,
        peinh,
        netwr: parse_dec_opt(seg.get("NETWR"))?,
        werks: seg.get("WERKS").and_then(non_empty),
        ps_psp_pnr: seg.get("PS_PSP_PNR").and_then(non_empty),
        object_ids,
        schedules,
        amounts,
        taxes,
    })
}

fn party_to_e1edka1(parvw: &str, p: &PartyTaxInfo) -> E1Edka1 {
    E1Edka1 {
        parvw: parvw.to_string(),
        partn: p.tax_id.clone(),
        name1: p.legal_name.clone(),
        stras: non_empty(&p.street),
        ort01: non_empty(&p.city),
        pstlz: non_empty(&p.postal_code),
        land1: non_empty(&p.country_iso2),
        regio: non_empty(&p.state),
        ihrez: None,
    }
}

fn e1edka1_to_party(p: &E1Edka1, fallback: &str) -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: if p.name1.is_empty() {
            fallback.to_string()
        } else {
            p.name1.clone()
        },
        tax_id: p.partn.clone(),
        country_iso2: p
            .land1
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "US".to_string()),
        postal_code: p.pstlz.clone().unwrap_or_default(),
        state: p.regio.clone().unwrap_or_default(),
        city: p.ort01.clone().unwrap_or_default(),
        street: p.stras.clone().unwrap_or_default(),
        tax_regime: None,
        email: None,
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn empty_party(name: &str) -> PartyTaxInfo {
    PartyTaxInfo {
        legal_name: name.to_string(),
        tax_id: String::new(),
        country_iso2: "US".to_string(),
        postal_code: String::new(),
        state: String::new(),
        city: String::new(),
        street: String::new(),
        tax_regime: None,
        email: None,
        electronic_address: None,
        electronic_scheme: None,
        exemption_certificate: None,
    }
}

fn parse_sap_date(raw: &str) -> WireResult<NaiveDate> {
    let s = raw.trim();
    if s.len() == 8 {
        Ok(NaiveDate::parse_from_str(s, "%Y%m%d")?)
    } else if s.len() == 10 && s.contains('-') {
        Ok(NaiveDate::parse_from_str(s, "%Y-%m-%d")?)
    } else {
        Err(WireError::IdocParse(format!(
            "invalid SAP IDoc date '{s}' (expected YYYYMMDD)"
        )))
    }
}

fn parse_opt_sap_date(raw: Option<&str>) -> WireResult<Option<NaiveDate>> {
    match raw.map(str::trim) {
        None | Some("") | Some("00000000") => Ok(None),
        Some(s) => Ok(Some(parse_sap_date(s)?)),
    }
}

fn parse_dec_opt(raw: Option<&str>) -> WireResult<Decimal> {
    parse_dec_default(raw, Decimal::ZERO)
}

fn parse_dec_default(raw: Option<&str>, default: Decimal) -> WireResult<Decimal> {
    match raw.map(str::trim) {
        None | Some("") => Ok(default),
        Some(s) => Ok(s.parse::<Decimal>()?),
    }
}

fn parse_u32_opt(raw: Option<&str>) -> WireResult<u32> {
    match raw.map(str::trim) {
        None | Some("") => Ok(0),
        Some(s) => s
            .parse::<u32>()
            .map_err(|_| WireError::IdocParse(format!("invalid integer '{s}'"))),
    }
}

fn classify_invoic02_kind(header: &E1Edk01) -> WireResult<InvoiceKind> {
    if header.action.trim() == "003" {
        return Err(WireError::IdocParse(
            "INVOIC02 E1EDK01 ACTION='003' (cancel/delete) cannot be imported as a payable invoice"
                .into(),
        ));
    }
    let bsart = header.bsart.trim().to_ascii_uppercase();
    match bsart.as_str() {
        "CRME" | "G2" | "GS" | "RE" | "CR" | "CN" | "CM" => Ok(InvoiceKind::CreditNote),
        "" | "INVO" | "F2" | "IV" => Ok(InvoiceKind::Standard),
        other => Err(WireError::IdocParse(format!(
            "unsupported INVOIC02 E1EDK01 BSART document type '{other}' (expected INVO/F2/IV/empty for standard invoice or CRME/G2/GS/RE/CR/CN/CM for credit memo)"
        ))),
    }
}

fn reject_unexpected_children(seg: &RawSegment) -> WireResult<()> {
    if let Some(child) = seg.children.first() {
        return Err(WireError::IdocParse(format!(
            "unexpected nested child segment '{}' inside '{}'",
            child.name, seg.name
        )));
    }
    Ok(())
}

fn reject_smuggled_idoc_descendants(seg: &RawSegment) -> WireResult<()> {
    let mut stack: Vec<&RawSegment> = seg.children.iter().collect();
    while let Some(cur) = stack.pop() {
        match cur.name.as_str() {
            "E1EDK05" | "E1EDP05" => reject_nonzero_idoc_condition(cur)?,
            "E1EDS01" | "E1EDK01" | "E1EDK04" | "E1EDP01" | "E1EDP04" | "E1EDP26" => {
                return Err(WireError::IdocParse(format!(
                    "unexpected nested financial segment '{}' inside '{}'",
                    cur.name, seg.name
                )));
            }
            _ => {}
        }
        stack.extend(cur.children.iter());
    }
    Ok(())
}

fn reject_nonzero_idoc_condition(seg: &RawSegment) -> WireResult<()> {
    for field in ["BETRG", "KOBTR", "KPERC", "KRATE"] {
        if let Some(raw) = seg.get(field).map(str::trim).filter(|s| !s.is_empty()) {
            let val: Decimal = raw.parse()?;
            if !val.is_zero() {
                return Err(WireError::IdocParse(format!(
                    "unsupported non-zero {} allowance/charge condition ({}={val}, KSCHL='{}', ALCKZ='{}')",
                    seg.name,
                    field,
                    seg.get("KSCHL").unwrap_or(""),
                    seg.get("ALCKZ").unwrap_or("")
                )));
            }
        }
    }
    Ok(())
}

fn apply_line_tax_rounding_delta(
    lines: &mut [TaxInvoiceLine],
    delta: Decimal,
    is_credit_note: bool,
) -> WireResult<()> {
    if delta.is_zero() {
        return Ok(());
    }
    let target_idx = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            (!l.tax_amount.is_zero() || !l.tax_rate.is_zero())
                && (is_credit_note
                    || l.tax_amount
                        .checked_add(delta)
                        .is_some_and(|v| v >= Decimal::ZERO))
        })
        .max_by_key(|(idx, l)| (l.tax_amount.abs(), l.line_total.abs(), *idx))
        .or_else(|| {
            lines
                .iter()
                .enumerate()
                .filter(|(_, l)| {
                    is_credit_note
                        || l.tax_amount
                            .checked_add(delta)
                            .is_some_and(|v| v >= Decimal::ZERO)
                })
                .max_by_key(|(idx, l)| (l.line_total.abs(), *idx))
        })
        .map(|(idx, _)| idx)
        .ok_or_else(|| {
            WireError::IdocParse(format!(
                "INVOIC02 cannot apply tax rounding adjustment ({delta}) to any line without violating non-negativity"
            ))
        })?;
    lines[target_idx].tax_amount = lines[target_idx]
        .tax_amount
        .checked_add(delta)
        .ok_or_else(|| WireError::IdocParse("INVOIC02 line tax rounding adjustment overflow".into()))?;
    Ok(())
}

fn apply_line_wh_rounding_delta(
    lines: &mut [TaxInvoiceLine],
    delta: Decimal,
    is_credit_note: bool,
) -> WireResult<()> {
    if delta.is_zero() {
        return Ok(());
    }
    let target_idx = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            (!l.withholding_amount.is_zero() || !l.withholding_rate.is_zero())
                && (is_credit_note
                    || l.withholding_amount
                        .checked_add(delta)
                        .is_some_and(|v| v >= Decimal::ZERO))
        })
        .max_by_key(|(idx, l)| (l.withholding_amount.abs(), l.line_total.abs(), *idx))
        .or_else(|| {
            lines
                .iter()
                .enumerate()
                .filter(|(_, l)| {
                    is_credit_note
                        || l.withholding_amount
                            .checked_add(delta)
                            .is_some_and(|v| v >= Decimal::ZERO)
                })
                .max_by_key(|(idx, l)| (l.line_total.abs(), *idx))
        })
        .map(|(idx, _)| idx)
        .ok_or_else(|| {
            WireError::IdocParse(format!(
                "INVOIC02 cannot apply withholding rounding adjustment ({delta}) to any line without violating non-negativity"
            ))
        })?;
    lines[target_idx].withholding_amount = lines[target_idx]
        .withholding_amount
        .checked_add(delta)
        .ok_or_else(|| {
            WireError::IdocParse("INVOIC02 line withholding rounding adjustment overflow".into())
        })?;
    Ok(())
}

fn non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}
