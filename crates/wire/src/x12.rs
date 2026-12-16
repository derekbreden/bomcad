//! Real ANSI X12 EDI Parser & Serializer:
//! - Strict Interchange Envelope (`ISA` fixed 106-char header, `GS`/`ST`/`SE`/`GE`/`IEA`) with
//!   automatic delimiter extraction from `ISA`, `SE` segment count verification, `GE` transaction
//!   count verification, `IEA` group count verification, and control-number reconciliation.
//! - **850** Purchase Order (`BEG`, `CUR`, `REF`, `DTM`, `N1`/`N3`/`N4`, `PO1`, `PID`, `CTT`) <->
//!   bidirectional conversion with [`bomcad_procure::PurchaseOrder`].
//! - **855** Purchase Order Acknowledgment (`BAK`, `PO1`, `ACK` with `IA`/`IC`/`IR`/`DR`).
//! - **856** Advance Ship Notice / ASN (`BSN`, hierarchical `HL` loops `S -> O -> P (SSCC-18) -> I`
//!   with `TD1`, `TD5`, `PRF`, `MAN`, `LIN`, `SN1`).
//! - **810** Invoice (`BIG`, `N1`, `IT1`, `TDS`, `TXI`, `CAD`) <-> canonical
//!   [`bomcad_erp_core::TaxInvoice`] ready for 3-Way Match & AP.

use std::collections::BTreeMap;

use chrono::{Days, NaiveDate, NaiveTime, TimeZone, Utc};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    Actor, CompanyCode, Currency, EventStore, InvoiceKind, LotId, PartId, PartyTaxInfo, PlantId,
    SerialNo, TaxInvoice, TaxInvoiceLine, Unit, VendorId, WbsId,
};
use bomcad_procure::{PoLine, PurchaseOrder, VendorInvoice, VendorInvoiceLine};

use crate::error::{WireError, WireResult};

// ============================================================================
// ANSI X12 Delimiters, Segments, and Interchange Envelope
// ============================================================================

/// Fixed byte positions of all 16 data-element separators in a 106-character ANSI X12 `ISA`.
const ISA_SEP_POSITIONS: [usize; 16] = [
    3, 6, 17, 20, 31, 34, 50, 53, 69, 76, 81, 83, 89, 99, 101, 103,
];
const ISA_FIXED_LEN: usize = 106;

/// Delimiters governing an ANSI X12 interchange, extracted directly from the 106-char `ISA` header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct X12Delimiters {
    /// Data element separator (ISA index 3, standard `*`).
    pub element: char,
    /// Component / sub-element separator (ISA16 / index 104, standard `:`).
    pub component: char,
    /// Repetition separator (ISA11 / index 82, standard `^` in 00501 or `U` in 00401).
    pub repetition: char,
    /// Segment terminator (ISA index 105, standard `~`).
    pub segment: char,
    /// Whether to append `\n` after each segment terminator when serializing.
    pub line_breaks: bool,
}

impl Default for X12Delimiters {
    fn default() -> Self {
        Self {
            element: '*',
            component: ':',
            repetition: '^',
            segment: '~',
            line_breaks: true,
        }
    }
}

impl X12Delimiters {
    pub fn validate(&self) -> WireResult<()> {
        for (name, ch) in [
            ("element", self.element),
            ("component", self.component),
            ("repetition", self.repetition),
            ("segment", self.segment),
        ] {
            if !ch.is_ascii() || ch == '\0' {
                return Err(WireError::X12Envelope(format!(
                    "X12 {name} delimiter must be a valid ASCII character"
                )));
            }
        }
        if self.element == self.segment
            || self.element == self.component
            || self.segment == self.component
        {
            return Err(WireError::X12Envelope(
                "X12 element, component, and segment delimiters must be distinct".into(),
            ));
        }
        Ok(())
    }
}

/// One parsed or constructed X12 segment (segment ID + 1-based data elements).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct X12Segment {
    pub id: String,
    pub elements: Vec<String>,
}

impl X12Segment {
    pub fn new(id: impl Into<String>, elements: Vec<String>) -> Self {
        Self {
            id: id.into(),
            elements,
        }
    }

    /// Returns the 1-based data element (`pos = 1` is `SEG01`), or `""` if omitted.
    pub fn elem(&self, pos: usize) -> &str {
        if pos == 0 {
            return &self.id;
        }
        self.elements
            .get(pos - 1)
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn serialize(&self, delims: &X12Delimiters) -> String {
        // Trim trailing empty elements per X12 convention (except ISA which uses fixed-width writer).
        let mut last_non_empty = self.elements.len();
        while last_non_empty > 0 && self.elements[last_non_empty - 1].is_empty() {
            last_non_empty -= 1;
        }
        let mut out = String::from(&self.id);
        for el in &self.elements[..last_non_empty] {
            out.push(delims.element);
            out.push_str(el);
        }
        out.push(delims.segment);
        out
    }

    fn validate_for_serialize(&self, delims: &X12Delimiters) -> WireResult<()> {
        if self.id.trim().is_empty() {
            return Err(WireError::X12Envelope("X12 segment ID cannot be empty".into()));
        }
        validate_x12_token(&self.id, delims, "segment ID")?;
        for (idx, el) in self.elements.iter().enumerate() {
            validate_x12_token(el, delims, &format!("{} element {}", self.id, idx + 1))?;
        }
        Ok(())
    }
}

/// Complete fixed-width 106-character ANSI X12 `ISA` Interchange Control Header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsaHeader {
    pub auth_qualifier: String,
    pub auth_info: String,
    pub security_qualifier: String,
    pub security_info: String,
    pub sender_qualifier: String,
    pub sender_id: String,
    pub receiver_qualifier: String,
    pub receiver_id: String,
    /// `YYMMDD`
    pub interchange_date: String,
    /// `HHMM`
    pub interchange_time: String,
    /// `ISA11` repetition separator (00501) or standards ID (00401).
    pub repetition_sep: char,
    /// `ISA12` 5-char version (e.g. `"00501"` or `"00401"`).
    pub version: String,
    /// `ISA13` 9-char zero-padded interchange control number (e.g. `"000000001"`).
    pub control_number: String,
    /// `ISA14` `"0"` or `"1"`.
    pub ack_requested: String,
    /// `ISA15` `"P"` (Production), `"T"` (Test), `"I"` (Information).
    pub usage_indicator: String,
    pub delimiters: X12Delimiters,
}

impl IsaHeader {
    /// Parses a fixed 106-character `ISA` header from the start of `raw`, extracting all
    /// delimiters automatically and returning `(header, remainder)`.
    pub fn parse(raw: &str) -> WireResult<(Self, &str)> {
        let trimmed = raw.trim_start_matches(['\u{feff}', '\r', '\n']);
        if trimmed.len() < ISA_FIXED_LEN {
            return Err(WireError::X12Envelope(format!(
                "ISA header must be exactly {ISA_FIXED_LEN} ASCII characters, got {} bytes",
                trimmed.len()
            )));
        }
        let bytes = trimmed.as_bytes();
        if !bytes[..ISA_FIXED_LEN].is_ascii() {
            return Err(WireError::X12Envelope(
                "ISA header contains non-ASCII bytes".into(),
            ));
        }
        if &trimmed[0..3] != "ISA" {
            return Err(WireError::X12Envelope(format!(
                "X12 interchange must begin with 'ISA', found '{}'",
                &trimmed[0..3]
            )));
        }

        let element = bytes[3] as char;
        let repetition = bytes[82] as char;
        let component = bytes[104] as char;
        let segment = bytes[105] as char;

        let delimiters = X12Delimiters {
            element,
            component,
            repetition,
            segment,
            line_breaks: trimmed.as_bytes().get(ISA_FIXED_LEN) == Some(&b'\n')
                || trimmed.as_bytes().get(ISA_FIXED_LEN) == Some(&b'\r'),
        };
        delimiters.validate()?;

        for &pos in &ISA_SEP_POSITIONS {
            if bytes[pos] as char != element {
                return Err(WireError::X12Envelope(format!(
                    "ISA fixed-width layout violation: expected element separator '{}' at index {pos}, found '{}'",
                    element, bytes[pos] as char
                )));
            }
        }

        let header = Self {
            auth_qualifier: trimmed[4..6].to_string(),
            auth_info: trimmed[7..17].trim_end().to_string(),
            security_qualifier: trimmed[18..20].to_string(),
            security_info: trimmed[21..31].trim_end().to_string(),
            sender_qualifier: trimmed[32..34].to_string(),
            sender_id: trimmed[35..50].trim_end().to_string(),
            receiver_qualifier: trimmed[51..53].to_string(),
            receiver_id: trimmed[54..69].trim_end().to_string(),
            interchange_date: trimmed[70..76].to_string(),
            interchange_time: trimmed[77..81].to_string(),
            repetition_sep: repetition,
            version: trimmed[84..89].to_string(),
            control_number: trimmed[90..99].to_string(),
            ack_requested: trimmed[100..101].to_string(),
            usage_indicator: trimmed[102..103].to_string(),
            delimiters,
        };

        Ok((header, &trimmed[ISA_FIXED_LEN..]))
    }

    /// Serializes this `ISA` header into an exact 106-character ANSI X12 string.
    pub fn serialize(&self) -> WireResult<String> {
        self.delimiters.validate()?;
        for (name, val) in [
            ("ISA01", self.auth_qualifier.as_str()),
            ("ISA02", self.auth_info.as_str()),
            ("ISA03", self.security_qualifier.as_str()),
            ("ISA04", self.security_info.as_str()),
            ("ISA05", self.sender_qualifier.as_str()),
            ("ISA06", self.sender_id.as_str()),
            ("ISA07", self.receiver_qualifier.as_str()),
            ("ISA08", self.receiver_id.as_str()),
            ("ISA09", self.interchange_date.as_str()),
            ("ISA10", self.interchange_time.as_str()),
            ("ISA12", self.version.as_str()),
            ("ISA13", self.control_number.as_str()),
            ("ISA14", self.ack_requested.as_str()),
            ("ISA15", self.usage_indicator.as_str()),
        ] {
            validate_x12_token(val, &self.delimiters, name)?;
        }
        let sep = self.delimiters.element;
        let out = format!(
            "ISA{sep}{isa01}{sep}{isa02}{sep}{isa03}{sep}{isa04}{sep}{isa05}{sep}{isa06}{sep}{isa07}{sep}{isa08}{sep}{isa09}{sep}{isa10}{sep}{isa11}{sep}{isa12}{sep}{isa13}{sep}{isa14}{sep}{isa15}{sep}{isa16}{term}",
            isa01 = fit_right(&self.auth_qualifier, 2, "ISA01")?,
            isa02 = fit_right(&self.auth_info, 10, "ISA02")?,
            isa03 = fit_right(&self.security_qualifier, 2, "ISA03")?,
            isa04 = fit_right(&self.security_info, 10, "ISA04")?,
            isa05 = fit_right(&self.sender_qualifier, 2, "ISA05")?,
            isa06 = fit_right(&self.sender_id, 15, "ISA06")?,
            isa07 = fit_right(&self.receiver_qualifier, 2, "ISA07")?,
            isa08 = fit_right(&self.receiver_id, 15, "ISA08")?,
            isa09 = fit_right(&self.interchange_date, 6, "ISA09")?,
            isa10 = fit_right(&self.interchange_time, 4, "ISA10")?,
            isa11 = self.repetition_sep,
            isa12 = fit_right(&self.version, 5, "ISA12")?,
            isa13 = fit_zero_left(&self.control_number, 9, "ISA13")?,
            isa14 = fit_right(&self.ack_requested, 1, "ISA14")?,
            isa15 = fit_right(&self.usage_indicator, 1, "ISA15")?,
            isa16 = self.delimiters.component,
            term = self.delimiters.segment,
        );
        if out.len() != ISA_FIXED_LEN {
            return Err(WireError::X12Envelope(format!(
                "serialized ISA header length was {}, expected {ISA_FIXED_LEN}",
                out.len()
            )));
        }
        Ok(out)
    }
}

/// Configuration for generating an `ISA`/`GS`/`ST` envelope around outbound documents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct X12EnvelopeConfig {
    pub sender_qualifier: String,
    pub sender_id: String,
    pub receiver_qualifier: String,
    pub receiver_id: String,
    pub app_sender_code: String,
    pub app_receiver_code: String,
    pub interchange_control_number: String,
    pub group_control_number: String,
    pub transaction_control_number: String,
    pub date: NaiveDate,
    pub time_hhmm: String,
    pub usage_indicator: String,
    pub version_isa: String,
    pub version_gs: String,
    pub delimiters: X12Delimiters,
}

impl Default for X12EnvelopeConfig {
    fn default() -> Self {
        Self {
            sender_qualifier: "ZZ".to_string(),
            sender_id: "BOMCADERP".to_string(),
            receiver_qualifier: "ZZ".to_string(),
            receiver_id: "PARTNER01".to_string(),
            app_sender_code: "BOMCAD".to_string(),
            app_receiver_code: "PARTNER".to_string(),
            interchange_control_number: "000000001".to_string(),
            group_control_number: "1".to_string(),
            transaction_control_number: "0001".to_string(),
            date: NaiveDate::from_ymd_opt(2026, 4, 10).expect("valid date"),
            time_hhmm: "1200".to_string(),
            usage_indicator: "P".to_string(),
            version_isa: "00501".to_string(),
            version_gs: "005010".to_string(),
            delimiters: X12Delimiters::default(),
        }
    }
}

impl X12EnvelopeConfig {
    pub fn build_isa(&self) -> IsaHeader {
        let ctrl = format!("{:0>9}", self.interchange_control_number.trim());
        IsaHeader {
            auth_qualifier: "00".to_string(),
            auth_info: String::new(),
            security_qualifier: "00".to_string(),
            security_info: String::new(),
            sender_qualifier: self.sender_qualifier.clone(),
            sender_id: self.sender_id.clone(),
            receiver_qualifier: self.receiver_qualifier.clone(),
            receiver_id: self.receiver_id.clone(),
            interchange_date: self.date.format("%y%m%d").to_string(),
            interchange_time: self.time_hhmm.clone(),
            repetition_sep: self.delimiters.repetition,
            version: self.version_isa.clone(),
            control_number: ctrl,
            ack_requested: "0".to_string(),
            usage_indicator: self.usage_indicator.clone(),
            delimiters: self.delimiters,
        }
    }
}

/// One ANSI X12 Functional Group (`GS` .. `GE`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GsGroup {
    pub functional_id: String,
    pub app_sender_code: String,
    pub app_receiver_code: String,
    pub date: String,
    pub time: String,
    pub control_number: String,
    pub agency_code: String,
    pub version: String,
    pub transactions: Vec<StTransaction>,
}

/// One ANSI X12 Transaction Set (`ST` .. `SE`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StTransaction {
    pub transaction_set_id: String,
    pub control_number: String,
    pub implementation_ref: Option<String>,
    /// Body segments strictly between `ST` and `SE`.
    pub segments: Vec<X12Segment>,
}

/// Complete ANSI X12 Interchange (`ISA` -> `GS`..`GE` -> `IEA`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct X12Interchange {
    pub isa: IsaHeader,
    pub groups: Vec<GsGroup>,
}

impl X12Interchange {
    /// Wraps a single transaction set into a complete `ISA`/`GS`/`ST`..`SE`/`GE`/`IEA` interchange.
    pub fn single_transaction(
        cfg: &X12EnvelopeConfig,
        functional_id: &str,
        tx_set_id: &str,
        body_segments: Vec<X12Segment>,
    ) -> Self {
        Self {
            isa: cfg.build_isa(),
            groups: vec![GsGroup {
                functional_id: functional_id.to_string(),
                app_sender_code: cfg.app_sender_code.clone(),
                app_receiver_code: cfg.app_receiver_code.clone(),
                date: cfg.date.format("%Y%m%d").to_string(),
                time: cfg.time_hhmm.clone(),
                control_number: cfg.group_control_number.clone(),
                agency_code: "X".to_string(),
                version: cfg.version_gs.clone(),
                transactions: vec![StTransaction {
                    transaction_set_id: tx_set_id.to_string(),
                    control_number: cfg.transaction_control_number.clone(),
                    implementation_ref: None,
                    segments: body_segments,
                }],
            }],
        }
    }

