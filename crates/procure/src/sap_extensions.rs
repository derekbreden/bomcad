//! SAP S/4HANA procurement extensions: `EKBE` PO history & `TCURX`-scaled GR/IR reconciliation,
//! `541`/`543` subcontract reconciliation against `MSLB` & GL `1315`, `QALS`/`QAVE` inspection
//! holds linked to `INSME`, and `EORD` (`NOTKZ='X'` / `FESKZ='X'`) source-list rules.

use bomcad_erp_core::{
    Currency, ErpError, ErpResult, Money, PartId, PlantId, VendorId, tcurx_scale_factor,
};
use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

// ============================================================================
// 1. EKBE PO History & TCURX-Scaled GR/IR Reconciliation
// ============================================================================

/// Scales a raw SAP `CURR` decimal value using `TCURX.CURRDEC` when `tcurx_currdec` is provided,
/// then rounds to the currency's ISO-4217 minor units.
pub fn scale_sap_currency_amount(
    raw_amount: Decimal,
    currency: Currency,
    tcurx_currdec: Option<u8>,
) -> Money {
    let scaled = match tcurx_currdec {
        Some(currdec) => raw_amount * tcurx_scale_factor(currdec),
        None => raw_amount,
    };
    Money::new(scaled, currency).rounded()
}

/// Classification of an SAP `EKBE` purchase order history event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EkbeEventKind {
    /// `VGABE='1'`, `BWART='101'` — Goods Receipt against PO.
    GoodsReceipt101,
    /// `VGABE='1'`, `BWART='122'` — Return Delivery to Vendor.
    ReturnToVendor122,
    /// `VGABE='1'`, `BWART='102'` — Goods Receipt Reversal.
    GoodsReceiptReversal102,
    /// `VGABE='2'`, `SHKZG='S'` — Vendor Invoice Receipt (`MIRO`).
    InvoiceReceipt,
    /// `VGABE='2'`, `SHKZG='H'` — Vendor Credit Memo.
    VendorCreditMemo,
    /// `VGABE='3'` — Subsequent Debit/Credit.
    SubsequentAdjustment,
    Other,
}

/// One raw or pre-scaled row from SAP `EKBE` (History per Purchasing Document).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EkbeHistoryRow {
    pub po_number: String,
    pub po_line: String,
    /// Material document or invoice document number (`EKBE.BELNR`).
    pub doc_number: String,
    pub doc_year: u16,
    pub doc_item: String,
    /// Transaction/event type (`EKBE.VGABE`: `"1"` = GR, `"2"` = IR, `"3"` = Subseq).
    pub vgabe: String,
    /// SAP movement type (`EKBE.BWART`, e.g. `"101"`, `"122"`, `"102"` for GR rows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bwart: Option<String>,
    /// Debit/Credit indicator (`EKBE.SHKZG`: `"S"` = debit, `"H"` = credit).
    #[serde(default = "default_shkzg_s")]
    pub shkzg: String,
    pub posting_date: NaiveDate,
    /// Quantity magnitude (`EKBE.MENGE`).
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    /// Monetary amount (`EKBE.WRBTR` or `DMBTR`), either raw HANA `CURR` (set `tcurx_currdec`)
    /// or already scaled (`tcurx_currdec: None`).
    #[serde(with = "rust_decimal::serde::str")]
    pub raw_amount: Decimal,
    pub currency: Currency,
    /// Optional `TCURX.CURRDEC` decimal override (e.g. `Some(0)` for raw HANA `JPY` `÷100` amounts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tcurx_currdec: Option<u8>,
}

fn default_shkzg_s() -> String {
    "S".to_string()
}

impl EkbeHistoryRow {
    pub fn classify(&self) -> EkbeEventKind {
        match self.vgabe.trim() {
            "1" => match self.bwart.as_deref().map(str::trim) {
                Some("101") => EkbeEventKind::GoodsReceipt101,
                Some("122") => EkbeEventKind::ReturnToVendor122,
                Some("102") => EkbeEventKind::GoodsReceiptReversal102,
                _ if self.shkzg.trim().eq_ignore_ascii_case("H") => {
                    EkbeEventKind::GoodsReceiptReversal102
                }
                _ => EkbeEventKind::GoodsReceipt101,
            },
            "2" => {
                if self.shkzg.trim().eq_ignore_ascii_case("H") {
                    EkbeEventKind::VendorCreditMemo
                } else {
                    EkbeEventKind::InvoiceReceipt
                }
            }
            "3" => EkbeEventKind::SubsequentAdjustment,
            _ => EkbeEventKind::Other,
        }
    }

    pub fn scaled_amount(&self) -> Money {
        scale_sap_currency_amount(self.raw_amount, self.currency, self.tcurx_currdec)
    }
}

/// Companion local-currency (`HWAER` / `DMBTR`) summary when SAP `EKBE` rows carry company-code
/// local-currency amounts alongside PO document currency (`WAERS` / `WRBTR`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EkbeLocalCurrencySummary {
    pub currency: Currency,
    pub net_received_value: Money,
    pub invoiced_value: Money,
    pub gr_ir_imbalance_value: Money,
    pub row_count: usize,
}

