//! Mobile / tablet barcode scan workflow engine (`parse_barcode`, `ScanSession`, `ScanCommand`),
//! canonical `wms.*` event emission with RBAC (`Permission::PostStock`), and deterministic
//! [`WmsProjection::replay`] proving 100% bin-level stock conservation.

use std::collections::{BTreeMap, BTreeSet};

use bomcad_erp_core::{
    Actor, Authorizer, BinId, CompanyCode, ErpError, EventEnvelope, EventFilter, EventId,
    EventStore, LotId, PartId, Permission, PlantId, Qty, SerialNo, Unit,
};
use bomcad_ledger::{StockBucket, StockLedger};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::bin::{BinLocation, BinOccupancy, BinSlotKey, BinStockSlot, WarehouseZone};
use crate::error::{WmsError, WmsResult};
use crate::pack::{
    CartonSpec, HandlingUnit, HandlingUnitItem, HandlingUnitStatus, ShipmentManifest, Sscc18,
    build_shipment_manifest, validate_gs1_mod10,
};
use crate::putaway::{PutawayPolicy, PutawayRequest, PutawaySuggestion, suggest_putaway_bin};
use crate::wave::{PickTask, PickTaskStatus, PickWave, WaveStatus, plan_wave_picks};

/// Canonical WMS aggregate type for all `wms.*` domain events in [`EventStore`].
pub const WMS_AGGREGATE_TYPE: &str = "wms";

/// Canonical `wms.*` event types persisted to [`EventStore`].
pub mod events {
    pub const BIN_REGISTERED: &str = "wms.bin_registered";
    pub const PUTAWAY_CONFIRMED: &str = "wms.putaway_confirmed";
    pub const WAVE_CREATED: &str = "wms.wave_created";
    pub const WAVE_RELEASED: &str = "wms.wave_released";
    pub const PICK_CONFIRMED: &str = "wms.pick_confirmed";
    pub const HU_CREATED: &str = "wms.hu_created";
    pub const HU_PACKED: &str = "wms.hu_packed";
    pub const CYCLE_COUNTED: &str = "wms.cycle_counted";
    pub const HU_SHIPPED: &str = "wms.hu_shipped";
}

// ============================================================================
// Barcode Parser: GS1-128 AI (00)/(01)/(10)/(17)/(21)/(37), BOMCAD:BIN:, BOMCAD:LOT:, LPN:
// ============================================================================

/// Structured GS1-128 Application Identifier payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Gs1Data {
    /// AI `(00)` — 18-digit Serial Shipping Container Code (Mod-10 validated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sscc18: Option<Sscc18>,
    /// AI `(01)` — 14-digit Global Trade Item Number (Mod-10 validated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gtin14: Option<String>,
    /// AI `(10)` — Batch / Lot number (`1..=20` chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    /// AI `(17)` — Expiration date (`YYMMDD`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiry_date: Option<NaiveDate>,
    /// AI `(21)` — Serial number (`1..=20` chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    /// AI `(37)` — Count of trade items (`1..=8` digits).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    pub raw: String,
}

/// Decoded warehouse barcode payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BarcodePayload {
    Gs1_128(Gs1Data),
    Bin {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plant: Option<PlantId>,
        bin_id: BinId,
        raw: String,
    },
    Lot {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part_id: Option<PartId>,
        lot_id: LotId,
        raw: String,
    },
    HandlingUnit {
        lpn: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sscc18: Option<Sscc18>,
        raw: String,
    },
}

/// Decodes GS1-128 (human-readable `(01)...(10)...(21)...(37)...` or raw FNC1 `\x1d` scanner
/// stream with optional `]C1` prefix), `BOMCAD:BIN:...`, `BOMCAD:LOT:...`, and `LPN:...`.
pub fn parse_barcode(raw: &str) -> WmsResult<BarcodePayload> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(WmsError::InvalidBarcode {
            raw: raw.to_string(),
            reason: "barcode cannot be empty".into(),
        });
    }

    if let Some(rest) = trimmed.strip_prefix("BOMCAD:BIN:") {
        let parts: Vec<&str> = rest.split(':').collect();
        let (plant, bin_str) = match parts.as_slice() {
            [bin_only] => (None, *bin_only),
            [plant_s, bin_s] if !plant_s.is_empty() => (Some(PlantId::new(*plant_s)), *bin_s),
            _ => {
                return Err(WmsError::InvalidBarcode {
                    raw: raw.to_string(),
                    reason: "expected BOMCAD:BIN:<bin_id> or BOMCAD:BIN:<plant>:<bin_id>".into(),
                });
            }
        };
        if bin_str.trim().is_empty() {
            return Err(WmsError::InvalidBarcode {
                raw: raw.to_string(),
                reason: "bin_id segment cannot be empty".into(),
            });
        }
        return Ok(BarcodePayload::Bin {
            plant,
            bin_id: BinId::new(bin_str),
            raw: trimmed.to_string(),
        });
    }

    if let Some(rest) = trimmed.strip_prefix("BOMCAD:LOT:") {
        let parts: Vec<&str> = rest.split(':').collect();
        let (part_id, lot_str) = match parts.as_slice() {
            [lot_only] => (None, *lot_only),
            [part_s, lot_s] if !part_s.is_empty() => (Some(PartId::new(*part_s)), *lot_s),
            _ => {
                return Err(WmsError::InvalidBarcode {
                    raw: raw.to_string(),
                    reason: "expected BOMCAD:LOT:<lot_id> or BOMCAD:LOT:<part_id>:<lot_id>".into(),
                });
            }
        };
        if lot_str.trim().is_empty() {
            return Err(WmsError::InvalidBarcode {
                raw: raw.to_string(),
                reason: "lot_id segment cannot be empty".into(),
            });
        }
        return Ok(BarcodePayload::Lot {
            part_id,
            lot_id: LotId::new(lot_str),
            raw: trimmed.to_string(),
        });
    }

    if let Some(rest) = trimmed.strip_prefix("LPN:") {
        let val = rest.trim();
        if val.is_empty() {
            return Err(WmsError::InvalidBarcode {
                raw: raw.to_string(),
                reason: "LPN identifier cannot be empty".into(),
            });
        }
        let sscc18 = if (val.len() == 18 && val.bytes().all(|b| b.is_ascii_digit()))
            || val.starts_with("(00)")
        {
            Some(Sscc18::parse(val)?)
        } else {
            None
        };
        return Ok(BarcodePayload::HandlingUnit {
            lpn: val.to_string(),
            sscc18,
            raw: trimmed.to_string(),
        });
    }

    // GS1-128 parenthesized or raw FNC1 stream.
    let gs1 = parse_gs1_128(trimmed)?;
    Ok(BarcodePayload::Gs1_128(gs1))
}

fn parse_gs1_128(input: &str) -> WmsResult<Gs1Data> {
    let stripped = input.strip_prefix("]C1").unwrap_or(input);
    if !stripped.is_ascii() {
        return Err(WmsError::InvalidBarcode {
            raw: input.to_string(),
            reason: "GS1-128 barcode must contain only ASCII characters".into(),
        });
    }
    if stripped.starts_with('(') {
        parse_gs1_parenthesized(stripped, input)
    } else {
        parse_gs1_raw(stripped, input)
    }
}

fn parse_gs1_parenthesized(s: &str, raw: &str) -> WmsResult<Gs1Data> {
    let mut data = Gs1Data {
        raw: raw.to_string(),
        ..Default::default()
    };
    let mut idx = 0usize;
    let bytes = s.as_bytes();
    let mut ai_count = 0usize;

    while idx < bytes.len() {
        if bytes[idx] != b'(' {
            return Err(WmsError::InvalidBarcode {
                raw: raw.to_string(),
                reason: format!("expected '(' at position {idx}"),
            });
        }
        let close = s[idx + 1..].find(')').ok_or_else(|| WmsError::InvalidBarcode {
            raw: raw.to_string(),
            reason: "unclosed GS1 AI parenthesis".into(),
        })? + idx
            + 1;
        let ai = &s[idx + 1..close];
        let val_start = close + 1;
        let val_end = s[val_start..]
            .find('(')
            .map(|offset| val_start + offset)
            .unwrap_or(s.len());
        let val = &s[val_start..val_end];
        apply_gs1_ai(&mut data, ai, val, raw)?;
        ai_count += 1;
        idx = val_end;
    }

    if ai_count == 0 {
        return Err(WmsError::InvalidBarcode {
            raw: raw.to_string(),
            reason: "no GS1-128 application identifiers found".into(),
        });
    }
    Ok(data)
}

fn parse_gs1_raw(s: &str, raw: &str) -> WmsResult<Gs1Data> {
    if !s.is_ascii() {
        return Err(WmsError::InvalidBarcode {
            raw: raw.to_string(),
            reason: "GS1-128 barcode must contain only ASCII characters".into(),
        });
    }
    let mut data = Gs1Data {
        raw: raw.to_string(),
        ..Default::default()
    };
    let mut idx = 0usize;
    let mut ai_count = 0usize;

    while idx < s.len() {
        // Skip FNC1 group separator (ASCII 0x1D) if leading.
        if s.as_bytes()[idx] == 0x1D {
            idx += 1;
            continue;
        }
        if idx + 2 > s.len() || !s.is_char_boundary(idx) || !s.is_char_boundary(idx + 2) {
            return Err(WmsError::InvalidBarcode {
                raw: raw.to_string(),
                reason: format!("truncated GS1 AI at position {idx}"),
            });
        }
        let ai = &s[idx..idx + 2];
        idx += 2;

        let val = match ai {
            "00" => take_fixed(s, &mut idx, 18, raw, ai)?,
            "01" => take_fixed(s, &mut idx, 14, raw, ai)?,
            "17" => take_fixed(s, &mut idx, 6, raw, ai)?,
            "10" | "21" | "37" => {
                let end = s[idx..]
                    .find('\x1d')
                    .map(|off| idx + off)
                    .unwrap_or(s.len());
                let slice = &s[idx..end];
                idx = if end < s.len() { end + 1 } else { end };
                slice
            }
            _ => {
                return Err(WmsError::InvalidBarcode {
                    raw: raw.to_string(),
                    reason: format!("unsupported or unrecognized GS1 AI '{ai}'"),
                });
            }
        };

        apply_gs1_ai(&mut data, ai, val, raw)?;
        ai_count += 1;
    }

    if ai_count == 0 {
        return Err(WmsError::InvalidBarcode {
            raw: raw.to_string(),
            reason: "no GS1-128 application identifiers found".into(),
        });
    }
    Ok(data)
}

fn take_fixed<'a>(
    s: &'a str,
    idx: &mut usize,
    len: usize,
    raw: &str,
    ai: &str,
) -> WmsResult<&'a str> {
    if *idx + len > s.len() || !s.is_char_boundary(*idx) || !s.is_char_boundary(*idx + len) {
        return Err(WmsError::InvalidBarcode {
            raw: raw.to_string(),
            reason: format!("GS1 AI ({ai}) requires {len} ASCII characters"),
        });
    }
    let slice = &s[*idx..*idx + len];
    *idx += len;
    Ok(slice)
}

