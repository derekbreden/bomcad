//! Handling Units (`HandlingUnit` / LPN), real GS1 SSCC-18 Mod-10 check digits,
//! cartonization packing engine, and `ShipmentManifest` emission.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use bomcad_erp_core::{CompanyCode, LotId, PartId, PlantId, SerialNo, Unit};
use bomcad_ledger::StockBucket;
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};

use crate::error::{WmsError, WmsResult};

/// Computes the standard GS1 Mod-10 check digit for any GS1 numeric payload
/// (e.g., 17-digit SSCC stem, 13-digit GTIN-14 stem, 12-digit GTIN-13 stem).
///
/// Per GS1 General Specifications §7.9.1: starting from the rightmost data digit and moving left,
/// multiply alternating digits by weights `3, 1, 3, 1, ...`, sum the products, and compute
/// `(10 - (sum % 10)) % 10`.
pub fn compute_gs1_mod10_check_digit(digits: &str) -> WmsResult<u8> {
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(WmsError::InvalidSscc18 {
            raw: digits.to_string(),
            reason: "GS1 Mod-10 input must be non-empty ASCII digits".into(),
        });
    }
    let mut sum: u32 = 0;
    for (idx_from_right, byte) in digits.bytes().rev().enumerate() {
        let d = (byte - b'0') as u32;
        let weight = if idx_from_right % 2 == 0 { 3 } else { 1 };
        sum += d * weight;
    }
    Ok(((10 - (sum % 10)) % 10) as u8)
}

/// Validates a complete GS1 key (including its trailing Mod-10 check digit) of expected `len`.
pub fn validate_gs1_mod10(code: &str, expected_len: usize) -> WmsResult<()> {
    if code.len() != expected_len || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(WmsError::InvalidBarcode {
            raw: code.to_string(),
            reason: format!("expected {expected_len} ASCII digits"),
        });
    }
    let stem = &code[..expected_len - 1];
    let actual = code.as_bytes()[expected_len - 1] - b'0';
    let expected = compute_gs1_mod10_check_digit(stem)?;
    if actual != expected {
        return Err(WmsError::InvalidBarcode {
            raw: code.to_string(),
            reason: format!("GS1 Mod-10 check digit mismatch: expected {expected}, got {actual}"),
        });
    }
    Ok(())
}

/// Validated 18-digit GS1 Serial Shipping Container Code (`SSCC-18`, GS1-128 AI `(00)`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Sscc18(String);

impl Sscc18 {
    /// Generates a valid 18-digit GS1 SSCC-18 from an extension digit (`0..=9`),
    /// GS1 company prefix (`4..=12` ASCII digits), and numeric serial reference.
    pub fn generate(
        extension_digit: u8,
        company_prefix: &str,
        serial_reference: u64,
    ) -> WmsResult<Self> {
        if extension_digit > 9 {
            return Err(WmsError::InvalidSscc18 {
                raw: extension_digit.to_string(),
                reason: "extension digit must be 0..=9".into(),
            });
        }
        if !(4..=12).contains(&company_prefix.len())
            || !company_prefix.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(WmsError::InvalidSscc18 {
                raw: company_prefix.to_string(),
                reason: "GS1 company prefix must be 4..=12 ASCII digits".into(),
            });
        }

        let serial_width = 16 - company_prefix.len();
        let serial_str = format!("{serial_reference:0serial_width$}");
        if serial_str.len() > serial_width {
            return Err(WmsError::InvalidSscc18 {
                raw: serial_str,
                reason: format!(
                    "serial reference {serial_reference} exceeds {serial_width} available digits"
                ),
            });
        }