/// Extended SAP `EKBE` history row separating PO document currency (`WRBTR`/`WAERS`) from optional
/// company-code local currency (`DMBTR`/`HWAER`), preserving [`EkbeHistoryRow`] fields unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EkbeHistoryRowV2 {
    pub po_number: String,
    pub po_line: String,
    pub doc_number: String,
    pub doc_year: u16,
    pub doc_item: String,
    pub vgabe: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bwart: Option<String>,
    #[serde(default = "default_shkzg_s")]
    pub shkzg: String,
    pub posting_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    /// Document currency amount (`EKBE.WRBTR`) in `doc_currency` (`EKKO.WAERS`).
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub doc_amount: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_currency: Option<Currency>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_tcurx_currdec: Option<u8>,
    /// Local company-code currency amount (`EKBE.DMBTR`) in `local_currency` (`T001.WAERS` / `HWAER`).
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub local_amount: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_currency: Option<Currency>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_tcurx_currdec: Option<u8>,
}

impl From<EkbeHistoryRow> for EkbeHistoryRowV2 {
    fn from(r: EkbeHistoryRow) -> Self {
        Self {
            po_number: r.po_number,
            po_line: r.po_line,
            doc_number: r.doc_number,
            doc_year: r.doc_year,
            doc_item: r.doc_item,
            vgabe: r.vgabe,
            bwart: r.bwart,
            shkzg: r.shkzg,
            posting_date: r.posting_date,
            qty: r.qty,
            doc_amount: Some(r.raw_amount),
            doc_currency: Some(r.currency),
            doc_tcurx_currdec: r.tcurx_currdec,
            local_amount: None,
            local_currency: None,
            local_tcurx_currdec: None,
        }
    }
}

impl EkbeHistoryRowV2 {
    pub fn classify(&self) -> EkbeEventKind {
        match self.vgabe.trim() {
            "1" => match self.bwart.as_deref().map(str::trim) {
                Some("101") => EkbeEventKind::GoodsReceipt101,
                Some("122") => EkbeEventKind::ReturnToVendor122,
                Some("102") => EkbeEventKind::GoodsReceiptReversal102,
                _ if self.shkzg.trim().eq_ignore_ascii_case("H") => {
                    EkbeEventKind::GoodsReceiptReversal102
                }
                _ => EkbeEventKind::GoodsReceipt101,
            },
            "2" => {
                if self.shkzg.trim().eq_ignore_ascii_case("H") {
                    EkbeEventKind::VendorCreditMemo
                } else {
                    EkbeEventKind::InvoiceReceipt
                }
            }
            "3" => EkbeEventKind::SubsequentAdjustment,
            _ => EkbeEventKind::Other,
        }
    }
}

/// Normalized chronological entry in a PO's `EKBE` execution timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EkbeTimelineEntry {
    pub doc_number: String,
    pub doc_year: u16,
    pub posting_date: NaiveDate,
    pub kind: EkbeEventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bwart: Option<String>,
    /// Signed quantity impact (`+` for `101`/`IR`, `-` for `122`/`102`/credit memo).
    #[serde(with = "rust_decimal::serde::str")]
    pub signed_qty: Decimal,
    /// Signed monetary impact in exact `TCURX`-scaled PO document currency (`WAERS`).
    pub signed_amount: Money,
    /// Optional companion signed monetary impact in company-code local currency (`HWAER` / `DMBTR`)
    /// when a row carries a local currency distinct from PO document currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_signed_amount: Option<Money>,
}

/// Reconciled Purchase Order execution and GR/IR imbalance state derived from `EKBE`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoExecutionState {
    pub po_number: String,
    pub po_line: String,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub ordered_qty: Decimal,
    pub unit_price: Money,
    pub ordered_value: Money,
    /// Total gross goods receipts (`sum(101)`).
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_received_qty: Decimal,
    /// Total vendor returns & GR reversals (`sum(122) + sum(102)`).
    #[serde(with = "rust_decimal::serde::str")]
    pub returned_qty: Decimal,
    /// Net received quantity (`sum(101) - sum(122) - sum(102)`).
    #[serde(with = "rust_decimal::serde::str")]
    pub net_received_qty: Decimal,
    /// Net received value in exact `TCURX`-scaled currency.
    pub net_received_value: Money,
    /// Open unreceived quantity (`(ordered_qty - net_received_qty).max(0)`).
    #[serde(with = "rust_decimal::serde::str")]
    pub open_gr_qty: Decimal,
    /// Net invoiced quantity (`IR - Credit Memo`).
    #[serde(with = "rust_decimal::serde::str")]
    pub invoiced_qty: Decimal,
    /// Net invoiced value in exact `TCURX`-scaled currency.
    pub invoiced_value: Money,
    /// Signed GR/IR quantity imbalance (`invoiced_qty - net_received_qty`; positive = over-billed).
    #[serde(with = "rust_decimal::serde::str")]
    pub gr_ir_imbalance_qty: Decimal,
    /// Signed GR/IR monetary imbalance (`invoiced_value - net_received_value`; positive = over-billed).
    pub gr_ir_imbalance_value: Money,
    pub is_over_billed: bool,
    pub has_gr_ir_imbalance: bool,
    pub timeline: Vec<EkbeTimelineEntry>,
    /// Optional companion local-currency (`DMBTR`/`HWAER`) reconciliation summary when EKBE rows
    /// carry local-currency amounts alongside PO document currency (`WRBTR`/`WAERS`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_currency_summary: Option<EkbeLocalCurrencySummary>,
    /// Count of EKBE rows whose native currency differed from the PO document currency and were
    /// normalized into PO document currency (`WAERS`) without failing with `CurrencyMismatch`.
    #[serde(default)]
    pub mixed_currency_rows: usize,
}