    /// Parses a raw ANSI X12 interchange string, automatically extracting delimiters from the
    /// 106-char `ISA` header and strictly validating `SE` segment counts, `GE` transaction counts,
    /// `IEA` group counts, and all header/trailer control numbers.
    pub fn parse(raw: &str) -> WireResult<Self> {
        let (isa, remainder) = IsaHeader::parse(raw)?;
        let delims = isa.delimiters;

        let segments = split_segments(remainder, &delims)?;
        let mut groups: Vec<GsGroup> = Vec::new();
        let mut current_group: Option<GsGroup> = None;
        let mut current_tx: Option<StTransaction> = None;
        let mut saw_iea = false;

        for seg in segments {
            if saw_iea {
                return Err(WireError::X12Envelope(format!(
                    "unexpected trailing segment '{}' after IEA trailer",
                    seg.id
                )));
            }
            match seg.id.as_str() {
                "GS" => {
                    if current_group.is_some() || current_tx.is_some() {
                        return Err(WireError::X12Envelope(
                            "nested GS encountered before closing previous GS with GE".into(),
                        ));
                    }
                    if seg.elements.len() < 8 {
                        return Err(WireError::X12Envelope(format!(
                            "GS segment requires 8 elements, found {}",
                            seg.elements.len()
                        )));
                    }
                    current_group = Some(GsGroup {
                        functional_id: seg.elem(1).to_string(),
                        app_sender_code: seg.elem(2).to_string(),
                        app_receiver_code: seg.elem(3).to_string(),
                        date: seg.elem(4).to_string(),
                        time: seg.elem(5).to_string(),
                        control_number: seg.elem(6).to_string(),
                        agency_code: seg.elem(7).to_string(),
                        version: seg.elem(8).to_string(),
                        transactions: Vec::new(),
                    });
                }
                "ST" => {
                    if current_group.is_none() {
                        return Err(WireError::X12Envelope(
                            "ST segment encountered outside a GS functional group".into(),
                        ));
                    }
                    if current_tx.is_some() {
                        return Err(WireError::X12Envelope(
                            "nested ST encountered before closing previous ST with SE".into(),
                        ));
                    }
                    let tx_id = seg.elem(1);
                    let ctrl = seg.elem(2);
                    if tx_id.is_empty() || ctrl.is_empty() {
                        return Err(WireError::X12Envelope(
                            "ST segment missing transaction set ID (ST01) or control number (ST02)"
                                .into(),
                        ));
                    }
                    let impl_ref = {
                        let s = seg.elem(3);
                        if s.is_empty() {
                            None
                        } else {
                            Some(s.to_string())
                        }
                    };
                    current_tx = Some(StTransaction {
                        transaction_set_id: tx_id.to_string(),
                        control_number: ctrl.to_string(),
                        implementation_ref: impl_ref,
                        segments: Vec::new(),
                    });
                }
                "SE" => {
                    let tx = current_tx.take().ok_or_else(|| {
                        WireError::X12Envelope("SE segment encountered without matching ST".into())
                    })?;
                    let declared_count: usize = seg.elem(1).trim().parse().map_err(|_| {
                        WireError::X12Envelope(format!(
                            "SE01 segment count '{}' is not a valid integer",
                            seg.elem(1)
                        ))
                    })?;
                    let actual_count = tx.segments.len() + 2; // inclusive of ST and SE
                    if declared_count != actual_count {
                        return Err(WireError::X12SegmentCountMismatch {
                            control_number: tx.control_number,
                            expected: declared_count,
                            actual: actual_count,
                        });
                    }
                    let trailer_ctrl = seg.elem(2).trim();
                    if trailer_ctrl != tx.control_number.trim() {
                        return Err(WireError::X12ControlNumberMismatch {
                            level: "ST/SE",
                            header: tx.control_number,
                            trailer: trailer_ctrl.to_string(),
                        });
                    }
                    current_group
                        .as_mut()
                        .ok_or_else(|| {
                            WireError::X12Envelope("SE encountered without open GS group".into())
                        })?
                        .transactions
                        .push(tx);
                }
                "GE" => {
                    if current_tx.is_some() {
                        return Err(WireError::X12Envelope(
                            "GE encountered while an ST transaction set is still unclosed".into(),
                        ));
                    }
                    let group = current_group.take().ok_or_else(|| {
                        WireError::X12Envelope("GE segment encountered without matching GS".into())
                    })?;
                    let declared_tx_count: usize = seg.elem(1).trim().parse().map_err(|_| {
                        WireError::X12Envelope(format!(
                            "GE01 transaction count '{}' is not a valid integer",
                            seg.elem(1)
                        ))
                    })?;
                    if declared_tx_count != group.transactions.len() {
                        return Err(WireError::X12TransactionCountMismatch {
                            control_number: group.control_number,
                            expected: declared_tx_count,
                            actual: group.transactions.len(),
                        });
                    }
                    let trailer_ctrl = seg.elem(2).trim();
                    if trailer_ctrl != group.control_number.trim() {
                        return Err(WireError::X12ControlNumberMismatch {
                            level: "GS/GE",
                            header: group.control_number,
                            trailer: trailer_ctrl.to_string(),
                        });
                    }
                    groups.push(group);
                }
                "IEA" => {
                    if current_tx.is_some() {
                        return Err(WireError::X12Envelope(
                            "IEA encountered while an ST transaction set is still unclosed".into(),
                        ));
                    }
                    if current_group.is_some() {
                        return Err(WireError::X12Envelope(
                            "IEA encountered while a GS functional group is still unclosed".into(),
                        ));
                    }
                    let declared_groups: usize = seg.elem(1).trim().parse().map_err(|_| {
                        WireError::X12Envelope(format!(
                            "IEA01 group count '{}' is not a valid integer",
                            seg.elem(1)
                        ))
                    })?;
                    if declared_groups != groups.len() {
                        return Err(WireError::X12GroupCountMismatch {
                            control_number: isa.control_number,
                            expected: declared_groups,
                            actual: groups.len(),
                        });
                    }
                    let trailer_ctrl = seg.elem(2).trim();
                    if trailer_ctrl != isa.control_number.trim() {
                        return Err(WireError::X12ControlNumberMismatch {
                            level: "ISA/IEA",
                            header: isa.control_number,
                            trailer: trailer_ctrl.to_string(),
                        });
                    }
                    saw_iea = true;
                }
                _ => {
                    let tx = current_tx.as_mut().ok_or_else(|| {
                        WireError::X12Envelope(format!(
                            "body segment '{}' encountered outside ST..SE transaction set",
                            seg.id
                        ))
                    })?;
                    tx.segments.push(seg);
                }
            }
        }

        if !saw_iea {
            return Err(WireError::X12Envelope(
                "X12 interchange missing mandatory IEA trailer".into(),
            ));
        }

        Ok(Self { isa, groups })
    }

    /// Serializes this complete interchange, emitting the exact 106-character `ISA` header and
    /// computing authentic `SE`, `GE`, and `IEA` counts and matching control numbers.
    pub fn serialize(&self) -> WireResult<String> {
        let delims = &self.isa.delimiters;
        let nl = if delims.line_breaks && delims.segment != '\n' {
            "\n"
        } else {
            ""
        };
        let mut out = String::new();
        out.push_str(&self.isa.serialize()?);
        out.push_str(nl);

        for group in &self.groups {
            let gs = X12Segment::new(
                "GS",
                vec![
                    group.functional_id.clone(),
                    group.app_sender_code.clone(),
                    group.app_receiver_code.clone(),
                    group.date.clone(),
                    group.time.clone(),
                    group.control_number.clone(),
                    group.agency_code.clone(),
                    group.version.clone(),
                ],
            );
            gs.validate_for_serialize(delims)?;
            out.push_str(&gs.serialize(delims));
            out.push_str(nl);

            for tx in &group.transactions {
                let mut st_elems = vec![tx.transaction_set_id.clone(), tx.control_number.clone()];
                if let Some(ref impl_ref) = tx.implementation_ref {
                    st_elems.push(impl_ref.clone());
                }
                let st = X12Segment::new("ST", st_elems);
                st.validate_for_serialize(delims)?;
                out.push_str(&st.serialize(delims));
                out.push_str(nl);

                for seg in &tx.segments {
                    seg.validate_for_serialize(delims)?;
                    out.push_str(&seg.serialize(delims));
                    out.push_str(nl);
                }

                let seg_count = tx.segments.len() + 2;
                let se = X12Segment::new(
                    "SE",
                    vec![seg_count.to_string(), tx.control_number.clone()],
                );
                se.validate_for_serialize(delims)?;
                out.push_str(&se.serialize(delims));
                out.push_str(nl);
            }

            let ge = X12Segment::new(
                "GE",
                vec![
                    group.transactions.len().to_string(),
                    group.control_number.clone(),
                ],
            );
            ge.validate_for_serialize(delims)?;
            out.push_str(&ge.serialize(delims));
            out.push_str(nl);
        }

        let iea_ctrl = fit_zero_left(&self.isa.control_number, 9, "IEA02")?;
        let iea = X12Segment::new("IEA", vec![self.groups.len().to_string(), iea_ctrl]);
        iea.validate_for_serialize(delims)?;
        out.push_str(&iea.serialize(delims));
        out.push_str(nl);
        Ok(out)
    }

    /// Iterates over all transaction sets matching `tx_set_id` (e.g. `"850"`, `"855"`, `"856"`, `"810"`).
    pub fn transactions_of_type<'a>(
        &'a self,
        tx_set_id: &'a str,
    ) -> impl Iterator<Item = &'a StTransaction> + 'a {
        self.groups
            .iter()
            .flat_map(|g| g.transactions.iter())
            .filter(move |t| t.transaction_set_id == tx_set_id)
    }
}