fn apply_gs1_ai(data: &mut Gs1Data, ai: &str, val: &str, raw: &str) -> WmsResult<()> {
    match ai {
        "00" => {
            if data.sscc18.is_some() {
                return Err(WmsError::InvalidBarcode {
                    raw: raw.to_string(),
                    reason: "duplicate GS1 AI (00)".into(),
                });
            }
            data.sscc18 = Some(Sscc18::parse(val)?);
        }
        "01" => {
            if data.gtin14.is_some() {
                return Err(WmsError::InvalidBarcode {
                    raw: raw.to_string(),
                    reason: "duplicate GS1 AI (01)".into(),
                });
            }
            validate_gs1_mod10(val, 14)?;
            data.gtin14 = Some(val.to_string());
        }
        "10" => {
            if data.lot_id.is_some() {
                return Err(WmsError::InvalidBarcode {
                    raw: raw.to_string(),
                    reason: "duplicate GS1 AI (10)".into(),
                });
            }
            if val.is_empty() || val.len() > 20 {
                return Err(WmsError::InvalidBarcode {
                    raw: raw.to_string(),
                    reason: "GS1 AI (10) batch/lot must be 1..=20 characters".into(),
                });
            }
            data.lot_id = Some(LotId::new(val));
        }
        "17" => {
            if data.expiry_date.is_some() {
                return Err(WmsError::InvalidBarcode {
                    raw: raw.to_string(),
                    reason: "duplicate GS1 AI (17)".into(),
                });
            }
            data.expiry_date = Some(parse_gs1_yymmdd(val, raw)?);
        }
        "21" => {
            if data.serial_no.is_some() {
                return Err(WmsError::InvalidBarcode {
                    raw: raw.to_string(),
                    reason: "duplicate GS1 AI (21)".into(),
                });
            }
            if val.is_empty() || val.len() > 20 {
                return Err(WmsError::InvalidBarcode {
                    raw: raw.to_string(),
                    reason: "GS1 AI (21) serial number must be 1..=20 characters".into(),
                });
            }
            data.serial_no = Some(SerialNo::new(val));
        }
        "37" => {
            if data.count.is_some() {
                return Err(WmsError::InvalidBarcode {
                    raw: raw.to_string(),
                    reason: "duplicate GS1 AI (37)".into(),
                });
            }
            if val.is_empty() || val.len() > 8 || !val.bytes().all(|b| b.is_ascii_digit()) {
                return Err(WmsError::InvalidBarcode {
                    raw: raw.to_string(),
                    reason: "GS1 AI (37) count must be 1..=8 ASCII digits".into(),
                });
            }
            let parsed = val.parse::<u64>().map_err(|_| WmsError::InvalidBarcode {
                raw: raw.to_string(),
                reason: "invalid GS1 AI (37) count".into(),
            })?;
            if parsed == 0 {
                return Err(WmsError::InvalidBarcode {
                    raw: raw.to_string(),
                    reason: "GS1 AI (37) count must be positive".into(),
                });
            }
            data.count = Some(parsed);
        }
        _ => {
            return Err(WmsError::InvalidBarcode {
                raw: raw.to_string(),
                reason: format!("unsupported GS1 AI '({ai})'"),
            });
        }
    }
    Ok(())
}

fn parse_gs1_yymmdd(val: &str, raw: &str) -> WmsResult<NaiveDate> {
    if val.len() != 6 || !val.bytes().all(|b| b.is_ascii_digit()) {
        return Err(WmsError::InvalidBarcode {
            raw: raw.to_string(),
            reason: "GS1 AI (17) expiry date must be 6 digits YYMMDD".into(),
        });
    }
    let yy: i32 = val[0..2].parse().unwrap_or(0);
    let mm: u32 = val[2..4].parse().unwrap_or(0);
    let dd: u32 = val[4..6].parse().unwrap_or(0);
    let year = if yy >= 80 { 1900 + yy } else { 2000 + yy };
    if dd == 0 {
        // GS1 §3.4.7: day "00" means the last calendar day of the month.
        let next_month = if mm == 12 {
            NaiveDate::from_ymd_opt(year + 1, 1, 1)
        } else {
            NaiveDate::from_ymd_opt(year, mm + 1, 1)
        };
        next_month
            .and_then(|d| d.pred_opt())
            .ok_or_else(|| WmsError::InvalidBarcode {
                raw: raw.to_string(),
                reason: format!("invalid GS1 date '{val}'"),
            })
    } else {
        NaiveDate::from_ymd_opt(year, mm, dd).ok_or_else(|| WmsError::InvalidBarcode {
            raw: raw.to_string(),
            reason: format!("invalid GS1 date '{val}'"),
        })
    }
}

// ============================================================================
// Canonical WMS Event Payloads (`wms.*`)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutawayConfirmedPayload {
    pub bin_id: BinId,
    pub bin_barcode: String,
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub volume_m3: Decimal,
    pub received_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiry_date: Option<NaiveDate>,
    #[serde(default)]
    pub is_hazmat: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaveCreatedPayload {
    pub wave: PickWave,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaveReleasedPayload {
    pub wave_id: String,
    pub tasks: Vec<PickTask>,
    pub released_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickConfirmedPayload {
    pub wave_id: String,
    pub task_id: String,
    pub bin_id: BinId,
    pub bin_barcode: String,
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub volume_m3: Decimal,
    pub picked_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HuCreatedPayload {
    pub handling_unit: HandlingUnit,
}

/// Exact slice of picked staging stock packed into a handling unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackedStageSlice {
    pub wave_id: String,
    pub bucket: StockBucket,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub weight_kg: Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HuPackedPayload {
    pub lpn: String,
    pub sscc18: Sscc18,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_weight_kg: Decimal,
    pub slices: Vec<PackedStageSlice>,
    pub packed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CycleCountedPayload {
    pub bin_id: BinId,
    pub bin_barcode: String,
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub system_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub counted_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub variance_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub weight_delta_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub volume_delta_m3: Decimal,
    pub counted_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HuShippedPayload {
    pub lpn: String,
    pub sscc18: Sscc18,
    pub carrier: String,
    pub tracking_no: String,
    pub manifest: ShipmentManifest,
    pub shipped_at: DateTime<Utc>,
}

// ============================================================================
// Scan Commands, Outcomes, and Session
// ============================================================================

/// Mobile / tablet barcode scanner command vocabulary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum ScanCommand {
    ParseBarcode(String),
    ConfirmPutaway {
        bin_barcode: String,
        part_id: PartId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lot_id: Option<LotId>,
        #[serde(with = "rust_decimal::serde::str")]
        qty: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        weight_kg: Decimal,
    },
    ConfirmPick {
        wave_id: String,
        task_id: String,
        scanned_bin_barcode: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scanned_lot_id: Option<LotId>,
        #[serde(with = "rust_decimal::serde::str")]
        qty: Decimal,
    },
    PackToHandlingUnit {
        lpn: String,
        part_id: PartId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lot_id: Option<LotId>,
        #[serde(with = "rust_decimal::serde::str")]
        qty: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        weight_kg: Decimal,
    },
    PackToHandlingUnitScoped {
        lpn: String,
        part_id: PartId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lot_id: Option<LotId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bucket: Option<StockBucket>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wave_id: Option<String>,
        #[serde(with = "rust_decimal::serde::str")]
        qty: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        weight_kg: Decimal,
    },
    CycleCountScan {
        bin_barcode: String,
        part_id: PartId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lot_id: Option<LotId>,
        #[serde(with = "rust_decimal::serde::str")]
        counted_qty: Decimal,
    },
    ShipHandlingUnit {
        lpn: String,
        carrier: String,
        tracking_no: String,
    },
}

/// Optional master/receipt metadata registered in a [`ScanSession`] for a `(part_id, lot_id)` so
/// handheld `ConfirmPutaway` scans inherit exact bucket, expiry, volume, unit, and hazmat flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutawayLotMetadata {
    pub bucket: StockBucket,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub volume_per_unit_m3: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiry_date: Option<NaiveDate>,
    #[serde(default)]
    pub is_hazmat: bool,
}

impl Default for PutawayLotMetadata {
    fn default() -> Self {
        Self {
            bucket: StockBucket::Unrestricted,
            unit: Unit::Ea,
            volume_per_unit_m3: Decimal::ZERO,
            received_at: None,
            expiry_date: None,
            is_hazmat: false,
        }
    }
}

/// Full-detail putaway confirmation input when specifying bucket, volume, expiry, and receipt time directly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PutawayConfirmationInput {
    pub bin_barcode: String,
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub weight_kg: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub volume_m3: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiry_date: Option<NaiveDate>,
    #[serde(default)]
    pub is_hazmat: bool,
}

/// Full-detail pack-to-handling-unit input with optional explicit `bucket` and `wave_id` scoping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackToHandlingUnitInput {
    pub lpn: String,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bucket: Option<StockBucket>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave_id: Option<String>,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub weight_kg: Decimal,
}

/// Full-detail cycle-count input allowing an explicit unit to be checked against pool units.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CycleCountInput {
    pub bin_barcode: String,
    pub part_id: PartId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<Unit>,
    #[serde(with = "rust_decimal::serde::str")]
    pub counted_qty: Decimal,
}

/// Audit record produced by `CycleCountScan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CycleCountRecord {
    pub event_id: EventId,
    pub bin_id: BinId,
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(with = "rust_decimal::serde::str")]
    pub system_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub counted_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub variance_qty: Decimal,
    pub counted_at: DateTime<Utc>,
}

/// Structured result returned by [`ScanSession::execute`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ScanOutcome {
    ParsedBarcode(BarcodePayload),
    PutawayConfirmed {
        event_id: EventId,
        bin_id: BinId,
        part_id: PartId,
        bucket: StockBucket,
        lot_id: Option<LotId>,
        #[serde(with = "rust_decimal::serde::str")]
        qty: Decimal,
    },
    PickConfirmed {
        event_id: EventId,
        wave_id: String,
        task_id: String,
        bin_id: BinId,
        #[serde(with = "rust_decimal::serde::str")]
        picked_qty: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        task_remaining_qty: Decimal,
        wave_status: WaveStatus,
    },
    PackedToHandlingUnit {
        event_id: EventId,
        lpn: String,
        sscc18: Sscc18,
        #[serde(with = "rust_decimal::serde::str")]
        net_weight_kg: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        gross_weight_kg: Decimal,
    },
    CycleCounted(CycleCountRecord),
    Shipped {
        event_id: EventId,
        lpn: String,
        sscc18: Sscc18,
        carrier: String,
        tracking_no: String,
        manifest: Box<ShipmentManifest>,
    },
}

/// Authenticated mobile / tablet warehouse scan session enforcing RBAC (`Permission::PostStock`)
/// and emitting causally ordered canonical `wms.*` events into an [`EventStore`].
#[derive(Debug, Clone)]
pub struct ScanSession {
    pub session_id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub actor: Actor,
    pub writer_id: String,
    pub gs1_company_prefix: String,
    lot_metadata: BTreeMap<(PartId, Option<LotId>), PutawayLotMetadata>,
}

impl ScanSession {
    pub fn new(
        session_id: impl Into<String>,
        company: impl Into<CompanyCode>,
        plant: impl Into<PlantId>,
        actor: Actor,
    ) -> Self {
        let session_id = session_id.into();
        let writer_id = format!("wms-{session_id}");
        Self {
            session_id,
            company: company.into(),
            plant: plant.into(),
            actor,
            writer_id,
            gs1_company_prefix: "0614141".to_string(),
            lot_metadata: BTreeMap::new(),
        }
    }

    pub fn with_writer_id(mut self, writer_id: impl Into<String>) -> Self {
        self.writer_id = writer_id.into();
        self
    }