/// Reconciles SAP `EKBE` purchase order history rows into exact `net_received`, `open_gr`,
/// `invoiced_qty`, `invoiced_value`, and `TCURX`-scaled `gr_ir_imbalance` state.
///
/// Mixed PO document currency (`WAERS`) vs company-code local currency (`HWAER` / `DMBTR`) rows
/// are reconciled consistently in PO document currency without failing with `CurrencyMismatch`,
/// preserving the original local-currency amounts in `local_currency_summary` and
/// `EkbeTimelineEntry::local_signed_amount`.
pub fn reconcile_ekbe_history(
    po_number: impl Into<String>,
    po_line: impl Into<String>,
    ordered_qty: Decimal,
    unit_price: Money,
    rows: &[EkbeHistoryRow],
) -> ErpResult<PoExecutionState> {
    let v2_rows: Vec<EkbeHistoryRowV2> = rows.iter().cloned().map(EkbeHistoryRowV2::from).collect();
    reconcile_ekbe_history_v2(po_number, po_line, ordered_qty, unit_price, &v2_rows)
}

/// Multi-currency SAP `EKBE` reconciler separating PO document currency (`WRBTR`/`WAERS`) from
/// company-code local currency (`DMBTR`/`HWAER`). Compares consistently in PO document currency
/// when `doc_amount` matches `WAERS`, falling back to `qty * unit_price` if a row only supplies
/// a different local currency, and reports the companion local-currency summary.
pub fn reconcile_ekbe_history_v2(
    po_number: impl Into<String>,
    po_line: impl Into<String>,
    ordered_qty: Decimal,
    unit_price: Money,
    rows: &[EkbeHistoryRowV2],
) -> ErpResult<PoExecutionState> {
    if ordered_qty < Decimal::ZERO {
        return Err(ErpError::Validation(format!(
            "PO ordered_qty cannot be negative, got {ordered_qty}"
        )));
    }
    let po_number = po_number.into();
    let po_line = po_line.into();
    let currency = unit_price.currency;
    let ordered_value = unit_price.mul(ordered_qty).rounded();

    let mut gross_received_qty = Decimal::ZERO;
    let mut returned_qty = Decimal::ZERO;
    let mut net_received_val = Decimal::ZERO;
    let mut invoiced_qty = Decimal::ZERO;
    let mut invoiced_val = Decimal::ZERO;
    let mut timeline = Vec::with_capacity(rows.len());

    let mut mixed_currency_rows: usize = 0;
    let mut local_ccy_seen: Option<Currency> = None;
    let mut local_net_received_val = Decimal::ZERO;
    let mut local_invoiced_val = Decimal::ZERO;
    let mut local_row_count: usize = 0;

    let mut sorted_rows: Vec<&EkbeHistoryRowV2> = rows.iter().collect();
    sorted_rows.sort_by(|a, b| {
        a.posting_date
            .cmp(&b.posting_date)
            .then_with(|| a.doc_year.cmp(&b.doc_year))
            .then_with(|| a.doc_number.cmp(&b.doc_number))
            .then_with(|| a.doc_item.cmp(&b.doc_item))
    });

    for row in sorted_rows {
        let qty_mag = row.qty.abs();
        let kind = row.classify();

        // Resolve exact PO document currency (`WAERS`) magnitude + optional local currency (`HWAER`).
        let (doc_mag, local_mag_opt): (Decimal, Option<(Decimal, Currency)>) =
            match (row.doc_amount, row.doc_currency, row.local_amount, row.local_currency) {
                (Some(da), Some(dc), la, lc) if dc == currency => {
                    let scaled_doc =
                        scale_sap_currency_amount(da, dc, row.doc_tcurx_currdec).amount.abs();
                    let local_pair = match (la, lc) {
                        (Some(a), Some(c)) => {
                            let s = scale_sap_currency_amount(a, c, row.local_tcurx_currdec)
                                .amount
                                .abs();
                            Some((s, c))
                        }
                        _ => None,
                    };
                    (scaled_doc, local_pair)
                }
                (Some(da), Some(dc), la, lc) => {
                    // Row supplied a currency differing from PO WAERS (e.g. DMBTR/HWAER passed
                    // via v1 EkbeHistoryRow): preserve it as local currency and value the PO
                    // document currency leg consistently at `qty * unit_price` in WAERS!
                    mixed_currency_rows += 1;
                    let local_pair = match (la, lc) {
                        (Some(a), Some(c)) => {
                            let s = scale_sap_currency_amount(a, c, row.local_tcurx_currdec)
                                .amount
                                .abs();
                            Some((s, c))
                        }
                        _ => {
                            let s = scale_sap_currency_amount(da, dc, row.doc_tcurx_currdec)
                                .amount
                                .abs();
                            Some((s, dc))
                        }
                    };
                    let doc_est = unit_price.mul(qty_mag).rounded().amount.abs();
                    (doc_est, local_pair)
                }
                (_, _, Some(la), Some(lc)) => {
                    if lc != currency {
                        mixed_currency_rows += 1;
                    }
                    let s = scale_sap_currency_amount(la, lc, row.local_tcurx_currdec)
                        .amount
                        .abs();
                    let doc_est = if lc == currency {
                        s
                    } else {
                        unit_price.mul(qty_mag).rounded().amount.abs()
                    };
                    (doc_est, Some((s, lc)))
                }
                _ => (unit_price.mul(qty_mag).rounded().amount.abs(), None),
            };

        let (signed_qty, signed_amt, local_signed_opt) = match kind {
            EkbeEventKind::GoodsReceipt101 => {
                gross_received_qty += qty_mag;
                net_received_val += doc_mag;
                let loc = local_mag_opt.map(|(lm, lc)| {
                    if local_ccy_seen.is_none() {
                        local_ccy_seen = Some(lc);
                    }
                    if local_ccy_seen == Some(lc) {
                        local_net_received_val += lm;
                        local_row_count += 1;
                    }
                    Money::new(lm, lc).rounded()
                });
                (qty_mag, doc_mag, loc)
            }
            EkbeEventKind::ReturnToVendor122 | EkbeEventKind::GoodsReceiptReversal102 => {
                returned_qty += qty_mag;
                net_received_val -= doc_mag;
                let loc = local_mag_opt.map(|(lm, lc)| {
                    if local_ccy_seen.is_none() {
                        local_ccy_seen = Some(lc);
                    }
                    if local_ccy_seen == Some(lc) {
                        local_net_received_val -= lm;
                        local_row_count += 1;
                    }
                    Money::new(-lm, lc).rounded()
                });
                (-qty_mag, -doc_mag, loc)
            }
            EkbeEventKind::InvoiceReceipt => {
                invoiced_qty += qty_mag;
                invoiced_val += doc_mag;
                let loc = local_mag_opt.map(|(lm, lc)| {
                    if local_ccy_seen.is_none() {
                        local_ccy_seen = Some(lc);
                    }
                    if local_ccy_seen == Some(lc) {
                        local_invoiced_val += lm;
                        local_row_count += 1;
                    }
                    Money::new(lm, lc).rounded()
                });
                (qty_mag, doc_mag, loc)
            }
            EkbeEventKind::VendorCreditMemo => {
                invoiced_qty -= qty_mag;
                invoiced_val -= doc_mag;
                let loc = local_mag_opt.map(|(lm, lc)| {
                    if local_ccy_seen.is_none() {
                        local_ccy_seen = Some(lc);
                    }
                    if local_ccy_seen == Some(lc) {
                        local_invoiced_val -= lm;
                        local_row_count += 1;
                    }
                    Money::new(-lm, lc).rounded()
                });
                (-qty_mag, -doc_mag, loc)
            }
            EkbeEventKind::SubsequentAdjustment => {
                let sign = if row.shkzg.trim().eq_ignore_ascii_case("H") {
                    -Decimal::ONE
                } else {
                    Decimal::ONE
                };
                invoiced_val += sign * doc_mag;
                let loc = local_mag_opt.map(|(lm, lc)| {
                    if local_ccy_seen.is_none() {
                        local_ccy_seen = Some(lc);
                    }
                    if local_ccy_seen == Some(lc) {
                        local_invoiced_val += sign * lm;
                        local_row_count += 1;
                    }
                    Money::new(sign * lm, lc).rounded()
                });
                (Decimal::ZERO, sign * doc_mag, loc)
            }
            EkbeEventKind::Other => (Decimal::ZERO, Decimal::ZERO, None),
        };

        timeline.push(EkbeTimelineEntry {
            doc_number: row.doc_number.clone(),
            doc_year: row.doc_year,
            posting_date: row.posting_date,
            kind,
            bwart: row.bwart.clone(),
            signed_qty: signed_qty.normalize(),
            signed_amount: Money::new(signed_amt, currency).rounded(),
            local_signed_amount: local_signed_opt,
        });
    }

    let net_received_qty = (gross_received_qty - returned_qty).normalize();
    let open_gr_qty = (ordered_qty - net_received_qty).max(Decimal::ZERO).normalize();
    let net_received_value = Money::new(net_received_val, currency).rounded();
    let invoiced_value = Money::new(invoiced_val, currency).rounded();
    let gr_ir_imbalance_qty = (invoiced_qty - net_received_qty).normalize();
    let gr_ir_imbalance_value = invoiced_value.checked_sub(net_received_value)?.rounded();
    let is_over_billed =
        gr_ir_imbalance_qty > Decimal::ZERO || gr_ir_imbalance_value.amount > Decimal::ZERO;
    let has_gr_ir_imbalance =
        !gr_ir_imbalance_qty.is_zero() || !gr_ir_imbalance_value.amount.is_zero();

    let local_currency_summary = if let Some(l_ccy) = local_ccy_seen {
        let l_recv = Money::new(local_net_received_val, l_ccy).rounded();
        let l_inv = Money::new(local_invoiced_val, l_ccy).rounded();
        let l_imb = l_inv.checked_sub(l_recv)?.rounded();
        Some(EkbeLocalCurrencySummary {
            currency: l_ccy,
            net_received_value: l_recv,
            invoiced_value: l_inv,
            gr_ir_imbalance_value: l_imb,
            row_count: local_row_count,
        })
    } else {
        None
    };

    Ok(PoExecutionState {
        po_number,
        po_line,
        currency,
        ordered_qty: ordered_qty.normalize(),
        unit_price: unit_price.rounded(),
        ordered_value,
        gross_received_qty: gross_received_qty.normalize(),
        returned_qty: returned_qty.normalize(),
        net_received_qty,
        net_received_value,
        open_gr_qty,
        invoiced_qty: invoiced_qty.normalize(),
        invoiced_value,
        gr_ir_imbalance_qty,
        gr_ir_imbalance_value,
        is_over_billed,
        has_gr_ir_imbalance,
        timeline,
        local_currency_summary,
        mixed_currency_rows,
    })
}