// ============================================================================
// Shared X12 Common Loop Structures (REF, DTM, N1/N3/N4, TXI, CAD)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct X12Reference {
    pub qualifier: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct X12DateTimeRef {
    pub qualifier: String,
    pub date: NaiveDate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct X12Party {
    /// `N101` entity identifier (`BY` Buyer, `SE` Seller, `VN` Vendor, `ST` Ship-To, `SF` Ship-From, `BT` Bill-To, `RI` Remit-To).
    pub role: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_qualifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub street: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub street2: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postal_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_iso2: Option<String>,
}

impl X12Party {
    fn emit_segments(&self, out: &mut Vec<X12Segment>) {
        out.push(X12Segment::new(
            "N1",
            vec![
                self.role.clone(),
                self.name.clone(),
                self.id_qualifier.clone().unwrap_or_default(),
                self.id_code.clone().unwrap_or_default(),
            ],
        ));
        if self.street.is_some() || self.street2.is_some() {
            out.push(X12Segment::new(
                "N3",
                vec![
                    self.street.clone().unwrap_or_default(),
                    self.street2.clone().unwrap_or_default(),
                ],
            ));
        }
        if self.city.is_some()
            || self.state.is_some()
            || self.postal_code.is_some()
            || self.country_iso2.is_some()
        {
            out.push(X12Segment::new(
                "N4",
                vec![
                    self.city.clone().unwrap_or_default(),
                    self.state.clone().unwrap_or_default(),
                    self.postal_code.clone().unwrap_or_default(),
                    self.country_iso2.clone().unwrap_or_default(),
                ],
            ));
        }
    }

    fn to_party_tax_info(&self, fallback_name: &str) -> PartyTaxInfo {
        PartyTaxInfo {
            legal_name: if self.name.is_empty() {
                fallback_name.to_string()
            } else {
                self.name.clone()
            },
            tax_id: self.id_code.clone().unwrap_or_default(),
            country_iso2: self
                .country_iso2
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "US".to_string()),
            postal_code: self.postal_code.clone().unwrap_or_default(),
            state: self.state.clone().unwrap_or_default(),
            city: self.city.clone().unwrap_or_default(),
            street: self.street.clone().unwrap_or_default(),
            tax_regime: None,
            email: None,
            electronic_address: None,
            electronic_scheme: None,
            exemption_certificate: None,
        }
    }

    fn from_party_tax_info(role: &str, info: &PartyTaxInfo) -> Self {
        Self {
            role: role.to_string(),
            name: info.legal_name.clone(),
            id_qualifier: if info.tax_id.is_empty() {
                None
            } else {
                Some("FI".to_string())
            },
            id_code: if info.tax_id.is_empty() {
                None
            } else {
                Some(info.tax_id.clone())
            },
            street: non_empty(&info.street),
            street2: None,
            city: non_empty(&info.city),
            state: non_empty(&info.state),
            postal_code: non_empty(&info.postal_code),
            country_iso2: non_empty(&info.country_iso2),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct X12TaxInfo {
    /// `TXI01`: e.g. `"TX"` (Sales Tax), `"VA"` (VAT), `"GS"` (GST), `"ZZ"` (Withholding/Other).
    pub tax_type: String,
    /// `TXI02`: monetary tax amount.
    #[serde(with = "rust_decimal::serde::str")]
    pub amount: Decimal,
    /// `TXI03`: percentage rate (e.g. `19` for 19%, `8.25` for 8.25%).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<Decimal>,
    /// `TXI06`: optional tax category / exempt code (e.g. `"S"`, `"E"`, `"Z"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_category: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct X12CarrierDetail {
    /// `CAD01` transportation method (`"M"` Motor, `"A"` Air, `"S"` Ocean, `"R"` Rail).
    pub transport_method: String,
    /// `CAD04` Standard Carrier Alpha Code (SCAC, e.g. `"FXFE"`, `"UPSN"`).
    pub scac: String,
    /// `CAD05` Carrier routing / description.
    pub routing: String,
    /// `CAD07` reference qualifier (`"BM"` BOL, `"CN"` PRO/tracking).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_qualifier: Option<String>,
    /// `CAD08` reference value (BOL / tracking number).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_value: Option<String>,
}

// ============================================================================
// EDI X12 850 — Purchase Order (Bidirectional with bomcad_procure::PurchaseOrder)
// ============================================================================

/// Defaults supplied when importing an inbound X12 `850` into a BOMCAD [`PurchaseOrder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoImportDefaults {
    pub company: CompanyCode,
    pub plant: PlantId,
    pub vendor_id: VendorId,
    pub functional_currency: Currency,
    pub fx_rate_to_functional: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edi850Line {
    pub line_no: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub ordered_qty: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    pub part_qualifier: String,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_part_id: Option<String>,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_delivery: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
}

/// ANSI X12 `850` Purchase Order transaction set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edi850 {
    pub purpose_code: String,
    pub order_type_code: String,
    pub po_number: String,
    pub po_date: NaiveDate,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_rate: Option<Decimal>,
    pub references: Vec<X12Reference>,
    pub dates: Vec<X12DateTimeRef>,
    pub parties: Vec<X12Party>,
    pub lines: Vec<Edi850Line>,
}

impl Edi850 {
    /// Converts a BOMCAD [`PurchaseOrder`] into an authentic X12 `850` document.
    pub fn from_purchase_order(po: &PurchaseOrder) -> Self {
        let mut references = vec![
            X12Reference {
                qualifier: "CO".to_string(),
                value: po.company.as_str().to_string(),
                description: Some("COMPANY".to_string()),
            },
            X12Reference {
                qualifier: "PL".to_string(),
                value: po.plant.as_str().to_string(),
                description: Some("PLANT".to_string()),
            },
        ];
        if let Some(ref rfq) = po.rfq_id {
            references.push(X12Reference {
                qualifier: "RQ".to_string(),
                value: rfq.clone(),
                description: Some("RFQ".to_string()),
            });
        }

        let parties = vec![
            X12Party {
                role: "BY".to_string(),
                name: po.company.as_str().to_string(),
                id_qualifier: Some("92".to_string()),
                id_code: Some(po.company.as_str().to_string()),
                street: None,
                street2: None,
                city: None,
                state: None,
                postal_code: None,
                country_iso2: None,
            },
            X12Party {
                role: "VN".to_string(),
                name: po.vendor_id.as_str().to_string(),
                id_qualifier: Some("92".to_string()),
                id_code: Some(po.vendor_id.as_str().to_string()),
                street: None,
                street2: None,
                city: None,
                state: None,
                postal_code: None,
                country_iso2: None,
            },
            X12Party {
                role: "ST".to_string(),
                name: po.plant.as_str().to_string(),
                id_qualifier: Some("92".to_string()),
                id_code: Some(po.plant.as_str().to_string()),
                street: None,
                street2: None,
                city: None,
                state: None,
                postal_code: None,
                country_iso2: None,
            },
        ];

        let mut dates = Vec::new();
        if let Some(min_deliv) = po.lines.iter().filter_map(|l| l.expected_delivery).min() {
            dates.push(X12DateTimeRef {
                qualifier: "002".to_string(),
                date: min_deliv,
            });
        }

        let lines = po
            .lines
            .iter()
            .map(|l| Edi850Line {
                line_no: l.line_no,
                ordered_qty: l.ordered_qty,
                unit: l.unit,
                unit_price: l.unit_price,
                part_qualifier: "BP".to_string(),
                part_id: l.part_id.clone(),
                vendor_part_id: None,
                description: l.description.clone(),
                expected_delivery: l.expected_delivery,
                wbs_id: l.wbs_id.clone(),
            })
            .collect();

        Self {
            purpose_code: "00".to_string(),
            order_type_code: "NE".to_string(),
            po_number: po.id.clone(),
            po_date: po.created_at.date_naive(),
            currency: po.currency,
            fx_rate: if po.currency == po.functional_currency {
                None
            } else {
                Some(po.fx_rate_to_functional)
            },
            references,
            dates,
            parties,
            lines,
        }
    }

    /// Converts this `850` document into a live drafted BOMCAD [`PurchaseOrder`] persisted in `store`.
    pub fn to_purchase_order(
        &self,
        defaults: &PoImportDefaults,
        actor: &Actor,
        store: &dyn EventStore,
        writer_id: &str,
    ) -> WireResult<PurchaseOrder> {
        let company = self
            .references
            .iter()
            .find(|r| r.qualifier == "CO")
            .map(|r| CompanyCode::new(r.value.clone()))
            .or_else(|| {
                self.parties
                    .iter()
                    .find(|p| p.role == "BY")
                    .and_then(|p| p.id_code.as_ref().or(non_empty_ref(&p.name)))
                    .map(|s| CompanyCode::new(s.clone()))
            })
            .unwrap_or_else(|| defaults.company.clone());

        let plant = self
            .references
            .iter()
            .find(|r| r.qualifier == "PL")
            .map(|r| PlantId::new(r.value.clone()))
            .or_else(|| {
                self.parties
                    .iter()
                    .find(|p| p.role == "ST")
                    .and_then(|p| p.id_code.as_ref().or(non_empty_ref(&p.name)))
                    .map(|s| PlantId::new(s.clone()))
            })
            .unwrap_or_else(|| defaults.plant.clone());

        let vendor_id = self
            .parties
            .iter()
            .find(|p| matches!(p.role.as_str(), "VN" | "SE" | "SU"))
            .and_then(|p| p.id_code.as_ref().or(non_empty_ref(&p.name)))
            .map(|s| VendorId::new(s.clone()))
            .unwrap_or_else(|| defaults.vendor_id.clone());

        let rfq_id = self
            .references
            .iter()
            .find(|r| r.qualifier == "RQ")
            .map(|r| r.value.clone());

        let header_delivery = self
            .dates
            .iter()
            .find(|d| d.qualifier == "002")
            .map(|d| d.date);

        let po_lines: Vec<PoLine> = self
            .lines
            .iter()
            .map(|l| PoLine {
                line_no: l.line_no,
                part_id: l.part_id.clone(),
                description: l.description.clone(),
                ordered_qty: l.ordered_qty,
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: l.unit,
                unit_price: l.unit_price,
                weight_kg_per_unit: None,
                wbs_id: l.wbs_id.clone(),
                expected_delivery: l.expected_delivery.or(header_delivery),
            })
            .collect();

        if let Some(r) = self.fx_rate
            && r <= Decimal::ZERO
        {
            return Err(WireError::X12Parse(format!(
                "850 CUR FX rate must be strictly positive, got {r}"
            )));
        }
        let fx_rate = if self.currency == defaults.functional_currency {
            if let Some(r) = self.fx_rate
                && r != Decimal::ONE
            {
                return Err(WireError::X12Parse(format!(
                    "850 currency {} matches functional currency but explicit CUR FX rate is {r} (expected 1)",
                    self.currency
                )));
            }
            Decimal::ONE
        } else {
            self.fx_rate.unwrap_or(defaults.fx_rate_to_functional)
        };

        let po = PurchaseOrder::draft(
            self.po_number.clone(),
            company,
            plant,
            vendor_id,
            self.currency,
            defaults.functional_currency,
            fx_rate,
            rfq_id,
            po_lines,
            actor,
            store,
            writer_id,
        )?;
        Ok(po)
    }

    pub fn to_segments(&self) -> Vec<X12Segment> {
        let mut segs = Vec::new();
        segs.push(X12Segment::new(
            "BEG",
            vec![
                self.purpose_code.clone(),
                self.order_type_code.clone(),
                self.po_number.clone(),
                String::new(),
                self.po_date.format("%Y%m%d").to_string(),
            ],
        ));
        let mut cur_elems = vec!["BY".to_string(), self.currency.as_str().to_string()];
        if let Some(fx) = self.fx_rate {
            cur_elems.push(fx.normalize().to_string());
        }
        segs.push(X12Segment::new("CUR", cur_elems));

        for r in &self.references {
            segs.push(X12Segment::new(
                "REF",
                vec![
                    r.qualifier.clone(),
                    r.value.clone(),
                    r.description.clone().unwrap_or_default(),
                ],
            ));
        }
        for d in &self.dates {
            segs.push(X12Segment::new(
                "DTM",
                vec![d.qualifier.clone(), d.date.format("%Y%m%d").to_string()],
            ));
        }
        for party in &self.parties {
            party.emit_segments(&mut segs);
        }

        let mut hash_qty = Decimal::ZERO;
        for line in &self.lines {
            hash_qty = hash_qty
                .checked_add(line.ordered_qty)
                .unwrap_or(Decimal::MAX);
            let mut po1 = vec![
                line.line_no.to_string(),
                line.ordered_qty.normalize().to_string(),
                unit_to_x12(line.unit).to_string(),
                line.unit_price.normalize().to_string(),
                "PE".to_string(),
                line.part_qualifier.clone(),
                line.part_id.as_str().to_string(),
            ];
            if let Some(ref vp) = line.vendor_part_id {
                po1.push("VP".to_string());
                po1.push(vp.clone());
            }
            segs.push(X12Segment::new("PO1", po1));
            if !line.description.is_empty() {
                segs.push(X12Segment::new(
                    "PID",
                    vec![
                        "F".to_string(),
                        String::new(),
                        String::new(),
                        String::new(),
                        line.description.clone(),
                    ],
                ));
            }
            if let Some(deliv) = line.expected_delivery {
                segs.push(X12Segment::new(
                    "DTM",
                    vec!["002".to_string(), deliv.format("%Y%m%d").to_string()],
                ));
            }
            if let Some(ref wbs) = line.wbs_id {
                segs.push(X12Segment::new(
                    "REF",
                    vec!["PJ".to_string(), wbs.as_str().to_string()],
                ));
            }
        }

        segs.push(X12Segment::new(
            "CTT",
            vec![
                self.lines.len().to_string(),
                hash_qty.normalize().to_string(),
            ],
        ));
        segs
    }

    pub fn to_interchange(&self, cfg: &X12EnvelopeConfig) -> X12Interchange {
        X12Interchange::single_transaction(cfg, "PO", "850", self.to_segments())
    }

    pub fn serialize(&self, cfg: &X12EnvelopeConfig) -> WireResult<String> {
        self.to_interchange(cfg).serialize()
    }

    pub fn from_transaction(tx: &StTransaction) -> WireResult<Self> {
        if tx.transaction_set_id != "850" {
            return Err(WireError::X12Parse(format!(
                "expected transaction set 850, got '{}'",
                tx.transaction_set_id
            )));
        }

        let mut purpose_code = String::new();
        let mut order_type_code = String::new();
        let mut po_number = String::new();
        let mut po_date: Option<NaiveDate> = None;
        let mut currency = Currency::USD;
        let mut fx_rate: Option<Decimal> = None;
        let mut references = Vec::new();
        let mut dates = Vec::new();
        let mut parties: Vec<X12Party> = Vec::new();
        let mut lines: Vec<Edi850Line> = Vec::new();
        let mut in_lines = false;
        let mut seen_cur = false;
        let mut ctt_count: Option<usize> = None;

        for seg in &tx.segments {
            match seg.id.as_str() {
                "BEG" => {
                    if po_date.is_some() {
                        return Err(WireError::X12Parse(
                            "850 transaction contains duplicate BEG segment".into(),
                        ));
                    }
                    purpose_code = seg.elem(1).to_string();
                    order_type_code = seg.elem(2).to_string();
                    po_number = seg.elem(3).to_string();
                    po_date = Some(parse_x12_date(seg.elem(5))?);
                }
                "CUR" => {
                    if in_lines {
                        return Err(WireError::X12Parse(
                            "850 CUR currency segment must appear in the header before PO1 lines"
                                .into(),
                        ));
                    }
                    if seen_cur {
                        return Err(WireError::X12Parse(
                            "850 transaction contains duplicate CUR segment".into(),
                        ));
                    }
                    seen_cur = true;
                    if !seg.elem(2).is_empty() {
                        currency = Currency::new(seg.elem(2))?;
                    }
                    if !seg.elem(3).is_empty() {
                        let parsed_fx: Decimal = seg.elem(3).parse()?;
                        if parsed_fx <= Decimal::ZERO {
                            return Err(WireError::X12Parse(format!(
                                "850 CUR03 FX rate must be strictly positive, got {parsed_fx}"
                            )));
                        }
                        fx_rate = Some(parsed_fx);
                    }
                }
                "REF" => {
                    let qual = seg.elem(1).to_string();
                    let val = seg.elem(2).to_string();
                    let desc = non_empty(seg.elem(3));
                    if in_lines {
                        if let Some(last) = lines.last_mut()
                            && qual == "PJ"
                            && !val.is_empty()
                        {
                            last.wbs_id = Some(WbsId::new(val));
                        }
                    } else {
                        references.push(X12Reference {
                            qualifier: qual,
                            value: val,
                            description: desc,
                        });
                    }
                }
                "DTM" => {
                    let qual = seg.elem(1).to_string();
                    let date = parse_x12_date(seg.elem(2))?;
                    if in_lines {
                        if let Some(last) = lines.last_mut()
                            && matches!(qual.as_str(), "002" | "010" | "068")
                        {
                            last.expected_delivery = Some(date);
                        }
                    } else {
                        dates.push(X12DateTimeRef {
                            qualifier: qual,
                            date,
                        });
                    }
                }
                "N1" => {
                    parties.push(X12Party {
                        role: seg.elem(1).to_string(),
                        name: seg.elem(2).to_string(),
                        id_qualifier: non_empty(seg.elem(3)),
                        id_code: non_empty(seg.elem(4)),
                        street: None,
                        street2: None,
                        city: None,
                        state: None,
                        postal_code: None,
                        country_iso2: None,
                    });
                }
                "N3" => {
                    if let Some(p) = parties.last_mut() {
                        p.street = non_empty(seg.elem(1));
                        p.street2 = non_empty(seg.elem(2));
                    }
                }
                "N4" => {
                    if let Some(p) = parties.last_mut() {
                        p.city = non_empty(seg.elem(1));
                        p.state = non_empty(seg.elem(2));
                        p.postal_code = non_empty(seg.elem(3));
                        p.country_iso2 = non_empty(seg.elem(4));
                    }
                }
                "PO1" => {
                    in_lines = true;
                    let line_no: u32 = seg
                        .elem(1)
                        .parse()
                        .unwrap_or((lines.len() + 1) as u32);
                    let ordered_qty: Decimal = seg.elem(2).parse()?;
                    if ordered_qty <= Decimal::ZERO {
                        return Err(WireError::X12Parse(format!(
                            "850 PO1 line {line_no} quantity must be positive, got {ordered_qty}"
                        )));
                    }
                    let unit = parse_x12_unit(seg.elem(3))?;
                    let raw_unit_price: Decimal = if seg.elem(4).is_empty() {
                        Decimal::ZERO
                    } else {
                        seg.elem(4).parse()?
                    };
                    if raw_unit_price < Decimal::ZERO {
                        return Err(WireError::X12Parse(format!(
                            "850 PO1 line {line_no} unit price cannot be negative, got {raw_unit_price}"
                        )));
                    }
                    let basis_divisor = parse_x12_price_basis_divisor(seg.elem(5), "PO1")?;
                    let unit_price = if basis_divisor == Decimal::ONE {
                        raw_unit_price
                    } else {
                        raw_unit_price
                            .checked_div(basis_divisor)
                            .ok_or_else(|| {
                                WireError::X12Parse(format!(
                                    "850 PO1 line {line_no} unit price division overflow ({raw_unit_price} / {basis_divisor})"
                                ))
                            })?
                            .normalize()
                    };
                    let (part_qual, part_id, vendor_part_id) = extract_po1_product_ids(seg)?;
                    lines.push(Edi850Line {
                        line_no,
                        ordered_qty,
                        unit,
                        unit_price,
                        part_qualifier: part_qual,
                        part_id,
                        vendor_part_id,
                        description: String::new(),
                        expected_delivery: None,
                        wbs_id: None,
                    });
                }
                "PID" => {
                    if let Some(last) = lines.last_mut() {
                        let desc = seg.elem(5);
                        if !desc.is_empty() {
                            if !last.description.is_empty() {
                                last.description.push(' ');
                            }
                            last.description.push_str(desc);
                        }
                    }
                }
                "CTT" => {
                    if ctt_count.is_some() {
                        return Err(WireError::X12Parse(
                            "850 transaction contains duplicate CTT segment".into(),
                        ));
                    }
                    if !seg.elem(1).is_empty() {
                        ctt_count = Some(seg.elem(1).parse::<usize>().map_err(|_| {
                            WireError::X12Parse(format!("invalid CTT01 count '{}'", seg.elem(1)))
                        })?);
                    }
                }
                _ => {}
            }
        }

        let po_date = po_date
            .ok_or_else(|| WireError::X12Parse("850 transaction missing mandatory BEG segment".into()))?;
        if po_number.trim().is_empty() {
            return Err(WireError::X12Parse("850 BEG03 PO number is empty".into()));
        }
        if let Some(expected) = ctt_count
            && expected != lines.len()
        {
            return Err(WireError::X12Parse(format!(
                "850 CTT01 line count mismatch: declared {expected}, actual {}",
                lines.len()
            )));
        }

        Ok(Self {
            purpose_code,
            order_type_code,
            po_number,
            po_date,
            currency,
            fx_rate,
            references,
            dates,
            parties,
            lines,
        })
    }

    pub fn parse(raw: &str) -> WireResult<(X12Interchange, Vec<Self>)> {
        let interchange = X12Interchange::parse(raw)?;
        let mut docs = Vec::new();
        for tx in interchange.transactions_of_type("850") {
            docs.push(Self::from_transaction(tx)?);
        }
        if docs.is_empty() {
            return Err(WireError::X12Parse(
                "X12 interchange contains no 850 transaction sets".into(),
            ));
        }
        Ok((interchange, docs))
    }
}

// ============================================================================
// EDI X12 855 — Purchase Order Acknowledgment (BAK, PO1, ACK)
// ============================================================================

/// ANSI X12 DE 668 Line Item Status Code in `ACK01`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AckStatusCode {
    /// `IA`: Item Accepted.
    ItemAccepted,
    /// `IC`: Item Accepted — Changes Made.
    ItemAcceptedChangesMade,
    /// `IR`: Item Rejected.
    ItemRejected,
    /// `DR`: Item Accepted — Date Rescheduled.
    ItemAcceptedDateRescheduled,
    /// `IB`: Item Backordered.
    ItemBackordered,
    /// Other valid X12 DE 668 status code.
    Other(String),
}

impl AckStatusCode {
    pub fn as_x12_code(&self) -> &str {
        match self {
            Self::ItemAccepted => "IA",
            Self::ItemAcceptedChangesMade => "IC",
            Self::ItemRejected => "IR",
            Self::ItemAcceptedDateRescheduled => "DR",
            Self::ItemBackordered => "IB",
            Self::Other(code) => code.as_str(),
        }
    }

    pub fn parse(code: &str) -> WireResult<Self> {
        match code.trim().to_ascii_uppercase().as_str() {
            "IA" => Ok(Self::ItemAccepted),
            "IC" => Ok(Self::ItemAcceptedChangesMade),
            "IR" => Ok(Self::ItemRejected),
            "DR" => Ok(Self::ItemAcceptedDateRescheduled),
            "IB" => Ok(Self::ItemBackordered),
            "" => Err(WireError::X12Parse("ACK01 status code cannot be empty".into())),
            other => Ok(Self::Other(other.to_string())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edi855AckDetail {
    pub status: AckStatusCode,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: Unit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date_qualifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_qualifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_id: Option<PartId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edi855Line {
    pub line_no: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub ordered_qty: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub acks: Vec<Edi855AckDetail>,
}

/// ANSI X12 `855` Purchase Order Acknowledgment transaction set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edi855 {
    pub purpose_code: String,
    /// `BAK02`: e.g. `"AC"` (Ack with Detail & Change), `"AD"` (Ack with Detail No Change), `"RJ"` (Rejected).
    pub ack_type: String,
    pub po_number: String,
    pub po_date: NaiveDate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_order_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ack_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<Currency>,
    pub references: Vec<X12Reference>,
    pub parties: Vec<X12Party>,
    pub lines: Vec<Edi855Line>,
}

impl Edi855 {
    pub fn to_segments(&self) -> Vec<X12Segment> {
        let mut segs = Vec::new();
        segs.push(X12Segment::new(
            "BAK",
            vec![
                self.purpose_code.clone(),
                self.ack_type.clone(),
                self.po_number.clone(),
                self.po_date.format("%Y%m%d").to_string(),
                String::new(),
                String::new(),
                String::new(),
                self.vendor_order_number.clone().unwrap_or_default(),
                self.ack_date
                    .map(|d| d.format("%Y%m%d").to_string())
                    .unwrap_or_default(),
            ],
        ));
        if let Some(ccy) = self.currency {
            segs.push(X12Segment::new(
                "CUR",
                vec!["SE".to_string(), ccy.as_str().to_string()],
            ));
        }
        for r in &self.references {
            segs.push(X12Segment::new(
                "REF",
                vec![
                    r.qualifier.clone(),
                    r.value.clone(),
                    r.description.clone().unwrap_or_default(),
                ],
            ));
        }
        for p in &self.parties {
            p.emit_segments(&mut segs);
        }
        for line in &self.lines {
            segs.push(X12Segment::new(
                "PO1",
                vec![
                    line.line_no.to_string(),
                    line.ordered_qty.normalize().to_string(),
                    unit_to_x12(line.unit).to_string(),
                    line.unit_price.normalize().to_string(),
                    "PE".to_string(),
                    "BP".to_string(),
                    line.part_id.as_str().to_string(),
                ],
            ));
            if let Some(ref desc) = line.description {
                segs.push(X12Segment::new(
                    "PID",
                    vec![
                        "F".to_string(),
                        String::new(),
                        String::new(),
                        String::new(),
                        desc.clone(),
                    ],
                ));
            }
            for ack in &line.acks {
                segs.push(X12Segment::new(
                    "ACK",
                    vec![
                        ack.status.as_x12_code().to_string(),
                        ack.quantity.normalize().to_string(),
                        unit_to_x12(ack.unit).to_string(),
                        ack.date_qualifier.clone().unwrap_or_default(),
                        ack.scheduled_date
                            .map(|d| d.format("%Y%m%d").to_string())
                            .unwrap_or_default(),
                        String::new(),
                        ack.part_qualifier.clone().unwrap_or_default(),
                        ack.part_id
                            .as_ref()
                            .map(|p| p.as_str().to_string())
                            .unwrap_or_default(),
                    ],
                ));
            }
        }
        segs.push(X12Segment::new("CTT", vec![self.lines.len().to_string()]));
        segs
    }

    pub fn to_interchange(&self, cfg: &X12EnvelopeConfig) -> X12Interchange {
        X12Interchange::single_transaction(cfg, "PR", "855", self.to_segments())
    }

    pub fn serialize(&self, cfg: &X12EnvelopeConfig) -> WireResult<String> {
        self.to_interchange(cfg).serialize()
    }

    pub fn from_transaction(tx: &StTransaction) -> WireResult<Self> {
        if tx.transaction_set_id != "855" {
            return Err(WireError::X12Parse(format!(
                "expected transaction set 855, got '{}'",
                tx.transaction_set_id
            )));
        }

        let mut purpose_code = String::new();
        let mut ack_type = String::new();
        let mut po_number = String::new();
        let mut po_date: Option<NaiveDate> = None;
        let mut vendor_order_number = None;
        let mut ack_date = None;
        let mut currency = None;
        let mut references = Vec::new();
        let mut parties: Vec<X12Party> = Vec::new();
        let mut lines: Vec<Edi855Line> = Vec::new();
        let mut in_lines = false;
        let mut seen_cur = false;
        let mut ctt_count: Option<usize> = None;

        for seg in &tx.segments {
            match seg.id.as_str() {
                "BAK" => {
                    if po_date.is_some() {
                        return Err(WireError::X12Parse(
                            "855 transaction contains duplicate BAK segment".into(),
                        ));
                    }
                    purpose_code = seg.elem(1).to_string();
                    ack_type = seg.elem(2).to_string();
                    po_number = seg.elem(3).to_string();
                    po_date = Some(parse_x12_date(seg.elem(4))?);
                    vendor_order_number = non_empty(seg.elem(8));
                    if !seg.elem(9).is_empty() {
                        ack_date = Some(parse_x12_date(seg.elem(9))?);
                    }
                }
                "CUR" => {
                    if in_lines {
                        return Err(WireError::X12Parse(
                            "855 CUR currency segment must appear in the header before PO1 lines"
                                .into(),
                        ));
                    }
                    if seen_cur {
                        return Err(WireError::X12Parse(
                            "855 transaction contains duplicate CUR segment".into(),
                        ));
                    }
                    seen_cur = true;
                    if !seg.elem(2).is_empty() {
                        currency = Some(Currency::new(seg.elem(2))?);
                    }
                    if !seg.elem(3).is_empty() {
                        let parsed_fx: Decimal = seg.elem(3).parse()?;
                        if parsed_fx <= Decimal::ZERO {
                            return Err(WireError::X12Parse(format!(
                                "855 CUR03 FX rate must be strictly positive, got {parsed_fx}"
                            )));
                        }
                    }
                }
                "REF" => {
                    references.push(X12Reference {
                        qualifier: seg.elem(1).to_string(),
                        value: seg.elem(2).to_string(),
                        description: non_empty(seg.elem(3)),
                    });
                }
                "N1" => {
                    parties.push(X12Party {
                        role: seg.elem(1).to_string(),
                        name: seg.elem(2).to_string(),
                        id_qualifier: non_empty(seg.elem(3)),
                        id_code: non_empty(seg.elem(4)),
                        street: None,
                        street2: None,
                        city: None,
                        state: None,
                        postal_code: None,
                        country_iso2: None,
                    });
                }
                "N3" => {
                    if let Some(p) = parties.last_mut() {
                        p.street = non_empty(seg.elem(1));
                        p.street2 = non_empty(seg.elem(2));
                    }
                }
                "N4" => {
                    if let Some(p) = parties.last_mut() {
                        p.city = non_empty(seg.elem(1));
                        p.state = non_empty(seg.elem(2));
                        p.postal_code = non_empty(seg.elem(3));
                        p.country_iso2 = non_empty(seg.elem(4));
                    }
                }
                "PO1" => {
                    in_lines = true;
                    let line_no: u32 = seg.elem(1).parse().unwrap_or((lines.len() + 1) as u32);
                    let ordered_qty: Decimal = seg.elem(2).parse()?;
                    if ordered_qty < Decimal::ZERO {
                        return Err(WireError::X12Parse(format!(
                            "855 PO1 line {line_no} quantity cannot be negative, got {ordered_qty}"
                        )));
                    }
                    let unit = parse_x12_unit(seg.elem(3))?;
                    let raw_unit_price: Decimal = if seg.elem(4).is_empty() {
                        Decimal::ZERO
                    } else {
                        seg.elem(4).parse()?
                    };
                    if raw_unit_price < Decimal::ZERO {
                        return Err(WireError::X12Parse(format!(
                            "855 PO1 line {line_no} unit price cannot be negative, got {raw_unit_price}"
                        )));
                    }
                    let basis_divisor = parse_x12_price_basis_divisor(seg.elem(5), "PO1")?;
                    let unit_price = if basis_divisor == Decimal::ONE {
                        raw_unit_price
                    } else {
                        raw_unit_price
                            .checked_div(basis_divisor)
                            .ok_or_else(|| {
                                WireError::X12Parse(format!(
                                    "855 PO1 line {line_no} unit price division overflow ({raw_unit_price} / {basis_divisor})"
                                ))
                            })?
                            .normalize()
                    };
                    let (_, part_id, _) = extract_po1_product_ids(seg)?;
                    lines.push(Edi855Line {
                        line_no,
                        ordered_qty,
                        unit,
                        unit_price,
                        part_id,
                        description: None,
                        acks: Vec::new(),
                    });
                }
                "PID" => {
                    if let Some(last) = lines.last_mut()
                        && !seg.elem(5).is_empty()
                    {
                        last.description = Some(seg.elem(5).to_string());
                    }
                }
                "ACK" => {
                    let last = lines.last_mut().ok_or_else(|| {
                        WireError::X12Parse("855 ACK segment encountered before any PO1 line".into())
                    })?;
                    let status = AckStatusCode::parse(seg.elem(1))?;
                    let quantity: Decimal = if seg.elem(2).is_empty() {
                        last.ordered_qty
                    } else {
                        seg.elem(2).parse()?
                    };
                    if quantity < Decimal::ZERO {
                        return Err(WireError::X12Parse(format!(
                            "855 ACK quantity cannot be negative, got {quantity}"
                        )));
                    }
                    let unit = if seg.elem(3).is_empty() {
                        last.unit
                    } else {
                        parse_x12_unit(seg.elem(3))?
                    };
                    let date_qualifier = non_empty(seg.elem(4));
                    let scheduled_date = if seg.elem(5).is_empty() {
                        None
                    } else {
                        Some(parse_x12_date(seg.elem(5))?)
                    };
                    let part_qualifier = non_empty(seg.elem(7));
                    let part_id = non_empty(seg.elem(8)).map(PartId::new);
                    last.acks.push(Edi855AckDetail {
                        status,
                        quantity,
                        unit,
                        date_qualifier,
                        scheduled_date,
                        part_qualifier,
                        part_id,
                    });
                }
                "CTT" => {
                    if ctt_count.is_some() {
                        return Err(WireError::X12Parse(
                            "855 transaction contains duplicate CTT segment".into(),
                        ));
                    }
                    if !seg.elem(1).is_empty() {
                        ctt_count = Some(seg.elem(1).parse::<usize>().map_err(|_| {
                            WireError::X12Parse(format!("invalid CTT01 count '{}'", seg.elem(1)))
                        })?);
                    }
                }
                _ => {}
            }
        }

        let po_date = po_date
            .ok_or_else(|| WireError::X12Parse("855 transaction missing mandatory BAK segment".into()))?;
        if po_number.trim().is_empty() {
            return Err(WireError::X12Parse("855 BAK03 PO number is empty".into()));
        }
        if let Some(expected) = ctt_count
            && expected != lines.len()
        {
            return Err(WireError::X12Parse(format!(
                "855 CTT01 line count mismatch: declared {expected}, actual {}",
                lines.len()
            )));
        }

        Ok(Self {
            purpose_code,
            ack_type,
            po_number,
            po_date,
            vendor_order_number,
            ack_date,
            currency,
            references,
            parties,
            lines,
        })
    }

    pub fn parse(raw: &str) -> WireResult<(X12Interchange, Vec<Self>)> {
        let interchange = X12Interchange::parse(raw)?;
        let mut docs = Vec::new();
        for tx in interchange.transactions_of_type("855") {
            docs.push(Self::from_transaction(tx)?);
        }
        if docs.is_empty() {
            return Err(WireError::X12Parse(
                "X12 interchange contains no 855 transaction sets".into(),
            ));
        }
        Ok((interchange, docs))
    }
}

// ============================================================================
// EDI X12 856 — Advance Ship Notice (BSN + Hierarchical HL S -> O -> P -> I)
// ============================================================================

/// `TD1` Carrier Details (Quantity and Weight).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsnCarrierPackaging {
    pub packaging_code: String,
    pub lading_qty: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight_qualifier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight_unit: Option<Unit>,
}

/// `TD5` Carrier Details (Routing Sequence / Transit Time).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsnCarrierRouting {
    pub routing_seq_code: String,
    pub id_code_qualifier: String,
    pub carrier_scac: String,
    pub transport_method: String,
    pub carrier_name: String,
}

/// `HL` Level `I` — Item loop (`LIN`, `SN1`, optional `PID`/`MAN`/`REF`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsnItem {
    pub line_no: u32,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_part_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default)]
    pub serial_nos: Vec<SerialNo>,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity_shipped: Decimal,
    pub unit: Unit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_ordered: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// `HL` Level `P` — Pack / Container loop with SSCC-18 (`MAN*GM*...`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsnPack {
    /// GS1-128 / SSCC-18 Serial Shipping Container Code (`MAN01="GM"`).
    pub sscc18: String,
    #[serde(default)]
    pub extra_marks: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packaging: Option<AsnCarrierPackaging>,
    pub items: Vec<AsnItem>,
}