        let stem = format!("{extension_digit}{company_prefix}{serial_str}");
        debug_assert_eq!(stem.len(), 17);
        let check = compute_gs1_mod10_check_digit(&stem)?;
        Ok(Self(format!("{stem}{check}")))
    }

    /// Parses and verifies an 18-digit SSCC-18 (accepts bare 18 digits or `(00)<18 digits>`).
    pub fn parse(raw: &str) -> WmsResult<Self> {
        let trimmed = raw.trim();
        let body = trimmed.strip_prefix("(00)").unwrap_or(trimmed);
        if body.len() != 18 || !body.bytes().all(|b| b.is_ascii_digit()) {
            return Err(WmsError::InvalidSscc18 {
                raw: raw.to_string(),
                reason: "SSCC-18 must contain exactly 18 ASCII digits".into(),
            });
        }
        let stem = &body[..17];
        let actual = body.as_bytes()[17] - b'0';
        let expected = compute_gs1_mod10_check_digit(stem)?;
        if actual != expected {
            return Err(WmsError::InvalidSscc18 {
                raw: raw.to_string(),
                reason: format!("invalid GS1 Mod-10 check digit: expected {expected}, got {actual}"),
            });
        }
        Ok(Self(body.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn check_digit(&self) -> u8 {
        self.0.as_bytes()[17] - b'0'
    }

    /// Human-readable GS1-128 representation `(00)<18 digits>`.
    pub fn gs1_128(&self) -> String {
        format!("(00){}", self.0)
    }
}

impl fmt::Display for Sscc18 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Physical packaging container category for a [`HandlingUnit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandlingUnitKind {
    Carton,
    Pallet,
    Crate,
    Tote,
    Envelope,
}

impl HandlingUnitKind {
    /// Default GS1 SSCC extension digit convention (`0` = case/carton, `1` = pallet, `2` = crate).
    pub fn default_extension_digit(self) -> u8 {
        match self {
            Self::Carton | Self::Tote | Self::Envelope => 0,
            Self::Pallet => 1,
            Self::Crate => 2,
        }
    }
}

/// Lifecycle state of a [`HandlingUnit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandlingUnitStatus {
    Open,
    Closed,
    Shipped,
}

/// Outer carton / pallet dimensions in centimeters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartonDimensionsCm {
    #[serde(with = "rust_decimal::serde::str")]
    pub length_cm: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub width_cm: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub height_cm: Decimal,
}

impl CartonDimensionsCm {
    pub fn new(length_cm: Decimal, width_cm: Decimal, height_cm: Decimal) -> WmsResult<Self> {
        let d = Self {
            length_cm,
            width_cm,
            height_cm,
        };
        d.validate()?;
        Ok(d)
    }

    pub fn validate(&self) -> WmsResult<()> {
        if self.length_cm <= Decimal::ZERO
            || self.width_cm <= Decimal::ZERO
            || self.height_cm <= Decimal::ZERO
        {
            return Err(WmsError::Validation(format!(
                "carton dimensions must be positive, got {}x{}x{} cm",
                self.length_cm, self.width_cm, self.height_cm
            )));
        }
        Ok(())
    }

    /// Checked exterior volume in cubic meters (`m^3`), rejecting overflow and non-positive volume.
    pub fn checked_volume_m3(&self) -> WmsResult<Decimal> {
        self.validate()?;
        let cm3 = self
            .length_cm
            .checked_mul(self.width_cm)
            .and_then(|lw| lw.checked_mul(self.height_cm))
            .ok_or_else(|| {
                WmsError::Validation(format!(
                    "carton dimensions {}x{}x{} cm volume decimal overflow",
                    self.length_cm, self.width_cm, self.height_cm
                ))
            })?;
        let m3 = cm3
            .checked_div(Decimal::from(1_000_000))
            .ok_or_else(|| WmsError::Validation("carton volume_m3 division overflow".into()))?
            .normalize();
        if m3 <= Decimal::ZERO {
            return Err(WmsError::Validation(format!(
                "carton dimensions {}x{}x{} cm yield non-positive volume_m3 ({m3})",
                self.length_cm, self.width_cm, self.height_cm
            )));
        }
        Ok(m3)
    }

    /// Exact exterior volume in cubic meters (`m^3`) with overflow-safe fallback (never panics).
    pub fn volume_m3(&self) -> Decimal {
        let direct = self
            .length_cm
            .checked_mul(self.width_cm)
            .and_then(|lw| lw.checked_mul(self.height_cm))
            .and_then(|cm3| cm3.checked_div(Decimal::from(1_000_000)));
        let scaled = || {
            let hundred = Decimal::from(100);
            self.length_cm
                .checked_div(hundred)
                .and_then(|l| self.width_cm.checked_div(hundred).and_then(|w| l.checked_mul(w)))
                .and_then(|lw| {
                    self.height_cm
                        .checked_div(hundred)
                        .and_then(|h| lw.checked_mul(h))
                })
        };
        match direct.or_else(scaled) {
            Some(v) => v.normalize(),
            None => Decimal::MAX,
        }
    }
}

/// Standard carton / pallet specification used to construct handling units and run cartonization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartonSpec {
    pub spec_id: String,
    pub kind: HandlingUnitKind,
    pub dimensions_cm: CartonDimensionsCm,
    #[serde(with = "rust_decimal::serde::str")]
    pub tare_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub max_gross_weight_kg: Decimal,
}

impl CartonSpec {
    pub fn validate(&self) -> WmsResult<()> {
        let vol = self.dimensions_cm.checked_volume_m3()?;
        if vol <= Decimal::ZERO {
            return Err(WmsError::Validation(format!(
                "carton '{}' volume_m3 must be positive, got {vol}",
                self.spec_id
            )));
        }
        if self.tare_weight_kg < Decimal::ZERO {
            return Err(WmsError::Validation(format!(
                "tare_weight_kg cannot be negative, got {}",
                self.tare_weight_kg
            )));
        }
        if self.max_gross_weight_kg <= self.tare_weight_kg {
            return Err(WmsError::Validation(format!(
                "max_gross_weight_kg ({}) must exceed tare_weight_kg ({})",
                self.max_gross_weight_kg, self.tare_weight_kg
            )));
        }
        Ok(())
    }

    pub fn new(
        spec_id: impl Into<String>,
        kind: HandlingUnitKind,
        dimensions_cm: CartonDimensionsCm,
        tare_weight_kg: Decimal,
        max_gross_weight_kg: Decimal,
    ) -> WmsResult<Self> {
        let spec = Self {
            spec_id: spec_id.into(),
            kind,
            dimensions_cm,
            tare_weight_kg,
            max_gross_weight_kg,
        };
        spec.validate()?;
        Ok(spec)
    }

    pub fn max_net_weight_kg(&self) -> Decimal {
        self.max_gross_weight_kg
            .checked_sub(self.tare_weight_kg)
            .unwrap_or(Decimal::ZERO)
            .max(Decimal::ZERO)
    }
}

/// Packed item line inside a [`HandlingUnit`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandlingUnitItem {
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_weight_kg: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave_id: Option<String>,
}