// ============================================================================
// 2. Subcontracting 541 / 543 Reconciliation (`MSLB` & GL `1315`)
// ============================================================================

/// One subcontracting material movement (`MATDOC` / `MB51`) for a subcontract PO (`PSTYP='3'`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubcontractMovement {
    pub doc_number: String,
    pub posting_date: NaiveDate,
    /// SAP movement type: `"541"` (issue to subcon), `"542"` (541 reversal),
    /// `"543"` (component consumption at subcon), `"544"` (543 reversal),
    /// `"551"` (reported scrap at subcon).
    pub bwart: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
}

/// Reconciled SAP subcontracting (`EKPO.PSTYP='3'`) component ledger tying `541` issues, `543`
/// consumptions, and reported scrap to `MSLB` special stock `O` and GL account `1315`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubcontractReconciliation {
    pub po_number: String,
    pub vendor_id: VendorId,
    pub plant: PlantId,
    pub finished_part_id: PartId,
    pub component_part_id: PartId,
    #[serde(with = "rust_decimal::serde::str")]
    pub finished_received_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub bom_component_per_finished: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub expected_bom_consumption_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub issued_541_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub consumed_543_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub reported_scrap_qty: Decimal,
    /// Excess consumption + reported scrap above standard BOM (`(consumed_543 + reported_scrap) - expected_bom`).
    #[serde(with = "rust_decimal::serde::str")]
    pub scrap_variance_qty: Decimal,
    /// Remaining vendor stock for this PO (`issued_541 - consumed_543 - reported_scrap`).
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_mslb_qty: Decimal,
    /// Book `MSLB` quantity reported for this PO scope.
    #[serde(with = "rust_decimal::serde::str")]
    pub reported_mslb_qty: Decimal,
    /// Quantity delta (`remaining_mslb_qty - reported_mslb_qty`).
    #[serde(with = "rust_decimal::serde::str")]
    pub mslb_qty_variance: Decimal,
    pub component_unit_cost: Money,
    /// Expected GL `1315` Subcontractor Inventory balance for `remaining_mslb_qty`.
    pub expected_gl_1315_value: Money,
    /// Actual GL `1315` balance for this PO scope.
    pub actual_gl_1315_value: Money,
    /// Variance against GL `1315` (`expected_gl_1315_value - actual_gl_1315_value`, target `0.00`).
    pub gl_1315_variance: Money,
    pub is_reconciled: bool,
}