    pub fn with_gs1_company_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.gs1_company_prefix = prefix.into();
        self
    }

    /// Registers receipt/lot master metadata so handheld `ConfirmPutaway` scans automatically
    /// carry expiry date, stock bucket, unit volume, and hazmat classification.
    pub fn register_lot_metadata(
        &mut self,
        part_id: impl Into<PartId>,
        lot_id: Option<LotId>,
        meta: PutawayLotMetadata,
    ) {
        self.lot_metadata.insert((part_id.into(), lot_id), meta);
    }

    fn require_post_stock(&self) -> WmsResult<()> {
        Authorizer::check(
            &self.actor,
            Permission::PostStock,
            &self.company,
            Some(&self.plant),
        )?;
        Ok(())
    }

    fn plant_stream_id(&self) -> String {
        format!("{}:{}", self.company, self.plant)
    }

    fn load_plant_state(
        &self,
        store: &dyn EventStore,
    ) -> WmsResult<(WmsProjection, u64, DateTime<Utc>)> {
        let stream_id = self.plant_stream_id();
        let existing = store.query(&EventFilter {
            company: Some(self.company.clone()),
            plant: Some(self.plant.clone()),
            aggregate_type: Some(WMS_AGGREGATE_TYPE.to_string()),
            ..Default::default()
        })?;
        let expected_version = existing
            .iter()
            .filter(|e| e.aggregate_id == stream_id)
            .count() as u64;
        let max_ts = existing.iter().map(|e| e.occurred_at).max();
        let base = Utc::now();
        let next_ts = match max_ts {
            Some(prev) if base <= prev => prev + Duration::microseconds(1),
            _ => base,
        };
        let proj = WmsProjection::replay_events_for_company(&self.company, &self.plant, &existing)?;
        Ok((proj, expected_version, next_ts))
    }

    fn with_occ_retry<T, F>(&self, store: &dyn EventStore, mut f: F) -> WmsResult<T>
    where
        F: FnMut(&WmsProjection, u64, DateTime<Utc>) -> WmsResult<T>,
    {
        const MAX_OCC_RETRIES: usize = 32;
        for attempt in 0..MAX_OCC_RETRIES {
            let (proj, expected_version, ts) = self.load_plant_state(store)?;
            match f(&proj, expected_version, ts) {
                Ok(outcome) => return Ok(outcome),
                Err(WmsError::Erp(ErpError::ConcurrencyConflict { .. }))
                    if attempt + 1 < MAX_OCC_RETRIES =>
                {
                    std::thread::yield_now();
                }
                Err(err) => return Err(err),
            }
        }
        unreachable!("MAX_OCC_RETRIES loop always returns on final attempt")
    }

    fn append_wms_event_expected(
        &self,
        store: &dyn EventStore,
        expected_version: u64,
        event_type: &str,
        payload: serde_json::Value,
        occurred_at: DateTime<Utc>,
    ) -> WmsResult<EventEnvelope> {
        let stream_id = self.plant_stream_id();
        let env = EventEnvelope::new(
            self.company.clone(),
            Some(self.plant.clone()),
            self.actor.id.clone(),
            self.writer_id.clone(),
            WMS_AGGREGATE_TYPE,
            stream_id.clone(),
            event_type,
            payload,
        )
        .with_occurred_at(occurred_at)
        .with_correlation(self.session_id.clone());

        let appended = store.append_expected(
            WMS_AGGREGATE_TYPE,
            &stream_id,
            expected_version,
            &[env],
        )?;
        appended
            .into_iter()
            .next()
            .ok_or_else(|| WmsError::Validation("event append was ignored as duplicate".into()))
    }

    /// Registers a physical [`BinLocation`] in the plant event log (`wms.bin_registered`).
    pub fn register_bin(&self, store: &dyn EventStore, bin: BinLocation) -> WmsResult<EventEnvelope> {
        self.require_post_stock()?;
        bin.validate()?;
        if bin.plant != self.plant {
            return Err(WmsError::Validation(format!(
                "bin '{}' belongs to plant '{}', expected '{}'",
                bin.bin_id, bin.plant, self.plant
            )));
        }
        self.with_occ_retry(store, |proj, expected_version, ts| {
            if proj.bins.contains_key(&bin.bin_id) || proj.barcode_index.contains_key(&bin.barcode)
            {
                return Err(WmsError::DuplicateBin {
                    plant: self.plant.clone(),
                    bin_id: bin.bin_id.clone(),
                    barcode: bin.barcode.clone(),
                });
            }
            self.append_wms_event_expected(
                store,
                expected_version,
                events::BIN_REGISTERED,
                serde_json::to_value(&bin)?,
                ts,
            )
        })
    }

    /// Persists a draft [`PickWave`] (`wms.wave_created`).
    pub fn create_wave(&self, store: &dyn EventStore, wave: PickWave) -> WmsResult<EventEnvelope> {
        self.require_post_stock()?;
        if wave.plant != self.plant || wave.company != self.company {
            return Err(WmsError::Validation(format!(
                "wave '{}' scope ({}/{}) does not match session ({}/{})",
                wave.wave_id, wave.company, wave.plant, self.company, self.plant
            )));
        }
        if wave.status != WaveStatus::WaveDraft {
            return Err(WmsError::InvalidWaveState {
                wave_id: wave.wave_id,
                from: wave.status.to_string(),
                to: WaveStatus::WaveDraft.to_string(),
            });
        }
        self.with_occ_retry(store, |proj, expected_version, ts| {
            if proj.waves.contains_key(&wave.wave_id) {
                return Err(WmsError::Validation(format!(
                    "wave '{}' already exists",
                    wave.wave_id
                )));
            }
            self.append_wms_event_expected(
                store,
                expected_version,
                events::WAVE_CREATED,
                serde_json::to_value(WaveCreatedPayload { wave: wave.clone() })?,
                ts,
            )
        })
    }

    /// Runs [`plan_wave_picks`] against current projected bin stock, transitions `WaveDraft -> Released`,
    /// reserves allocated bin slots, and appends `wms.wave_released`.
    pub fn release_wave(
        &self,
        store: &dyn EventStore,
        wave_id: &str,
    ) -> WmsResult<(PickWave, EventEnvelope)> {
        self.require_post_stock()?;
        self.with_occ_retry(store, |proj, expected_version, ts| {
            let wave = proj
                .waves
                .get(wave_id)
                .ok_or_else(|| WmsError::NotFound(format!("wave '{wave_id}' not found")))?;
            if wave.company != self.company || wave.plant != self.plant {
                return Err(WmsError::Validation(format!(
                    "wave '{}' belongs to {}/{}, cannot release from session {}/{}",
                    wave.wave_id, wave.company, wave.plant, self.company, self.plant
                )));
            }
            if !wave.status.can_transition_to(WaveStatus::Released) {
                return Err(WmsError::InvalidWaveState {
                    wave_id: wave_id.to_string(),
                    from: wave.status.to_string(),
                    to: WaveStatus::Released.to_string(),
                });
            }

            let bins: Vec<BinLocation> = proj.bins.values().cloned().collect();
            let slots: Vec<BinStockSlot> = proj.slots.values().cloned().collect();
            let tasks = plan_wave_picks(wave, &bins, &slots)?;

            let payload = WaveReleasedPayload {
                wave_id: wave_id.to_string(),
                tasks: tasks.clone(),
                released_at: ts,
            };
            let env = self.append_wms_event_expected(
                store,
                expected_version,
                events::WAVE_RELEASED,
                serde_json::to_value(&payload)?,
                ts,
            )?;

            let mut released_wave = wave.clone();
            released_wave.status = WaveStatus::Released;
            released_wave.tasks = tasks;
            released_wave.released_at = Some(ts);
            Ok((released_wave, env))
        })
    }

    /// Opens a numbered [`HandlingUnit`] (`HU-0001`, `HU-0002`, ...) with a valid GS1 SSCC-18 barcode
    /// and emits `wms.hu_created`.
    pub fn create_handling_unit(
        &self,
        store: &dyn EventStore,
        spec: &CartonSpec,
    ) -> WmsResult<(HandlingUnit, EventEnvelope)> {
        self.require_post_stock()?;
        self.with_occ_retry(store, |proj, expected_version, ts| {
            let next_seq = (proj.handling_units.len() as u64) + 1;
            let hu = HandlingUnit::new(
                next_seq,
                &self.gs1_company_prefix,
                self.company.clone(),
                self.plant.clone(),
                spec,
                ts,
            )?;
            let env = self.append_wms_event_expected(
                store,
                expected_version,
                events::HU_CREATED,
                serde_json::to_value(HuCreatedPayload {
                    handling_unit: hu.clone(),
                })?,
                ts,
            )?;
            Ok((hu, env))
        })
    }

    /// Confirms bin putaway with explicit bucket, volume, receipt timestamp, expiry date, and hazmat flag.
    pub fn confirm_putaway_detailed(
        &self,
        store: &dyn EventStore,
        input: PutawayConfirmationInput,
    ) -> WmsResult<ScanOutcome> {
        self.require_post_stock()?;
        if input.qty <= Decimal::ZERO {
            return Err(WmsError::Validation(format!(
                "putaway qty must be positive, got {}",
                input.qty
            )));
        }
        if input.weight_kg < Decimal::ZERO || input.volume_m3 < Decimal::ZERO {
            return Err(WmsError::Validation(
                "putaway weight_kg and volume_m3 cannot be negative".into(),
            ));
        }
        if matches!(
            input.bucket,
            StockBucket::InTransit
                | StockBucket::AtSubcontractor { .. }
                | StockBucket::VendorConsignmentKStock { .. }
        ) {
            return Err(WmsError::Validation(format!(
                "cannot put away {:?} stock into physical bin",
                input.bucket
            )));
        }

        self.with_occ_retry(store, |proj, expected_version, ts| {
            let bin = proj
                .resolve_bin_barcode(&input.bin_barcode)
                .ok_or_else(|| WmsError::UnknownBinBarcode(input.bin_barcode.clone()))?;

            if !bin.active {
                return Err(WmsError::Validation(format!(
                    "bin '{}' is inactive",
                    bin.bin_id
                )));
            }
            if input.is_hazmat && !bin.hazmat_allowed {
                return Err(WmsError::HazmatNotAllowed {
                    part_id: input.part_id.clone(),
                    plant: self.plant.clone(),
                    reason: format!("bin '{}' does not permit hazmat storage", bin.bin_id),
                });
            }
            // Enforce bucket/zone isolation on confirmed putaway.
            validate_zone_bucket_isolation(bin, &input.bucket)?;

            // Validate unit compatibility against existing slot and pool units before persisting.
            let slot_key = BinSlotKey::new(
                bin.bin_id.clone(),
                input.part_id.clone(),
                input.bucket.clone(),
                input.lot_id.clone(),
            );
            if let Some(slot) = proj.slots.get(&slot_key)
                && input.unit != slot.unit
            {
                Qty::new(input.qty, input.unit).convert_to(slot.unit)?;
            }
            let pool_key = (
                input.part_id.clone(),
                input.bucket.clone(),
                input.lot_id.clone(),
            );
            if let Some(&canon_unit) = proj.pool_units.get(&pool_key)
                && input.unit != canon_unit
            {
                Qty::new(input.qty, input.unit).convert_to(canon_unit)?;
            }

            let occ = proj
                .bin_occupancy(&bin.bin_id)
                .expect("resolved bin must exist in projection");
            if input.weight_kg > occ.remaining_weight_kg {
                return Err(WmsError::BinCapacityExceeded {
                    bin_id: bin.bin_id.clone(),
                    dimension: "weight_kg".into(),
                    required: input.weight_kg,
                    remaining: occ.remaining_weight_kg,
                });
            }
            if input.volume_m3 > occ.remaining_volume_m3 {
                return Err(WmsError::BinCapacityExceeded {
                    bin_id: bin.bin_id.clone(),
                    dimension: "volume_m3".into(),
                    required: input.volume_m3,
                    remaining: occ.remaining_volume_m3,
                });
            }

            let received_at = input.received_at.unwrap_or(ts);
            let payload = PutawayConfirmedPayload {
                bin_id: bin.bin_id.clone(),
                bin_barcode: bin.barcode.clone(),
                part_id: input.part_id.clone(),
                bucket: input.bucket.clone(),
                lot_id: input.lot_id.clone(),
                unit: input.unit,
                qty: input.qty,
                weight_kg: input.weight_kg,
                volume_m3: input.volume_m3,
                received_at,
                expiry_date: input.expiry_date,
                is_hazmat: input.is_hazmat,
            };
            let env = self.append_wms_event_expected(
                store,
                expected_version,
                events::PUTAWAY_CONFIRMED,
                serde_json::to_value(&payload)?,
                ts,
            )?;

            Ok(ScanOutcome::PutawayConfirmed {
                event_id: env.id,
                bin_id: bin.bin_id.clone(),
                part_id: input.part_id.clone(),
                bucket: input.bucket.clone(),
                lot_id: input.lot_id.clone(),
                qty: input.qty,
            })
        })
    }

    /// Executes a handheld/tablet [`ScanCommand`] with RBAC enforcement and canonical `wms.*` event persistence.
    pub fn execute(&self, store: &dyn EventStore, cmd: ScanCommand) -> WmsResult<ScanOutcome> {
        match cmd {
            ScanCommand::ParseBarcode(raw) => {
                Authorizer::check(
                    &self.actor,
                    Permission::ReadAll,
                    &self.company,
                    Some(&self.plant),
                )?;
                let parsed = parse_barcode(&raw)?;
                Ok(ScanOutcome::ParsedBarcode(parsed))
            }
            ScanCommand::ConfirmPutaway {
                bin_barcode,
                part_id,
                lot_id,
                qty,
                weight_kg,
            } => {
                self.require_post_stock()?;
                let proj = WmsProjection::replay_for_company(store, &self.company, &self.plant)?;
                let bin = proj
                    .resolve_bin_barcode(&bin_barcode)
                    .ok_or_else(|| WmsError::UnknownBinBarcode(bin_barcode.clone()))?;
                let meta = self
                    .lot_metadata
                    .get(&(part_id.clone(), lot_id.clone()))
                    .or_else(|| self.lot_metadata.get(&(part_id.clone(), None)))
                    .cloned()
                    .unwrap_or_else(|| {
                        let inferred_bucket = match bin.zone {
                            WarehouseZone::QuarantineZone => StockBucket::Quarantine,
                            _ => StockBucket::Unrestricted,
                        };
                        let inferred_unit = proj
                            .pool_units
                            .get(&(part_id.clone(), inferred_bucket.clone(), lot_id.clone()))
                            .copied()
                            .unwrap_or(Unit::Ea);
                        PutawayLotMetadata {
                            bucket: inferred_bucket,
                            unit: inferred_unit,
                            ..Default::default()
                        }
                    });
                let volume_m3 = (meta.volume_per_unit_m3 * qty).round_dp(6);
                self.confirm_putaway_detailed(
                    store,
                    PutawayConfirmationInput {
                        bin_barcode,
                        part_id,
                        bucket: meta.bucket,
                        lot_id,
                        unit: meta.unit,
                        qty,
                        weight_kg,
                        volume_m3,
                        received_at: meta.received_at,
                        expiry_date: meta.expiry_date,
                        is_hazmat: meta.is_hazmat,
                    },
                )
            }
            ScanCommand::ConfirmPick {
                wave_id,
                task_id,
                scanned_bin_barcode,
                scanned_lot_id,
                qty,
            } => self.execute_confirm_pick(
                store,
                &wave_id,
                &task_id,
                &scanned_bin_barcode,
                scanned_lot_id,
                qty,
            ),
            ScanCommand::PackToHandlingUnit {
                lpn,
                part_id,
                lot_id,
                qty,
                weight_kg,
            } => self.execute_pack_to_hu(
                store, &lpn, part_id, lot_id, None, None, qty, weight_kg,
            ),
            ScanCommand::PackToHandlingUnitScoped {
                lpn,
                part_id,
                lot_id,
                bucket,
                wave_id,
                qty,
                weight_kg,
            } => self.execute_pack_to_hu(
                store,
                &lpn,
                part_id,
                lot_id,
                bucket,
                wave_id.as_deref(),
                qty,
                weight_kg,
            ),
            ScanCommand::CycleCountScan {
                bin_barcode,
                part_id,
                lot_id,
                counted_qty,
            } => self.execute_cycle_count(store, &bin_barcode, part_id, lot_id, None, counted_qty),
            ScanCommand::ShipHandlingUnit {
                lpn,
                carrier,
                tracking_no,
            } => self.execute_ship_hu(store, &lpn, carrier, tracking_no),
        }
    }

    /// Packs picked staging into an open handling unit with explicit optional `bucket` / `wave_id`
    /// scoping so distinct stock buckets (e.g. `Unrestricted` vs `ProjectQStock`) cannot mix.
    pub fn pack_to_handling_unit_detailed(
        &self,
        store: &dyn EventStore,
        input: PackToHandlingUnitInput,
    ) -> WmsResult<ScanOutcome> {
        self.execute_pack_to_hu(
            store,
            &input.lpn,
            input.part_id,
            input.lot_id,
            input.bucket,
            input.wave_id.as_deref(),
            input.qty,
            input.weight_kg,
        )
    }

    /// Executes a cycle count with an optional explicit unit checked for dimensional compatibility
    /// against existing slot and pool units.
    pub fn cycle_count_detailed(
        &self,
        store: &dyn EventStore,
        input: CycleCountInput,
    ) -> WmsResult<ScanOutcome> {
        self.execute_cycle_count(
            store,
            &input.bin_barcode,
            input.part_id,
            input.lot_id,
            input.unit,
            input.counted_qty,
        )
    }

    fn execute_confirm_pick(
        &self,
        store: &dyn EventStore,
        wave_id: &str,
        task_id: &str,
        scanned_bin_barcode: &str,
        scanned_lot_id: Option<LotId>,
        qty: Decimal,
    ) -> WmsResult<ScanOutcome> {
        self.require_post_stock()?;
        if qty <= Decimal::ZERO {
            return Err(WmsError::Validation(format!(
                "pick qty must be positive, got {qty}"
            )));
        }

        // Strictly validate scanned lot format once before retry loop.
        let normalized_lot = normalize_scanned_lot(scanned_lot_id)?;

        self.with_occ_retry(store, |proj, expected_version, ts| {
            let wave = proj
                .waves
                .get(wave_id)
                .ok_or_else(|| WmsError::NotFound(format!("wave '{wave_id}' not found")))?;
            if wave.company != self.company || wave.plant != self.plant {
                return Err(WmsError::Validation(format!(
                    "wave '{}' belongs to {}/{}, cannot pick from session {}/{}",
                    wave.wave_id, wave.company, wave.plant, self.company, self.plant
                )));
            }
            if !matches!(wave.status, WaveStatus::Released | WaveStatus::Picking) {
                return Err(WmsError::InvalidWaveState {
                    wave_id: wave_id.to_string(),
                    from: wave.status.to_string(),
                    to: WaveStatus::Picking.to_string(),
                });
            }

            let task = wave.find_task(task_id).ok_or_else(|| {
                WmsError::NotFound(format!(
                    "pick task '{task_id}' not found in wave '{wave_id}'"
                ))
            })?;

            // Strictly reject wrong bin barcode!
            let bin_matches = scanned_bin_barcode.trim() == task.bin_barcode
                || matches!(
                    parse_barcode(scanned_bin_barcode),
                    Ok(BarcodePayload::Bin { plant, bin_id, .. })
                        if bin_id == task.bin_id
                            && plant.as_ref().is_none_or(|p| p == &self.plant)
                );
            if !bin_matches {
                return Err(WmsError::WrongBinBarcode {
                    task_id: task_id.to_string(),
                    expected_bin_id: task.bin_id.clone(),
                    expected_barcode: task.bin_barcode.clone(),
                    scanned: scanned_bin_barcode.to_string(),
                });
            }

            // Strictly reject wrong lot ID!
            if normalized_lot != task.lot_id {
                return Err(WmsError::WrongLotScanned {
                    task_id: task_id.to_string(),
                    expected_lot: task.lot_id.clone(),
                    scanned_lot: normalized_lot.clone(),
                });
            }

            let remaining = task.remaining_qty();
            if qty > remaining {
                return Err(WmsError::Validation(format!(
                    "pick qty {qty} exceeds remaining planned qty {remaining} on task '{task_id}'"
                )));
            }

            let slot_key = BinSlotKey::new(
                task.bin_id.clone(),
                task.part_id.clone(),
                task.bucket.clone(),
                task.lot_id.clone(),
            );
            let slot = proj.slots.get(&slot_key).ok_or_else(|| {
                WmsError::InsufficientBinStock {
                    bin_id: task.bin_id.clone(),
                    part_id: task.part_id.clone(),
                    requested: qty,
                    on_hand: Decimal::ZERO,
                }
            })?;
            let qty_in_slot_unit = if task.unit == slot.unit {
                qty
            } else {
                Qty::new(qty, task.unit).convert_to(slot.unit)?.value
            };
            if qty_in_slot_unit > slot.qty {
                return Err(WmsError::InsufficientBinStock {
                    bin_id: task.bin_id.clone(),
                    part_id: task.part_id.clone(),
                    requested: qty_in_slot_unit,
                    on_hand: slot.qty,
                });
            }

            let (weight_kg, volume_m3) = if qty_in_slot_unit == slot.qty {
                (slot.weight_kg, slot.volume_m3)
            } else {
                let w = slot
                    .weight_kg
                    .checked_mul(qty_in_slot_unit)
                    .and_then(|v| v.checked_div(slot.qty))
                    .ok_or_else(|| {
                        WmsError::Validation("pick weight proration decimal overflow".into())
                    })?
                    .round_dp(4);
                let vol = slot
                    .volume_m3
                    .checked_mul(qty_in_slot_unit)
                    .and_then(|v| v.checked_div(slot.qty))
                    .ok_or_else(|| {
                        WmsError::Validation("pick volume proration decimal overflow".into())
                    })?
                    .round_dp(6);
                (w, vol)
            };

            let payload = PickConfirmedPayload {
                wave_id: wave_id.to_string(),
                task_id: task_id.to_string(),
                bin_id: task.bin_id.clone(),
                bin_barcode: task.bin_barcode.clone(),
                part_id: task.part_id.clone(),
                bucket: task.bucket.clone(),
                lot_id: task.lot_id.clone(),
                unit: task.unit,
                qty,
                weight_kg,
                volume_m3,
                picked_at: ts,
            };
            let env = self.append_wms_event_expected(
                store,
                expected_version,
                events::PICK_CONFIRMED,
                serde_json::to_value(&payload)?,
                ts,
            )?;

            Ok(ScanOutcome::PickConfirmed {
                event_id: env.id,
                wave_id: wave_id.to_string(),
                task_id: task_id.to_string(),
                bin_id: task.bin_id.clone(),
                picked_qty: qty,
                task_remaining_qty: (remaining - qty).max(Decimal::ZERO),
                wave_status: WaveStatus::Picking,
            })
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_pack_to_hu(
        &self,
        store: &dyn EventStore,
        lpn_input: &str,
        part_id: PartId,
        lot_id: Option<LotId>,
        bucket_filter: Option<StockBucket>,
        wave_id_filter: Option<&str>,
        qty: Decimal,
        weight_kg: Decimal,
    ) -> WmsResult<ScanOutcome> {
        self.require_post_stock()?;
        if qty <= Decimal::ZERO {
            return Err(WmsError::Validation(format!(
                "pack qty must be positive, got {qty}"
            )));
        }
        if weight_kg < Decimal::ZERO {
            return Err(WmsError::Validation(format!(
                "pack weight_kg cannot be negative, got {weight_kg}"
            )));
        }

        self.with_occ_retry(store, |proj, expected_version, ts| {
            let hu = proj.resolve_handling_unit(lpn_input).ok_or_else(|| {
                WmsError::NotFound(format!("handling unit '{lpn_input}' not found"))
            })?;
            if hu.company != self.company || hu.plant != self.plant {
                return Err(WmsError::Validation(format!(
                    "handling unit '{}' belongs to {}/{}, cannot pack from session {}/{}",
                    hu.lpn, hu.company, hu.plant, self.company, self.plant
                )));
            }
            if hu.status != HandlingUnitStatus::Open {
                return Err(WmsError::InvalidHandlingUnitState {
                    lpn: hu.lpn.clone(),
                    reason: format!("cannot pack into {:?} handling unit", hu.status),
                });
            }

            // Enforce carton weight limit strictly before persisting!
            let proposed_gross = hu.gross_weight_kg.checked_add(weight_kg).ok_or_else(|| {
                WmsError::Validation("pack gross_weight_kg overflow".into())
            })?;
            if proposed_gross > hu.max_gross_weight_kg {
                return Err(WmsError::CartonWeightLimitExceeded {
                    lpn: hu.lpn.clone(),
                    current_gross_kg: hu.gross_weight_kg,
                    added_kg: weight_kg,
                    max_gross_kg: hu.max_gross_weight_kg,
                });
            }
            let proposed_net = hu.net_weight_kg.checked_add(weight_kg).ok_or_else(|| {
                WmsError::Validation("pack net_weight_kg overflow".into())
            })?;

            // Pull from picked staging for (part_id, lot_id), honoring optional bucket/wave scoping
            // and strictly forbidding draining across distinct StockBuckets or Units in one scan.
            let matching_entries: Vec<&PickedStageEntry> = proj
                .picked_staging
                .iter()
                .filter(|((p, b, l), _)| {
                    p == &part_id
                        && l == &lot_id
                        && bucket_filter.as_ref().is_none_or(|want| b == want)
                })
                .flat_map(|(_, entries)| entries.iter())
                .filter(|e| {
                    e.qty > Decimal::ZERO
                        && wave_id_filter.is_none_or(|want| e.wave_id == want)
                })
                .collect();

            let distinct_buckets: BTreeSet<&StockBucket> =
                matching_entries.iter().map(|e| &e.bucket).collect();
            if distinct_buckets.len() > 1 {
                let labels: Vec<String> = distinct_buckets.iter().map(|b| b.to_string()).collect();
                return Err(WmsError::Validation(format!(
                    "cannot pack across multiple stock buckets [{}] for part '{}' lot {:?} in a single pack scan; specify an explicit bucket or wave_id",
                    labels.join(", "),
                    part_id,
                    lot_id
                )));
            }

            let distinct_units: BTreeSet<Unit> = matching_entries.iter().map(|e| e.unit).collect();
            if distinct_units.len() > 1 {
                let labels: Vec<String> = distinct_units.iter().map(|u| u.to_string()).collect();
                return Err(WmsError::Validation(format!(
                    "cannot pack across multiple distinct units [{}] for part '{}' lot {:?} in a single pack scan",
                    labels.join(", "),
                    part_id,
                    lot_id
                )));
            }

            let total_staged = matching_entries
                .iter()
                .try_fold(Decimal::ZERO, |acc, e| acc.checked_add(e.qty))
                .ok_or_else(|| WmsError::Validation("picked staging quantity overflow".into()))?;
            if total_staged < qty {
                return Err(WmsError::InsufficientPickedStock {
                    part_id: part_id.clone(),
                    requested: qty,
                    staged: total_staged,
                });
            }

            let mut remaining = qty;
            let mut remaining_weight = weight_kg;
            let mut slices = Vec::new();
            for entry in matching_entries {
                if remaining <= Decimal::ZERO {
                    break;
                }
                let take = remaining.min(entry.qty);
                remaining -= take;
                let slice_weight = if remaining.is_zero() {
                    remaining_weight
                } else {
                    let w = weight_kg
                        .checked_mul(take)
                        .and_then(|v| v.checked_div(qty))
                        .ok_or_else(|| {
                            WmsError::Validation("pack slice weight calculation overflow".into())
                        })?
                        .round_dp(4)
                        .min(remaining_weight)
                        .max(Decimal::ZERO);
                    remaining_weight -= w;
                    w
                };
                if slice_weight < Decimal::ZERO {
                    return Err(WmsError::Validation(format!(
                        "packed slice weight_kg cannot be negative, got {slice_weight}"
                    )));
                }
                slices.push(PackedStageSlice {
                    wave_id: entry.wave_id.clone(),
                    bucket: entry.bucket.clone(),
                    unit: entry.unit,
                    qty: take,
                    weight_kg: slice_weight,
                });
            }

            let payload = HuPackedPayload {
                lpn: hu.lpn.clone(),
                sscc18: hu.sscc18.clone(),
                part_id: part_id.clone(),
                lot_id: lot_id.clone(),
                total_qty: qty,
                total_weight_kg: weight_kg,
                slices,
                packed_at: ts,
            };
            let env = self.append_wms_event_expected(
                store,
                expected_version,
                events::HU_PACKED,
                serde_json::to_value(&payload)?,
                ts,
            )?;

            Ok(ScanOutcome::PackedToHandlingUnit {
                event_id: env.id,
                lpn: hu.lpn.clone(),
                sscc18: hu.sscc18.clone(),
                net_weight_kg: proposed_net,
                gross_weight_kg: proposed_gross,
            })
        })
    }

    fn execute_cycle_count(
        &self,
        store: &dyn EventStore,
        bin_barcode: &str,
        part_id: PartId,
        lot_id: Option<LotId>,
        explicit_unit: Option<Unit>,
        counted_qty: Decimal,
    ) -> WmsResult<ScanOutcome> {
        self.require_post_stock()?;
        if counted_qty < Decimal::ZERO {
            return Err(WmsError::Validation(format!(
                "counted_qty cannot be negative, got {counted_qty}"
            )));
        }

        self.with_occ_retry(store, |proj, expected_version, ts| {
            let bin = proj
                .resolve_bin_barcode(bin_barcode)
                .ok_or_else(|| WmsError::UnknownBinBarcode(bin_barcode.to_string()))?;

            let meta = self
                .lot_metadata
                .get(&(part_id.clone(), lot_id.clone()))
                .or_else(|| self.lot_metadata.get(&(part_id.clone(), None)));

            // Find existing slot matching (bin_id, part_id, lot_id) (preferring metadata bucket
            // when registered), or infer bucket from metadata/zone while enforcing zone isolation.
            let existing_slot = meta
                .and_then(|m| {
                    proj.slots.values().find(|s| {
                        s.key.bin_id == bin.bin_id
                            && s.key.part_id == part_id
                            && s.key.lot_id == lot_id
                            && s.key.bucket == m.bucket
                    })
                })
                .or_else(|| {
                    proj.slots.values().find(|s| {
                        s.key.bin_id == bin.bin_id
                            && s.key.part_id == part_id
                            && s.key.lot_id == lot_id
                    })
                });

            let (bucket, unit, effective_counted_qty, system_qty, weight_delta_kg, volume_delta_m3) = match existing_slot {
                Some(slot) => {
                    let counted_in_slot_unit = match explicit_unit {
                        Some(u) if u != slot.unit => {
                            Qty::new(counted_qty, u).convert_to(slot.unit)?.value
                        }
                        _ => counted_qty,
                    };
                    if slot.reserved_qty > Decimal::ZERO && counted_in_slot_unit < slot.reserved_qty
                    {
                        return Err(WmsError::Validation(format!(
                            "cannot cycle count bin '{}' part '{}' below reserved_qty ({} < {}) while open pick tasks hold reservations on this slot",
                            bin.bin_id, part_id, counted_in_slot_unit, slot.reserved_qty
                        )));
                    }
                    let new_weight = if counted_in_slot_unit.is_zero() {
                        Decimal::ZERO
                    } else if slot.qty > Decimal::ZERO {
                        slot.weight_kg
                            .checked_mul(counted_in_slot_unit)
                            .and_then(|v| v.checked_div(slot.qty))
                            .ok_or_else(|| {
                                WmsError::Validation(
                                    "cycle count weight calculation overflow".into(),
                                )
                            })?
                            .round_dp(4)
                    } else {
                        slot.weight_kg
                    };
                    let new_vol = if counted_in_slot_unit.is_zero() {
                        Decimal::ZERO
                    } else if slot.qty > Decimal::ZERO {
                        slot.volume_m3
                            .checked_mul(counted_in_slot_unit)
                            .and_then(|v| v.checked_div(slot.qty))
                            .ok_or_else(|| {
                                WmsError::Validation(
                                    "cycle count volume calculation overflow".into(),
                                )
                            })?
                            .round_dp(6)
                    } else {
                        slot.volume_m3
                    };
                    (
                        slot.key.bucket.clone(),
                        slot.unit,
                        counted_in_slot_unit,
                        slot.qty,
                        new_weight - slot.weight_kg,
                        new_vol - slot.volume_m3,
                    )
                }
                None => {
                    let bucket = match meta {
                        Some(m) => m.bucket.clone(),
                        None => match bin.zone {
                            WarehouseZone::QuarantineZone => StockBucket::Quarantine,
                            WarehouseZone::ProjectQZone => {
                                return Err(WmsError::Validation(format!(
                                    "cycle count for new slot in ProjectQZone bin '{}' requires ProjectQStock metadata with a WBS element",
                                    bin.bin_id
                                )));
                            }
                            _ => StockBucket::Unrestricted,
                        },
                    };
                    let pool_key = (part_id.clone(), bucket.clone(), lot_id.clone());
                    let registered_pool_unit = proj.pool_units.get(&pool_key).copied();
                    let unit = match (explicit_unit.or_else(|| meta.map(|m| m.unit)), registered_pool_unit) {
                        (Some(chosen), Some(canon)) => {
                            if chosen != canon {
                                Qty::new(counted_qty, chosen).convert_to(canon)?;
                            }
                            chosen
                        }
                        (Some(chosen), None) => chosen,
                        (None, Some(canon)) => canon,
                        (None, None) => proj
                            .pool_units
                            .iter()
                            .find(|((p, b, _), _)| p == &part_id && b == &bucket)
                            .or_else(|| proj.pool_units.iter().find(|((p, _, _), _)| p == &part_id))
                            .map(|(_, &u)| u)
                            .unwrap_or(Unit::Ea),
                    };
                    let volume_delta_m3 = match meta {
                        Some(m) => m
                            .volume_per_unit_m3
                            .checked_mul(counted_qty)
                            .ok_or_else(|| {
                                WmsError::Validation(
                                    "cycle count volume calculation overflow".into(),
                                )
                            })?
                            .round_dp(6),
                        None => Decimal::ZERO,
                    };
                    (bucket, unit, counted_qty, Decimal::ZERO, Decimal::ZERO, volume_delta_m3)
                }
            };

            let pool_key = (part_id.clone(), bucket.clone(), lot_id.clone());
            if let Some(&canon_unit) = proj.pool_units.get(&pool_key)
                && unit != canon_unit
            {
                Qty::new(effective_counted_qty, unit).convert_to(canon_unit)?;
            }

            validate_zone_bucket_isolation(bin, &bucket)?;
            if effective_counted_qty > Decimal::ZERO
                && meta.is_some_and(|m| m.is_hazmat)
                && !bin.hazmat_allowed
            {
                return Err(WmsError::HazmatNotAllowed {
                    part_id: part_id.clone(),
                    plant: self.plant.clone(),
                    reason: format!("bin '{}' does not permit hazmat storage", bin.bin_id),
                });
            }

            let occ = proj
                .bin_occupancy(&bin.bin_id)
                .expect("resolved bin must exist in projection");
            if weight_delta_kg > Decimal::ZERO
                && occ
                    .used_weight_kg
                    .checked_add(weight_delta_kg)
                    .is_none_or(|projected| projected > bin.max_weight_kg)
            {
                return Err(WmsError::BinCapacityExceeded {
                    bin_id: bin.bin_id.clone(),
                    dimension: "weight_kg".into(),
                    required: weight_delta_kg,
                    remaining: occ.remaining_weight_kg,
                });
            }
            if volume_delta_m3 > Decimal::ZERO
                && occ
                    .used_volume_m3
                    .checked_add(volume_delta_m3)
                    .is_none_or(|projected| projected > bin.max_volume_m3)
            {
                return Err(WmsError::BinCapacityExceeded {
                    bin_id: bin.bin_id.clone(),
                    dimension: "volume_m3".into(),
                    required: volume_delta_m3,
                    remaining: occ.remaining_volume_m3,
                });
            }

            let variance_qty = effective_counted_qty - system_qty;
            let payload = CycleCountedPayload {
                bin_id: bin.bin_id.clone(),
                bin_barcode: bin.barcode.clone(),
                part_id: part_id.clone(),
                bucket: bucket.clone(),
                lot_id: lot_id.clone(),
                unit,
                system_qty,
                counted_qty: effective_counted_qty,
                variance_qty,
                weight_delta_kg,
                volume_delta_m3,
                counted_at: ts,
            };
            let env = self.append_wms_event_expected(
                store,
                expected_version,
                events::CYCLE_COUNTED,
                serde_json::to_value(&payload)?,
                ts,
            )?;

            Ok(ScanOutcome::CycleCounted(CycleCountRecord {
                event_id: env.id,
                bin_id: bin.bin_id.clone(),
                part_id: part_id.clone(),
                bucket,
                lot_id: lot_id.clone(),
                system_qty,
                counted_qty: effective_counted_qty,
                variance_qty,
                counted_at: ts,
            }))
        })
    }

    fn execute_ship_hu(
        &self,
        store: &dyn EventStore,
        lpn_input: &str,
        carrier: String,
        tracking_no: String,
    ) -> WmsResult<ScanOutcome> {
        self.require_post_stock()?;
        self.with_occ_retry(store, |proj, expected_version, ts| {
            let hu = proj.resolve_handling_unit(lpn_input).ok_or_else(|| {
                WmsError::NotFound(format!("handling unit '{lpn_input}' not found"))
            })?;
            if hu.company != self.company || hu.plant != self.plant {
                return Err(WmsError::Validation(format!(
                    "handling unit '{}' belongs to {}/{}, cannot ship from session {}/{}",
                    hu.lpn, hu.company, hu.plant, self.company, self.plant
                )));
            }

            let mut shipped_hu = hu.clone();
            shipped_hu.mark_shipped(carrier.clone(), tracking_no.clone(), ts)?;

            let manifest_id = format!("MAN-{}-{}", self.plant, shipped_hu.lpn);
            let manifest = build_shipment_manifest(
                manifest_id,
                self.company.clone(),
                self.plant.clone(),
                carrier.clone(),
                &[&shipped_hu],
                ts,
            )?;

            let payload = HuShippedPayload {
                lpn: shipped_hu.lpn.clone(),
                sscc18: shipped_hu.sscc18.clone(),
                carrier: carrier.clone(),
                tracking_no: tracking_no.clone(),
                manifest: manifest.clone(),
                shipped_at: ts,
            };
            let env = self.append_wms_event_expected(
                store,
                expected_version,
                events::HU_SHIPPED,
                serde_json::to_value(&payload)?,
                ts,
            )?;

            Ok(ScanOutcome::Shipped {
                event_id: env.id,
                lpn: shipped_hu.lpn,
                sscc18: shipped_hu.sscc18,
                carrier: carrier.clone(),
                tracking_no: tracking_no.clone(),
                manifest: Box::new(manifest),
            })
        })
    }
}

fn normalize_scanned_lot(lot: Option<LotId>) -> WmsResult<Option<LotId>> {
    let Some(raw_lot) = lot else {
        return Ok(None);
    };
    let s = raw_lot.as_str().trim();
    if s.starts_with("BOMCAD:LOT:") || s.starts_with('(') || s.starts_with("]C1") {
        match parse_barcode(s)? {
            BarcodePayload::Lot { lot_id, .. } => Ok(Some(lot_id)),
            BarcodePayload::Gs1_128(gs1) => Ok(gs1.lot_id),
            _ => Err(WmsError::InvalidBarcode {
                raw: s.to_string(),
                reason: "scanned lot barcode did not contain a lot identifier".into(),
            }),
        }
    } else {
        Ok(Some(raw_lot))
    }
}

// ============================================================================
// Deterministic WMS Projection & Conservation Proof
// ============================================================================

/// Picked stock held at the packing station waiting to be packed into a handling unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickedStageEntry {
    pub wave_id: String,
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    pub unit: Unit,
    #[serde(with = "rust_decimal::serde::str")]
    pub qty: Decimal,
}

/// Stock conservation proof line for one `(part_id, bucket, lot_id)` slice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockConservationLine {
    pub part_id: PartId,
    pub bucket: StockBucket,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_putaway: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub net_cycle_count_variance: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub expected_accounted_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub in_bin_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub picked_staging_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub packed_hu_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub shipped_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub actual_accounted_qty: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub discrepancy: Decimal,
}