/// `HL` Level `O` — Order loop (`PRF`, child `P` packs and/or direct `I` items).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsnOrder {
    pub po_number: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub po_date: Option<NaiveDate>,
    pub references: Vec<X12Reference>,
    pub parties: Vec<X12Party>,
    pub packs: Vec<AsnPack>,
    #[serde(default)]
    pub direct_items: Vec<AsnItem>,
}

/// `HL` Level `S` — Shipment root loop (`TD1`, `TD5`, `REF`, `DTM`, `N1`, child `O` orders).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsnShipment {
    pub packaging: Vec<AsnCarrierPackaging>,
    pub routing: Vec<AsnCarrierRouting>,
    pub references: Vec<X12Reference>,
    pub dates: Vec<X12DateTimeRef>,
    pub parties: Vec<X12Party>,
    pub orders: Vec<AsnOrder>,
}

/// ANSI X12 `856` Advance Ship Notice (ASN) transaction set with full `S -> O -> P -> I` hierarchy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edi856 {
    pub purpose_code: String,
    pub shipment_id: String,
    pub ship_notice_date: NaiveDate,
    pub ship_notice_time: String,
    /// `BSN05` hierarchical structure code (`"0001"` = Shipment, Order, Packaging, Item).
    pub hierarchical_structure_code: String,
    pub shipment: AsnShipment,
}

impl Edi856 {
    pub fn to_segments(&self) -> Vec<X12Segment> {
        let mut segs = Vec::new();
        segs.push(X12Segment::new(
            "BSN",
            vec![
                self.purpose_code.clone(),
                self.shipment_id.clone(),
                self.ship_notice_date.format("%Y%m%d").to_string(),
                self.ship_notice_time.clone(),
                self.hierarchical_structure_code.clone(),
            ],
        ));

        let mut next_hl: u32 = 1;
        let ship_hl = next_hl;
        next_hl += 1;
        let ship_has_children = if self.shipment.orders.is_empty() {
            "0"
        } else {
            "1"
        };
        segs.push(X12Segment::new(
            "HL",
            vec![
                ship_hl.to_string(),
                String::new(),
                "S".to_string(),
                ship_has_children.to_string(),
            ],
        ));
        for td1 in &self.shipment.packaging {
            segs.push(emit_td1(td1));
        }
        for td5 in &self.shipment.routing {
            segs.push(X12Segment::new(
                "TD5",
                vec![
                    td5.routing_seq_code.clone(),
                    td5.id_code_qualifier.clone(),
                    td5.carrier_scac.clone(),
                    td5.transport_method.clone(),
                    td5.carrier_name.clone(),
                ],
            ));
        }
        for r in &self.shipment.references {
            segs.push(X12Segment::new(
                "REF",
                vec![
                    r.qualifier.clone(),
                    r.value.clone(),
                    r.description.clone().unwrap_or_default(),
                ],
            ));
        }
        for d in &self.shipment.dates {
            segs.push(X12Segment::new(
                "DTM",
                vec![d.qualifier.clone(), d.date.format("%Y%m%d").to_string()],
            ));
        }
        for p in &self.shipment.parties {
            p.emit_segments(&mut segs);
        }

        for order in &self.shipment.orders {
            let order_hl = next_hl;
            next_hl += 1;
            let order_has_children =
                if order.packs.is_empty() && order.direct_items.is_empty() {
                    "0"
                } else {
                    "1"
                };
            segs.push(X12Segment::new(
                "HL",
                vec![
                    order_hl.to_string(),
                    ship_hl.to_string(),
                    "O".to_string(),
                    order_has_children.to_string(),
                ],
            ));
            segs.push(X12Segment::new(
                "PRF",
                vec![
                    order.po_number.clone(),
                    String::new(),
                    String::new(),
                    order
                        .po_date
                        .map(|d| d.format("%Y%m%d").to_string())
                        .unwrap_or_default(),
                ],
            ));
            for r in &order.references {
                segs.push(X12Segment::new(
                    "REF",
                    vec![
                        r.qualifier.clone(),
                        r.value.clone(),
                        r.description.clone().unwrap_or_default(),
                    ],
                ));
            }
            for p in &order.parties {
                p.emit_segments(&mut segs);
            }

            for pack in &order.packs {
                let pack_hl = next_hl;
                next_hl += 1;
                let pack_has_children = if pack.items.is_empty() { "0" } else { "1" };
                segs.push(X12Segment::new(
                    "HL",
                    vec![
                        pack_hl.to_string(),
                        order_hl.to_string(),
                        "P".to_string(),
                        pack_has_children.to_string(),
                    ],
                ));
                if let Some(ref td1) = pack.packaging {
                    segs.push(emit_td1(td1));
                }
                if !pack.sscc18.is_empty() {
                    segs.push(X12Segment::new(
                        "MAN",
                        vec!["GM".to_string(), pack.sscc18.clone()],
                    ));
                }
                for (q, v) in &pack.extra_marks {
                    segs.push(X12Segment::new("MAN", vec![q.clone(), v.clone()]));
                }

                for item in &pack.items {
                    let item_hl = next_hl;
                    next_hl += 1;
                    emit_asn_item(item_hl, pack_hl, item, &mut segs);
                }
            }

            for item in &order.direct_items {
                let item_hl = next_hl;
                next_hl += 1;
                emit_asn_item(item_hl, order_hl, item, &mut segs);
            }
        }

        let total_hl = (next_hl - 1) as usize;
        segs.push(X12Segment::new("CTT", vec![total_hl.to_string()]));
        segs
    }

    pub fn to_interchange(&self, cfg: &X12EnvelopeConfig) -> X12Interchange {
        X12Interchange::single_transaction(cfg, "SH", "856", self.to_segments())
    }

    pub fn serialize(&self, cfg: &X12EnvelopeConfig) -> WireResult<String> {
        self.to_interchange(cfg).serialize()
    }

    pub fn from_transaction(tx: &StTransaction) -> WireResult<Self> {
        if tx.transaction_set_id != "856" {
            return Err(WireError::X12Parse(format!(
                "expected transaction set 856, got '{}'",
                tx.transaction_set_id
            )));
        }

        let mut purpose_code = String::new();
        let mut shipment_id = String::new();
        let mut ship_notice_date: Option<NaiveDate> = None;
        let mut ship_notice_time = String::new();
        let mut hierarchical_structure_code = "0001".to_string();
        let mut ctt_hl_count: Option<usize> = None;

        #[derive(Debug)]
        struct RawHlNode {
            id: String,
            parent_id: String,
            level: String,
            segments: Vec<X12Segment>,
        }

        let mut nodes: Vec<RawHlNode> = Vec::new();
        for seg in &tx.segments {
            match seg.id.as_str() {
                "BSN" => {
                    if ship_notice_date.is_some() {
                        return Err(WireError::X12Parse(
                            "856 transaction contains duplicate BSN segment".into(),
                        ));
                    }
                    purpose_code = seg.elem(1).to_string();
                    shipment_id = seg.elem(2).to_string();
                    ship_notice_date = Some(parse_x12_date(seg.elem(3))?);
                    ship_notice_time = seg.elem(4).to_string();
                    if !seg.elem(5).is_empty() {
                        hierarchical_structure_code = seg.elem(5).to_string();
                    }
                }
                "HL" => {
                    nodes.push(RawHlNode {
                        id: seg.elem(1).trim().to_string(),
                        parent_id: seg.elem(2).trim().to_string(),
                        level: seg.elem(3).trim().to_ascii_uppercase(),
                        segments: Vec::new(),
                    });
                }
                "CTT" => {
                    if ctt_hl_count.is_some() {
                        return Err(WireError::X12Parse(
                            "856 transaction contains duplicate CTT segment".into(),
                        ));
                    }
                    if !seg.elem(1).is_empty() {
                        ctt_hl_count = Some(seg.elem(1).parse::<usize>().map_err(|_| {
                            WireError::X12Parse(format!("invalid 856 CTT01 '{}'", seg.elem(1)))
                        })?);
                    }
                }
                _ => {
                    if let Some(cur) = nodes.last_mut() {
                        cur.segments.push(seg.clone());
                    }
                }
            }
        }

        let ship_notice_date = ship_notice_date
            .ok_or_else(|| WireError::X12Parse("856 transaction missing mandatory BSN segment".into()))?;
        if shipment_id.trim().is_empty() {
            return Err(WireError::X12Parse("856 BSN02 shipment ID is empty".into()));
        }
        if let Some(expected) = ctt_hl_count
            && expected != nodes.len()
        {
            return Err(WireError::X12Parse(format!(
                "856 CTT01 HL count mismatch: declared {expected}, actual {}",
                nodes.len()
            )));
        }

        // Map each HL id to its parsed hierarchy index and validate parent links.
        let mut id_to_level: BTreeMap<String, String> = BTreeMap::new();
        let mut shipment_hl_id: Option<String> = None;
        let mut shipment: Option<AsnShipment> = None;

        // Track order indices by HL id, and (order_idx, pack_idx) by Pack HL id.
        let mut order_idx_by_hl: BTreeMap<String, usize> = BTreeMap::new();
        let mut pack_idx_by_hl: BTreeMap<String, (usize, usize)> = BTreeMap::new();

        for node in &nodes {
            if node.id.is_empty() {
                return Err(WireError::X12Parse("856 HL01 node ID cannot be empty".into()));
            }
            if id_to_level.contains_key(&node.id) {
                return Err(WireError::X12Parse(format!(
                    "856 duplicate HL ID '{}'",
                    node.id
                )));
            }
            match node.level.as_str() {
                "S" => {
                    if shipment.is_some() {
                        return Err(WireError::X12Parse(format!(
                            "856 duplicate Shipment (S) HL '{}'",
                            node.id
                        )));
                    }
                    if !node.parent_id.is_empty() {
                        return Err(WireError::X12Parse(format!(
                            "856 shipment HL '{}' must not have a parent",
                            node.id
                        )));
                    }
                    let mut s = AsnShipment {
                        packaging: Vec::new(),
                        routing: Vec::new(),
                        references: Vec::new(),
                        dates: Vec::new(),
                        parties: Vec::new(),
                        orders: Vec::new(),
                    };
                    parse_shipment_segments(&node.segments, &mut s)?;
                    shipment = Some(s);
                    shipment_hl_id = Some(node.id.clone());
                }
                "O" => {
                    let expected_parent = shipment_hl_id.as_deref().ok_or_else(|| {
                        WireError::X12Parse("856 Order HL encountered before Shipment HL".into())
                    })?;
                    if node.parent_id != expected_parent {
                        return Err(WireError::X12Parse(format!(
                            "856 Order HL '{}' references parent '{}', expected Shipment HL '{expected_parent}'",
                            node.id, node.parent_id
                        )));
                    }
                    let order = parse_order_segments(&node.segments)?;
                    let ship = shipment.as_mut().ok_or_else(|| {
                        WireError::X12Parse("856 Order HL encountered before Shipment HL".into())
                    })?;
                    let o_idx = ship.orders.len();
                    ship.orders.push(order);
                    order_idx_by_hl.insert(node.id.clone(), o_idx);
                }
                "P" | "T" => {
                    let o_idx = if let Some(&idx) = order_idx_by_hl.get(&node.parent_id) {
                        idx
                    } else if node.level == "P"
                        && id_to_level.get(&node.parent_id).map(String::as_str) == Some("T")
                        && let Some(&(idx, _)) = pack_idx_by_hl.get(&node.parent_id)
                    {
                        idx
                    } else {
                        return Err(WireError::X12Parse(format!(
                            "856 Pack HL '{}' references unknown Order parent HL '{}'",
                            node.id, node.parent_id
                        )));
                    };
                    let pack = parse_pack_segments(&node.segments)?;
                    let ship = shipment.as_mut().ok_or_else(|| {
                        WireError::X12Parse("856 Pack HL encountered before Shipment HL".into())
                    })?;
                    let order = ship.orders.get_mut(o_idx).ok_or_else(|| {
                        WireError::X12Parse(format!(
                            "856 Pack HL '{}' references invalid Order index {o_idx}",
                            node.id
                        ))
                    })?;
                    let p_idx = order.packs.len();
                    order.packs.push(pack);
                    pack_idx_by_hl.insert(node.id.clone(), (o_idx, p_idx));
                }
                "I" => {
                    let item = parse_item_segments(&node.segments)?;
                    let ship = shipment.as_mut().ok_or_else(|| {
                        WireError::X12Parse("856 Item HL encountered before Shipment HL".into())
                    })?;
                    if let Some(&(o_idx, p_idx)) = pack_idx_by_hl.get(&node.parent_id) {
                        let pack = ship
                            .orders
                            .get_mut(o_idx)
                            .and_then(|o| o.packs.get_mut(p_idx))
                            .ok_or_else(|| {
                                WireError::X12Parse(format!(
                                    "856 Item HL '{}' references invalid Pack parent HL '{}'",
                                    node.id, node.parent_id
                                ))
                            })?;
                        pack.items.push(item);
                    } else if let Some(&o_idx) = order_idx_by_hl.get(&node.parent_id) {
                        let order = ship.orders.get_mut(o_idx).ok_or_else(|| {
                            WireError::X12Parse(format!(
                                "856 Item HL '{}' references invalid Order parent HL '{}'",
                                node.id, node.parent_id
                            ))
                        })?;
                        order.direct_items.push(item);
                    } else {
                        return Err(WireError::X12Parse(format!(
                            "856 Item HL '{}' references unknown parent HL '{}'",
                            node.id, node.parent_id
                        )));
                    }
                }
                other => {
                    return Err(WireError::X12Parse(format!(
                        "856 unsupported HL level code '{other}' on HL '{}'",
                        node.id
                    )));
                }
            }
            id_to_level.insert(node.id.clone(), node.level.clone());
        }

        let shipment = shipment
            .ok_or_else(|| WireError::X12Parse("856 transaction missing Shipment (S) HL loop".into()))?;

        Ok(Self {
            purpose_code,
            shipment_id,
            ship_notice_date,
            ship_notice_time,
            hierarchical_structure_code,
            shipment,
        })
    }