/// Reconciles subcontracting `541` issues, `543` consumptions, and reported scrap against
/// `MSLB` vendor stock and GL `1315` Subcontractor Inventory.
#[allow(clippy::too_many_arguments)]
pub fn reconcile_subcon_541_543(
    po_number: impl Into<String>,
    vendor_id: impl Into<VendorId>,
    plant: impl Into<PlantId>,
    finished_part_id: impl Into<PartId>,
    component_part_id: impl Into<PartId>,
    finished_received_qty: Decimal,
    bom_component_per_finished: Decimal,
    movements: &[SubcontractMovement],
    reported_mslb_qty: Decimal,
    component_unit_cost: Money,
    actual_gl_1315_value: Money,
) -> ErpResult<SubcontractReconciliation> {
    if component_unit_cost.currency != actual_gl_1315_value.currency {
        return Err(ErpError::CurrencyMismatch {
            expected: component_unit_cost.currency,
            actual: actual_gl_1315_value.currency,
        });
    }
    if finished_received_qty < Decimal::ZERO || bom_component_per_finished < Decimal::ZERO {
        return Err(ErpError::Validation(
            "subcontract quantities cannot be negative".into(),
        ));
    }

    let mut issued_541 = Decimal::ZERO;
    let mut consumed_543 = Decimal::ZERO;
    let mut reported_scrap = Decimal::ZERO;

    for m in movements {
        let q = m.qty.abs();
        match m.bwart.trim() {
            "541" => issued_541 += q,
            "542" => issued_541 -= q,
            "543" => consumed_543 += q,
            "544" => consumed_543 -= q,
            "551" | "555" => reported_scrap += q,
            other => {
                return Err(ErpError::Validation(format!(
                    "unsupported subcontract movement BWART '{other}' on doc '{}'",
                    m.doc_number
                )));
            }
        }
    }

    let expected_bom = (finished_received_qty * bom_component_per_finished).normalize();
    let remaining_mslb = (issued_541 - consumed_543 - reported_scrap).normalize();
    let scrap_variance = ((consumed_543 + reported_scrap) - expected_bom).normalize();
    let mslb_qty_variance = (remaining_mslb - reported_mslb_qty).normalize();

    let expected_gl = component_unit_cost.mul(remaining_mslb).rounded();
    let actual_gl = actual_gl_1315_value.rounded();
    let gl_variance = expected_gl.checked_sub(actual_gl)?.rounded();
    let is_reconciled = mslb_qty_variance.is_zero() && gl_variance.amount.is_zero();

    Ok(SubcontractReconciliation {
        po_number: po_number.into(),
        vendor_id: vendor_id.into(),
        plant: plant.into(),
        finished_part_id: finished_part_id.into(),
        component_part_id: component_part_id.into(),
        finished_received_qty: finished_received_qty.normalize(),
        bom_component_per_finished: bom_component_per_finished.normalize(),
        expected_bom_consumption_qty: expected_bom,
        issued_541_qty: issued_541.normalize(),
        consumed_543_qty: consumed_543.normalize(),
        reported_scrap_qty: reported_scrap.normalize(),
        scrap_variance_qty: scrap_variance,
        remaining_mslb_qty: remaining_mslb,
        reported_mslb_qty: reported_mslb_qty.normalize(),
        mslb_qty_variance,
        component_unit_cost: component_unit_cost.rounded(),
        expected_gl_1315_value: expected_gl,
        actual_gl_1315_value: actual_gl,
        gl_1315_variance: gl_variance,
        is_reconciled,
    })
}