/// Numbered shipping container / pallet (`HU-0001`, GS1 `SSCC-18`) tracking dimensions,
/// tare/net/gross weight, weight limit enforcement, and packed line items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandlingUnit {
    /// Human-readable license plate number (e.g. `HU-0001`).
    pub lpn: String,
    /// Validated GS1 18-digit SSCC barcode with Mod-10 check digit.
    pub sscc18: Sscc18,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub kind: HandlingUnitKind,
    pub status: HandlingUnitStatus,
    pub dimensions_cm: CartonDimensionsCm,
    #[serde(with = "rust_decimal::serde::str")]
    pub tare_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub max_gross_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_weight_kg: Decimal,
    pub wave_ids: BTreeSet<String>,
    pub items: Vec<HandlingUnitItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carrier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking_no: Option<String>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipped_at: Option<DateTime<Utc>>,
}

impl HandlingUnit {
    /// Canonical LPN barcode representation (`LPN:HU-0001`).
    pub fn lpn_barcode(&self) -> String {
        format!("LPN:{}", self.lpn)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        sequence_no: u64,
        company_prefix: &str,
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        spec: &CartonSpec,
        created_at: DateTime<Utc>,
    ) -> WmsResult<Self> {
        spec.validate()?;
        if sequence_no == 0 {
            return Err(WmsError::Validation(
                "handling unit sequence_no must be >= 1".into(),
            ));
        }
        let lpn = format!("HU-{sequence_no:04}");
        let sscc18 = Sscc18::generate(
            spec.kind.default_extension_digit(),
            company_prefix,
            sequence_no,
        )?;
        Ok(Self {
            lpn,
            sscc18,
            company: company.into(),
            plant: plant.into(),
            kind: spec.kind,
            status: HandlingUnitStatus::Open,
            dimensions_cm: spec.dimensions_cm,
            tare_weight_kg: spec.tare_weight_kg,
            max_gross_weight_kg: spec.max_gross_weight_kg,
            net_weight_kg: Decimal::ZERO,
            gross_weight_kg: spec.tare_weight_kg,
            wave_ids: BTreeSet::new(),
            items: Vec::new(),
            carrier: None,
            tracking_no: None,
            created_at,
            shipped_at: None,
        })
    }

    pub fn remaining_weight_capacity_kg(&self) -> Decimal {
        self.max_gross_weight_kg
            .checked_sub(self.gross_weight_kg)
            .unwrap_or(Decimal::ZERO)
            .max(Decimal::ZERO)
    }

    pub fn total_units(&self) -> Decimal {
        self.items
            .iter()
            .fold(Decimal::ZERO, |acc, item| acc.saturating_add(item.qty))
    }

    /// Packs `item` into this handling unit, strictly enforcing `max_gross_weight_kg` and status.
    pub fn pack_item(&mut self, item: HandlingUnitItem) -> WmsResult<()> {
        if self.status != HandlingUnitStatus::Open {
            return Err(WmsError::InvalidHandlingUnitState {
                lpn: self.lpn.clone(),
                reason: format!("cannot pack into {:?} handling unit", self.status),
            });
        }
        if item.qty <= Decimal::ZERO {
            return Err(WmsError::Validation(format!(
                "packed qty must be positive, got {}",
                item.qty
            )));
        }
        if item.net_weight_kg < Decimal::ZERO {
            return Err(WmsError::Validation(format!(
                "packed net_weight_kg cannot be negative, got {}",
                item.net_weight_kg
            )));
        }
        let proposed_gross = self
            .gross_weight_kg
            .checked_add(item.net_weight_kg)
            .ok_or_else(|| WmsError::Validation("handling unit gross weight overflow".into()))?;
        if proposed_gross > self.max_gross_weight_kg {
            return Err(WmsError::CartonWeightLimitExceeded {
                lpn: self.lpn.clone(),
                current_gross_kg: self.gross_weight_kg,
                added_kg: item.net_weight_kg,
                max_gross_kg: self.max_gross_weight_kg,
            });
        }

        let next_net = self
            .net_weight_kg
            .checked_add(item.net_weight_kg)
            .ok_or_else(|| WmsError::Validation("handling unit net weight overflow".into()))?;
        let next_gross = self
            .tare_weight_kg
            .checked_add(next_net)
            .ok_or_else(|| WmsError::Validation("handling unit gross weight overflow".into()))?;

        if let Some(existing) = self.items.iter_mut().find(|x| {
            x.part_id == item.part_id
                && x.bucket == item.bucket
                && x.lot_id == item.lot_id
                && x.serial_no == item.serial_no
                && x.unit == item.unit
                && x.wave_id == item.wave_id
        }) {
            let next_qty = existing
                .qty
                .checked_add(item.qty)
                .ok_or_else(|| WmsError::Validation("handling unit item qty overflow".into()))?;
            let next_item_weight = existing
                .net_weight_kg
                .checked_add(item.net_weight_kg)
                .ok_or_else(|| WmsError::Validation("handling unit item weight overflow".into()))?;
            existing.qty = next_qty;
            existing.net_weight_kg = next_item_weight;
        } else {
            self.items.push(item.clone());
        }

        if let Some(wid) = &item.wave_id {
            self.wave_ids.insert(wid.clone());
        }

        self.net_weight_kg = next_net;
        self.gross_weight_kg = next_gross;
        Ok(())
    }