    pub fn parse(raw: &str) -> WireResult<(X12Interchange, Vec<Self>)> {
        let interchange = X12Interchange::parse(raw)?;
        let mut docs = Vec::new();
        for tx in interchange.transactions_of_type("856") {
            docs.push(Self::from_transaction(tx)?);
        }
        if docs.is_empty() {
            return Err(WireError::X12Parse(
                "X12 interchange contains no 856 transaction sets".into(),
            ));
        }
        Ok((interchange, docs))
    }
}

fn emit_td1(td1: &AsnCarrierPackaging) -> X12Segment {
    X12Segment::new(
        "TD1",
        vec![
            td1.packaging_code.clone(),
            td1.lading_qty.to_string(),
            String::new(),
            String::new(),
            String::new(),
            td1.weight_qualifier.clone().unwrap_or_default(),
            td1.weight
                .map(|w| w.normalize().to_string())
                .unwrap_or_default(),
            td1.weight_unit
                .map(|u| unit_to_x12(u).to_string())
                .unwrap_or_default(),
        ],
    )
}

fn parse_td1(seg: &X12Segment) -> WireResult<AsnCarrierPackaging> {
    let lading_qty = if seg.elem(2).is_empty() {
        1
    } else {
        seg.elem(2).parse::<u32>().map_err(|_| {
            WireError::X12Parse(format!("invalid TD102 lading qty '{}'", seg.elem(2)))
        })?
    };
    let weight = if seg.elem(7).is_empty() {
        None
    } else {
        let w = seg.elem(7).parse::<Decimal>()?;
        if w < Decimal::ZERO {
            return Err(WireError::X12Parse(format!(
                "856 TD107 weight cannot be negative, got {w}"
            )));
        }
        Some(w)
    };
    let weight_unit = if seg.elem(8).is_empty() {
        None
    } else {
        Some(parse_x12_unit(seg.elem(8))?)
    };
    Ok(AsnCarrierPackaging {
        packaging_code: seg.elem(1).to_string(),
        lading_qty,
        weight_qualifier: non_empty(seg.elem(6)),
        weight,
        weight_unit,
    })
}

fn emit_asn_item(item_hl: u32, parent_hl: u32, item: &AsnItem, segs: &mut Vec<X12Segment>) {
    segs.push(X12Segment::new(
        "HL",
        vec![
            item_hl.to_string(),
            parent_hl.to_string(),
            "I".to_string(),
            "0".to_string(),
        ],
    ));
    let mut lin = vec![
        item.line_no.to_string(),
        "BP".to_string(),
        item.part_id.as_str().to_string(),
    ];
    if let Some(ref vp) = item.vendor_part_id {
        lin.push("VP".to_string());
        lin.push(vp.clone());
    }
    if let Some(ref lot) = item.lot_id {
        lin.push("LT".to_string());
        lin.push(lot.as_str().to_string());
    }
    segs.push(X12Segment::new("LIN", lin));

    let mut sn1 = vec![
        item.line_no.to_string(),
        item.quantity_shipped.normalize().to_string(),
        unit_to_x12(item.unit).to_string(),
    ];
    if let Some(ord) = item.quantity_ordered {
        sn1.push(String::new());
        sn1.push(ord.normalize().to_string());
        sn1.push(unit_to_x12(item.unit).to_string());
    }
    segs.push(X12Segment::new("SN1", sn1));

    if let Some(ref desc) = item.description {
        segs.push(X12Segment::new(
            "PID",
            vec![
                "F".to_string(),
                String::new(),
                String::new(),
                String::new(),
                desc.clone(),
            ],
        ));
    }
    for sn in &item.serial_nos {
        segs.push(X12Segment::new(
            "MAN",
            vec!["SM".to_string(), sn.as_str().to_string()],
        ));
    }
}