// ============================================================================
// 3. QM Inspection Holds (`QALS` / `QAVE` linked to `MARD.INSME`)
// ============================================================================

/// SAP `QAVE.VCODE` usage decision state for an inspection lot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageDecisionCode {
    /// No usage decision posted yet; stock stays locked in `MARD.INSME`.
    Pending,
    /// Accepted (`A` / `A1`) — eligible for release to unrestricted (`321`).
    Accepted,
    /// Rejected (`R` / `R1`) — routed to blocked or vendor return.
    Rejected,
    /// Partial acceptance split across unrestricted and blocked/scrap.
    PartialAccepted,
}

impl UsageDecisionCode {
    pub fn from_sap_vcode(code: Option<&str>) -> Self {
        match code.map(str::trim).unwrap_or("").to_ascii_uppercase().as_str() {
            "" => Self::Pending,
            "A" | "A1" | "ACCEPT" => Self::Accepted,
            "R" | "R1" | "REJECT" => Self::Rejected,
            "P" | "PA" => Self::PartialAccepted,
            _ => Self::Pending,
        }
    }
}

/// SAP `QALS`/`QAVE` Quality Management inspection lot linked to `MARD.INSME` quality stock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QmInspectionHold {
    /// Inspection lot number (`QALS.PRUEFLOS`, e.g. `"01000049210"`).
    pub inspection_lot_id: String,
    pub part_id: PartId,
    pub plant: PlantId,
    pub storage_location: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub po_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_id: Option<VendorId>,
    /// Inspection lot quantity (`QALS.LOSMENGE`).
    #[serde(with = "rust_decimal::serde::str")]
    pub lot_qty: Decimal,
    /// Linked quality inspection stock (`MARD.INSME`).
    #[serde(with = "rust_decimal::serde::str")]
    pub insme_stock_qty: Decimal,
    pub usage_decision: UsageDecisionCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_date: Option<NaiveDate>,
    pub created_on: NaiveDate,
}

impl QmInspectionHold {
    /// Returns `true` while the inspection lot awaits a usage decision and holds `INSME` stock.
    pub fn is_active_hold(&self) -> bool {
        self.usage_decision == UsageDecisionCode::Pending && self.insme_stock_qty > Decimal::ZERO
    }

    /// Quality-held and rejected lots are strictly excluded from general ATP availability.
    pub fn is_available_for_atp(&self) -> bool {
        matches!(self.usage_decision, UsageDecisionCode::Accepted)
            && self.insme_stock_qty.is_zero()
    }

    pub fn insme_reconciliation_delta(&self) -> Decimal {
        (self.insme_stock_qty - self.lot_qty).normalize()
    }
}

/// Reconciliation summary tying open `QALS` inspection lots to `MARD.INSME` stock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QmInsmeReconciliation {
    pub open_lot_count: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_open_lot_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub mard_insme_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub delta_qty: Decimal,
    pub is_reconciled: bool,
}

/// Reconciles active `QALS` inspection lots against a plant/SLoc `MARD.INSME` balance.
pub fn reconcile_qm_holds_against_insme(
    holds: &[QmInspectionHold],
    mard_insme_qty: Decimal,
) -> QmInsmeReconciliation {
    let open: Vec<&QmInspectionHold> = holds
        .iter()
        .filter(|h| h.usage_decision == UsageDecisionCode::Pending)
        .collect();
    let total_open_lot_qty: Decimal = open.iter().map(|h| h.lot_qty).sum();
    let delta_qty = (mard_insme_qty - total_open_lot_qty).normalize();
    QmInsmeReconciliation {
        open_lot_count: open.len(),
        total_open_lot_qty: total_open_lot_qty.normalize(),
        mard_insme_qty: mard_insme_qty.normalize(),
        delta_qty,
        is_reconciled: delta_qty.is_zero(),
    }
}

// ============================================================================
// 4. EORD Source List Rule & NOTKZ='X' Block Checker
// ============================================================================

/// SAP `EORD` Source List rule controlling blocked (`NOTKZ='X'`) and fixed (`FESKZ='X'`) vendors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceListRule {
    pub part_id: PartId,
    pub plant: PlantId,
    pub vendor_id: VendorId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_from: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_to: Option<NaiveDate>,
    /// Fixed source (`EORD.FESKZ == 'X'`).
    #[serde(default)]
    pub is_fixed: bool,
    /// Blocked source (`EORD.NOTKZ == 'X'`).
    #[serde(default)]
    pub is_blocked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl SourceListRule {
    pub fn is_effective_on(&self, as_of: NaiveDate) -> bool {
        let after_start = self.valid_from.is_none_or(|f| as_of >= f);
        let before_end = self.valid_to.is_none_or(|t| as_of <= t);
        after_start && before_end
    }
}