    /// Seals an open non-empty handling unit before handover to carrier.
    pub fn close(&mut self) -> WmsResult<()> {
        if self.status != HandlingUnitStatus::Open {
            return Err(WmsError::InvalidHandlingUnitState {
                lpn: self.lpn.clone(),
                reason: format!("cannot close {:?} handling unit", self.status),
            });
        }
        if self.items.is_empty() {
            return Err(WmsError::InvalidHandlingUnitState {
                lpn: self.lpn.clone(),
                reason: "cannot close an empty handling unit".into(),
            });
        }
        self.status = HandlingUnitStatus::Closed;
        Ok(())
    }

    /// Marks the handling unit shipped with carrier & tracking number.
    pub fn mark_shipped(
        &mut self,
        carrier: impl Into<String>,
        tracking_no: impl Into<String>,
        shipped_at: DateTime<Utc>,
    ) -> WmsResult<()> {
        if self.status == HandlingUnitStatus::Shipped {
            return Err(WmsError::InvalidHandlingUnitState {
                lpn: self.lpn.clone(),
                reason: "handling unit is already shipped".into(),
            });
        }
        if self.items.is_empty() {
            return Err(WmsError::InvalidHandlingUnitState {
                lpn: self.lpn.clone(),
                reason: "cannot ship an empty handling unit".into(),
            });
        }
        let carrier = carrier.into();
        let tracking_no = tracking_no.into();
        if carrier.trim().is_empty() {
            return Err(WmsError::Validation("carrier cannot be empty".into()));
        }
        if tracking_no.trim().is_empty() {
            return Err(WmsError::Validation("tracking_no cannot be empty".into()));
        }
        // Re-verify SSCC-18 check digit before dispatch.
        Sscc18::parse(self.sscc18.as_str())?;
        self.carrier = Some(carrier);
        self.tracking_no = Some(tracking_no);
        self.shipped_at = Some(shipped_at);
        self.status = HandlingUnitStatus::Shipped;
        Ok(())
    }
}

/// Input line to the multi-carton [`plan_cartonization`] packer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartonizeLine {
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    pub unit: Unit,
    pub qty_units: u64,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_volume_m3: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave_id: Option<String>,
}