fn parse_shipment_segments(segs: &[X12Segment], s: &mut AsnShipment) -> WireResult<()> {
    for seg in segs {
        match seg.id.as_str() {
            "TD1" => s.packaging.push(parse_td1(seg)?),
            "TD5" => s.routing.push(AsnCarrierRouting {
                routing_seq_code: seg.elem(1).to_string(),
                id_code_qualifier: seg.elem(2).to_string(),
                carrier_scac: seg.elem(3).to_string(),
                transport_method: seg.elem(4).to_string(),
                carrier_name: seg.elem(5).to_string(),
            }),
            "REF" => s.references.push(X12Reference {
                qualifier: seg.elem(1).to_string(),
                value: seg.elem(2).to_string(),
                description: non_empty(seg.elem(3)),
            }),
            "DTM" => s.dates.push(X12DateTimeRef {
                qualifier: seg.elem(1).to_string(),
                date: parse_x12_date(seg.elem(2))?,
            }),
            "N1" => s.parties.push(X12Party {
                role: seg.elem(1).to_string(),
                name: seg.elem(2).to_string(),
                id_qualifier: non_empty(seg.elem(3)),
                id_code: non_empty(seg.elem(4)),
                street: None,
                street2: None,
                city: None,
                state: None,
                postal_code: None,
                country_iso2: None,
            }),
            "N3" => {
                if let Some(p) = s.parties.last_mut() {
                    p.street = non_empty(seg.elem(1));
                    p.street2 = non_empty(seg.elem(2));
                }
            }
            "N4" => {
                if let Some(p) = s.parties.last_mut() {
                    p.city = non_empty(seg.elem(1));
                    p.state = non_empty(seg.elem(2));
                    p.postal_code = non_empty(seg.elem(3));
                    p.country_iso2 = non_empty(seg.elem(4));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn parse_order_segments(segs: &[X12Segment]) -> WireResult<AsnOrder> {
    let mut po_number = String::new();
    let mut po_date = None;
    let mut references = Vec::new();
    let mut parties: Vec<X12Party> = Vec::new();

    for seg in segs {
        match seg.id.as_str() {
            "PRF" => {
                po_number = seg.elem(1).to_string();
                if !seg.elem(4).is_empty() {
                    po_date = Some(parse_x12_date(seg.elem(4))?);
                }
            }
            "REF" => references.push(X12Reference {
                qualifier: seg.elem(1).to_string(),
                value: seg.elem(2).to_string(),
                description: non_empty(seg.elem(3)),
            }),
            "N1" => parties.push(X12Party {
                role: seg.elem(1).to_string(),
                name: seg.elem(2).to_string(),
                id_qualifier: non_empty(seg.elem(3)),
                id_code: non_empty(seg.elem(4)),
                street: None,
                street2: None,
                city: None,
                state: None,
                postal_code: None,
                country_iso2: None,
            }),
            "N3" => {
                if let Some(p) = parties.last_mut() {
                    p.street = non_empty(seg.elem(1));
                    p.street2 = non_empty(seg.elem(2));
                }
            }
            "N4" => {
                if let Some(p) = parties.last_mut() {
                    p.city = non_empty(seg.elem(1));
                    p.state = non_empty(seg.elem(2));
                    p.postal_code = non_empty(seg.elem(3));
                    p.country_iso2 = non_empty(seg.elem(4));
                }
            }
            _ => {}
        }
    }
    if po_number.is_empty() {
        return Err(WireError::X12Parse(
            "856 Order (O) HL loop missing mandatory PRF01 PO number".into(),
        ));
    }
    Ok(AsnOrder {
        po_number,
        po_date,
        references,
        parties,
        packs: Vec::new(),
        direct_items: Vec::new(),
    })
}

fn parse_pack_segments(segs: &[X12Segment]) -> WireResult<AsnPack> {
    let mut sscc18 = String::new();
    let mut extra_marks = Vec::new();
    let mut packaging = None;

    for seg in segs {
        match seg.id.as_str() {
            "MAN" => {
                let q = seg.elem(1);
                let v = seg.elem(2);
                if q == "GM" && sscc18.is_empty() {
                    sscc18 = v.to_string();
                } else {
                    extra_marks.push((q.to_string(), v.to_string()));
                }
            }
            "TD1" => {
                packaging = Some(parse_td1(seg)?);
            }
            _ => {}
        }
    }

    Ok(AsnPack {
        sscc18,
        extra_marks,
        packaging,
        items: Vec::new(),
    })
}

fn parse_item_segments(segs: &[X12Segment]) -> WireResult<AsnItem> {
    let mut line_no: u32 = 1;
    let mut part_id: Option<PartId> = None;
    let mut vendor_part_id: Option<String> = None;
    let mut lot_id: Option<LotId> = None;
    let mut serial_nos: Vec<SerialNo> = Vec::new();
    let mut quantity_shipped: Option<Decimal> = None;
    let mut unit: Option<Unit> = None;
    let mut quantity_ordered: Option<Decimal> = None;
    let mut description: Option<String> = None;

    for seg in segs {
        match seg.id.as_str() {
            "LIN" => {
                if let Ok(n) = seg.elem(1).parse::<u32>() {
                    line_no = n;
                }
                let mut buyer_part: Option<PartId> = None;
                let mut vendor_part: Option<PartId> = None;
                let mut fallback_part: Option<PartId> = None;
                let mut idx = 2usize;
                while idx < seg.elements.len() {
                    let q = seg.elem(idx);
                    let v = seg.elem(idx + 1);
                    if !v.is_empty() {
                        match q {
                            "BP" | "SK" | "IN" | "MG" => {
                                if buyer_part.is_none() {
                                    buyer_part = Some(PartId::new(v));
                                }
                            }
                            "VP" | "VN" => {
                                vendor_part_id = Some(v.to_string());
                                if vendor_part.is_none() {
                                    vendor_part = Some(PartId::new(v));
                                }
                            }
                            "LT" => lot_id = Some(LotId::new(v)),
                            "SN" => serial_nos.push(SerialNo::new(v)),
                            _ => {
                                if fallback_part.is_none() {
                                    fallback_part = Some(PartId::new(v));
                                }
                            }
                        }
                    }
                    idx += 2;
                }
                if part_id.is_none() {
                    part_id = buyer_part.or(vendor_part).or(fallback_part);
                }
            }
            "SN1" => {
                if !seg.elem(1).is_empty()
                    && let Ok(n) = seg.elem(1).parse::<u32>()
                {
                    line_no = n;
                }
                let q_shipped: Decimal = seg.elem(2).parse()?;
                if q_shipped < Decimal::ZERO {
                    return Err(WireError::X12Parse(format!(
                        "856 SN102 quantity shipped cannot be negative, got {q_shipped}"
                    )));
                }
                quantity_shipped = Some(q_shipped);
                unit = Some(parse_x12_unit(seg.elem(3))?);
                if !seg.elem(5).is_empty() {
                    let q_ordered: Decimal = seg.elem(5).parse()?;
                    if q_ordered < Decimal::ZERO {
                        return Err(WireError::X12Parse(format!(
                            "856 SN105 quantity ordered cannot be negative, got {q_ordered}"
                        )));
                    }
                    quantity_ordered = Some(q_ordered);
                }
            }
            "PID" => {
                if !seg.elem(5).is_empty() {
                    description = Some(seg.elem(5).to_string());
                }
            }
            "MAN" => {
                if matches!(seg.elem(1), "SM" | "SN" | "S") && !seg.elem(2).is_empty() {
                    serial_nos.push(SerialNo::new(seg.elem(2)));
                }
            }
            "REF" if seg.elem(1) == "LT" && !seg.elem(2).is_empty() => {
                lot_id = Some(LotId::new(seg.elem(2)));
            }
            _ => {}
        }
    }

    Ok(AsnItem {
        line_no,
        part_id: part_id
            .ok_or_else(|| WireError::X12Parse("856 Item (I) HL missing LIN part ID".into()))?,
        vendor_part_id,
        lot_id,
        serial_nos,
        quantity_shipped: quantity_shipped
            .ok_or_else(|| WireError::X12Parse("856 Item (I) HL missing SN1 quantity".into()))?,
        unit: unit.ok_or_else(|| WireError::X12Parse("856 Item (I) HL missing SN1 UOM".into()))?,
        quantity_ordered,
        description,
    })
}

// ============================================================================
// EDI X12 810 — Invoice <-> Canonical bomcad_erp_core::TaxInvoice
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edi810Line {
    pub line_no: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    pub part_id: PartId,
    pub description: String,
    #[serde(default)]
    pub taxes: Vec<X12TaxInfo>,
}

/// ANSI X12 `810` Invoice transaction set (`BIG`, `N1`, `IT1`, `TDS`, `TXI`, `CAD`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edi810 {
    pub invoice_date: NaiveDate,
    pub invoice_number: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub po_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub po_number: Option<String>,
    /// `BIG07`: `"DI"` (Debit Invoice) or `"CR"` (Credit Memo).
    pub transaction_type: String,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_rate: Option<Decimal>,
    pub references: Vec<X12Reference>,
    pub parties: Vec<X12Party>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_terms: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_days: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_date: Option<NaiveDate>,
    pub lines: Vec<Edi810Line>,
    /// `TDS01` decoded monetary grand total.
    #[serde(with = "rust_decimal::serde::str")]
    pub total_amount: Decimal,
    pub summary_taxes: Vec<X12TaxInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carrier: Option<X12CarrierDetail>,
}

impl Edi810 {
    /// Builds an X12 `810` Invoice from a canonical [`bomcad_erp_core::TaxInvoice`].
    pub fn from_tax_invoice(inv: &TaxInvoice, carrier: Option<X12CarrierDetail>) -> Self {
        let mut references = vec![
            X12Reference {
                qualifier: "CO".to_string(),
                value: inv.company.as_str().to_string(),
                description: Some("COMPANY".to_string()),
            },
            X12Reference {
                qualifier: "SE".to_string(),
                value: inv.series.clone(),
                description: Some("SERIES".to_string()),
            },
            X12Reference {
                qualifier: "FO".to_string(),
                value: inv.folio.clone(),
                description: Some("FOLIO".to_string()),
            },
        ];
        if let Some(ref so) = inv.reference_so {
            references.push(X12Reference {
                qualifier: "SO".to_string(),
                value: so.clone(),
                description: Some("SALES_ORDER".to_string()),
            });
        }
        if let Some(ref wbs) = inv.wbs_id {
            references.push(X12Reference {
                qualifier: "PJ".to_string(),
                value: wbs.as_str().to_string(),
                description: Some("WBS".to_string()),
            });
        }

        let parties = vec![
            X12Party::from_party_tax_info("SE", &inv.seller),
            X12Party::from_party_tax_info("BY", &inv.buyer),
        ];

        let lines = inv
            .lines
            .iter()
            .map(|l| {
                let mut taxes = Vec::new();
                let has_non_default_tax_cat = !l.tax_category.trim().is_empty()
                    && !l.tax_category.trim().eq_ignore_ascii_case("Z");
                if !l.tax_amount.is_zero() || !l.tax_rate.is_zero() || has_non_default_tax_cat {
                    taxes.push(X12TaxInfo {
                        tax_type: if inv.seller.country_iso2.eq_ignore_ascii_case("US") {
                            "TX".to_string()
                        } else {
                            "VA".to_string()
                        },
                        amount: l.tax_amount,
                        percent: Some((l.tax_rate * Decimal::from(100)).normalize()),
                        tax_category: Some(l.tax_category.clone()),
                    });
                }
                if !l.withholding_amount.is_zero() || !l.withholding_rate.is_zero() {
                    taxes.push(X12TaxInfo {
                        tax_type: "WT".to_string(),
                        amount: l.withholding_amount,
                        percent: (!l.withholding_rate.is_zero())
                            .then(|| (l.withholding_rate * Decimal::from(100)).normalize()),
                        tax_category: Some("WH".to_string()),
                    });
                }
                Edi810Line {
                    line_no: l.line_no,
                    quantity: l.quantity,
                    unit: l.unit,
                    unit_price: l.unit_price,
                    part_id: l.part_id.clone(),
                    description: l.description.clone(),
                    taxes,
                }
            })
            .collect();

        let mut summary_taxes = Vec::new();
        if !inv.tax_total.is_zero() {
            let tax_type = if inv.seller.country_iso2.eq_ignore_ascii_case("US") {
                "TX".to_string()
            } else {
                "VA".to_string()
            };
            let mut grouped: BTreeMap<(String, Decimal), Decimal> = BTreeMap::new();
            for l in &inv.lines {
                if !l.tax_amount.is_zero() || !l.tax_rate.is_zero() {
                    let key = (l.tax_category.clone(), l.tax_rate.normalize());
                    *grouped.entry(key).or_insert(Decimal::ZERO) += l.tax_amount;
                }
            }
            if grouped.is_empty() {
                summary_taxes.push(X12TaxInfo {
                    tax_type,
                    amount: inv.tax_total,
                    percent: None,
                    tax_category: Some("S".to_string()),
                });
            } else {
                for ((cat, rate), amt) in grouped {
                    summary_taxes.push(X12TaxInfo {
                        tax_type: tax_type.clone(),
                        amount: amt,
                        percent: Some((rate * Decimal::from(100)).normalize()),
                        tax_category: Some(cat),
                    });
                }
            }
        }
        if !inv.withholding_total.is_zero() {
            summary_taxes.push(X12TaxInfo {
                tax_type: "WT".to_string(),
                amount: inv.withholding_total,
                percent: None,
                tax_category: Some("WH".to_string()),
            });
        }

        let tx_type = match inv.kind {
            InvoiceKind::CreditNote => "CR".to_string(),
            InvoiceKind::Standard | InvoiceKind::Intercompany => "DI".to_string(),
        };

        let issue_date = inv.issue_datetime.date_naive();
        let net_days = (inv.due_date - issue_date).num_days().max(0) as u32;

        Self {
            invoice_date: issue_date,
            invoice_number: inv.invoice_id.clone(),
            po_date: None,
            po_number: inv.reference_po.clone(),
            transaction_type: tx_type,
            currency: inv.currency,
            fx_rate: if inv.fx_rate_to_functional == Decimal::ONE {
                None
            } else {
                Some(inv.fx_rate_to_functional)
            },
            references,
            parties,
            payment_terms: non_empty(&inv.payment_terms),
            net_days: Some(net_days),
            due_date: Some(inv.due_date),
            lines,
            total_amount: inv.grand_total,
            summary_taxes,
            carrier,
        }
    }

    /// Converts this parsed X12 `810` directly into a canonical [`bomcad_erp_core::TaxInvoice`]
    /// ready for 3-Way Match & AP posting.
    pub fn to_tax_invoice(&self, default_company: CompanyCode) -> WireResult<TaxInvoice> {
        let dp = self.currency.minor_units();
        let company = self
            .references
            .iter()
            .find(|r| r.qualifier == "CO")
            .map(|r| CompanyCode::new(r.value.clone()))
            .unwrap_or(default_company);

        let series = self
            .references
            .iter()
            .find(|r| r.qualifier == "SE")
            .map(|r| r.value.clone())
            .unwrap_or_else(|| "EDI".to_string());
        let folio = self
            .references
            .iter()
            .find(|r| r.qualifier == "FO")
            .map(|r| r.value.clone())
            .unwrap_or_else(|| self.invoice_number.clone());
        let reference_so = self
            .references
            .iter()
            .find(|r| r.qualifier == "SO")
            .map(|r| r.value.clone());
        let wbs_id = self
            .references
            .iter()
            .find(|r| r.qualifier == "PJ")
            .map(|r| WbsId::new(r.value.clone()));

        let seller = self
            .parties
            .iter()
            .find(|p| matches!(p.role.as_str(), "SE" | "RI" | "VN"))
            .map(|p| p.to_party_tax_info("Seller"))
            .unwrap_or_else(|| empty_party("Seller"));

        let buyer = self
            .parties
            .iter()
            .find(|p| matches!(p.role.as_str(), "BY" | "BT" | "ST"))
            .map(|p| p.to_party_tax_info("Buyer"))
            .unwrap_or_else(|| empty_party("Buyer"));

        if self.invoice_number.trim().is_empty() {
            return Err(WireError::X12Parse("810 BIG02 invoice number is empty".into()));
        }
        let invoice_kind = classify_x12_810_transaction_type(&self.transaction_type)?;
        let is_credit_note = invoice_kind == InvoiceKind::CreditNote;
        if self.lines.is_empty() {
            return Err(WireError::X12Parse(
                "810 invoice must contain at least one IT1 line item".into(),
            ));
        }

        let mut subtotal = Decimal::ZERO;
        let mut line_tax_sum = Decimal::ZERO;
        let mut line_wh_sum = Decimal::ZERO;
        let mut has_line_taxes = false;
        let mut has_line_wh = false;
        let mut tax_lines = Vec::with_capacity(self.lines.len());

        for l in &self.lines {
            if !is_credit_note {
                if l.quantity <= Decimal::ZERO {
                    return Err(WireError::X12Parse(format!(
                        "810 line {} quantity must be positive on standard invoice, got {}",
                        l.line_no, l.quantity
                    )));
                }
                if l.unit_price < Decimal::ZERO {
                    return Err(WireError::X12Parse(format!(
                        "810 line {} unit price cannot be negative on standard invoice, got {}",
                        l.line_no, l.unit_price
                    )));
                }
            }
            let line_total = l
                .quantity
                .checked_mul(l.unit_price)
                .ok_or_else(|| {
                    WireError::X12Parse(format!(
                        "810 line {} amount overflow (qty * unit_price)",
                        l.line_no
                    ))
                })?
                .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
            subtotal = subtotal
                .checked_add(line_total)
                .ok_or_else(|| WireError::X12Parse("810 subtotal overflow".into()))?;

            let regular_taxes: Vec<&X12TaxInfo> = l
                .taxes
                .iter()
                .filter(|t| !is_withholding_txi(t))
                .collect();
            let wh_taxes: Vec<&X12TaxInfo> = l
                .taxes
                .iter()
                .filter(|t| is_withholding_txi(t))
                .collect();

            let (tax_cat, tax_rate, tax_amount) = if !regular_taxes.is_empty() {
                has_line_taxes = true;
                let mut total_tax = Decimal::ZERO;
                for txi in &regular_taxes {
                    if !is_credit_note {
                        if txi.amount < Decimal::ZERO {
                            return Err(WireError::X12Parse(format!(
                                "810 line {} TXI tax amount cannot be negative on standard invoice, got {}",
                                l.line_no, txi.amount
                            )));
                        }
                        if txi.percent.is_some_and(|p| p < Decimal::ZERO) {
                            return Err(WireError::X12Parse(format!(
                                "810 line {} TXI tax percent cannot be negative on standard invoice",
                                l.line_no
                            )));
                        }
                    }
                    total_tax = total_tax.checked_add(txi.amount).ok_or_else(|| {
                        WireError::X12Parse(format!(
                            "810 line {} tax amount overflow",
                            l.line_no
                        ))
                    })?;
                }
                total_tax = total_tax.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
                let all_have_pct = regular_taxes.iter().all(|t| t.percent.is_some());
                let rate = if all_have_pct {
                    let mut pct_sum = Decimal::ZERO;
                    for txi in &regular_taxes {
                        if let Some(p) = txi.percent {
                            pct_sum = pct_sum.checked_add(p).ok_or_else(|| {
                                WireError::X12Parse(format!(
                                    "810 line {} tax percent overflow",
                                    l.line_no
                                ))
                            })?;
                        }
                    }
                    pct_sum
                        .checked_div(Decimal::from(100))
                        .ok_or_else(|| {
                            WireError::X12Parse(format!(
                                "810 line {} tax percent division overflow",
                                l.line_no
                            ))
                        })?
                        .normalize()
                } else if line_total.is_zero() {
                    Decimal::ZERO
                } else {
                    total_tax
                        .checked_div(line_total)
                        .ok_or_else(|| {
                            WireError::X12Parse(format!(
                                "810 line {} tax rate division overflow ({total_tax} / {line_total})",
                                l.line_no
                            ))
                        })?
                        .round_dp(6)
                };
                let cat = regular_taxes
                    .iter()
                    .find_map(|t| t.tax_category.clone())
                    .unwrap_or_else(|| "S".to_string());
                (cat, rate, total_tax)
            } else {
                ("Z".to_string(), Decimal::ZERO, Decimal::ZERO)
            };

            let (wh_rate, wh_amount) = if !wh_taxes.is_empty() {
                has_line_wh = true;
                let mut total_wh = Decimal::ZERO;
                for txi in &wh_taxes {
                    if !is_credit_note {
                        if txi.amount < Decimal::ZERO {
                            return Err(WireError::X12Parse(format!(
                                "810 line {} TXI withholding amount cannot be negative on standard invoice, got {}",
                                l.line_no, txi.amount
                            )));
                        }
                        if txi.percent.is_some_and(|p| p < Decimal::ZERO) {
                            return Err(WireError::X12Parse(format!(
                                "810 line {} TXI withholding percent cannot be negative on standard invoice",
                                l.line_no
                            )));
                        }
                    }
                    total_wh = total_wh.checked_add(txi.amount).ok_or_else(|| {
                        WireError::X12Parse(format!(
                            "810 line {} withholding amount overflow",
                            l.line_no
                        ))
                    })?;
                }
                total_wh = total_wh.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
                let rate = if line_total.is_zero() {
                    Decimal::ZERO
                } else {
                    total_wh
                        .checked_div(line_total)
                        .ok_or_else(|| {
                            WireError::X12Parse(format!(
                                "810 line {} withholding rate division overflow ({total_wh} / {line_total})",
                                l.line_no
                            ))
                        })?
                        .round_dp(6)
                };
                (rate, total_wh)
            } else {
                (Decimal::ZERO, Decimal::ZERO)
            };

            line_tax_sum = line_tax_sum
                .checked_add(tax_amount)
                .ok_or_else(|| WireError::X12Parse("810 line tax sum overflow".into()))?;
            line_wh_sum = line_wh_sum
                .checked_add(wh_amount)
                .ok_or_else(|| WireError::X12Parse("810 line withholding sum overflow".into()))?;

            tax_lines.push(TaxInvoiceLine {
                line_no: l.line_no,
                part_id: l.part_id.clone(),
                description: l.description.clone(),
                quantity: l.quantity,
                unit: l.unit,
                unit_price: l.unit_price,
                line_total,
                commodity_code: None,
                tax_category: tax_cat,
                tax_rate,
                tax_amount,
                withholding_rate: wh_rate,
                withholding_amount: wh_amount,
            });
        }

        if !is_credit_note {
            for txi in &self.summary_taxes {
                if txi.amount < Decimal::ZERO {
                    return Err(WireError::X12Parse(format!(
                        "810 summary TXI tax amount cannot be negative on standard invoice, got {}",
                        txi.amount
                    )));
                }
                if txi.percent.is_some_and(|p| p < Decimal::ZERO) {
                    return Err(WireError::X12Parse(
                        "810 summary TXI tax percent cannot be negative on standard invoice".into(),
                    ));
                }
            }
        }

        let summary_tax_total = self
            .summary_taxes
            .iter()
            .filter(|t| !is_withholding_txi(t))
            .try_fold(Decimal::ZERO, |acc, t| acc.checked_add(t.amount))
            .ok_or_else(|| WireError::X12Parse("810 summary tax sum overflow".into()))?
            .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
        let summary_wh_total = self
            .summary_taxes
            .iter()
            .filter(|t| is_withholding_txi(t))
            .try_fold(Decimal::ZERO, |acc, t| acc.checked_add(t.amount))
            .ok_or_else(|| WireError::X12Parse("810 summary withholding sum overflow".into()))?
            .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
        let has_summary_wh = self.summary_taxes.iter().any(is_withholding_txi);
        if has_summary_wh && has_line_wh {
            let wh_diff = summary_wh_total
                .checked_sub(line_wh_sum)
                .ok_or_else(|| {
                    WireError::X12Parse("810 withholding reconciliation overflow".into())
                })?;
            if wh_diff.abs() > Decimal::new(1, dp) {
                return Err(WireError::X12Parse(format!(
                    "810 summary TXI*WT withholding total ({summary_wh_total}) does not reconcile with sum of line TXI*WT withholdings ({line_wh_sum})"
                )));
            }
        }
        let withholding_total = if has_summary_wh {
            summary_wh_total
        } else {
            line_wh_sum
        };
        if has_summary_wh && has_line_wh && withholding_total != line_wh_sum {
            let delta = withholding_total.checked_sub(line_wh_sum).ok_or_else(|| {
                WireError::X12Parse("810 line withholding rounding adjustment overflow".into())
            })?;
            apply_x12_line_wh_rounding_delta(&mut tax_lines, delta, is_credit_note)?;
        }
        if !has_line_wh && !withholding_total.is_zero() && !tax_lines.is_empty() {
            let wh_summary_taxes: Vec<&X12TaxInfo> = self
                .summary_taxes
                .iter()
                .filter(|t| is_withholding_txi(t))
                .collect();
            if subtotal.is_zero() {
                if tax_lines.len() == 1 {
                    let wh_rate = if !wh_summary_taxes.is_empty()
                        && wh_summary_taxes.iter().all(|t| t.percent.is_some())
                    {
                        let mut pct_sum = Decimal::ZERO;
                        for txi in &wh_summary_taxes {
                            if let Some(p) = txi.percent {
                                pct_sum = pct_sum.checked_add(p).ok_or_else(|| {
                                    WireError::X12Parse(
                                        "810 summary TXI*WT percent overflow".into(),
                                    )
                                })?;
                            }
                        }
                        pct_sum
                            .checked_div(Decimal::from(100))
                            .ok_or_else(|| {
                                WireError::X12Parse(
                                    "810 summary TXI*WT percent division overflow".into(),
                                )
                            })?
                            .normalize()
                    } else {
                        Decimal::ZERO
                    };
                    tax_lines[0].withholding_rate = wh_rate;
                    tax_lines[0].withholding_amount = withholding_total;
                } else {
                    return Err(WireError::X12Parse(
                        "810 summary-only TXI*WT withholding cannot be allocated across multiple lines when subtotal is zero; provide line-level TXI*WT".into(),
                    ));
                }
            } else {
                let eff_wh_rate = withholding_total
                    .checked_div(subtotal)
                    .ok_or_else(|| {
                        WireError::X12Parse(format!(
                            "810 summary withholding rate division overflow ({withholding_total} / {subtotal})"
                        ))
                    })?
                    .round_dp(6);
                let uniform_wh_rate = if !wh_summary_taxes.is_empty()
                    && wh_summary_taxes.iter().all(|t| t.percent.is_some())
                {
                    let mut pct_sum = Decimal::ZERO;
                    for txi in &wh_summary_taxes {
                        if let Some(p) = txi.percent {
                            pct_sum = pct_sum.checked_add(p).ok_or_else(|| {
                                WireError::X12Parse("810 summary TXI*WT percent overflow".into())
                            })?;
                        }
                    }
                    let pct_rate = pct_sum
                        .checked_div(Decimal::from(100))
                        .ok_or_else(|| {
                            WireError::X12Parse("810 summary TXI*WT percent division overflow".into())
                        })?
                        .normalize();
                    let matches_uniform = subtotal
                        .checked_mul(pct_rate)
                        .and_then(|expected| expected.checked_sub(withholding_total))
                        .is_some_and(|diff| diff.abs() <= Decimal::new(1, dp));
                    matches_uniform.then_some(pct_rate)
                } else {
                    None
                };
                let wh_rate = uniform_wh_rate.unwrap_or(eff_wh_rate);
                let mut rem = withholding_total;
                let mut cum_base = Decimal::ZERO;
                let mut prev_cum_wh = Decimal::ZERO;
                let last_idx = tax_lines.len() - 1;
                for (i, tl) in tax_lines.iter_mut().enumerate() {
                    tl.withholding_rate = wh_rate;
                    if i == last_idx {
                        tl.withholding_amount = rem;
                    } else {
                        cum_base = cum_base.checked_add(tl.line_total).ok_or_else(|| {
                            WireError::X12Parse("810 summary withholding base overflow".into())
                        })?;
                        let cum_wh_raw = match cum_base.checked_mul(withholding_total) {
                            Some(prod) => prod.checked_div(subtotal),
                            None => cum_base
                                .checked_div(subtotal)
                                .and_then(|ratio| ratio.checked_mul(withholding_total)),
                        }
                        .ok_or_else(|| {
                            WireError::X12Parse("810 summary withholding allocation overflow".into())
                        })?;
                        let next_cum_wh = cum_wh_raw
                            .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
                        let alloc = next_cum_wh.checked_sub(prev_cum_wh).ok_or_else(|| {
                            WireError::X12Parse("810 summary withholding allocation overflow".into())
                        })?;
                        prev_cum_wh = next_cum_wh;
                        tl.withholding_amount = alloc;
                        rem = rem.checked_sub(alloc).ok_or_else(|| {
                            WireError::X12Parse("810 summary withholding remainder overflow".into())
                        })?;
                    }
                }
            }
        }

        let has_summary_taxes = self.summary_taxes.iter().any(|t| !is_withholding_txi(t));
        let tax_total = if has_summary_taxes {
            if has_line_taxes {
                let tax_diff = summary_tax_total
                    .checked_sub(line_tax_sum)
                    .ok_or_else(|| WireError::X12Parse("810 tax reconciliation overflow".into()))?;
                if tax_diff.abs() > Decimal::new(1, dp) {
                    return Err(WireError::X12Parse(format!(
                        "810 summary TXI tax total ({summary_tax_total}) does not reconcile with sum of line TXI taxes ({line_tax_sum})"
                    )));
                }
                if summary_tax_total != line_tax_sum {
                    apply_x12_line_tax_rounding_delta(&mut tax_lines, tax_diff, is_credit_note)?;
                }
            } else if !summary_tax_total.is_zero() {
                let regular_summary_taxes: Vec<&X12TaxInfo> = self
                    .summary_taxes
                    .iter()
                    .filter(|t| !is_withholding_txi(t))
                    .collect();
                let all_have_pct = !regular_summary_taxes.is_empty()
                    && regular_summary_taxes.iter().all(|t| t.percent.is_some());
                let summary_cat = regular_summary_taxes
                    .iter()
                    .find_map(|t| t.tax_category.clone())
                    .unwrap_or_else(|| "S".to_string());
                if subtotal.is_zero() {
                    if tax_lines.len() == 1 {
                        let summary_rate = if all_have_pct {
                            let mut pct_sum = Decimal::ZERO;
                            for txi in &regular_summary_taxes {
                                if let Some(p) = txi.percent {
                                    pct_sum = pct_sum.checked_add(p).ok_or_else(|| {
                                        WireError::X12Parse(
                                            "810 summary TXI tax percent overflow".into(),
                                        )
                                    })?;
                                }
                            }
                            pct_sum
                                .checked_div(Decimal::from(100))
                                .ok_or_else(|| {
                                    WireError::X12Parse(
                                        "810 summary tax percent division overflow".into(),
                                    )
                                })?
                                .normalize()
                        } else {
                            Decimal::ZERO
                        };
                        tax_lines[0].tax_category = summary_cat;
                        tax_lines[0].tax_rate = summary_rate;
                        tax_lines[0].tax_amount = summary_tax_total;
                    } else {
                        return Err(WireError::X12Parse(
                            "810 summary-only TXI tax cannot be allocated across multiple lines when subtotal is zero; provide line-level TXI".into(),
                        ));
                    }
                } else {
                    let effective_rate = summary_tax_total
                        .checked_div(subtotal)
                        .ok_or_else(|| {
                            WireError::X12Parse(format!(
                                "810 summary tax rate division overflow ({summary_tax_total} / {subtotal})"
                            ))
                        })?
                        .round_dp(6);
                    let uniform_pct_rate = if all_have_pct {
                        let mut pct_sum = Decimal::ZERO;
                        for txi in &regular_summary_taxes {
                            if let Some(p) = txi.percent {
                                pct_sum = pct_sum.checked_add(p).ok_or_else(|| {
                                    WireError::X12Parse(
                                        "810 summary TXI tax percent overflow".into(),
                                    )
                                })?;
                            }
                        }
                        let pct_rate = pct_sum
                            .checked_div(Decimal::from(100))
                            .ok_or_else(|| {
                                WireError::X12Parse(
                                    "810 summary tax percent division overflow".into(),
                                )
                            })?
                            .normalize();
                        let matches_uniform_base = subtotal
                            .checked_mul(pct_rate)
                            .and_then(|expected| expected.checked_sub(summary_tax_total))
                            .is_some_and(|diff| diff.abs() <= Decimal::new(1, dp));
                        matches_uniform_base.then_some(pct_rate)
                    } else {
                        None
                    };
                    let summary_rate = uniform_pct_rate.unwrap_or(effective_rate);
                    let mut remaining = summary_tax_total;
                    let mut cum_base = Decimal::ZERO;
                    let mut prev_cum_tax = Decimal::ZERO;
                    let last_idx = tax_lines.len().saturating_sub(1);
                    for (i, tl) in tax_lines.iter_mut().enumerate() {
                        tl.tax_category = summary_cat.clone();
                        tl.tax_rate = summary_rate;
                        if i == last_idx {
                            tl.tax_amount = remaining;
                        } else {
                            cum_base = cum_base.checked_add(tl.line_total).ok_or_else(|| {
                                WireError::X12Parse(
                                    "810 summary tax base accumulation overflow".into(),
                                )
                            })?;
                            let cum_tax_raw = match cum_base.checked_mul(summary_tax_total) {
                                Some(prod) => prod.checked_div(subtotal),
                                None => cum_base
                                    .checked_div(subtotal)
                                    .and_then(|ratio| ratio.checked_mul(summary_tax_total)),
                            }
                            .ok_or_else(|| {
                                WireError::X12Parse("810 summary tax allocation overflow".into())
                            })?;
                            let next_cum_tax = cum_tax_raw
                                .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
                            let alloc = next_cum_tax.checked_sub(prev_cum_tax).ok_or_else(|| {
                                WireError::X12Parse("810 summary tax allocation overflow".into())
                            })?;
                            prev_cum_tax = next_cum_tax;
                            tl.tax_amount = alloc;
                            remaining = remaining.checked_sub(alloc).ok_or_else(|| {
                                WireError::X12Parse("810 summary tax remainder overflow".into())
                            })?;
                        }
                    }
                }
            }
            summary_tax_total
        } else {
            line_tax_sum
        };

        let computed_grand = subtotal
            .checked_add(tax_total)
            .and_then(|v| v.checked_sub(withholding_total))
            .ok_or_else(|| WireError::X12Parse("810 grand total overflow".into()))?
            .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
        let declared_grand = self
            .total_amount
            .round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
        if declared_grand != computed_grand {
            return Err(WireError::X12Parse(format!(
                "810 TDS total ({declared_grand}) does not reconcile with lines + tax - withholding ({computed_grand})"
            )));
        }
        if !is_credit_note && (computed_grand < Decimal::ZERO || declared_grand < Decimal::ZERO) {
            return Err(WireError::X12Parse(format!(
                "810 standard invoice grand total cannot be negative (computed {computed_grand}, TDS {declared_grand})"
            )));
        }

        let due_date = match self.due_date {
            Some(d) => d,
            None => {
                let days = self.net_days.unwrap_or(30);
                if days > MAX_X12_NET_DAYS {
                    return Err(WireError::X12Parse(format!(
                        "810 ITD07 net_days {days} exceeds maximum allowed {MAX_X12_NET_DAYS} days"
                    )));
                }
                self.invoice_date
                    .checked_add_days(Days::new(u64::from(days)))
                    .ok_or_else(|| {
                        WireError::X12Parse(format!(
                            "810 due_date overflow adding {days} days to {}",
                            self.invoice_date
                        ))
                    })?
            }
        };
        let issue_datetime = Utc.from_utc_datetime(
            &self
                .invoice_date
                .and_time(NaiveTime::from_hms_opt(0, 0, 0).expect("valid midnight")),
        );
        let kind = invoice_kind;

        let fx_rate_to_functional = match self.fx_rate {
            Some(r) if r <= Decimal::ZERO => {
                return Err(WireError::X12Parse(format!(
                    "810 CUR FX rate must be strictly positive, got {r}"
                )));
            }
            Some(r) => r,
            None => Decimal::ONE,
        };

        Ok(TaxInvoice {
            invoice_id: self.invoice_number.clone(),
            company,
            series,
            folio,
            kind,
            issue_datetime,
            due_date,
            currency: self.currency,
            fx_rate_to_functional,
            seller,
            buyer,
            payment_terms: self
                .payment_terms
                .clone()
                .unwrap_or_else(|| format!("NET{}", self.net_days.unwrap_or(30))),
            payment_method: "EDI810".to_string(),
            payment_form: "30".to_string(),
            buyer_reference: self.po_number.clone(),
            export_code: None,
            lines: tax_lines,
            subtotal,
            tax_total,
            withholding_total,
            grand_total: declared_grand,
            reference_po: self.po_number.clone(),
            reference_so,
            wbs_id,
            partner_company: None,
        })
    }

    pub fn to_segments(&self) -> Vec<X12Segment> {
        let mut segs = Vec::new();
        segs.push(X12Segment::new(
            "BIG",
            vec![
                self.invoice_date.format("%Y%m%d").to_string(),
                self.invoice_number.clone(),
                self.po_date
                    .map(|d| d.format("%Y%m%d").to_string())
                    .unwrap_or_default(),
                self.po_number.clone().unwrap_or_default(),
                String::new(),
                String::new(),
                self.transaction_type.clone(),
            ],
        ));
        let mut cur = vec!["SE".to_string(), self.currency.as_str().to_string()];
        if let Some(fx) = self.fx_rate {
            cur.push(fx.normalize().to_string());
        }
        segs.push(X12Segment::new("CUR", cur));

        for r in &self.references {
            segs.push(X12Segment::new(
                "REF",
                vec![
                    r.qualifier.clone(),
                    r.value.clone(),
                    r.description.clone().unwrap_or_default(),
                ],
            ));
        }
        for p in &self.parties {
            p.emit_segments(&mut segs);
        }
        if self.payment_terms.is_some() || self.net_days.is_some() || self.due_date.is_some() {
            segs.push(X12Segment::new(
                "ITD",
                vec![
                    "01".to_string(),
                    "3".to_string(),
                    String::new(),
                    String::new(),
                    String::new(),
                    self.due_date
                        .map(|d| d.format("%Y%m%d").to_string())
                        .unwrap_or_default(),
                    self.net_days.map(|d| d.to_string()).unwrap_or_default(),
                    String::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    self.payment_terms.clone().unwrap_or_default(),
                ],
            ));
        }
        if let Some(due) = self.due_date {
            segs.push(X12Segment::new(
                "DTM",
                vec!["013".to_string(), due.format("%Y%m%d").to_string()],
            ));
        }

        for line in &self.lines {
            segs.push(X12Segment::new(
                "IT1",
                vec![
                    line.line_no.to_string(),
                    line.quantity.normalize().to_string(),
                    unit_to_x12(line.unit).to_string(),
                    line.unit_price.normalize().to_string(),
                    "PE".to_string(),
                    "BP".to_string(),
                    line.part_id.as_str().to_string(),
                ],
            ));
            if !line.description.is_empty() {
                segs.push(X12Segment::new(
                    "PID",
                    vec![
                        "F".to_string(),
                        String::new(),
                        String::new(),
                        String::new(),
                        line.description.clone(),
                    ],
                ));
            }
            for tax in &line.taxes {
                segs.push(emit_txi(tax));
            }
        }

        // TDS01 uses ANSI X12 N2 implied-cents for <=2dp currencies, or explicit dp-rounded decimal for >2dp (e.g. KWD/BHD).
        segs.push(X12Segment::new(
            "TDS",
            vec![format_x12_tds(self.total_amount, self.currency.minor_units())],
        ));
        for tax in &self.summary_taxes {
            segs.push(emit_txi(tax));
        }
        if let Some(ref cad) = self.carrier {
            segs.push(X12Segment::new(
                "CAD",
                vec![
                    cad.transport_method.clone(),
                    String::new(),
                    String::new(),
                    cad.scac.clone(),
                    cad.routing.clone(),
                    String::new(),
                    cad.ref_qualifier.clone().unwrap_or_default(),
                    cad.ref_value.clone().unwrap_or_default(),
                ],
            ));
        }
        segs.push(X12Segment::new("CTT", vec![self.lines.len().to_string()]));
        segs
    }

    pub fn to_interchange(&self, cfg: &X12EnvelopeConfig) -> X12Interchange {
        X12Interchange::single_transaction(cfg, "IN", "810", self.to_segments())
    }

    pub fn serialize(&self, cfg: &X12EnvelopeConfig) -> WireResult<String> {
        self.to_interchange(cfg).serialize()
    }

    pub fn from_transaction(tx: &StTransaction) -> WireResult<Self> {
        if tx.transaction_set_id != "810" {
            return Err(WireError::X12Parse(format!(
                "expected transaction set 810, got '{}'",
                tx.transaction_set_id
            )));
        }

        let mut invoice_date: Option<NaiveDate> = None;
        let mut invoice_number = String::new();
        let mut po_date = None;
        let mut po_number = None;
        let mut transaction_type = "DI".to_string();
        let mut currency = Currency::USD;
        let mut fx_rate = None;
        let mut references = Vec::new();
        let mut parties: Vec<X12Party> = Vec::new();
        let mut payment_terms = None;
        let mut net_days = None;
        let mut due_date = None;
        let mut lines: Vec<Edi810Line> = Vec::new();
        let mut total_amount: Option<Decimal> = None;
        let mut summary_taxes = Vec::new();
        let mut carrier = None;
        let mut in_lines = false;
        let mut in_summary = false;
        let mut seen_cur = false;
        let mut ctt_count: Option<usize> = None;

        for seg in &tx.segments {
            match seg.id.as_str() {
                "BIG" => {
                    if invoice_date.is_some() {
                        return Err(WireError::X12Parse(
                            "810 transaction contains duplicate BIG segment".into(),
                        ));
                    }
                    invoice_date = Some(parse_x12_date(seg.elem(1))?);
                    invoice_number = seg.elem(2).to_string();
                    if !seg.elem(3).is_empty() {
                        po_date = Some(parse_x12_date(seg.elem(3))?);
                    }
                    po_number = non_empty(seg.elem(4));
                    if !seg.elem(7).is_empty() {
                        transaction_type = seg.elem(7).to_string();
                    }
                }
                "CUR" => {
                    if in_lines || in_summary {
                        return Err(WireError::X12Parse(
                            "810 CUR currency segment must appear in the header before IT1 lines"
                                .into(),
                        ));
                    }
                    if seen_cur {
                        return Err(WireError::X12Parse(
                            "810 transaction contains duplicate CUR segment".into(),
                        ));
                    }
                    seen_cur = true;
                    if !seg.elem(2).is_empty() {
                        currency = Currency::new(seg.elem(2))?;
                    }
                    if !seg.elem(3).is_empty() {
                        let parsed_fx: Decimal = seg.elem(3).parse()?;
                        if parsed_fx <= Decimal::ZERO {
                            return Err(WireError::X12Parse(format!(
                                "810 CUR03 FX rate must be strictly positive, got {parsed_fx}"
                            )));
                        }
                        fx_rate = Some(parsed_fx);
                    }
                }
                "REF" => {
                    if !in_lines && !in_summary {
                        references.push(X12Reference {
                            qualifier: seg.elem(1).to_string(),
                            value: seg.elem(2).to_string(),
                            description: non_empty(seg.elem(3)),
                        });
                    }
                }
                "N1" => {
                    if !in_lines && !in_summary {
                        parties.push(X12Party {
                            role: seg.elem(1).to_string(),
                            name: seg.elem(2).to_string(),
                            id_qualifier: non_empty(seg.elem(3)),
                            id_code: non_empty(seg.elem(4)),
                            street: None,
                            street2: None,
                            city: None,
                            state: None,
                            postal_code: None,
                            country_iso2: None,
                        });
                    }
                }
                "N3" => {
                    if !in_lines
                        && !in_summary
                        && let Some(p) = parties.last_mut()
                    {
                        p.street = non_empty(seg.elem(1));
                        p.street2 = non_empty(seg.elem(2));
                    }
                }
                "N4" => {
                    if !in_lines
                        && !in_summary
                        && let Some(p) = parties.last_mut()
                    {
                        p.city = non_empty(seg.elem(1));
                        p.state = non_empty(seg.elem(2));
                        p.postal_code = non_empty(seg.elem(3));
                        p.country_iso2 = non_empty(seg.elem(4));
                    }
                }
                "ITD" => {
                    if !in_lines && !in_summary {
                        if !seg.elem(6).is_empty() {
                            due_date = Some(parse_x12_date(seg.elem(6))?);
                        }
                        if !seg.elem(7).trim().is_empty() {
                            let parsed = seg.elem(7).trim().parse::<u32>().map_err(|_| {
                                WireError::X12Parse(format!(
                                    "invalid 810 ITD07 net_days '{}'",
                                    seg.elem(7)
                                ))
                            })?;
                            if parsed > MAX_X12_NET_DAYS {
                                return Err(WireError::X12Parse(format!(
                                    "810 ITD07 net_days {parsed} exceeds maximum allowed {MAX_X12_NET_DAYS} days"
                                )));
                            }
                            net_days = Some(parsed);
                        }
                        if !seg.elem(12).is_empty() {
                            payment_terms = Some(seg.elem(12).to_string());
                        }
                    }
                }
                "DTM" => {
                    if !in_lines
                        && !in_summary
                        && seg.elem(1) == "013"
                        && !seg.elem(2).is_empty()
                    {
                        due_date = Some(parse_x12_date(seg.elem(2))?);
                    }
                }
                "IT1" => {
                    if in_summary {
                        return Err(WireError::X12Parse(
                            "810 IT1 line segment cannot appear after TDS summary segment".into(),
                        ));
                    }
                    in_lines = true;
                    let line_no: u32 = seg.elem(1).parse().unwrap_or((lines.len() + 1) as u32);
                    let quantity: Decimal = seg.elem(2).parse()?;
                    let unit = parse_x12_unit(seg.elem(3))?;
                    let raw_unit_price: Decimal = seg.elem(4).parse()?;
                    let basis_divisor = parse_x12_price_basis_divisor(seg.elem(5), "IT1")?;
                    let unit_price = if basis_divisor == Decimal::ONE {
                        raw_unit_price
                    } else {
                        raw_unit_price
                            .checked_div(basis_divisor)
                            .ok_or_else(|| {
                                WireError::X12Parse(format!(
                                    "810 IT1 line {line_no} unit price division overflow ({raw_unit_price} / {basis_divisor})"
                                ))
                            })?
                            .normalize()
                    };
                    let (_, part_id, _) = extract_po1_product_ids(seg)?;
                    lines.push(Edi810Line {
                        line_no,
                        quantity,
                        unit,
                        unit_price,
                        part_id,
                        description: String::new(),
                        taxes: Vec::new(),
                    });
                }
                "PID" => {
                    if let Some(last) = lines.last_mut()
                        && !seg.elem(5).is_empty()
                    {
                        last.description = seg.elem(5).to_string();
                    }
                }
                "TDS" => {
                    if total_amount.is_some() {
                        return Err(WireError::X12Parse(
                            "810 transaction contains duplicate TDS segment".into(),
                        ));
                    }
                    in_summary = true;
                    total_amount = Some(parse_x12_n2(seg.elem(1))?);
                }
                "TXI" => {
                    let tax = parse_txi(seg)?;
                    if in_summary || lines.is_empty() {
                        summary_taxes.push(tax);
                    } else if let Some(last) = lines.last_mut() {
                        last.taxes.push(tax);
                    }
                }
                "CAD" => {
                    carrier = Some(X12CarrierDetail {
                        transport_method: seg.elem(1).to_string(),
                        scac: seg.elem(4).to_string(),
                        routing: seg.elem(5).to_string(),
                        ref_qualifier: non_empty(seg.elem(7)),
                        ref_value: non_empty(seg.elem(8)),
                    });
                }
                "SAC" => {
                    reject_nonzero_x12_sac(seg)?;
                }
                "CTT" => {
                    if ctt_count.is_some() {
                        return Err(WireError::X12Parse(
                            "810 transaction contains duplicate CTT segment".into(),
                        ));
                    }
                    if !seg.elem(1).is_empty() {
                        ctt_count = Some(seg.elem(1).parse::<usize>().map_err(|_| {
                            WireError::X12Parse(format!("invalid 810 CTT01 '{}'", seg.elem(1)))
                        })?);
                    }
                }
                _ => {}
            }
        }

        let invoice_date = invoice_date
            .ok_or_else(|| WireError::X12Parse("810 transaction missing mandatory BIG segment".into()))?;
        if invoice_number.trim().is_empty() {
            return Err(WireError::X12Parse("810 BIG02 invoice number is empty".into()));
        }
        let total_amount = total_amount
            .ok_or_else(|| WireError::X12Parse("810 transaction missing mandatory TDS segment".into()))?;
        let is_credit_note =
            classify_x12_810_transaction_type(&transaction_type)? == InvoiceKind::CreditNote;
        if !is_credit_note {
            for l in &lines {
                if l.quantity <= Decimal::ZERO {
                    return Err(WireError::X12Parse(format!(
                        "810 IT1 line {} quantity must be positive on standard invoice, got {}",
                        l.line_no, l.quantity
                    )));
                }
                if l.unit_price < Decimal::ZERO {
                    return Err(WireError::X12Parse(format!(
                        "810 IT1 line {} unit price cannot be negative on standard invoice, got {}",
                        l.line_no, l.unit_price
                    )));
                }
            }
        }
        if let Some(expected) = ctt_count
            && expected != lines.len()
        {
            return Err(WireError::X12Parse(format!(
                "810 CTT01 line count mismatch: declared {expected}, actual {}",
                lines.len()
            )));
        }

        Ok(Self {
            invoice_date,
            invoice_number,
            po_date,
            po_number,
            transaction_type,
            currency,
            fx_rate,
            references,
            parties,
            payment_terms,
            net_days,
            due_date,
            lines,
            total_amount,
            summary_taxes,
            carrier,
        })
    }

    pub fn parse(raw: &str) -> WireResult<(X12Interchange, Vec<Self>)> {
        let interchange = X12Interchange::parse(raw)?;
        let mut docs = Vec::new();
        for tx in interchange.transactions_of_type("810") {
            docs.push(Self::from_transaction(tx)?);
        }
        if docs.is_empty() {
            return Err(WireError::X12Parse(
                "X12 interchange contains no 810 transaction sets".into(),
            ));
        }
        Ok((interchange, docs))
    }
}

/// Bridges a canonical [`TaxInvoice`] (parsed from X12 `810` or SAP IDoc `INVOIC02`) into a
/// [`bomcad_procure::VendorInvoice`] ready for `bomcad_procure::three_way_match` & AP posting.
pub fn tax_invoice_to_vendor_invoice(
    invoice: &TaxInvoice,
    vendor_id: VendorId,
    functional_currency: Currency,
    posting_date: NaiveDate,
) -> WireResult<VendorInvoice> {
    if invoice.kind == InvoiceKind::CreditNote {
        return Err(WireError::X12Parse(format!(
            "TaxInvoice '{}' is a CreditNote and cannot be converted into a payable VendorInvoice",
            invoice.invoice_id
        )));
    }
    if invoice.fx_rate_to_functional <= Decimal::ZERO {
        return Err(WireError::X12Parse(format!(
            "TaxInvoice '{}' fx_rate_to_functional must be strictly positive, got {}",
            invoice.invoice_id, invoice.fx_rate_to_functional
        )));
    }
    if invoice.currency == functional_currency && invoice.fx_rate_to_functional != Decimal::ONE {
        return Err(WireError::X12Parse(format!(
            "TaxInvoice '{}' currency {} matches functional currency but fx_rate_to_functional is {} (expected 1)",
            invoice.invoice_id, invoice.currency, invoice.fx_rate_to_functional
        )));
    }
    let po_id = invoice.reference_po.clone().ok_or_else(|| {
        WireError::X12Parse(format!(
            "TaxInvoice '{}' has no reference_po for 3-way match",
            invoice.invoice_id
        ))
    })?;
    let lines = invoice
        .lines
        .iter()
        .map(|l| VendorInvoiceLine {
            line_no: l.line_no,
            po_line_no: l.line_no,
            part_id: l.part_id.clone(),
            invoiced_qty: l.quantity,
            invoiced_unit_price: l.unit_price,
            invoiced_amount: Some(l.line_total),
        })
        .collect();
    Ok(VendorInvoice {
        invoice_id: invoice.invoice_id.clone(),
        company: invoice.company.clone(),
        vendor_id,
        po_id,
        invoice_date: invoice.issue_datetime.date_naive(),
        posting_date,
        currency: invoice.currency,
        functional_currency,
        fx_rate_to_functional: invoice.fx_rate_to_functional,
        lines,
    })
}

// ============================================================================
// Internal X12 Parsing & Formatting Helpers
// ============================================================================

fn validate_x12_token(val: &str, delims: &X12Delimiters, field: &str) -> WireResult<()> {
    for ch in val.chars() {
        if ch == delims.element
            || ch == delims.segment
            || ch == '\0'
            || ch == '\r'
            || ch == '\n'
        {
            return Err(WireError::X12Envelope(format!(
                "X12 {field} contains forbidden delimiter or control character {ch:?}"
            )));
        }
    }
    Ok(())
}

fn split_segments(remainder: &str, delims: &X12Delimiters) -> WireResult<Vec<X12Segment>> {
    let mut out = Vec::new();
    let mut parts = remainder.split(delims.segment).peekable();
    while let Some(raw_seg) = parts.next() {
        let cleaned = if delims.segment == '\r' {
            raw_seg.trim_matches('\n')
        } else if delims.segment == '\n' {
            raw_seg.trim_matches('\r')
        } else {
            raw_seg.trim_matches(['\r', '\n'])
        };
        if cleaned.is_empty() {
            if parts.peek().is_none() {
                break;
            }
            return Err(WireError::X12Envelope(
                "empty X12 segment encountered (consecutive segment terminators)".into(),
            ));
        }
        // If there is no next part, the payload had non-empty characters after the last segment terminator.
        if parts.peek().is_none() {
            return Err(WireError::X12Envelope(format!(
                "unterminated trailing X12 segment '{}'",
                cleaned
            )));
        }
        let mut fields = cleaned.split(delims.element);
        let id = fields
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        if id.is_empty() {
            return Err(WireError::X12Envelope("empty X12 segment tag".into()));
        }
        let elements: Vec<String> = fields.map(ToOwned::to_owned).collect();
        out.push(X12Segment { id, elements });
    }
    Ok(out)
}

fn fit_right(val: &str, width: usize, field: &str) -> WireResult<String> {
    if !val.is_ascii() {
        return Err(WireError::X12Envelope(format!(
            "{field} must be ASCII, got '{val}'"
        )));
    }
    if val.len() > width {
        return Err(WireError::X12Envelope(format!(
            "{field} value '{val}' exceeds fixed width {width}"
        )));
    }
    Ok(format!("{val:<width$}"))
}

fn fit_zero_left(val: &str, width: usize, field: &str) -> WireResult<String> {
    let trimmed = val.trim();
    if !trimmed.is_ascii() || trimmed.len() > width {
        return Err(WireError::X12Envelope(format!(
            "{field} value '{trimmed}' must be ASCII and at most {width} chars"
        )));
    }
    Ok(format!("{trimmed:0>width$}"))
}

fn parse_x12_date(raw: &str) -> WireResult<NaiveDate> {
    let s = raw.trim();
    if s.len() == 8 {
        Ok(NaiveDate::parse_from_str(s, "%Y%m%d")?)
    } else if s.len() == 6 {
        Ok(NaiveDate::parse_from_str(s, "%y%m%d")?)
    } else {
        Err(WireError::X12Parse(format!(
            "invalid X12 date '{s}' (expected YYYYMMDD or YYMMDD)"
        )))
    }
}

const MAX_X12_NET_DAYS: u32 = 3650;

fn classify_x12_810_transaction_type(raw: &str) -> WireResult<InvoiceKind> {
    let code = raw.trim().to_ascii_uppercase();
    match code.as_str() {
        "CR" | "CN" | "CM" => Ok(InvoiceKind::CreditNote),
        "" | "DI" | "IN" => Ok(InvoiceKind::Standard),
        other => Err(WireError::X12Parse(format!(
            "unsupported X12 810 BIG07 transaction type code '{other}' (expected DI/IN/empty for standard invoice or CR/CN/CM for credit note)"
        ))),
    }
}

fn is_withholding_txi(t: &X12TaxInfo) -> bool {
    t.tax_type.trim().eq_ignore_ascii_case("WT")
}

fn format_x12_tds(val: Decimal, dp: u32) -> String {
    if dp > 2 {
        let rounded = val.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
        format!("{rounded:.prec$}", prec = dp as usize)
    } else {
        let rounded = val.round_dp_with_strategy(2, RoundingStrategy::MidpointNearestEven);
        if let Some(scaled) = rounded.checked_mul(Decimal::from(100)) {
            scaled.trunc().to_string()
        } else {
            format!("{rounded:.2}").replace('.', "")
        }
    }
}

fn parse_x12_n2(raw: &str) -> WireResult<Decimal> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(WireError::X12Parse("empty TDS monetary amount".into()));
    }
    if s.contains('.') {
        Ok(s.parse::<Decimal>()?)
    } else {
        let cents: i64 = s
            .parse()
            .map_err(|_| WireError::X12Parse(format!("invalid X12 N2 amount '{s}'")))?;
        Ok(Decimal::new(cents, 2))
    }
}

fn emit_txi(tax: &X12TaxInfo) -> X12Segment {
    X12Segment::new(
        "TXI",
        vec![
            tax.tax_type.clone(),
            tax.amount.normalize().to_string(),
            tax.percent
                .map(|p| p.normalize().to_string())
                .unwrap_or_default(),
            String::new(),
            String::new(),
            tax.tax_category.clone().unwrap_or_default(),
        ],
    )
}

fn parse_txi(seg: &X12Segment) -> WireResult<X12TaxInfo> {
    let tax_type = seg.elem(1).trim().to_ascii_uppercase();
    let amount = if seg.elem(2).is_empty() {
        Decimal::ZERO
    } else {
        seg.elem(2).parse::<Decimal>()?
    };
    let percent = if seg.elem(3).is_empty() {
        None
    } else {
        Some(seg.elem(3).parse::<Decimal>()?)
    };
    let tax_category = non_empty(seg.elem(6));
    Ok(X12TaxInfo {
        tax_type,
        amount,
        percent,
        tax_category,
    })
}

fn extract_po1_product_ids(seg: &X12Segment) -> WireResult<(String, PartId, Option<String>)> {
    let mut buyer_pair: Option<(String, PartId)> = None;
    let mut vendor_pair: Option<(String, PartId)> = None;
    let mut fallback_pair: Option<(String, PartId)> = None;
    let mut vendor_id: Option<String> = None;

    let mut idx = 6usize;
    while idx < seg.elements.len() {
        let q = seg.elem(idx);
        let v = seg.elem(idx + 1);
        if !q.is_empty() && !v.is_empty() {
            match q {
                "BP" | "IN" | "SK" | "MG" => {
                    if buyer_pair.is_none() {
                        buyer_pair = Some((q.to_string(), PartId::new(v)));
                    }
                }
                "VP" | "VN" => {
                    vendor_id = Some(v.to_string());
                    if vendor_pair.is_none() {
                        vendor_pair = Some((q.to_string(), PartId::new(v)));
                    }
                }
                _ => {
                    if fallback_pair.is_none() {
                        fallback_pair = Some((q.to_string(), PartId::new(v)));
                    }
                }
            }
        }
        idx += 2;
    }

    let (primary_qual, part_id) = buyer_pair
        .or(vendor_pair)
        .or(fallback_pair)
        .ok_or_else(|| {
            WireError::X12Parse(format!(
                "{} segment missing product ID qualifier/value pair",
                seg.id
            ))
        })?;
    Ok((primary_qual, part_id, vendor_id))
}

/// Maps canonical BOMCAD [`Unit`] to standard ANSI X12 DE 355 Unit of Measure code.
pub fn unit_to_x12(unit: Unit) -> &'static str {
    match unit {
        Unit::Ea => "EA",
        Unit::Pair => "PR",
        Unit::Set => "ST",
        Unit::Pack => "PK",
        Unit::Roll => "RL",
        Unit::Mm => "MM",
        Unit::Cm => "CM",
        Unit::M => "MR",
        Unit::Km => "DK",
        Unit::In => "IN",
        Unit::Ft => "FT",
        Unit::Yd => "YD",
        Unit::Mg => "ME",
        Unit::G => "GR",
        Unit::Kg => "KG",
        Unit::Lb => "LB",
        Unit::Oz => "OZ",
        Unit::Mm3 => "MMQ",
        Unit::Cm3 => "CC",
        Unit::Ml => "ML",
        Unit::L => "LT",
        Unit::M3 => "CR",
        Unit::Gal => "GA",
        Unit::Mm2 => "MMK",
        Unit::Cm2 => "CMK",
        Unit::M2 => "SM",
        Unit::Ft2 => "SF",
        Unit::Sec => "03",
        Unit::Min => "MN",
        Unit::Hr => "HR",
        Unit::Day => "DA",
        Unit::Amp => "AM",
        Unit::Volt => "VLT",
        Unit::Watt => "WTT",
        Unit::Kw => "KW",
    }
}

/// Parses an ANSI X12 DE 355 UOM code (falling back to [`Unit::parse`]).
pub fn parse_x12_unit(code: &str) -> WireResult<Unit> {
    match code.trim().to_ascii_uppercase().as_str() {
        "EA" | "PC" | "UN" => Ok(Unit::Ea),
        "PR" => Ok(Unit::Pair),
        "ST" => Ok(Unit::Set),
        "PK" | "BX" | "CT" | "CA" => Ok(Unit::Pack),
        "RL" => Ok(Unit::Roll),
        "MM" => Ok(Unit::Mm),
        "CM" => Ok(Unit::Cm),
        "MR" | "M" => Ok(Unit::M),
        "DK" | "KM" => Ok(Unit::Km),
        "IN" => Ok(Unit::In),
        "FT" => Ok(Unit::Ft),
        "ME" => Ok(Unit::Mg),
        "GR" | "GM" => Ok(Unit::G),
        "KG" => Ok(Unit::Kg),
        "LB" => Ok(Unit::Lb),
        "OZ" => Ok(Unit::Oz),
        "CC" => Ok(Unit::Cm3),
        "ML" => Ok(Unit::Ml),
        "LT" => Ok(Unit::L),
        "CR" => Ok(Unit::M3),
        "GA" => Ok(Unit::Gal),
        "SM" => Ok(Unit::M2),
        "SF" => Ok(Unit::Ft2),
        "03" | "SC" | "SEC" => Ok(Unit::Sec),
        "MN" => Ok(Unit::Min),
        "HR" => Ok(Unit::Hr),
        "DA" => Ok(Unit::Day),
        "AM" => Ok(Unit::Amp),
        other => Ok(Unit::parse(other)?),
    }
}

fn parse_x12_price_basis_divisor(code: &str, seg_id: &str) -> WireResult<Decimal> {
    match code.trim().to_ascii_uppercase().as_str() {
        "" | "PE" => Ok(Decimal::ONE),
        "TE" => Ok(Decimal::from(10)),
        "CP" | "HP" => Ok(Decimal::from(100)),
        "TP" => Ok(Decimal::from(1000)),
        other => Err(WireError::X12Parse(format!(
            "unsupported {seg_id}05 basis of unit price code '{other}'"
        ))),
    }
}

fn reject_nonzero_x12_sac(seg: &X12Segment) -> WireResult<()> {
    let amt_raw = seg.elem(5).trim();
    if !amt_raw.is_empty() {
        let amt = parse_x12_n2(amt_raw)?;
        if !amt.is_zero() {
            return Err(WireError::X12Parse(format!(
                "unsupported non-zero 810 SAC allowance/charge segment (indicator='{}', code='{}', amount={amt})",
                seg.elem(1),
                seg.elem(2)
            )));
        }
    }
    let pct_raw = seg.elem(7).trim();
    if !pct_raw.is_empty() {
        let pct: Decimal = pct_raw.parse()?;
        if !pct.is_zero() {
            return Err(WireError::X12Parse(format!(
                "unsupported non-zero 810 SAC allowance/charge percent (indicator='{}', code='{}', percent={pct})",
                seg.elem(1),
                seg.elem(2)
            )));
        }
    }
    let rate_raw = seg.elem(8).trim();
    if !rate_raw.is_empty() {
        let rate: Decimal = rate_raw.parse()?;
        if !rate.is_zero() {
            return Err(WireError::X12Parse(format!(
                "unsupported non-zero 810 SAC allowance/charge rate (indicator='{}', code='{}', rate={rate})",
                seg.elem(1),
                seg.elem(2)
            )));
        }
    }
    Ok(())
}

fn apply_x12_line_tax_rounding_delta(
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
            WireError::X12Parse(format!(
                "810 cannot apply tax rounding adjustment ({delta}) to any line without violating non-negativity"
            ))
        })?;
    lines[target_idx].tax_amount = lines[target_idx]
        .tax_amount
        .checked_add(delta)
        .ok_or_else(|| WireError::X12Parse("810 line tax rounding adjustment overflow".into()))?;
    Ok(())
}

fn apply_x12_line_wh_rounding_delta(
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
            WireError::X12Parse(format!(
                "810 cannot apply withholding rounding adjustment ({delta}) to any line without violating non-negativity"
            ))
        })?;
    lines[target_idx].withholding_amount = lines[target_idx]
        .withholding_amount
        .checked_add(delta)
        .ok_or_else(|| {
            WireError::X12Parse("810 line withholding rounding adjustment overflow".into())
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

fn non_empty_ref(s: &String) -> Option<&String> {
    if s.trim().is_empty() {
        None
    } else {
        Some(s)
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