/// Evaluation outcome of checking a vendor against `EORD` source list rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SourceListCheckOutcome {
    Allowed {
        is_fixed: bool,
    },
    Blocked {
        vendor_id: VendorId,
        part_id: PartId,
        plant: PlantId,
        reason: String,
    },
}

impl SourceListCheckOutcome {
    pub fn is_blocked(&self) -> bool {
        matches!(self, Self::Blocked { .. })
    }
}

/// Checks whether `(part_id, plant, vendor_id)` is blocked (`EORD.NOTKZ='X'`) or fixed
/// (`EORD.FESKZ='X'`) on `as_of`.
pub fn check_source_list_vendor(
    rules: &[SourceListRule],
    part_id: &PartId,
    plant: &PlantId,
    vendor_id: &VendorId,
    as_of: NaiveDate,
) -> SourceListCheckOutcome {
    let matching: Vec<&SourceListRule> = rules
        .iter()
        .filter(|r| {
            &r.part_id == part_id
                && &r.plant == plant
                && &r.vendor_id == vendor_id
                && r.is_effective_on(as_of)
        })
        .collect();

    if let Some(blocked) = matching.iter().find(|r| r.is_blocked) {
        let reason = blocked
            .reason
            .clone()
            .unwrap_or_else(|| "Blocked by SAP EORD.NOTKZ='X'".to_string());
        return SourceListCheckOutcome::Blocked {
            vendor_id: vendor_id.clone(),
            part_id: part_id.clone(),
            plant: plant.clone(),
            reason,
        };
    }

    let is_fixed = matching.iter().any(|r| r.is_fixed);
    SourceListCheckOutcome::Allowed { is_fixed }
}

/// Fail-closed guard rejecting PO/PR creation when a vendor is blocked by `EORD.NOTKZ='X'`.
pub fn ensure_vendor_not_blocked_by_eord(
    rules: &[SourceListRule],
    part_id: &PartId,
    plant: &PlantId,
    vendor_id: &VendorId,
    as_of: NaiveDate,
) -> ErpResult<()> {
    match check_source_list_vendor(rules, part_id, plant, vendor_id, as_of) {
        SourceListCheckOutcome::Allowed { .. } => Ok(()),
        SourceListCheckOutcome::Blocked { reason, .. } => Err(ErpError::Validation(format!(
            "vendor '{}' is blocked for part '{}' in plant '{}' by EORD.NOTKZ='X': {}",
            vendor_id, part_id, plant, reason
        ))),
    }
}