/// End-to-end bin-level stock conservation audit produced from [`WmsProjection::verify_conservation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinConservationReport {
    pub plant: PlantId,
    pub lines: Vec<StockConservationLine>,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_discrepancy: Decimal,
    pub negative_bin_slots: usize,
    pub over_reserved_slots: usize,
    pub capacity_violations: usize,
    #[serde(default)]
    pub unit_mismatches: usize,
    pub is_conserved: bool,
}

/// Cross-check comparing plant bin/warehouse stock against [`bomcad_ledger::StockLedger`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerBinReconciliation {
    pub plant: PlantId,
    pub discrepancies: BTreeMap<(PartId, StockBucket, Option<LotId>), Decimal>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub unit_mismatches: BTreeMap<(PartId, StockBucket, Option<LotId>), String>,
    pub is_reconciled: bool,
}

type StockPoolKey = (PartId, StockBucket, Option<LotId>);

/// Deterministic event-sourced projection of warehouse bins, stock slots, waves,
/// handling units, manifests, and cycle counts for a single plant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WmsProjection {
    pub plant: PlantId,
    pub bins: BTreeMap<BinId, BinLocation>,
    pub barcode_index: BTreeMap<String, BinId>,
    pub slots: BTreeMap<BinSlotKey, BinStockSlot>,
    pub waves: BTreeMap<String, PickWave>,
    pub handling_units: BTreeMap<String, HandlingUnit>,
    pub picked_staging: BTreeMap<StockPoolKey, Vec<PickedStageEntry>>,
    pub shipped_totals: BTreeMap<StockPoolKey, Decimal>,
    pub putaway_totals: BTreeMap<StockPoolKey, Decimal>,
    pub cycle_count_variances: BTreeMap<StockPoolKey, Decimal>,
    pub pool_units: BTreeMap<StockPoolKey, Unit>,
    pub cycle_count_history: Vec<CycleCountRecord>,
    pub manifests: BTreeMap<String, ShipmentManifest>,
    pub event_count: usize,
}