/// Deterministically packs `lines` into numbered handling units (`HU-0001`, `HU-0002`, ...)
/// with valid GS1 SSCC-18 barcodes, respecting both `spec.max_gross_weight_kg` (including tare)
/// and `spec.dimensions_cm.volume_m3()`.
#[allow(clippy::too_many_arguments)]
pub fn plan_cartonization(
    company: impl Into<CompanyCode>,
    plant: impl Into<PlantId>,
    company_prefix: &str,
    starting_seq: u64,
    spec: &CartonSpec,
    lines: &[CartonizeLine],
    created_at: DateTime<Utc>,
) -> WmsResult<Vec<HandlingUnit>> {
    if lines.is_empty() {
        return Err(WmsError::Validation(
            "cartonization requires at least one item line".into(),
        ));
    }
    spec.validate()?;
    let company = company.into();
    let plant = plant.into();
    let max_net_kg = spec
        .max_gross_weight_kg
        .checked_sub(spec.tare_weight_kg)
        .ok_or_else(|| WmsError::Validation("carton max_net_weight_kg overflow".into()))?;
    let max_vol_m3 = spec.dimensions_cm.checked_volume_m3()?;

    let mut cartons: Vec<(HandlingUnit, Decimal)> = Vec::new(); // (HU, used_volume_m3)
    let mut next_seq = starting_seq;

    for line in lines {
        if line.qty_units == 0 {
            return Err(WmsError::Validation(format!(
                "cartonize line for '{}' must have qty_units > 0",
                line.part_id
            )));
        }
        if line.unit_weight_kg < Decimal::ZERO || line.unit_volume_m3 < Decimal::ZERO {
            return Err(WmsError::Validation(format!(
                "cartonize line for '{}' cannot have negative weight or volume",
                line.part_id
            )));
        }
        if line.unit_weight_kg > max_net_kg {
            return Err(WmsError::CartonWeightLimitExceeded {
                lpn: format!("SPEC:{}", spec.spec_id),
                current_gross_kg: spec.tare_weight_kg,
                added_kg: line.unit_weight_kg,
                max_gross_kg: spec.max_gross_weight_kg,
            });
        }
        if line.unit_volume_m3 > max_vol_m3 {
            return Err(WmsError::Validation(format!(
                "single unit of '{}' ({} m3) exceeds carton '{}' volume ({} m3)",
                line.part_id, line.unit_volume_m3, spec.spec_id, max_vol_m3
            )));
        }

        let mut remaining = line.qty_units;
        while remaining > 0 {
            let mut placed = false;
            for (hu, used_vol) in &mut cartons {
                let rem_w = hu.remaining_weight_capacity_kg();
                let rem_v = max_vol_m3
                    .checked_sub(*used_vol)
                    .unwrap_or(Decimal::ZERO)
                    .max(Decimal::ZERO);
                let fit_w = if line.unit_weight_kg.is_zero() {
                    remaining
                } else if rem_w < line.unit_weight_kg {
                    0
                } else {
                    rem_w
                        .checked_div(line.unit_weight_kg)
                        .and_then(|q| q.floor().to_u64())
                        .unwrap_or(remaining)
                };
                let fit_v = if line.unit_volume_m3.is_zero() {
                    remaining
                } else if rem_v < line.unit_volume_m3 {
                    0
                } else {
                    rem_v
                        .checked_div(line.unit_volume_m3)
                        .and_then(|q| q.floor().to_u64())
                        .unwrap_or(remaining)
                };
                let mut take = remaining.min(fit_w).min(fit_v);
                while take > 0 {
                    let take_dec = Decimal::from(take);
                    let w_ok = line
                        .unit_weight_kg
                        .checked_mul(take_dec)
                        .is_some_and(|w| w <= rem_w);
                    let v_ok = line
                        .unit_volume_m3
                        .checked_mul(take_dec)
                        .is_some_and(|v| {
                            v <= rem_v && used_vol.checked_add(v).is_some_and(|nv| nv <= max_vol_m3)
                        });
                    if w_ok && v_ok {
                        break;
                    }
                    take -= 1;
                }
                if take > 0 {
                    let take_dec = Decimal::from(take);
                    let added_weight =
                        line.unit_weight_kg.checked_mul(take_dec).ok_or_else(|| {
                            WmsError::Validation(format!(
                                "cartonization weight overflow for '{}'",
                                line.part_id
                            ))
                        })?;
                    let added_vol =
                        line.unit_volume_m3.checked_mul(take_dec).ok_or_else(|| {
                            WmsError::Validation(format!(
                                "cartonization volume overflow for '{}'",
                                line.part_id
                            ))
                        })?;
                    let next_used_vol = used_vol.checked_add(added_vol).ok_or_else(|| {
                        WmsError::Validation(format!(
                            "cartonization used volume overflow for '{}'",
                            line.part_id
                        ))
                    })?;
                    if next_used_vol > max_vol_m3 {
                        return Err(WmsError::Validation(format!(
                            "cartonization volume ({next_used_vol} m3) exceeds carton '{}' limit ({max_vol_m3} m3)",
                            spec.spec_id
                        )));
                    }
                    hu.pack_item(HandlingUnitItem {
                        part_id: line.part_id.clone(),
                        bucket: line.bucket.clone(),
                        lot_id: line.lot_id.clone(),
                        serial_no: None,
                        unit: line.unit,
                        qty: take_dec,
                        net_weight_kg: added_weight,
                        wave_id: line.wave_id.clone(),
                    })?;
                    *used_vol = next_used_vol;
                    remaining -= take;
                    placed = true;
                    break;
                }
            }

            if !placed {
                let hu = HandlingUnit::new(
                    next_seq,
                    company_prefix,
                    company.clone(),
                    plant.clone(),
                    spec,
                    created_at,
                )?;
                next_seq = next_seq.checked_add(1).ok_or_else(|| {
                    WmsError::Validation("handling unit sequence_no overflow".into())
                })?;
                cartons.push((hu, Decimal::ZERO));
            }
        }
    }

    Ok(cartons.into_iter().map(|(hu, _)| hu).collect())
}

/// Summary row for a single handling unit on a [`ShipmentManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestHandlingUnit {
    pub lpn: String,
    pub sscc18: Sscc18,
    pub kind: HandlingUnitKind,
    pub dimensions_cm: CartonDimensionsCm,
    #[serde(with = "rust_decimal::serde::str")]
    pub tare_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub gross_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub volume_m3: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking_no: Option<String>,
    pub items: Vec<HandlingUnitItem>,
}