/// Selects the active fixed non-blocked `EORD.FESKZ='X'` vendor for `(part_id, plant)` on `as_of`
/// (returning `Ok(None)` if no fixed vendor is defined, and failing closed if all matching
/// entries are blocked).
pub fn select_eord_source(
    rules: &[SourceListRule],
    part_id: &PartId,
    plant: &PlantId,
    as_of: NaiveDate,
) -> ErpResult<Option<VendorId>> {
    let matching: Vec<&SourceListRule> = rules
        .iter()
        .filter(|r| &r.part_id == part_id && &r.plant == plant && r.is_effective_on(as_of))
        .collect();
    if matching.is_empty() {
        return Ok(None);
    }

    let blocked_ids: std::collections::BTreeSet<&VendorId> = matching
        .iter()
        .filter(|r| r.is_blocked)
        .map(|r| &r.vendor_id)
        .collect();

    let mut fixed: Vec<&SourceListRule> = matching
        .iter()
        .copied()
        .filter(|r| r.is_fixed && !blocked_ids.contains(&r.vendor_id))
        .collect();
    fixed.sort_by(|a, b| a.vendor_id.cmp(&b.vendor_id));
    if let Some(f) = fixed.first() {
        return Ok(Some(f.vendor_id.clone()));
    }

    let mut non_blocked: Vec<&SourceListRule> = matching
        .iter()
        .copied()
        .filter(|r| !blocked_ids.contains(&r.vendor_id))
        .collect();
    non_blocked.sort_by(|a, b| a.vendor_id.cmp(&b.vendor_id));
    if let Some(active) = non_blocked.first() {
        return Ok(Some(active.vendor_id.clone()));
    }

    Err(ErpError::Validation(format!(
        "all EORD source-list vendors for part '{}' in plant '{}' are blocked (NOTKZ='X')",
        part_id, plant
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::po::{PoLine, PoStatus, ProcurementEngine, PurchaseOrder};
    use bomcad_erp_core::{Actor, CompanyCode, InMemoryEventStore, Unit};

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn dec(s: &str) -> Decimal {
        s.parse::<Decimal>().unwrap()
    }

    #[test]
    fn reconcile_ekbe_handles_mixed_waers_and_hwaer_without_currency_mismatch() {
        // PO in USD @ $100/ea; GR row comes in USD (WRBTR), IR row arrives in EUR (DMBTR/HWAER).
        let rows = vec![
            EkbeHistoryRow {
                po_number: "4500000101".into(),
                po_line: "00010".into(),
                doc_number: "5000000010".into(),
                doc_year: 2026,
                doc_item: "0001".into(),
                vgabe: "1".into(),
                bwart: Some("101".into()),
                shkzg: "S".into(),
                posting_date: d(2026, 3, 10),
                qty: dec("10"),
                raw_amount: dec("1000.00"),
                currency: Currency::USD,
                tcurx_currdec: None,
            },
            EkbeHistoryRow {
                po_number: "4500000101".into(),
                po_line: "00010".into(),
                doc_number: "5105600022".into(),
                doc_year: 2026,
                doc_item: "0001".into(),
                vgabe: "2".into(),
                bwart: None,
                shkzg: "S".into(),
                posting_date: d(2026, 3, 12),
                qty: dec("10"),
                raw_amount: dec("920.00"),
                currency: Currency::EUR,
                tcurx_currdec: None,
            },
        ];

        let state = reconcile_ekbe_history(
            "4500000101",
            "00010",
            dec("10"),
            Money::new(dec("100.00"), Currency::USD),
            &rows,
        )
        .expect("mixed WAERS/HWAER rows must NOT fail with CurrencyMismatch");

        assert_eq!(state.currency, Currency::USD);
        assert_eq!(state.mixed_currency_rows, 1);
        assert_eq!(state.net_received_value.amount, dec("1000.00"));
        assert_eq!(state.invoiced_value.amount, dec("1000.00"));
        assert!(!state.has_gr_ir_imbalance);
        let local = state.local_currency_summary.as_ref().expect("local EUR summary");
        assert_eq!(local.currency, Currency::EUR);
        assert_eq!(local.invoiced_value.amount, dec("920.00"));
        assert_eq!(state.timeline[1].local_signed_amount, Some(Money::new(dec("920.00"), Currency::EUR)));

        // V2 with explicit WRBTR (USD) + DMBTR (EUR) on BOTH rows
        let v2_rows = vec![
            EkbeHistoryRowV2 {
                po_number: "4500000101".into(),
                po_line: "00010".into(),
                doc_number: "5000000010".into(),
                doc_year: 2026,
                doc_item: "0001".into(),
                vgabe: "1".into(),
                bwart: Some("101".into()),
                shkzg: "S".into(),
                posting_date: d(2026, 3, 10),
                qty: dec("10"),
                doc_amount: Some(dec("1000.00")),
                doc_currency: Some(Currency::USD),
                doc_tcurx_currdec: None,
                local_amount: Some(dec("920.00")),
                local_currency: Some(Currency::EUR),
                local_tcurx_currdec: None,
            },
            EkbeHistoryRowV2 {
                po_number: "4500000101".into(),
                po_line: "00010".into(),
                doc_number: "5105600022".into(),
                doc_year: 2026,
                doc_item: "0001".into(),
                vgabe: "2".into(),
                bwart: None,
                shkzg: "S".into(),
                posting_date: d(2026, 3, 12),
                qty: dec("10"),
                doc_amount: Some(dec("1050.00")),
                doc_currency: Some(Currency::USD),
                doc_tcurx_currdec: None,
                local_amount: Some(dec("966.00")),
                local_currency: Some(Currency::EUR),
                local_tcurx_currdec: None,
            },
        ];
        let v2 = reconcile_ekbe_history_v2(
            "4500000101",
            "00010",
            dec("10"),
            Money::new(dec("100.00"), Currency::USD),
            &v2_rows,
        )
        .unwrap();
        assert_eq!(v2.gr_ir_imbalance_value.amount, dec("50.00"));
        assert_eq!(
            v2.local_currency_summary.unwrap().gr_ir_imbalance_value.amount,
            dec("46.00")
        );
    }

    #[test]
    fn procurement_engine_reschedules_and_cancels_po_with_replay_parity() {
        let store = InMemoryEventStore::new();
        let actor = Actor::system_admin("buyer-1");
        let co = CompanyCode::new("US01");
        let pl = PlantId::new("P-US01");

        let mut po = PurchaseOrder::draft(
            "PO-RESCHED-1",
            co.clone(),
            pl,
            VendorId::new("V-ALUM"),
            Currency::USD,
            Currency::USD,
            Decimal::ONE,
            None,
            vec![PoLine {
                line_no: 1,
                part_id: PartId::new("BAR-7075"),
                description: "7075-T6 Bar".into(),
                ordered_qty: dec("20"),
                received_qty: Decimal::ZERO,
                invoiced_qty: Decimal::ZERO,
                unit: Unit::Ea,
                unit_price: dec("55.00"),
                weight_kg_per_unit: None,
                wbs_id: None,
                expected_delivery: Some(d(2026, 4, 10)),
            }],
            &actor,
            &store,
            "test",
        )
        .unwrap();
        po.approve(&actor, &store, "test").unwrap();

        let engine = ProcurementEngine::new("test");
        let (resched, ev) = engine
            .reschedule_po_all_lines(
                &store,
                &co,
                "PO-RESCHED-1",
                d(2026, 4, 24),
                "Mill heat delay +14d",
                &actor,
            )
            .unwrap();
        assert_eq!(ev.event_type, "po.rescheduled");
        assert_eq!(resched.lines[0].expected_delivery, Some(d(2026, 4, 24)));

        let replayed = PurchaseOrder::replay_from_store_for_company(&store, &co, "PO-RESCHED-1").unwrap();
        assert_eq!(replayed.lines[0].expected_delivery, Some(d(2026, 4, 24)));

        let (cancelled, cancel_ev) = engine
            .cancel_po(&store, &co, "PO-RESCHED-1", "Switched to alternate vendor", &actor)
            .unwrap();
        assert_eq!(cancel_ev.event_type, "po.cancelled");
        assert_eq!(cancelled.status, PoStatus::Cancelled);
    }
}