impl WmsProjection {
    /// Deterministically replays all `wms.*` events for `plant` from any [`EventStore`].
    pub fn replay(store: &dyn EventStore, plant: &PlantId) -> WmsResult<Self> {
        let events = store.query(&EventFilter {
            plant: Some(plant.clone()),
            aggregate_type: Some(WMS_AGGREGATE_TYPE.to_string()),
            ..Default::default()
        })?;
        Self::replay_events(plant, &events)
    }

    /// Deterministically replays all `wms.*` events for `(company, plant)` from any [`EventStore`].
    pub fn replay_for_company(
        store: &dyn EventStore,
        company: &CompanyCode,
        plant: &PlantId,
    ) -> WmsResult<Self> {
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            plant: Some(plant.clone()),
            aggregate_type: Some(WMS_AGGREGATE_TYPE.to_string()),
            ..Default::default()
        })?;
        Self::replay_events_for_company(company, plant, &events)
    }

    /// Deterministically replays an explicit slice of [`EventEnvelope`]s for `plant`.
    pub fn replay_events(plant: &PlantId, envelopes: &[EventEnvelope]) -> WmsResult<Self> {
        Self::replay_events_filtered(None, plant, envelopes)
    }

    /// Deterministically replays an explicit slice of [`EventEnvelope`]s strictly for `(company, plant)`.
    pub fn replay_events_for_company(
        company: &CompanyCode,
        plant: &PlantId,
        envelopes: &[EventEnvelope],
    ) -> WmsResult<Self> {
        Self::replay_events_filtered(Some(company), plant, envelopes)
    }

    fn replay_events_filtered(
        company: Option<&CompanyCode>,
        plant: &PlantId,
        envelopes: &[EventEnvelope],
    ) -> WmsResult<Self> {
        let mut ordered: Vec<&EventEnvelope> = envelopes
            .iter()
            .filter(|e| {
                e.plant.as_ref() == Some(plant)
                    && e.aggregate_type == WMS_AGGREGATE_TYPE
                    && company.is_none_or(|c| &e.company == c)
            })
            .collect();
        ordered.sort_by(|a, b| a.occurred_at.cmp(&b.occurred_at).then(a.id.cmp(&b.id)));

        let mut proj = Self {
            plant: plant.clone(),
            bins: BTreeMap::new(),
            barcode_index: BTreeMap::new(),
            slots: BTreeMap::new(),
            waves: BTreeMap::new(),
            handling_units: BTreeMap::new(),
            picked_staging: BTreeMap::new(),
            shipped_totals: BTreeMap::new(),
            putaway_totals: BTreeMap::new(),
            cycle_count_variances: BTreeMap::new(),
            pool_units: BTreeMap::new(),
            cycle_count_history: Vec::new(),
            manifests: BTreeMap::new(),
            event_count: 0,
        };

        for env in ordered {
            proj.apply_event(env)?;
            proj.event_count += 1;
        }
        Ok(proj)
    }

    fn apply_event(&mut self, env: &EventEnvelope) -> WmsResult<()> {
        match env.event_type.as_str() {
            events::BIN_REGISTERED => {
                let bin: BinLocation = serde_json::from_value(env.payload.clone())?;
                self.barcode_index
                    .insert(bin.barcode.clone(), bin.bin_id.clone());
                self.bins.insert(bin.bin_id.clone(), bin);
            }
            events::PUTAWAY_CONFIRMED => {
                let p: PutawayConfirmedPayload = serde_json::from_value(env.payload.clone())?;
                let slot_key = BinSlotKey::new(
                    p.bin_id.clone(),
                    p.part_id.clone(),
                    p.bucket.clone(),
                    p.lot_id.clone(),
                );
                if let Some(slot) = self.slots.get_mut(&slot_key) {
                    let add_qty = if p.unit == slot.unit {
                        p.qty
                    } else {
                        Qty::new(p.qty, p.unit).convert_to(slot.unit)?.value
                    };
                    slot.qty += add_qty;
                    slot.weight_kg += p.weight_kg;
                    slot.volume_m3 += p.volume_m3;
                    if p.received_at < slot.received_at {
                        slot.received_at = p.received_at;
                    }
                    slot.expiry_date = match (slot.expiry_date, p.expiry_date) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (Some(a), None) => Some(a),
                        (None, Some(b)) => Some(b),
                        (None, None) => None,
                    };
                    slot.is_hazmat |= p.is_hazmat;
                } else {
                    self.slots.insert(
                        slot_key.clone(),
                        BinStockSlot::new(
                            slot_key,
                            p.unit,
                            p.qty,
                            p.weight_kg,
                            p.volume_m3,
                            p.received_at,
                            p.expiry_date,
                        )
                        .with_hazmat(p.is_hazmat),
                    );
                }

                let pool_key = (p.part_id, p.bucket, p.lot_id);
                let canon_unit = *self.pool_units.entry(pool_key.clone()).or_insert(p.unit);
                let norm_qty = if p.unit == canon_unit {
                    p.qty
                } else {
                    Qty::new(p.qty, p.unit).convert_to(canon_unit)?.value
                };
                *self.putaway_totals.entry(pool_key).or_insert(Decimal::ZERO) += norm_qty;
            }
            events::WAVE_CREATED => {
                let p: WaveCreatedPayload = serde_json::from_value(env.payload.clone())?;
                if p.wave.company != env.company || env.plant.as_ref() != Some(&p.wave.plant) {
                    return Err(WmsError::Validation(format!(
                        "wave '{}' tenant {}/{} does not match event envelope {}/{:?}",
                        p.wave.wave_id, p.wave.company, p.wave.plant, env.company, env.plant
                    )));
                }
                if self.waves.contains_key(&p.wave.wave_id) {
                    return Err(WmsError::Validation(format!(
                        "duplicate wave '{}' on replay",
                        p.wave.wave_id
                    )));
                }
                self.waves.insert(p.wave.wave_id.clone(), p.wave);
            }
            events::WAVE_RELEASED => {
                let p: WaveReleasedPayload = serde_json::from_value(env.payload.clone())?;
                if let Some(wave) = self.waves.get(&p.wave_id)
                    && wave.company != env.company
                {
                    return Err(WmsError::Validation(format!(
                        "cross-tenant wave release rejected for '{}' (owned by '{}', event by '{}')",
                        p.wave_id, wave.company, env.company
                    )));
                }
                for task in &p.tasks {
                    let slot_key = BinSlotKey::new(
                        task.bin_id.clone(),
                        task.part_id.clone(),
                        task.bucket.clone(),
                        task.lot_id.clone(),
                    );
                    if let Some(slot) = self.slots.get_mut(&slot_key) {
                        let res_qty = if task.unit == slot.unit {
                            task.planned_qty
                        } else {
                            Qty::new(task.planned_qty, task.unit)
                                .convert_to(slot.unit)?
                                .value
                        };
                        slot.reserved_qty += res_qty;
                    }
                }
                if let Some(wave) = self.waves.get_mut(&p.wave_id) {
                    wave.status = WaveStatus::Released;
                    wave.tasks = p.tasks;
                    wave.released_at = Some(p.released_at);
                }
            }
            events::PICK_CONFIRMED => {
                let p: PickConfirmedPayload = serde_json::from_value(env.payload.clone())?;
                if let Some(wave) = self.waves.get(&p.wave_id)
                    && wave.company != env.company
                {
                    return Err(WmsError::Validation(format!(
                        "cross-tenant pick rejected for wave '{}' (owned by '{}', event by '{}')",
                        p.wave_id, wave.company, env.company
                    )));
                }
                let slot_key = BinSlotKey::new(
                    p.bin_id.clone(),
                    p.part_id.clone(),
                    p.bucket.clone(),
                    p.lot_id.clone(),
                );
                let mut remove_slot = false;
                {
                    let slot = self.slots.get_mut(&slot_key).ok_or_else(|| {
                        WmsError::InsufficientBinStock {
                            bin_id: p.bin_id.clone(),
                            part_id: p.part_id.clone(),
                            requested: p.qty,
                            on_hand: Decimal::ZERO,
                        }
                    })?;
                    let dec_qty = if p.unit == slot.unit {
                        p.qty
                    } else {
                        Qty::new(p.qty, p.unit).convert_to(slot.unit)?.value
                    };
                    if dec_qty > slot.qty {
                        return Err(WmsError::InsufficientBinStock {
                            bin_id: p.bin_id.clone(),
                            part_id: p.part_id.clone(),
                            requested: dec_qty,
                            on_hand: slot.qty,
                        });
                    }
                    slot.qty -= dec_qty;
                    slot.reserved_qty = (slot.reserved_qty - dec_qty).max(Decimal::ZERO);
                    slot.weight_kg = (slot.weight_kg - p.weight_kg).max(Decimal::ZERO);
                    slot.volume_m3 = (slot.volume_m3 - p.volume_m3).max(Decimal::ZERO);
                    if slot.qty.is_zero() && slot.reserved_qty.is_zero() {
                        remove_slot = true;
                    }
                }
                if remove_slot {
                    self.slots.remove(&slot_key);
                }

                if let Some(wave) = self.waves.get_mut(&p.wave_id) {
                    if wave.status == WaveStatus::Released {
                        wave.status = WaveStatus::Picking;
                    }
                    if let Some(task) = wave.find_task_mut(&p.task_id) {
                        task.picked_qty += p.qty;
                        task.status = if task.picked_qty >= task.planned_qty {
                            PickTaskStatus::Picked
                        } else {
                            PickTaskStatus::PartiallyPicked
                        };
                    }
                }

                let pool_key = (p.part_id.clone(), p.bucket.clone(), p.lot_id.clone());
                let entries = self.picked_staging.entry(pool_key).or_default();
                if let Some(existing) = entries.iter_mut().find(|e| e.wave_id == p.wave_id) {
                    let add_qty = if p.unit == existing.unit {
                        p.qty
                    } else {
                        Qty::new(p.qty, p.unit).convert_to(existing.unit)?.value
                    };
                    existing.qty += add_qty;
                } else {
                    entries.push(PickedStageEntry {
                        wave_id: p.wave_id,
                        part_id: p.part_id,
                        bucket: p.bucket,
                        lot_id: p.lot_id,
                        unit: p.unit,
                        qty: p.qty,
                    });
                }
            }
            events::HU_CREATED => {
                let p: HuCreatedPayload = serde_json::from_value(env.payload.clone())?;
                if p.handling_unit.company != env.company
                    || env.plant.as_ref() != Some(&p.handling_unit.plant)
                {
                    return Err(WmsError::Validation(format!(
                        "handling unit '{}' tenant {}/{} does not match event envelope {}/{:?}",
                        p.handling_unit.lpn,
                        p.handling_unit.company,
                        p.handling_unit.plant,
                        env.company,
                        env.plant
                    )));
                }
                if self.handling_units.contains_key(&p.handling_unit.lpn)
                    || self
                        .handling_units
                        .values()
                        .any(|existing| existing.sscc18 == p.handling_unit.sscc18)
                {
                    return Err(WmsError::Validation(format!(
                        "duplicate handling unit LPN '{}' or SSCC-18 '{}' on replay",
                        p.handling_unit.lpn, p.handling_unit.sscc18
                    )));
                }
                self.handling_units
                    .insert(p.handling_unit.lpn.clone(), p.handling_unit);
            }
            events::HU_PACKED => {
                let p: HuPackedPayload = serde_json::from_value(env.payload.clone())?;
                if let Some(hu) = self.handling_units.get(&p.lpn)
                    && hu.company != env.company
                {
                    return Err(WmsError::Validation(format!(
                        "cross-tenant pack rejected for handling unit '{}' (owned by '{}', event by '{}')",
                        p.lpn, hu.company, env.company
                    )));
                }
                let mut touched_waves: BTreeSet<String> = BTreeSet::new();

                for slice in &p.slices {
                    touched_waves.insert(slice.wave_id.clone());
                    let pool_key = (p.part_id.clone(), slice.bucket.clone(), p.lot_id.clone());
                    let entries = self.picked_staging.get_mut(&pool_key).ok_or_else(|| {
                        WmsError::InsufficientPickedStock {
                            part_id: p.part_id.clone(),
                            requested: slice.qty,
                            staged: Decimal::ZERO,
                        }
                    })?;
                    let entry = entries
                        .iter_mut()
                        .find(|e| e.wave_id == slice.wave_id)
                        .ok_or_else(|| WmsError::InsufficientPickedStock {
                            part_id: p.part_id.clone(),
                            requested: slice.qty,
                            staged: Decimal::ZERO,
                        })?;
                    let dec_qty = if slice.unit == entry.unit {
                        slice.qty
                    } else {
                        Qty::new(slice.qty, slice.unit).convert_to(entry.unit)?.value
                    };
                    if dec_qty > entry.qty {
                        return Err(WmsError::InsufficientPickedStock {
                            part_id: p.part_id.clone(),
                            requested: dec_qty,
                            staged: entry.qty,
                        });
                    }
                    entry.qty -= dec_qty;
                    entries.retain(|e| e.qty > Decimal::ZERO);
                    if let Some(hu) = self.handling_units.get_mut(&p.lpn) {
                        hu.pack_item(HandlingUnitItem {
                            part_id: p.part_id.clone(),
                            bucket: slice.bucket.clone(),
                            lot_id: p.lot_id.clone(),
                            serial_no: None,
                            unit: slice.unit,
                            qty: slice.qty,
                            net_weight_kg: slice.weight_kg,
                            wave_id: Some(slice.wave_id.clone()),
                        })?;
                    }
                }

                for wid in touched_waves {
                    let has_remaining_staged = self.picked_staging.values().any(|entries| {
                        entries
                            .iter()
                            .any(|e| e.wave_id == wid && e.qty > Decimal::ZERO)
                    });
                    if let Some(wave) = self.waves.get_mut(&wid) {
                        if !wave.handling_units.contains(&p.lpn) {
                            wave.handling_units.push(p.lpn.clone());
                        }
                        if wave.status == WaveStatus::Picking
                            && wave.all_tasks_picked()
                            && !has_remaining_staged
                        {
                            wave.status = WaveStatus::Packed;
                            wave.packed_at = Some(p.packed_at);
                        }
                    }
                }
            }
            events::CYCLE_COUNTED => {
                let p: CycleCountedPayload = serde_json::from_value(env.payload.clone())?;
                let pool_key = (p.part_id.clone(), p.bucket.clone(), p.lot_id.clone());
                let canon_unit = self.pool_units.get(&pool_key).copied().unwrap_or(p.unit);
                let norm_var = normalize_unit_qty(p.variance_qty, p.unit, canon_unit)?;
                let _ = normalize_unit_qty(p.counted_qty, p.unit, canon_unit)?;

                let slot_key = BinSlotKey::new(
                    p.bin_id.clone(),
                    p.part_id.clone(),
                    p.bucket.clone(),
                    p.lot_id.clone(),
                );
                if let Some(slot) = self.slots.get(&slot_key) {
                    let counted_in_slot = normalize_unit_qty(p.counted_qty, p.unit, slot.unit)?;
                    if slot.reserved_qty > Decimal::ZERO && counted_in_slot < slot.reserved_qty {
                        return Err(WmsError::Validation(format!(
                            "cycle count for bin '{}' part '{}' ({}) cannot go below reserved_qty ({})",
                            p.bin_id, p.part_id, counted_in_slot, slot.reserved_qty
                        )));
                    }
                }
                if p.counted_qty.is_zero() {
                    self.slots.remove(&slot_key);
                } else if let Some(slot) = self.slots.get_mut(&slot_key) {
                    let counted_in_slot = normalize_unit_qty(p.counted_qty, p.unit, slot.unit)?;
                    slot.qty = counted_in_slot;
                    if slot.reserved_qty > slot.qty {
                        slot.reserved_qty = slot.qty;
                    }
                    slot.weight_kg = (slot.weight_kg + p.weight_delta_kg).max(Decimal::ZERO);
                    slot.volume_m3 = (slot.volume_m3 + p.volume_delta_m3).max(Decimal::ZERO);
                } else {
                    self.slots.insert(
                        slot_key.clone(),
                        BinStockSlot::new(
                            slot_key,
                            p.unit,
                            p.counted_qty,
                            p.weight_delta_kg.max(Decimal::ZERO),
                            p.volume_delta_m3.max(Decimal::ZERO),
                            p.counted_at,
                            None,
                        ),
                    );
                }

                self.pool_units.entry(pool_key.clone()).or_insert(p.unit);
                *self
                    .cycle_count_variances
                    .entry(pool_key)
                    .or_insert(Decimal::ZERO) += norm_var;

                self.cycle_count_history.push(CycleCountRecord {
                    event_id: env.id,
                    bin_id: p.bin_id,
                    part_id: p.part_id,
                    bucket: p.bucket,
                    lot_id: p.lot_id,
                    system_qty: p.system_qty,
                    counted_qty: p.counted_qty,
                    variance_qty: p.variance_qty,
                    counted_at: p.counted_at,
                });
            }
            events::HU_SHIPPED => {
                let p: HuShippedPayload = serde_json::from_value(env.payload.clone())?;
                if let Some(hu) = self.handling_units.get(&p.lpn)
                    && hu.company != env.company
                {
                    return Err(WmsError::Validation(format!(
                        "cross-tenant ship rejected for handling unit '{}' (owned by '{}', event by '{}')",
                        p.lpn, hu.company, env.company
                    )));
                }
                let mut affected_waves: Vec<String> = Vec::new();
                if let Some(hu) = self.handling_units.get_mut(&p.lpn) {
                    hu.mark_shipped(p.carrier, p.tracking_no, p.shipped_at)?;
                    for item in &hu.items {
                        let pool_key = (
                            item.part_id.clone(),
                            item.bucket.clone(),
                            item.lot_id.clone(),
                        );
                        let canon_unit = *self
                            .pool_units
                            .entry(pool_key.clone())
                            .or_insert(item.unit);
                        let norm_qty = normalize_unit_qty(item.qty, item.unit, canon_unit)?;
                        *self.shipped_totals.entry(pool_key).or_insert(Decimal::ZERO) += norm_qty;
                    }
                    affected_waves.extend(hu.wave_ids.iter().cloned());
                }
                self.manifests.insert(p.manifest.manifest_id.clone(), p.manifest);

                for wid in affected_waves {
                    let all_shipped = self.waves.get(&wid).is_some_and(|w| {
                        w.status == WaveStatus::Packed
                            && !w.handling_units.is_empty()
                            && w.handling_units.iter().all(|lpn| {
                                self.handling_units
                                    .get(lpn)
                                    .is_some_and(|h| h.status == HandlingUnitStatus::Shipped)
                            })
                    });
                    if all_shipped && let Some(wave) = self.waves.get_mut(&wid) {
                        wave.status = WaveStatus::Shipped;
                        wave.shipped_at = Some(p.shipped_at);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Resolves a bin by exact barcode string OR parsed `BOMCAD:BIN:...` payload.
    pub fn resolve_bin_barcode(&self, barcode: &str) -> Option<&BinLocation> {
        let trimmed = barcode.trim();
        if let Some(id) = self.barcode_index.get(trimmed) {
            return self.bins.get(id);
        }
        if let Ok(BarcodePayload::Bin { plant, bin_id, .. }) = parse_barcode(trimmed)
            && plant.as_ref().is_none_or(|p| p == &self.plant)
        {
            return self.bins.get(&bin_id);
        }
        None
    }

    /// Resolves a handling unit by bare LPN (`HU-0001`), `LPN:HU-0001`, or GS1 SSCC-18.
    pub fn resolve_handling_unit(&self, lpn_or_barcode: &str) -> Option<&HandlingUnit> {
        let trimmed = lpn_or_barcode.trim();
        if let Some(hu) = self.handling_units.get(trimmed) {
            return Some(hu);
        }
        if let Some(bare) = trimmed.strip_prefix("LPN:") {
            if let Some(hu) = self.handling_units.get(bare.trim()) {
                return Some(hu);
            }
            return self
                .handling_units
                .values()
                .find(|h| h.sscc18.as_str() == bare.trim());
        }
        let sscc_body = trimmed.strip_prefix("(00)").unwrap_or(trimmed);
        self.handling_units
            .values()
            .find(|h| h.sscc18.as_str() == sscc_body)
    }

    /// Computes live weight/volume/quantity utilization for a single bin.
    pub fn bin_occupancy(&self, bin_id: &BinId) -> Option<BinOccupancy> {
        let bin = self.bins.get(bin_id)?;
        let bin_slots: Vec<&BinStockSlot> = self
            .slots
            .values()
            .filter(|s| &s.key.bin_id == bin_id && s.qty > Decimal::ZERO)
            .collect();
        Some(BinOccupancy::compute(bin, &bin_slots))
    }

    /// Runs [`suggest_putaway_bin`] directly against the live projected bins and occupancy.
    pub fn suggest_putaway(
        &self,
        request: &PutawayRequest,
        policy: &PutawayPolicy,
    ) -> WmsResult<PutawaySuggestion> {
        let bins: Vec<BinLocation> = self.bins.values().cloned().collect();
        let slots: Vec<BinStockSlot> = self.slots.values().cloned().collect();
        suggest_putaway_bin(&bins, &slots, request, policy)
    }

    /// Returns exact on-hand quantity for a specific `(bin_id, part_id, bucket, lot_id)` slot.
    pub fn bin_qty(
        &self,
        bin_id: &BinId,
        part_id: &PartId,
        bucket: &StockBucket,
        lot_id: Option<&LotId>,
    ) -> Decimal {
        let key = BinSlotKey::new(
            bin_id.clone(),
            part_id.clone(),
            bucket.clone(),
            lot_id.cloned(),
        );
        self.slots
            .get(&key)
            .map(|s| s.qty)
            .unwrap_or(Decimal::ZERO)
    }

    /// Returns total in-bin on-hand quantity across all bins in this plant for `(part_id, bucket, lot_id)`.
    pub fn total_in_bin_qty(
        &self,
        part_id: &PartId,
        bucket: &StockBucket,
        lot_id: Option<&LotId>,
    ) -> Decimal {
        self.slots
            .values()
            .filter(|s| {
                &s.key.part_id == part_id
                    && &s.key.bucket == bucket
                    && s.key.lot_id.as_ref() == lot_id
            })
            .fold(Decimal::ZERO, |acc, s| acc + s.qty)
    }

    /// Builds a consolidated multi-carton [`ShipmentManifest`] across all handling units of `wave_id`.
    pub fn wave_shipment_manifest(
        &self,
        wave_id: &str,
        manifest_id: impl Into<String>,
        carrier: impl Into<String>,
        generated_at: DateTime<Utc>,
    ) -> WmsResult<ShipmentManifest> {
        let wave = self
            .waves
            .get(wave_id)
            .ok_or_else(|| WmsError::NotFound(format!("wave '{wave_id}' not found")))?;
        let hus: Vec<&HandlingUnit> = wave
            .handling_units
            .iter()
            .filter_map(|lpn| self.handling_units.get(lpn))
            .collect();
        build_shipment_manifest(
            manifest_id,
            wave.company.clone(),
            self.plant.clone(),
            carrier,
            &hus,
            generated_at,
        )
    }

    /// Proves 100% exact bin-level stock conservation across putaway, cycle-count variances,
    /// in-bin balances, picked staging, packed handling units, and shipped cartons.
    pub fn verify_conservation(&self) -> BinConservationReport {
        let mut all_keys: BTreeSet<StockPoolKey> = BTreeSet::new();
        for k in self.putaway_totals.keys() {
            all_keys.insert(k.clone());
        }
        for k in self.cycle_count_variances.keys() {
            all_keys.insert(k.clone());
        }
        for k in self.picked_staging.keys() {
            all_keys.insert(k.clone());
        }
        for k in self.shipped_totals.keys() {
            all_keys.insert(k.clone());
        }
        for s in self.slots.values() {
            all_keys.insert((
                s.key.part_id.clone(),
                s.key.bucket.clone(),
                s.key.lot_id.clone(),
            ));
        }
        for hu in self.handling_units.values() {
            for item in &hu.items {
                all_keys.insert((
                    item.part_id.clone(),
                    item.bucket.clone(),
                    item.lot_id.clone(),
                ));
            }
        }

        let mut in_bin_map: BTreeMap<StockPoolKey, Decimal> = BTreeMap::new();
        let mut negative_bin_slots = 0usize;
        let mut over_reserved_slots = 0usize;
        let mut unit_mismatches = 0usize;
        for slot in self.slots.values() {
            if slot.qty < Decimal::ZERO {
                negative_bin_slots += 1;
            }
            if slot.reserved_qty > slot.qty || slot.reserved_qty < Decimal::ZERO {
                over_reserved_slots += 1;
            }
            let k = (
                slot.key.part_id.clone(),
                slot.key.bucket.clone(),
                slot.key.lot_id.clone(),
            );
            let canon = self.pool_units.get(&k).copied().unwrap_or(slot.unit);
            match normalize_unit_qty(slot.qty, slot.unit, canon) {
                Ok(norm) => {
                    *in_bin_map.entry(k).or_insert(Decimal::ZERO) += norm;
                }
                Err(_) => {
                    unit_mismatches += 1;
                }
            }
        }

        let mut packed_hu_map: BTreeMap<StockPoolKey, Decimal> = BTreeMap::new();
        for hu in self.handling_units.values() {
            if hu.status != HandlingUnitStatus::Shipped {
                for item in &hu.items {
                    let k = (
                        item.part_id.clone(),
                        item.bucket.clone(),
                        item.lot_id.clone(),
                    );
                    let canon = self.pool_units.get(&k).copied().unwrap_or(item.unit);
                    match normalize_unit_qty(item.qty, item.unit, canon) {
                        Ok(norm) => {
                            *packed_hu_map.entry(k).or_insert(Decimal::ZERO) += norm;
                        }
                        Err(_) => {
                            unit_mismatches += 1;
                        }
                    }
                }
            }
        }

        let mut capacity_violations = 0usize;
        for bin in self.bins.values() {
            if let Some(occ) = self.bin_occupancy(&bin.bin_id)
                && (occ.used_weight_kg > bin.max_weight_kg
                    || occ.used_volume_m3 > bin.max_volume_m3)
            {
                capacity_violations += 1;
            }
        }

        let mut lines = Vec::with_capacity(all_keys.len());
        let mut total_discrepancy = Decimal::ZERO;

        for key in all_keys {
            let total_putaway = self
                .putaway_totals
                .get(&key)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let net_cycle_count_variance = self
                .cycle_count_variances
                .get(&key)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let expected_accounted_qty = total_putaway + net_cycle_count_variance;

            let in_bin_qty = in_bin_map.get(&key).copied().unwrap_or(Decimal::ZERO);
            let mut picked_staging_qty = Decimal::ZERO;
            if let Some(entries) = self.picked_staging.get(&key) {
                for e in entries {
                    let canon = self.pool_units.get(&key).copied().unwrap_or(e.unit);
                    match normalize_unit_qty(e.qty, e.unit, canon) {
                        Ok(norm) => picked_staging_qty += norm,
                        Err(_) => unit_mismatches += 1,
                    }
                }
            }
            let packed_hu_qty = packed_hu_map.get(&key).copied().unwrap_or(Decimal::ZERO);
            let shipped_qty = self
                .shipped_totals
                .get(&key)
                .copied()
                .unwrap_or(Decimal::ZERO);

            let actual_accounted_qty =
                in_bin_qty + picked_staging_qty + packed_hu_qty + shipped_qty;
            let discrepancy = actual_accounted_qty - expected_accounted_qty;
            total_discrepancy += discrepancy.abs();

            lines.push(StockConservationLine {
                part_id: key.0,
                bucket: key.1,
                lot_id: key.2,
                total_putaway,
                net_cycle_count_variance,
                expected_accounted_qty,
                in_bin_qty,
                picked_staging_qty,
                packed_hu_qty,
                shipped_qty,
                actual_accounted_qty,
                discrepancy,
            });
        }

        let is_conserved = total_discrepancy.is_zero()
            && negative_bin_slots == 0
            && over_reserved_slots == 0
            && capacity_violations == 0
            && unit_mismatches == 0;

        BinConservationReport {
            plant: self.plant.clone(),
            lines,
            total_discrepancy,
            negative_bin_slots,
            over_reserved_slots,
            capacity_violations,
            unit_mismatches,
            is_conserved,
        }
    }

    /// Reconciles active on-premise WMS stock (`in_bin + picked_staging + unshipped_hu`)
    /// against the financial [`StockLedger`] on-hand balances for `self.plant`.
    pub fn reconcile_with_ledger(&self, ledger: &StockLedger) -> LedgerBinReconciliation {
        let mut ledger_on_hand: BTreeMap<StockPoolKey, Decimal> = BTreeMap::new();
        let mut ledger_units: BTreeMap<StockPoolKey, Unit> = BTreeMap::new();
        let mut unit_mismatches: BTreeMap<StockPoolKey, String> = BTreeMap::new();
        let mut incompatible_raw_qty: BTreeMap<StockPoolKey, Decimal> = BTreeMap::new();

        for pos in ledger.positions() {
            if pos.key.plant == self.plant
                && !matches!(
                    pos.key.bucket,
                    StockBucket::AtSubcontractor { .. }
                        | StockBucket::VendorConsignmentKStock { .. }
                )
            {
                let k = (
                    pos.key.part_id.clone(),
                    pos.key.bucket.clone(),
                    pos.key.lot_id.clone(),
                );
                let target_unit = *ledger_units.entry(k.clone()).or_insert(pos.base_unit);
                if !pos.on_hand.is_zero() {
                    match normalize_unit_qty(pos.on_hand, pos.base_unit, target_unit) {
                        Ok(norm) => {
                            *ledger_on_hand.entry(k).or_insert(Decimal::ZERO) += norm;
                        }
                        Err(e) => {
                            unit_mismatches.entry(k.clone()).or_insert_with(|| {
                                format!(
                                    "ledger unit '{}' incompatible with base unit '{}': {e}",
                                    pos.base_unit, target_unit
                                )
                            });
                            *incompatible_raw_qty.entry(k).or_insert(Decimal::ZERO) -= pos.on_hand;
                        }
                    }
                }
            }
        }

        let mut wms_on_hand: BTreeMap<StockPoolKey, Decimal> = BTreeMap::new();
        let mut record_wms = |k: StockPoolKey, qty: Decimal, unit: Unit| {
            if qty.is_zero() {
                return;
            }
            let target_unit = ledger_units
                .get(&k)
                .or_else(|| self.pool_units.get(&k))
                .copied()
                .unwrap_or(unit);
            match normalize_unit_qty(qty, unit, target_unit) {
                Ok(norm) => {
                    *wms_on_hand.entry(k).or_insert(Decimal::ZERO) += norm;
                }
                Err(e) => {
                    unit_mismatches.entry(k.clone()).or_insert_with(|| {
                        format!(
                            "WMS unit '{unit}' incompatible with target unit '{target_unit}': {e}"
                        )
                    });
                    *incompatible_raw_qty.entry(k).or_insert(Decimal::ZERO) += qty;
                }
            }
        };

        for slot in self.slots.values() {
            let k = (
                slot.key.part_id.clone(),
                slot.key.bucket.clone(),
                slot.key.lot_id.clone(),
            );
            record_wms(k, slot.qty, slot.unit);
        }
        for (k, entries) in &self.picked_staging {
            for e in entries {
                record_wms(k.clone(), e.qty, e.unit);
            }
        }
        for hu in self.handling_units.values() {
            if hu.status != HandlingUnitStatus::Shipped {
                for item in &hu.items {
                    let k = (
                        item.part_id.clone(),
                        item.bucket.clone(),
                        item.lot_id.clone(),
                    );
                    record_wms(k, item.qty, item.unit);
                }
            }
        }

        let mut all_keys: BTreeSet<StockPoolKey> = BTreeSet::new();
        all_keys.extend(wms_on_hand.keys().cloned());
        all_keys.extend(ledger_on_hand.keys().cloned());
        all_keys.extend(unit_mismatches.keys().cloned());

        let mut discrepancies = BTreeMap::new();
        for k in all_keys {
            let w = wms_on_hand.get(&k).copied().unwrap_or(Decimal::ZERO);
            let l = ledger_on_hand.get(&k).copied().unwrap_or(Decimal::ZERO);
            let diff = w - l;
            if !diff.is_zero() {
                discrepancies.insert(k, diff);
            } else if let Some(&raw_incompat) = incompatible_raw_qty.get(&k)
                && !raw_incompat.is_zero()
            {
                discrepancies.insert(k, raw_incompat);
            }
        }

        let is_reconciled = discrepancies.is_empty() && unit_mismatches.is_empty();
        LedgerBinReconciliation {
            plant: self.plant.clone(),
            is_reconciled,
            discrepancies,
            unit_mismatches,
        }
    }
}

fn validate_zone_bucket_isolation(bin: &BinLocation, bucket: &StockBucket) -> WmsResult<()> {
    match bucket {
        StockBucket::InTransit
        | StockBucket::AtSubcontractor { .. }
        | StockBucket::VendorConsignmentKStock { .. } => Err(WmsError::Validation(format!(
            "cannot store {:?} stock in a physical bin",
            bucket
        ))),
        StockBucket::ProjectQStock(_) if bin.zone != WarehouseZone::ProjectQZone => {
            Err(WmsError::Validation(format!(
                "Project Q-stock must be stored in ProjectQZone, bin '{}' is {}",
                bin.bin_id, bin.zone
            )))
        }
        StockBucket::Quarantine | StockBucket::Blocked | StockBucket::CustomerReturns
            if bin.zone != WarehouseZone::QuarantineZone =>
        {
            Err(WmsError::Validation(format!(
                "Quarantine/Blocked/CustomerReturns stock must be stored in QuarantineZone, bin '{}' is {}",
                bin.bin_id, bin.zone
            )))
        }
        StockBucket::Unrestricted | StockBucket::SalesOrderEStock { .. }
            if matches!(
                bin.zone,
                WarehouseZone::ProjectQZone | WarehouseZone::QuarantineZone
            ) =>
        {
            Err(WmsError::Validation(format!(
                "{:?} stock cannot be placed into isolated zone {}",
                bucket, bin.zone
            )))
        }
        _ => Ok(()),
    }
}

fn normalize_unit_qty(qty: Decimal, from: Unit, target: Unit) -> WmsResult<Decimal> {
    if from == target {
        Ok(qty)
    } else {
        Ok(Qty::new(qty, from).convert_to(target)?.value)
    }
}