/// Canonical carrier dispatch manifest summarizing packed/shipped handling units,
/// GS1 SSCC-18 labels, carton weights & dimensions, and total part quantities.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentManifest {
    pub manifest_id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub carrier: String,
    pub tracking_numbers: Vec<String>,
    pub wave_ids: Vec<String>,
    pub handling_units: Vec<ManifestHandlingUnit>,
    pub total_cartons: usize,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_tare_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_net_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_gross_weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_volume_m3: Decimal,
    pub total_units_by_part: BTreeMap<PartId, Decimal>,
    pub generated_at: DateTime<Utc>,
}

/// Builds a verified [`ShipmentManifest`] across one or more [`HandlingUnit`]s.
pub fn build_shipment_manifest(
    manifest_id: impl Into<String>,
    company: impl Into<CompanyCode>,
    plant: impl Into<PlantId>,
    carrier: impl Into<String>,
    handling_units: &[&HandlingUnit],
    generated_at: DateTime<Utc>,
) -> WmsResult<ShipmentManifest> {
    let manifest_id = manifest_id.into();
    let company = company.into();
    let plant = plant.into();
    let carrier = carrier.into();
    if manifest_id.trim().is_empty() {
        return Err(WmsError::Validation("manifest_id cannot be empty".into()));
    }
    if carrier.trim().is_empty() {
        return Err(WmsError::Validation("carrier cannot be empty".into()));
    }
    if handling_units.is_empty() {
        return Err(WmsError::Validation(
            "shipment manifest requires at least one handling unit".into(),
        ));
    }

    let mut sorted_hus: Vec<&HandlingUnit> = handling_units.to_vec();
    sorted_hus.sort_by(|a, b| a.lpn.cmp(&b.lpn).then_with(|| a.sscc18.cmp(&b.sscc18)));

    let mut seen_lpns: BTreeSet<&str> = BTreeSet::new();
    let mut seen_sscc18s: BTreeSet<String> = BTreeSet::new();
    let mut tracking_numbers = Vec::new();
    let mut wave_set: BTreeSet<String> = BTreeSet::new();
    let mut manifest_hus = Vec::with_capacity(sorted_hus.len());
    let mut total_tare_weight_kg = Decimal::ZERO;
    let mut total_net_weight_kg = Decimal::ZERO;
    let mut total_gross_weight_kg = Decimal::ZERO;
    let mut total_volume_m3 = Decimal::ZERO;
    let mut total_units_by_part: BTreeMap<PartId, Decimal> = BTreeMap::new();

    for hu in sorted_hus {
        if hu.company != company || hu.plant != plant {
            return Err(WmsError::Validation(format!(
                "handling unit '{}' belongs to {}/{}, which does not match manifest tenant {}/{}",
                hu.lpn, hu.company, hu.plant, company, plant
            )));
        }
        if !seen_lpns.insert(hu.lpn.as_str()) {
            return Err(WmsError::Validation(format!(
                "duplicate handling unit LPN '{}' in shipment manifest '{}'",
                hu.lpn, manifest_id
            )));
        }
        let parsed_sscc = Sscc18::parse(hu.sscc18.as_str())?;
        if !seen_sscc18s.insert(parsed_sscc.as_str().to_string()) {
            return Err(WmsError::Validation(format!(
                "duplicate handling unit SSCC-18 '{}' in shipment manifest '{}'",
                parsed_sscc, manifest_id
            )));
        }
        if hu.items.is_empty() {
            return Err(WmsError::InvalidHandlingUnitState {
                lpn: hu.lpn.clone(),
                reason: "cannot include empty handling unit in shipment manifest".into(),
            });
        }
        if let Some(t) = &hu.tracking_no
            && !tracking_numbers.contains(t)
        {
            tracking_numbers.push(t.clone());
        }
        for wid in &hu.wave_ids {
            wave_set.insert(wid.clone());
        }
        let vol = hu.dimensions_cm.checked_volume_m3()?;
        total_tare_weight_kg = total_tare_weight_kg
            .checked_add(hu.tare_weight_kg)
            .ok_or_else(|| {
                WmsError::Validation("shipment manifest total_tare_weight_kg overflow".into())
            })?;
        total_net_weight_kg = total_net_weight_kg
            .checked_add(hu.net_weight_kg)
            .ok_or_else(|| {
                WmsError::Validation("shipment manifest total_net_weight_kg overflow".into())
            })?;
        total_gross_weight_kg = total_gross_weight_kg
            .checked_add(hu.gross_weight_kg)
            .ok_or_else(|| {
                WmsError::Validation("shipment manifest total_gross_weight_kg overflow".into())
            })?;
        total_volume_m3 = total_volume_m3.checked_add(vol).ok_or_else(|| {
            WmsError::Validation("shipment manifest total_volume_m3 overflow".into())
        })?;

        for item in &hu.items {
            let entry = total_units_by_part
                .entry(item.part_id.clone())
                .or_insert(Decimal::ZERO);
            *entry = entry.checked_add(item.qty).ok_or_else(|| {
                WmsError::Validation(format!(
                    "shipment manifest total units overflow for part '{}'",
                    item.part_id
                ))
            })?;
        }

        manifest_hus.push(ManifestHandlingUnit {
            lpn: hu.lpn.clone(),
            sscc18: hu.sscc18.clone(),
            kind: hu.kind,
            dimensions_cm: hu.dimensions_cm,
            tare_weight_kg: hu.tare_weight_kg,
            net_weight_kg: hu.net_weight_kg,
            gross_weight_kg: hu.gross_weight_kg,
            volume_m3: vol,
            tracking_no: hu.tracking_no.clone(),
            items: hu.items.clone(),
        });
    }

    Ok(ShipmentManifest {
        manifest_id,
        company,
        plant,
        carrier,
        tracking_numbers,
        wave_ids: wave_set.into_iter().collect(),
        total_cartons: manifest_hus.len(),
        handling_units: manifest_hus,
        total_tare_weight_kg,
        total_net_weight_kg,
        total_gross_weight_kg,
        total_volume_m3,
        total_units_by_part,
        generated_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rt4_p1_02_plan_cartonization_saturates_tiny_unit_weight_and_volume_to_remaining() {
        let dims = CartonDimensionsCm::new(
            Decimal::from(50),
            Decimal::from(40),
            Decimal::from(30),
        )
        .unwrap();
        let spec = CartonSpec::new(
            "CTN-STD",
            HandlingUnitKind::Carton,
            dims,
            Decimal::from(1),
            Decimal::from(21),
        )
        .unwrap();

        let lines = vec![
            // 20 / 1e-28 overflows Decimal -> checked_div returns None -> must saturate to remaining, NOT 0!
            CartonizeLine {
                part_id: PartId::new("MICRO-SHIM"),
                bucket: StockBucket::Unrestricted,
                lot_id: None,
                unit: Unit::Ea,
                qty_units: 500,
                unit_weight_kg: Decimal::new(1, 28),
                unit_volume_m3: Decimal::new(1, 28),
                wave_id: None,
            },
            // 0.06 / 1e-22 = 6e20 > u64::MAX -> to_u64() returns None -> must saturate to remaining, NOT 0!
            CartonizeLine {
                part_id: PartId::new("MICRO-WASHER"),
                bucket: StockBucket::Unrestricted,
                lot_id: None,
                unit: Unit::Ea,
                qty_units: 250,
                unit_weight_kg: Decimal::new(1, 22),
                unit_volume_m3: Decimal::new(1, 22),
                wave_id: None,
            },
        ];

        let cartons = plan_cartonization(
            "US01",
            "US-01",
            "0012345",
            1,
            &spec,
            &lines,
            Utc::now(),
        )
        .expect("tiny weight/volume items must pack cleanly without overflow or infinite loop");
        assert_eq!(cartons.len(), 1);
        assert_eq!(cartons[0].total_units(), Decimal::from(750));

        // Full carton (rem_w == 0) must still spill subsequent items cleanly into a second carton.
        let spill_lines = vec![
            CartonizeLine {
                part_id: PartId::new("HEAVY-BLOCK"),
                bucket: StockBucket::Unrestricted,
                lot_id: None,
                unit: Unit::Ea,
                qty_units: 1,
                unit_weight_kg: Decimal::from(20),
                unit_volume_m3: Decimal::new(1, 3),
                wave_id: None,
            },
            CartonizeLine {
                part_id: PartId::new("MICRO-SHIM-2"),
                bucket: StockBucket::Unrestricted,
                lot_id: None,
                unit: Unit::Ea,
                qty_units: 10,
                unit_weight_kg: Decimal::new(1, 28),
                unit_volume_m3: Decimal::new(1, 28),
                wave_id: None,
            },
        ];
        let spill_cartons = plan_cartonization(
            "US01",
            "US-01",
            "0012345",
            10,
            &spec,
            &spill_lines,
            Utc::now(),
        )
        .expect("spill after full carton must pack cleanly into 2nd carton");
        assert_eq!(spill_cartons.len(), 2);
        assert_eq!(spill_cartons[0].total_units(), Decimal::from(1));
        assert_eq!(spill_cartons[1].total_units(), Decimal::from(10));
    }

    #[test]
    fn rt4_p2_p1_04_manifest_enforces_tenant_isolation_dedup_and_checked_totals() {
        let now = Utc::now();
        let dims = CartonDimensionsCm::new(
            Decimal::from(50),
            Decimal::from(40),
            Decimal::from(30),
        )
        .unwrap();
        let spec = CartonSpec::new(
            "CTN-STD",
            HandlingUnitKind::Carton,
            dims,
            Decimal::from(1),
            Decimal::from(50),
        )
        .unwrap();

        let make_packed_hu = |seq: u64, company: &str, plant: &str, qty: Decimal| {
            let mut hu =
                HandlingUnit::new(seq, "0012345", company, plant, &spec, now).unwrap();
            hu.pack_item(HandlingUnitItem {
                part_id: PartId::new("PART-A"),
                bucket: StockBucket::Unrestricted,
                lot_id: None,
                serial_no: None,
                unit: Unit::Ea,
                qty,
                net_weight_kg: Decimal::from(5),
                wave_id: Some("WAVE-1".into()),
            })
            .unwrap();
            hu
        };

        let hu_us1 = make_packed_hu(1, "US01", "US-01", Decimal::from(10));
        let hu_us2 = make_packed_hu(2, "US01", "US-01", Decimal::from(5));
        let hu_de1 = make_packed_hu(3, "DE01", "US-01", Decimal::from(4));
        let hu_us_plant2 = make_packed_hu(4, "US01", "US-02", Decimal::from(4));

        // 1. Clean same-tenant distinct HUs succeed.
        let ok = build_shipment_manifest(
            "MAN-OK-1",
            "US01",
            "US-01",
            "FEDEX",
            &[&hu_us1, &hu_us2],
            now,
        )
        .unwrap();
        assert_eq!(ok.total_cartons, 2);
        assert_eq!(ok.total_units_by_part[&PartId::new("PART-A")], Decimal::from(15));

        // 2. Cross-company HU MUST be rejected!
        let err_co = build_shipment_manifest(
            "MAN-BAD-CO",
            "US01",
            "US-01",
            "FEDEX",
            &[&hu_us1, &hu_de1],
            now,
        );
        assert!(
            matches!(err_co, Err(WmsError::Validation(ref m)) if m.contains("tenant")),
            "cross-company HU must fail validation, got {err_co:?}"
        );

        // 3. Cross-plant HU MUST be rejected!
        let err_pl = build_shipment_manifest(
            "MAN-BAD-PL",
            "US01",
            "US-01",
            "FEDEX",
            &[&hu_us1, &hu_us_plant2],
            now,
        );
        assert!(
            matches!(err_pl, Err(WmsError::Validation(ref m)) if m.contains("tenant")),
            "cross-plant HU must fail validation, got {err_pl:?}"
        );

        // 4. Duplicate LPN (same HU passed twice) MUST be rejected!
        let err_dup_lpn = build_shipment_manifest(
            "MAN-DUP-LPN",
            "US01",
            "US-01",
            "FEDEX",
            &[&hu_us1, &hu_us1],
            now,
        );
        assert!(
            matches!(err_dup_lpn, Err(WmsError::Validation(ref m)) if m.contains("duplicate") && m.contains("LPN")),
            "duplicate LPN must fail validation, got {err_dup_lpn:?}"
        );

        // 5. Duplicate SSCC-18 across distinct LPNs MUST be rejected!
        let mut hu_dup_sscc = hu_us2.clone();
        hu_dup_sscc.sscc18 = hu_us1.sscc18.clone();
        let err_dup_sscc = build_shipment_manifest(
            "MAN-DUP-SSCC",
            "US01",
            "US-01",
            "FEDEX",
            &[&hu_us1, &hu_dup_sscc],
            now,
        );
        assert!(
            matches!(err_dup_sscc, Err(WmsError::Validation(ref m)) if m.contains("duplicate") && m.contains("SSCC-18")),
            "duplicate SSCC-18 must fail validation, got {err_dup_sscc:?}"
        );

        // 6. Overflowing manifest totals (checked_add) return Validation error instead of panicking!
        let hu_max_qty1 = make_packed_hu(10, "US01", "US-01", Decimal::MAX);
        let hu_max_qty2 = make_packed_hu(11, "US01", "US-01", Decimal::ONE);
        let err_ovf = build_shipment_manifest(
            "MAN-OVF",
            "US01",
            "US-01",
            "FEDEX",
            &[&hu_max_qty1, &hu_max_qty2],
            now,
        );
        assert!(
            matches!(err_ovf, Err(WmsError::Validation(ref m)) if m.contains("overflow")),
            "overflowing manifest unit totals must return Validation error, got {err_ovf:?}"
        );

        // 7. plan_cartonization guards rem_w < unit_weight_kg => 0 cleanly!
        let small_spec = CartonSpec::new(
            "CTN-SMALL",
            HandlingUnitKind::Carton,
            dims,
            Decimal::from(1),
            Decimal::from(11),
        )
        .unwrap();
        let partial_lines = vec![
            CartonizeLine {
                part_id: PartId::new("BLOCK-9KG"),
                bucket: StockBucket::Unrestricted,
                lot_id: None,
                unit: Unit::Ea,
                qty_units: 1,
                unit_weight_kg: Decimal::from(9),
                unit_volume_m3: Decimal::new(1, 3),
                wave_id: None,
            },
            CartonizeLine {
                part_id: PartId::new("BLOCK-2KG"),
                bucket: StockBucket::Unrestricted,
                lot_id: None,
                unit: Unit::Ea,
                qty_units: 2,
                unit_weight_kg: Decimal::from(2),
                unit_volume_m3: Decimal::new(1, 3),
                wave_id: None,
            },
        ];
        let packed = plan_cartonization(
            "US01",
            "US-01",
            "0012345",
            20,
            &small_spec,
            &partial_lines,
            now,
        )
        .unwrap();
        assert_eq!(packed.len(), 2);
        assert_eq!(packed[0].net_weight_kg, Decimal::from(9));
        assert_eq!(packed[1].net_weight_kg, Decimal::from(4));
    }
}
