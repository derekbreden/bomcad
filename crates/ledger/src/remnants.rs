//! Discrete Bar-Stock Remnants, Saw Kerf Accounting, Dimensional Bar/Lb/Inch Conversions,
//! and MTR Heat-Number / DFARS Melt-Country Traceability.
//!
//! Solves discrete bar-stock shop-floor tracking:
//! - Receiving 12-ft bars (`144 in`) at exact 6-decimal-place `unit_cost_per_in`
//!   (e.g. `$192.00 / 144 in = $1.333333/in`) with attached MTR PDF & heat number
//! - Cutting blanks with explicit per-cut saw kerf (`part_length + saw_kerf`), decrementing
//!   the exact remnant bar length and posting balanced WIP absorption (`Dr 1310 / Cr 1300`)
//! - Auto-scrapping unusable stubs when `remaining_length_in < min_usable_length_in` with
//!   balanced scrap variance (`Dr 5120 / Cr 1300`)
//! - Exact Bar ↔ Inch ↔ Pound (`lb`) conversions via geometric cross-section area × alloy density.

use std::collections::BTreeMap;
use std::fmt;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};

use bomcad_erp_core::{
    Actor, Authorizer, CompanyCode, CostCenter, Currency, ErpError, ErpResult, EventEnvelope,
    EventFilter, EventId, EventStore, FiscalPeriod, JournalEntry, JournalLine, LotId, Money,
    PartId, Permission, PlantId, WbsId, accounts,
};

/// Standard commercial metal bar length: 12 ft = 144 inches.
pub const STANDARD_BAR_LENGTH_IN: Decimal = Decimal::from_parts(144, 0, 0, false, 0);

/// High-precision decimal π (28 significant digits) for round/tube cross-section areas.
const PI_DEC: Decimal = Decimal::from_parts(1532892064, 1703363010, 170251754, false, 27);

/// High-precision `sqrt(3) / 2` (`0.8660254037844386467637231708`) for regular hex bar area.
const HEX_AREA_FACTOR: Decimal =
    Decimal::from_parts(3804258148, 3926780795, 46950469, false, 28);

/// Lifecycle status of a tracked bar-stock remnant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemnantStatus {
    Available,
    Consumed,
    ScrappedStub,
}

impl fmt::Display for RemnantStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Available => f.write_str("available"),
            Self::Consumed => f.write_str("consumed"),
            Self::ScrappedStub => f.write_str("scrapped_stub"),
        }
    }
}

/// Geometric cross-section of bar/tube/plate stock in inches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum CrossSection {
    Round {
        #[serde(with = "rust_decimal::serde::str")]
        diameter_in: Decimal,
    },
    Square {
        #[serde(with = "rust_decimal::serde::str")]
        side_in: Decimal,
    },
    Rectangle {
        #[serde(with = "rust_decimal::serde::str")]
        width_in: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        thickness_in: Decimal,
    },
    Hex {
        #[serde(with = "rust_decimal::serde::str")]
        across_flats_in: Decimal,
    },
    Tube {
        #[serde(with = "rust_decimal::serde::str")]
        od_in: Decimal,
        #[serde(with = "rust_decimal::serde::str")]
        wall_in: Decimal,
    },
    CustomArea {
        #[serde(with = "rust_decimal::serde::str")]
        area_sq_in: Decimal,
    },
}

impl CrossSection {
    /// Computes exact cross-sectional area in square inches (`in^2`).
    pub fn area_sq_in(&self) -> ErpResult<Decimal> {
        let pi = Decimal::from_str_exact("3.141592653589793238462643383")
            .unwrap_or(PI_DEC);
        let hex_k = Decimal::from_str_exact("0.866025403784438646763723171")
            .unwrap_or(HEX_AREA_FACTOR);
        match self {
            Self::Round { diameter_in } => {
                if *diameter_in <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "round bar diameter_in must be positive, got {diameter_in}"
                    )));
                }
                let r = *diameter_in / Decimal::from(2);
                let r2 = r.checked_mul(r).ok_or_else(|| {
                    ErpError::Validation("round bar area overflow".into())
                })?;
                r2.checked_mul(pi)
                    .ok_or_else(|| ErpError::Validation("round bar pi multiplication overflow".into()))
            }
            Self::Square { side_in } => {
                if *side_in <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "square bar side_in must be positive, got {side_in}"
                    )));
                }
                side_in
                    .checked_mul(*side_in)
                    .ok_or_else(|| ErpError::Validation("square bar area overflow".into()))
            }
            Self::Rectangle {
                width_in,
                thickness_in,
            } => {
                if *width_in <= Decimal::ZERO || *thickness_in <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "rectangle dimensions must be positive, got {width_in} x {thickness_in}"
                    )));
                }
                width_in
                    .checked_mul(*thickness_in)
                    .ok_or_else(|| ErpError::Validation("rectangle bar area overflow".into()))
            }
            Self::Hex { across_flats_in } => {
                if *across_flats_in <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "hex bar across_flats_in must be positive, got {across_flats_in}"
                    )));
                }
                let f2 = across_flats_in
                    .checked_mul(*across_flats_in)
                    .ok_or_else(|| ErpError::Validation("hex bar area overflow".into()))?;
                f2.checked_mul(hex_k)
                    .ok_or_else(|| ErpError::Validation("hex bar area factor overflow".into()))
            }
            Self::Tube { od_in, wall_in } => {
                if *od_in <= Decimal::ZERO || *wall_in <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "tube od_in and wall_in must be positive, got od={od_in}, wall={wall_in}"
                    )));
                }
                let two_wall = *wall_in * Decimal::from(2);
                if two_wall >= *od_in {
                    return Err(ErpError::Validation(format!(
                        "tube 2*wall ({two_wall}) must be less than od_in ({od_in})"
                    )));
                }
                let r_out = *od_in / Decimal::from(2);
                let r_in = r_out - *wall_in;
                let diff = r_out * r_out - r_in * r_in;
                diff.checked_mul(pi)
                    .ok_or_else(|| ErpError::Validation("tube area overflow".into()))
            }
            Self::CustomArea { area_sq_in } => {
                if *area_sq_in <= Decimal::ZERO {
                    return Err(ErpError::Validation(format!(
                        "custom cross-section area_sq_in must be positive, got {area_sq_in}"
                    )));
                }
                Ok(*area_sq_in)
            }
        }
    }
}

impl fmt::Display for CrossSection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Round { diameter_in } => write!(f, "{diameter_in}\" dia round"),
            Self::Square { side_in } => write!(f, "{side_in}\" sq"),
            Self::Rectangle {
                width_in,
                thickness_in,
            } => write!(f, "{width_in}\" x {thickness_in}\" flat"),
            Self::Hex { across_flats_in } => write!(f, "{across_flats_in}\" hex"),
            Self::Tube { od_in, wall_in } => write!(f, "{od_in}\" OD x {wall_in}\" wall tube"),
            Self::CustomArea { area_sq_in } => write!(f, "{area_sq_in} in^2"),
        }
    }
}

/// Returns standard engineering alloy density in `lb / in^3` for common CNC shop alloys.
pub fn alloy_density_lb_per_in3(alloy: &str) -> Option<Decimal> {
    let norm = alloy.trim().to_ascii_uppercase();
    if norm.contains("6061") || norm.contains("6063") {
        Some(Decimal::new(975, 4)) // 0.0975 lb/in^3
    } else if norm.contains("7075") || norm.contains("2024") {
        Some(Decimal::new(1015, 4)) // 0.1015 lb/in^3
    } else if norm.contains("304") || norm.contains("316") || norm.contains("303") {
        Some(Decimal::new(289, 3)) // 0.289 lb/in^3
    } else if norm.contains("17-4") || norm.contains("17-4PH") {
        Some(Decimal::new(282, 3)) // 0.282 lb/in^3
    } else if norm.contains("1018")
        || norm.contains("4140")
        || norm.contains("4340")
        || norm.contains("A36")
        || norm.contains("12L14")
        || norm.contains("CARBON")
    {
        Some(Decimal::new(284, 3)) // 0.284 lb/in^3
    } else if norm.contains("C360") || norm.contains("36000") || norm.contains("BRASS") {
        Some(Decimal::new(307, 3)) // 0.307 lb/in^3
    } else if norm.contains("TI-6AL-4V") || norm.contains("TI64") || norm.contains("TITANIUM") {
        Some(Decimal::new(160, 3)) // 0.160 lb/in^3
    } else if norm.contains("DELRIN") || norm.contains("ACETAL") || norm.contains("POM") {
        Some(Decimal::new(51, 3)) // 0.051 lb/in^3
    } else {
        None
    }
}

/// Checks whether an ISO-3166 alpha-2 melt country code is DFARS 252.225-7009 compliant
/// (United States or qualifying NATO/defense treaty country).
pub fn is_dfars_qualifying_country(iso2: &str) -> bool {
    matches!(
        iso2.trim().to_ascii_uppercase().as_str(),
        "US" | "AU"
            | "AT"
            | "BE"
            | "CA"
            | "CZ"
            | "DK"
            | "EG"
            | "EE"
            | "FI"
            | "FR"
            | "DE"
            | "GR"
            | "IL"
            | "IT"
            | "JP"
            | "LV"
            | "LT"
            | "LU"
            | "NL"
            | "NO"
            | "PL"
            | "PT"
            | "SI"
            | "ES"
            | "SE"
            | "CH"
            | "TR"
            | "GB"
            | "UK"
    )
}

/// Dimensional conversion helpers between Bars, Inches, and Pounds (`lb`) for CNC bar stock.
pub struct BarStockConverter;

impl BarStockConverter {
    /// Converts bars to inches using `bar_length_in` (standard commercial bar = `144 in`).
    pub fn bars_to_inches(bars: Decimal, bar_length_in: Decimal) -> ErpResult<Decimal> {
        if bars < Decimal::ZERO || bar_length_in <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "invalid bar-to-inch conversion: bars={bars}, bar_length_in={bar_length_in}"
            )));
        }
        bars.checked_mul(bar_length_in)
            .map(|v| v.normalize())
            .ok_or_else(|| ErpError::Validation("bar-to-inch conversion overflow".into()))
    }

    /// Converts standard 12-ft bars (`1 bar = 144 in`) to inches.
    pub fn standard_bars_to_inches(bars: Decimal) -> ErpResult<Decimal> {
        Self::bars_to_inches(bars, STANDARD_BAR_LENGTH_IN)
    }

    /// Converts inches to fractional bars using `bar_length_in`.
    pub fn inches_to_bars(inches: Decimal, bar_length_in: Decimal) -> ErpResult<Decimal> {
        if inches < Decimal::ZERO || bar_length_in <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "invalid inch-to-bar conversion: inches={inches}, bar_length_in={bar_length_in}"
            )));
        }
        inches
            .checked_div(bar_length_in)
            .map(|v| {
                v.round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
                    .normalize()
            })
            .ok_or_else(|| ErpError::Validation("inch-to-bar conversion overflow".into()))
    }

    /// Converts length in inches to weight in pounds (`lb = length_in * area_sq_in * density_lb_per_in3`).
    pub fn inches_to_lb(
        length_in: Decimal,
        cross_section: &CrossSection,
        density_lb_per_in3: Decimal,
    ) -> ErpResult<Decimal> {
        if length_in < Decimal::ZERO || density_lb_per_in3 <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "invalid length-to-weight conversion: length_in={length_in}, density={density_lb_per_in3}"
            )));
        }
        let area = cross_section.area_sq_in()?;
        let vol = length_in
            .checked_mul(area)
            .ok_or_else(|| ErpError::Validation("bar volume overflow".into()))?;
        let lb = vol
            .checked_mul(density_lb_per_in3)
            .ok_or_else(|| ErpError::Validation("bar weight overflow".into()))?;
        Ok(lb
            .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
            .normalize())
    }

    /// Converts weight in pounds to length in inches (`length_in = weight_lb / (area_sq_in * density_lb_per_in3)`).
    pub fn lb_to_inches(
        weight_lb: Decimal,
        cross_section: &CrossSection,
        density_lb_per_in3: Decimal,
    ) -> ErpResult<Decimal> {
        if weight_lb < Decimal::ZERO || density_lb_per_in3 <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "invalid weight-to-length conversion: weight_lb={weight_lb}, density={density_lb_per_in3}"
            )));
        }
        let area = cross_section.area_sq_in()?;
        let lb_per_in = area
            .checked_mul(density_lb_per_in3)
            .ok_or_else(|| ErpError::Validation("lb-per-inch overflow".into()))?;
        if lb_per_in <= Decimal::ZERO {
            return Err(ErpError::Validation(
                "cross-section weight per inch must be positive".into(),
            ));
        }
        let len = weight_lb
            .checked_div(lb_per_in)
            .ok_or_else(|| ErpError::Validation("weight-to-length division overflow".into()))?;
        Ok(len
            .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
            .normalize())
    }

    /// Computes exact 6-decimal-place cost per inch from a bar price and bar length
    /// (e.g. `$192.00 / 144 in = $1.333333/in`).
    pub fn cost_per_in_from_bar_price(
        bar_price: Decimal,
        bar_length_in: Decimal,
    ) -> ErpResult<Decimal> {
        if bar_price < Decimal::ZERO || bar_length_in <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "invalid bar price conversion: bar_price={bar_price}, bar_length_in={bar_length_in}"
            )));
        }
        let raw = bar_price
            .checked_div(bar_length_in)
            .ok_or_else(|| ErpError::Validation("cost_per_in division overflow".into()))?;
        Ok(raw
            .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
            .normalize())
    }

    /// Computes exact 6-decimal-place cost per inch from a per-pound material price.
    pub fn cost_per_in_from_lb_price(
        price_per_lb: Decimal,
        cross_section: &CrossSection,
        density_lb_per_in3: Decimal,
    ) -> ErpResult<Decimal> {
        if price_per_lb < Decimal::ZERO || density_lb_per_in3 <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "invalid lb price conversion: price_per_lb={price_per_lb}, density={density_lb_per_in3}"
            )));
        }
        let lb_per_in = Self::inches_to_lb(Decimal::ONE, cross_section, density_lb_per_in3)?;
        let raw = price_per_lb
            .checked_mul(lb_per_in)
            .ok_or_else(|| ErpError::Validation("cost_per_in multiplication overflow".into()))?;
        Ok(raw
            .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven)
            .normalize())
    }
}

/// Audit record of one blank-cutting operation taken from a [`BarRemnantRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemnantCutRecord {
    pub event_id: EventId,
    pub posting_date: NaiveDate,
    pub order_id: String,
    pub blank_count: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub blank_length_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub saw_kerf_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_consumed_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cut_value: Decimal,
    pub currency: Currency,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    pub reference: String,
}

/// Complete tracked bar-stock remnant with exact 6-dp cost/in, saw kerf, heat cert, and MTR metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BarRemnantRecord {
    pub remnant_id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub part_id: PartId,
    pub alloy: String,
    pub cross_section: CrossSection,
    #[serde(with = "rust_decimal::serde::str")]
    pub original_length_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_length_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub min_usable_length_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub saw_kerf_in: Decimal,
    /// Exact 6-decimal-place unit cost per inch (e.g. `$1.333333/in` for `$192.00 / 144 in`).
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost_per_in: Decimal,
    pub currency: Currency,
    #[serde(with = "rust_decimal::serde::str")]
    pub original_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_value: Decimal,
    pub heat_number: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dfars_melt_country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtr_attachment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    pub rack_location: String,
    pub status: RemnantStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cut_history: Vec<RemnantCutRecord>,
}

impl BarRemnantRecord {
    /// Returns `true` if `dfars_melt_country` is present and qualifies under DFARS 252.225-7009.
    pub fn is_dfars_compliant(&self) -> bool {
        self.dfars_melt_country
            .as_deref()
            .is_some_and(is_dfars_qualifying_country)
    }

    /// Computes how many whole blanks of `blank_length_in + kerf` fit in `remaining_length_in`.
    pub fn usable_blanks_capacity(
        &self,
        blank_length_in: Decimal,
        saw_kerf_override: Option<Decimal>,
    ) -> u32 {
        if self.status != RemnantStatus::Available || blank_length_in <= Decimal::ZERO {
            return 0;
        }
        let kerf = saw_kerf_override.unwrap_or(self.saw_kerf_in).max(Decimal::ZERO);
        let pitch = blank_length_in + kerf;
        if pitch <= Decimal::ZERO || self.remaining_length_in < pitch {
            return 0;
        }
        let raw = (self.remaining_length_in / pitch).floor();
        raw.to_string().parse::<u32>().unwrap_or(0)
    }

    /// Computes current physical weight in pounds using `density_lb_per_in3` (or inferred alloy density).
    pub fn remaining_weight_lb(&self, density_override: Option<Decimal>) -> ErpResult<Decimal> {
        let density = density_override
            .or_else(|| alloy_density_lb_per_in3(&self.alloy))
            .ok_or_else(|| {
                ErpError::Validation(format!(
                    "unknown alloy density for '{}'; supply explicit density_lb_per_in3",
                    self.alloy
                ))
            })?;
        BarStockConverter::inches_to_lb(self.remaining_length_in, &self.cross_section, density)
    }
}

/// Payload for `stock.remnant_received`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemnantReceivedPayload {
    pub remnant: BarRemnantRecord,
    pub posting_date: NaiveDate,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_event_id: Option<EventId>,
}

/// Payload for `stock.remnant_cut`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemnantCutPayload {
    pub remnant_id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub part_id: PartId,
    pub posting_date: NaiveDate,
    pub order_id: String,
    pub blank_count: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub blank_length_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub saw_kerf_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub total_consumed_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_length_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub cut_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub remaining_value: Decimal,
    pub currency: Currency,
    pub new_status: RemnantStatus,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_event_id: Option<EventId>,
}

/// Payload for `stock.remnant_scrapped`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemnantScrappedPayload {
    pub remnant_id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub part_id: PartId,
    pub posting_date: NaiveDate,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrapped_length_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub scrapped_value: Decimal,
    pub currency: Currency,
    pub auto_stub_scrap: bool,
    pub reason: String,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<CostCenter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_event_id: Option<EventId>,
}

/// Payload for `stock.remnant_returned` (returning an unused/drop bar-stock section from a
/// work order back to rack inventory, crediting WIP `1310` and debiting Raw Inventory `1300`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemnantReturnedPayload {
    pub remnant_id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub part_id: PartId,
    pub posting_date: NaiveDate,
    pub order_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub returned_length_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub credit_value: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub new_remaining_length_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub new_remaining_value: Decimal,
    pub currency: Currency,
    pub new_status: RemnantStatus,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_event_id: Option<EventId>,
    /// Populated when returning a freshly tagged bar-drop remnant ID rather than restoring an
    /// existing tracked bar remnant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_remnant: Option<BarRemnantRecord>,
}

/// Command to return an unused bar section or usable offcut from a work order back to rack
/// inventory (`stock.remnant_returned`), crediting `1310` WIP and debiting `1300` Raw Inventory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnRemnantRequest {
    pub company: CompanyCode,
    pub remnant_id: String,
    pub order_id: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub returned_length_in: Decimal,
    /// Optional explicit unit cost per inch; defaults to the existing remnant's `unit_cost_per_in`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "rust_decimal::serde::str_option"
    )]
    pub unit_cost_per_in_override: Option<Decimal>,
    pub posting_date: NaiveDate,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rack_location_override: Option<String>,
}

/// Result returned by [`RemnantService::return_remnant`].
#[derive(Debug, Clone)]
pub struct ReturnRemnantResult {
    pub remnant: BarRemnantRecord,
    pub returned_length_in: Decimal,
    pub credit_value: Money,
    pub return_event: EventEnvelope,
    pub journal_event: EventEnvelope,
    pub journal_entry: JournalEntry,
}

/// Command to receive a discrete bar/plate remnant with attached MTR & heat number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiveBarRequest {
    pub remnant_id: String,
    pub company: CompanyCode,
    pub plant: PlantId,
    pub part_id: PartId,
    pub alloy: String,
    pub cross_section: CrossSection,
    #[serde(with = "rust_decimal::serde::str")]
    pub original_length_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub min_usable_length_in: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub saw_kerf_in: Decimal,
    /// Exact 6-decimal-place cost per inch (e.g. `$1.333333/in`).
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_cost_per_in: Decimal,
    pub currency: Currency,
    pub heat_number: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dfars_melt_country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtr_attachment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    pub rack_location: String,
    pub posting_date: NaiveDate,
    pub reference: String,
}

/// Command to cut `blank_count` blanks from a tracked bar remnant, accounting for saw kerf
/// and automatically scrapping any unusable stub below `min_usable_length_in`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CutBlanksRequest {
    pub company: CompanyCode,
    pub remnant_id: String,
    pub order_id: String,
    pub blank_count: u32,
    #[serde(with = "rust_decimal::serde::str")]
    pub blank_length_in: Decimal,
    /// Optional per-operation saw kerf override; defaults to the remnant's `saw_kerf_in`.
    #[serde(default, skip_serializing_if = "Option::is_none", with = "rust_decimal::serde::str_option")]
    pub saw_kerf_override_in: Option<Decimal>,
    pub posting_date: NaiveDate,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs_id: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<CostCenter>,
}

/// Result returned by [`RemnantService::receive_bar`].
#[derive(Debug, Clone)]
pub struct ReceiveBarResult {
    pub remnant: BarRemnantRecord,
    pub event: EventEnvelope,
    pub journal_event: EventEnvelope,
    pub journal_entry: JournalEntry,
}

/// Result returned by [`RemnantService::cut_blanks`].
#[derive(Debug, Clone)]
pub struct CutBlanksResult {
    pub remnant: BarRemnantRecord,
    pub total_consumed_in: Decimal,
    pub cut_value: Money,
    pub cut_event: EventEnvelope,
    pub cut_journal_entry: JournalEntry,
    /// Populated when remaining length fell strictly below `min_usable_length_in`, triggering
    /// automatic `ScrappedStub` transition and balanced `Dr 5120 / Cr 1300` variance journal.
    pub auto_scrapped_stub: bool,
    pub scrap_event: Option<EventEnvelope>,
    pub scrap_journal_entry: Option<JournalEntry>,
    pub scrapped_stub_value: Option<Money>,
}

/// Result returned by [`RemnantService::scrap_remnant`].
#[derive(Debug, Clone)]
pub struct ScrapRemnantResult {
    pub remnant: BarRemnantRecord,
    pub scrapped_length_in: Decimal,
    pub scrapped_value: Money,
    pub scrap_event: EventEnvelope,
    pub journal_entry: JournalEntry,
}

/// Deterministic event-sourced projection of all bar-stock remnants (`stock.remnant_received`,
/// `stock.remnant_cut`, `stock.remnant_scrapped`, `stock.remnant_returned`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemnantLedger {
    remnants: BTreeMap<String, BarRemnantRecord>,
}

impl RemnantLedger {
    /// Deterministically replays `stock.remnant_received`, `stock.remnant_cut`,
    /// `stock.remnant_scrapped`, and `stock.remnant_returned` events into current
    /// [`BarRemnantRecord`] state.
    pub fn project(events: &[EventEnvelope]) -> ErpResult<Self> {
        let mut ordered: Vec<&EventEnvelope> = events
            .iter()
            .filter(|e| {
                matches!(
                    e.event_type.as_str(),
                    "stock.remnant_received"
                        | "stock.remnant_cut"
                        | "stock.remnant_scrapped"
                        | "stock.remnant_returned"
                )
            })
            .collect();
        ordered.sort_by(|a, b| {
            a.occurred_at
                .cmp(&b.occurred_at)
                .then_with(|| a.seq.unwrap_or(u64::MAX).cmp(&b.seq.unwrap_or(u64::MAX)))
                .then_with(|| a.id.cmp(&b.id))
        });

        let mut ledger = Self::default();
        for ev in ordered {
            ledger.apply_envelope(ev)?;
        }
        Ok(ledger)
    }

    /// Replays all remnant events for `company` from an [`EventStore`].
    pub fn project_from_store(store: &dyn EventStore, company: &CompanyCode) -> ErpResult<Self> {
        let events = store.query(&EventFilter {
            company: Some(company.clone()),
            aggregate_type: Some("remnant".to_string()),
            ..Default::default()
        })?;
        Self::project(&events)
    }

    pub(crate) fn apply_envelope(&mut self, ev: &EventEnvelope) -> ErpResult<()> {
        match ev.event_type.as_str() {
            "stock.remnant_received" => {
                let p: RemnantReceivedPayload = serde_json::from_value(ev.payload.clone())?;
                self.remnants
                    .insert(p.remnant.remnant_id.clone(), p.remnant);
            }
            "stock.remnant_cut" => {
                let p: RemnantCutPayload = serde_json::from_value(ev.payload.clone())?;
                if let Some(rec) = self.remnants.get_mut(&p.remnant_id) {
                    rec.remaining_length_in = p.remaining_length_in;
                    rec.remaining_value = p.remaining_value;
                    rec.status = p.new_status;
                    rec.cut_history.push(RemnantCutRecord {
                        event_id: ev.id,
                        posting_date: p.posting_date,
                        order_id: p.order_id,
                        blank_count: p.blank_count,
                        blank_length_in: p.blank_length_in,
                        saw_kerf_in: p.saw_kerf_in,
                        total_consumed_in: p.total_consumed_in,
                        cut_value: p.cut_value,
                        currency: p.currency,
                        wbs_id: p.wbs_id,
                        reference: p.reference,
                    });
                }
            }
            "stock.remnant_scrapped" => {
                let p: RemnantScrappedPayload = serde_json::from_value(ev.payload.clone())?;
                if let Some(rec) = self.remnants.get_mut(&p.remnant_id) {
                    rec.remaining_value = Decimal::ZERO;
                    rec.status = RemnantStatus::ScrappedStub;
                }
            }
            "stock.remnant_returned" => {
                let p: RemnantReturnedPayload = serde_json::from_value(ev.payload.clone())?;
                if let Some(rec) = self.remnants.get_mut(&p.remnant_id) {
                    rec.remaining_length_in = p.new_remaining_length_in;
                    rec.remaining_value = p.new_remaining_value;
                    rec.status = p.new_status;
                    if let Some(created) = p.created_remnant {
                        rec.rack_location = created.rack_location;
                    }
                } else if let Some(created) = p.created_remnant {
                    self.remnants.insert(p.remnant_id, created);
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn get(&self, remnant_id: &str) -> Option<&BarRemnantRecord> {
        self.remnants.get(remnant_id)
    }

    pub fn all(&self) -> impl Iterator<Item = &BarRemnantRecord> {
        self.remnants.values()
    }

    /// Returns all `Available` remnants for `part_id`, ordered shortest-usable-first for nesting.
    pub fn available_for_part(&self, part_id: &PartId) -> Vec<&BarRemnantRecord> {
        let mut out: Vec<&BarRemnantRecord> = self
            .remnants
            .values()
            .filter(|r| &r.part_id == part_id && r.status == RemnantStatus::Available)
            .collect();
        out.sort_by(|a, b| {
            a.remaining_length_in
                .cmp(&b.remaining_length_in)
                .then_with(|| a.remnant_id.cmp(&b.remnant_id))
        });
        out
    }

    /// Finds the shortest `Available` remnant of `part_id` long enough to satisfy `required_length_in`.
    pub fn best_fit_remnant(
        &self,
        part_id: &PartId,
        required_length_in: Decimal,
    ) -> Option<&BarRemnantRecord> {
        self.available_for_part(part_id)
            .into_iter()
            .find(|r| r.remaining_length_in >= required_length_in)
    }

    /// Returns all remnants sharing a specific mill heat number (for MTR / aerospace / DFARS recall).
    pub fn by_heat_number(&self, heat_number: &str) -> Vec<&BarRemnantRecord> {
        self.remnants
            .values()
            .filter(|r| r.heat_number == heat_number)
            .collect()
    }

    /// Returns all remnant cuts issued to a specific work order (heat-cert & MTR genealogy).
    pub fn cuts_for_order(&self, order_id: &str) -> Vec<(&BarRemnantRecord, &RemnantCutRecord)> {
        let mut out = Vec::new();
        for rec in self.remnants.values() {
            for cut in &rec.cut_history {
                if cut.order_id == order_id {
                    out.push((rec, cut));
                }
            }
        }
        out
    }

    pub fn total_available_length_in(&self, part_id: &PartId) -> Decimal {
        self.remnants
            .values()
            .filter(|r| &r.part_id == part_id && r.status == RemnantStatus::Available)
            .fold(Decimal::ZERO, |acc, r| acc + r.remaining_length_in)
    }

    pub fn total_remaining_value(&self) -> Decimal {
        self.remnants
            .values()
            .filter(|r| r.status == RemnantStatus::Available)
            .fold(Decimal::ZERO, |acc, r| acc + r.remaining_value)
    }
}

/// Atomic event-sourced service for receiving, cutting, and scrapping discrete bar-stock remnants.
pub struct RemnantService;

impl RemnantService {
    /// Receives a bar-stock remnant into inventory (`stock.remnant_received`) with exact 6-dp
    /// `unit_cost_per_in`, heat number, DFARS melt country, and MTR attachment, posting a
    /// balanced `Dr 1300 Raw Inventory / Cr 2110 GR/IR Clearing` journal entry.
    pub fn receive_bar(
        store: &dyn EventStore,
        actor: &Actor,
        writer_id: &str,
        req: ReceiveBarRequest,
    ) -> ErpResult<ReceiveBarResult> {
        Authorizer::check(actor, Permission::PostStock, &req.company, Some(&req.plant))?;
        if req.remnant_id.trim().is_empty() {
            return Err(ErpError::Validation("remnant_id cannot be empty".into()));
        }
        if req.heat_number.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "remnant '{}' requires a non-empty heat_number for MTR traceability",
                req.remnant_id
            )));
        }
        if req.original_length_in <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "remnant '{}' original_length_in must be positive, got {}",
                req.remnant_id, req.original_length_in
            )));
        }
        if req.min_usable_length_in < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "remnant '{}' min_usable_length_in cannot be negative",
                req.remnant_id
            )));
        }
        if req.min_usable_length_in > req.original_length_in {
            return Err(ErpError::Validation(format!(
                "remnant '{}' min_usable_length_in ({}) cannot exceed original_length_in ({})",
                req.remnant_id, req.min_usable_length_in, req.original_length_in
            )));
        }
        if req.saw_kerf_in < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "remnant '{}' saw_kerf_in cannot be negative",
                req.remnant_id
            )));
        }
        if req.unit_cost_per_in < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "remnant '{}' unit_cost_per_in cannot be negative",
                req.remnant_id
            )));
        }
        req.cross_section.area_sq_in()?;

        let existing = RemnantLedger::project_from_store(store, &req.company)?;
        if existing.get(&req.remnant_id).is_some() {
            return Err(ErpError::Validation(format!(
                "duplicate remnant_id '{}' already exists in company '{}'",
                req.remnant_id, req.company
            )));
        }

        let unit_cost_6dp = req
            .unit_cost_per_in
            .round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven);
        let dp = req.currency.minor_units();
        let raw_val = req
            .original_length_in
            .checked_mul(unit_cost_6dp)
            .ok_or_else(|| ErpError::Validation("remnant original_value overflow".into()))?;
        let original_value = raw_val.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);

        let remnant = BarRemnantRecord {
            remnant_id: req.remnant_id.clone(),
            company: req.company.clone(),
            plant: req.plant.clone(),
            part_id: req.part_id.clone(),
            alloy: req.alloy,
            cross_section: req.cross_section,
            original_length_in: req.original_length_in,
            remaining_length_in: req.original_length_in,
            min_usable_length_in: req.min_usable_length_in,
            saw_kerf_in: req.saw_kerf_in,
            unit_cost_per_in: unit_cost_6dp,
            currency: req.currency,
            original_value,
            remaining_value: original_value,
            heat_number: req.heat_number,
            dfars_melt_country: req.dfars_melt_country,
            mtr_attachment_id: req.mtr_attachment_id,
            lot_id: req.lot_id.clone(),
            rack_location: req.rack_location,
            status: RemnantStatus::Available,
            cut_history: Vec::new(),
        };

        let ev_id = EventId::now();
        let je_id = EventId::now();
        let occurred_at = next_remnant_timestamp(store, &req.company, req.posting_date)?;

        let je = JournalEntry {
            id: format!("JE-REM-RCV-{ev_id}"),
            company: req.company.clone(),
            posting_date: req.posting_date,
            document_date: req.posting_date,
            period: FiscalPeriod::from_date(req.posting_date),
            reference: req.reference.clone(),
            source_event_id: Some(ev_id),
            reverses_entry_id: None,
            posted_by: actor.id.clone(),
            lines: vec![
                JournalLine::debit(
                    accounts::INVENTORY_RAW,
                    original_value,
                    req.currency,
                    format!(
                        "Bar remnant receipt {} ({} in @ {}/in, heat {})",
                        remnant.remnant_id,
                        remnant.original_length_in,
                        remnant.unit_cost_per_in,
                        remnant.heat_number
                    ),
                )
                .with_part(Some(remnant.part_id.clone()), remnant.lot_id.clone()),
                JournalLine::credit(
                    accounts::GR_IR_CLEARING,
                    original_value,
                    req.currency,
                    format!("GR/IR clearing for bar remnant {}", remnant.remnant_id),
                )
                .with_part(Some(remnant.part_id.clone()), remnant.lot_id.clone()),
            ],
        };
        je.validate_balanced()?;

        let payload = RemnantReceivedPayload {
            remnant: remnant.clone(),
            posting_date: req.posting_date,
            reference: req.reference,
            order_id: None,
            journal_event_id: Some(je_id),
        };

        let mut env = EventEnvelope::new(
            req.company.clone(),
            Some(req.plant.clone()),
            &actor.id,
            writer_id,
            "remnant",
            &remnant.remnant_id,
            "stock.remnant_received",
            serde_json::to_value(&payload)?,
        )
        .with_occurred_at(occurred_at);
        env.id = ev_id;

        let mut je_env = EventEnvelope::new(
            req.company,
            Some(req.plant),
            &actor.id,
            writer_id,
            "journal",
            &je.id,
            "journal.posted",
            serde_json::to_value(&je)?,
        )
        .with_occurred_at(occurred_at + chrono::Duration::microseconds(1));
        je_env.id = je_id;
        je_env.causation_id = Some(ev_id);

        let appended = store.append(&[env, je_env])?;
        Ok(ReceiveBarResult {
            remnant,
            event: appended[0].clone(),
            journal_event: appended[1].clone(),
            journal_entry: je,
        })
    }

    /// Cuts `blank_count` blanks (`blank_length_in + saw_kerf_in` each) from an `Available`
    /// remnant bar, posts balanced WIP absorption (`Dr 1310 / Cr 1300`), and if remaining length
    /// drops strictly below `min_usable_length_in`, automatically marks `ScrappedStub` and emits
    /// `stock.remnant_scrapped` with balanced scrap variance (`Dr 5120 / Cr 1300`).
    pub fn cut_blanks(
        store: &dyn EventStore,
        actor: &Actor,
        writer_id: &str,
        req: CutBlanksRequest,
    ) -> ErpResult<CutBlanksResult> {
        if req.blank_count == 0 {
            return Err(ErpError::Validation("blank_count must be at least 1".into()));
        }
        if req.blank_length_in <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "blank_length_in must be positive, got {}",
                req.blank_length_in
            )));
        }
        if req.order_id.trim().is_empty() {
            return Err(ErpError::Validation("order_id cannot be empty".into()));
        }

        let ledger = RemnantLedger::project_from_store(store, &req.company)?;
        let mut rec = ledger
            .get(&req.remnant_id)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "bar remnant '{}' not found in company '{}'",
                    req.remnant_id, req.company
                ))
            })?
            .clone();

        Authorizer::check(actor, Permission::PostStock, &rec.company, Some(&rec.plant))?;
        if rec.status != RemnantStatus::Available {
            return Err(ErpError::Validation(format!(
                "bar remnant '{}' is in status {:?} and cannot be cut",
                rec.remnant_id, rec.status
            )));
        }

        let kerf = req.saw_kerf_override_in.unwrap_or(rec.saw_kerf_in);
        if kerf < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "saw_kerf_in cannot be negative, got {kerf}"
            )));
        }
        let per_blank_in = req
            .blank_length_in
            .checked_add(kerf)
            .ok_or_else(|| ErpError::Validation("per-blank length overflow".into()))?;
        let total_consumed_in = per_blank_in
            .checked_mul(Decimal::from(req.blank_count))
            .ok_or_else(|| ErpError::Validation("total_consumed_in overflow".into()))?;

        if total_consumed_in > rec.remaining_length_in {
            return Err(ErpError::Validation(format!(
                "bar remnant '{}' has remaining_length_in={} in, insufficient for {} blanks x ({} + {} kerf) = {} in",
                rec.remnant_id,
                rec.remaining_length_in,
                req.blank_count,
                req.blank_length_in,
                kerf,
                total_consumed_in
            )));
        }

        let new_remaining_len = rec.remaining_length_in - total_consumed_in;
        let dp = rec.currency.minor_units();
        let cut_value = if new_remaining_len.is_zero() {
            rec.remaining_value
        } else {
            let raw = total_consumed_in
                .checked_mul(rec.unit_cost_per_in)
                .ok_or_else(|| ErpError::Validation("cut_value overflow".into()))?;
            raw.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven)
                .min(rec.remaining_value)
        };
        let remaining_after_cut = rec.remaining_value - cut_value;
        let cut_status = if new_remaining_len.is_zero() {
            RemnantStatus::Consumed
        } else {
            RemnantStatus::Available
        };

        let cut_ev_id = EventId::now();
        let cut_je_id = EventId::now();
        let occurred_at = next_remnant_timestamp(store, &rec.company, req.posting_date)?;

        let cut_je = JournalEntry {
            id: format!("JE-REM-CUT-{cut_ev_id}"),
            company: rec.company.clone(),
            posting_date: req.posting_date,
            document_date: req.posting_date,
            period: FiscalPeriod::from_date(req.posting_date),
            reference: req.reference.clone(),
            source_event_id: Some(cut_ev_id),
            reverses_entry_id: None,
            posted_by: actor.id.clone(),
            lines: vec![
                JournalLine::debit(
                    accounts::INVENTORY_WIP,
                    cut_value,
                    rec.currency,
                    format!(
                        "Bar cut {} -> {} ({} blanks x {} in incl. {} kerf, heat {})",
                        rec.remnant_id,
                        req.order_id,
                        req.blank_count,
                        per_blank_in,
                        kerf,
                        rec.heat_number
                    ),
                )
                .with_wbs(req.wbs_id.clone())
                .with_part(Some(rec.part_id.clone()), rec.lot_id.clone()),
                JournalLine::credit(
                    accounts::INVENTORY_RAW,
                    cut_value,
                    rec.currency,
                    format!("Raw bar depletion {} for {}", rec.remnant_id, req.order_id),
                )
                .with_wbs(req.wbs_id.clone())
                .with_part(Some(rec.part_id.clone()), rec.lot_id.clone()),
            ],
        };
        cut_je.validate_balanced()?;

        let cut_payload = RemnantCutPayload {
            remnant_id: rec.remnant_id.clone(),
            company: rec.company.clone(),
            plant: rec.plant.clone(),
            part_id: rec.part_id.clone(),
            posting_date: req.posting_date,
            order_id: req.order_id.clone(),
            blank_count: req.blank_count,
            blank_length_in: req.blank_length_in,
            saw_kerf_in: kerf,
            total_consumed_in,
            remaining_length_in: new_remaining_len,
            cut_value,
            remaining_value: remaining_after_cut,
            currency: rec.currency,
            new_status: cut_status,
            reference: req.reference.clone(),
            wbs_id: req.wbs_id.clone(),
            journal_event_id: Some(cut_je_id),
        };

        let mut cut_env = EventEnvelope::new(
            rec.company.clone(),
            Some(rec.plant.clone()),
            &actor.id,
            writer_id,
            "remnant",
            &rec.remnant_id,
            "stock.remnant_cut",
            serde_json::to_value(&cut_payload)?,
        )
        .with_occurred_at(occurred_at);
        cut_env.id = cut_ev_id;

        let mut cut_je_env = EventEnvelope::new(
            rec.company.clone(),
            Some(rec.plant.clone()),
            &actor.id,
            writer_id,
            "journal",
            &cut_je.id,
            "journal.posted",
            serde_json::to_value(&cut_je)?,
        )
        .with_occurred_at(occurred_at + chrono::Duration::microseconds(1));
        cut_je_env.id = cut_je_id;
        cut_je_env.causation_id = Some(cut_ev_id);

        rec.remaining_length_in = new_remaining_len;
        rec.remaining_value = remaining_after_cut;
        rec.status = cut_status;
        rec.cut_history.push(RemnantCutRecord {
            event_id: cut_ev_id,
            posting_date: req.posting_date,
            order_id: req.order_id,
            blank_count: req.blank_count,
            blank_length_in: req.blank_length_in,
            saw_kerf_in: kerf,
            total_consumed_in,
            cut_value,
            currency: rec.currency,
            wbs_id: req.wbs_id.clone(),
            reference: req.reference.clone(),
        });

        let mut batch = vec![cut_env, cut_je_env];
        let mut auto_scrapped_stub = false;
        let mut scrap_je_opt = None;
        let mut scrapped_stub_val_opt = None;

        // Auto-scrap stub whenever remaining bar length falls strictly below min_usable_length_in.
        if new_remaining_len > Decimal::ZERO && new_remaining_len < rec.min_usable_length_in {
            auto_scrapped_stub = true;
            let stub_val = remaining_after_cut;
            let scrap_ev_id = EventId::now();
            let scrap_je_id = EventId::now();
            let scrap_ts = occurred_at + chrono::Duration::milliseconds(1);

            let mut dr = JournalLine::debit(
                accounts::SCRAP_CYCLE_VARIANCE,
                stub_val,
                rec.currency,
                format!(
                    "Auto-scrap bar stub {} ({} in < min {} in)",
                    rec.remnant_id, new_remaining_len, rec.min_usable_length_in
                ),
            )
            .with_wbs(req.wbs_id.clone())
            .with_part(Some(rec.part_id.clone()), rec.lot_id.clone());
            dr.cost_center = req.cost_center.clone();

            let cr = JournalLine::credit(
                accounts::INVENTORY_RAW,
                stub_val,
                rec.currency,
                format!("Write off unusable bar stub {}", rec.remnant_id),
            )
            .with_wbs(req.wbs_id.clone())
            .with_part(Some(rec.part_id.clone()), rec.lot_id.clone());

            let scrap_je = JournalEntry {
                id: format!("JE-REM-SCRAP-{scrap_ev_id}"),
                company: rec.company.clone(),
                posting_date: req.posting_date,
                document_date: req.posting_date,
                period: FiscalPeriod::from_date(req.posting_date),
                reference: format!("STUB-SCRAP:{}", rec.remnant_id),
                source_event_id: Some(scrap_ev_id),
                reverses_entry_id: None,
                posted_by: actor.id.clone(),
                lines: vec![dr, cr],
            };
            scrap_je.validate_balanced()?;

            let scrap_payload = RemnantScrappedPayload {
                remnant_id: rec.remnant_id.clone(),
                company: rec.company.clone(),
                plant: rec.plant.clone(),
                part_id: rec.part_id.clone(),
                posting_date: req.posting_date,
                scrapped_length_in: new_remaining_len,
                scrapped_value: stub_val,
                currency: rec.currency,
                auto_stub_scrap: true,
                reason: format!(
                    "Remaining bar length {} in below minimum usable threshold {} in",
                    new_remaining_len, rec.min_usable_length_in
                ),
                reference: req.reference,
                cost_center: req.cost_center,
                wbs_id: req.wbs_id,
                journal_event_id: Some(scrap_je_id),
            };

            let mut scrap_env = EventEnvelope::new(
                rec.company.clone(),
                Some(rec.plant.clone()),
                &actor.id,
                writer_id,
                "remnant",
                &rec.remnant_id,
                "stock.remnant_scrapped",
                serde_json::to_value(&scrap_payload)?,
            )
            .with_occurred_at(scrap_ts);
            scrap_env.id = scrap_ev_id;
            scrap_env.causation_id = Some(cut_ev_id);

            let mut scrap_je_env = EventEnvelope::new(
                rec.company.clone(),
                Some(rec.plant.clone()),
                &actor.id,
                writer_id,
                "journal",
                &scrap_je.id,
                "journal.posted",
                serde_json::to_value(&scrap_je)?,
            )
            .with_occurred_at(scrap_ts + chrono::Duration::microseconds(1));
            scrap_je_env.id = scrap_je_id;
            scrap_je_env.causation_id = Some(scrap_ev_id);

            batch.push(scrap_env);
            batch.push(scrap_je_env);

            rec.remaining_value = Decimal::ZERO;
            rec.status = RemnantStatus::ScrappedStub;
            scrap_je_opt = Some(scrap_je);
            scrapped_stub_val_opt = Some(Money::new(stub_val, rec.currency));
        }

        let appended = store.append(&batch)?;
        let cut_event = appended[0].clone();
        let scrap_event = if auto_scrapped_stub {
            appended.get(2).cloned()
        } else {
            None
        };

        Ok(CutBlanksResult {
            remnant: rec,
            total_consumed_in,
            cut_value: Money::new(cut_value, cut_payload.currency),
            cut_event,
            cut_journal_entry: cut_je,
            auto_scrapped_stub,
            scrap_event,
            scrap_journal_entry: scrap_je_opt,
            scrapped_stub_value: scrapped_stub_val_opt,
        })
    }

    /// Manually scraps an `Available` bar remnant stub (`stock.remnant_scrapped`) and posts
    /// balanced scrap variance (`Dr 5120 / Cr 1300`).
    #[allow(clippy::too_many_arguments)]
    pub fn scrap_remnant(
        store: &dyn EventStore,
        actor: &Actor,
        writer_id: &str,
        company: &CompanyCode,
        remnant_id: &str,
        posting_date: NaiveDate,
        reason: impl Into<String>,
        reference: impl Into<String>,
        cost_center: Option<CostCenter>,
        wbs_id: Option<WbsId>,
    ) -> ErpResult<ScrapRemnantResult> {
        let ledger = RemnantLedger::project_from_store(store, company)?;
        let mut rec = ledger
            .get(remnant_id)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "bar remnant '{remnant_id}' not found in company '{company}'"
                ))
            })?
            .clone();
        Authorizer::check(actor, Permission::PostStock, &rec.company, Some(&rec.plant))?;
        if rec.status != RemnantStatus::Available {
            return Err(ErpError::Validation(format!(
                "bar remnant '{}' cannot be scrapped from status {:?}",
                rec.remnant_id, rec.status
            )));
        }
        let reason = reason.into();
        let reference = reference.into();
        let scrap_val = rec.remaining_value;
        let scrap_len = rec.remaining_length_in;
        let scrap_ev_id = EventId::now();
        let scrap_je_id = EventId::now();
        let occurred_at = next_remnant_timestamp(store, &rec.company, posting_date)?;

        let mut dr = JournalLine::debit(
            accounts::SCRAP_CYCLE_VARIANCE,
            scrap_val,
            rec.currency,
            format!("Bar remnant scrap {} ({} in): {reason}", rec.remnant_id, scrap_len),
        )
        .with_wbs(wbs_id.clone())
        .with_part(Some(rec.part_id.clone()), rec.lot_id.clone());
        dr.cost_center = cost_center.clone();

        let cr = JournalLine::credit(
            accounts::INVENTORY_RAW,
            scrap_val,
            rec.currency,
            format!("Write off scrapped bar remnant {}", rec.remnant_id),
        )
        .with_wbs(wbs_id.clone())
        .with_part(Some(rec.part_id.clone()), rec.lot_id.clone());

        let je = JournalEntry {
            id: format!("JE-REM-SCRAP-{scrap_ev_id}"),
            company: rec.company.clone(),
            posting_date,
            document_date: posting_date,
            period: FiscalPeriod::from_date(posting_date),
            reference: reference.clone(),
            source_event_id: Some(scrap_ev_id),
            reverses_entry_id: None,
            posted_by: actor.id.clone(),
            lines: vec![dr, cr],
        };
        je.validate_balanced()?;

        let payload = RemnantScrappedPayload {
            remnant_id: rec.remnant_id.clone(),
            company: rec.company.clone(),
            plant: rec.plant.clone(),
            part_id: rec.part_id.clone(),
            posting_date,
            scrapped_length_in: scrap_len,
            scrapped_value: scrap_val,
            currency: rec.currency,
            auto_stub_scrap: false,
            reason,
            reference,
            cost_center,
            wbs_id,
            journal_event_id: Some(scrap_je_id),
        };

        let mut scrap_env = EventEnvelope::new(
            rec.company.clone(),
            Some(rec.plant.clone()),
            &actor.id,
            writer_id,
            "remnant",
            &rec.remnant_id,
            "stock.remnant_scrapped",
            serde_json::to_value(&payload)?,
        )
        .with_occurred_at(occurred_at);
        scrap_env.id = scrap_ev_id;

        let mut je_env = EventEnvelope::new(
            rec.company.clone(),
            Some(rec.plant.clone()),
            &actor.id,
            writer_id,
            "journal",
            &je.id,
            "journal.posted",
            serde_json::to_value(&je)?,
        )
        .with_occurred_at(occurred_at + chrono::Duration::microseconds(1));
        je_env.id = scrap_je_id;
        je_env.causation_id = Some(scrap_ev_id);

        let appended = store.append(&[scrap_env, je_env])?;
        rec.remaining_value = Decimal::ZERO;
        rec.status = RemnantStatus::ScrappedStub;

        Ok(ScrapRemnantResult {
            remnant: rec,
            scrapped_length_in: scrap_len,
            scrapped_value: Money::new(scrap_val, payload.currency),
            scrap_event: appended[0].clone(),
            journal_entry: je,
        })
    }

    /// Returns an unused/drop bar-stock section from `req.order_id` back to rack inventory
    /// (`stock.remnant_returned`), posting a balanced `Dr 1300 Raw Inventory / Cr 1310 WIP`
    /// journal entry with traceable `order_id` and credit cost.
    pub fn return_remnant(
        store: &dyn EventStore,
        actor: &Actor,
        writer_id: &str,
        req: ReturnRemnantRequest,
    ) -> ErpResult<ReturnRemnantResult> {
        if req.order_id.trim().is_empty() {
            return Err(ErpError::Validation("order_id cannot be empty".into()));
        }
        if req.returned_length_in <= Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "returned_length_in must be positive, got {}",
                req.returned_length_in
            )));
        }

        let ledger = RemnantLedger::project_from_store(store, &req.company)?;
        let mut rec = ledger
            .get(&req.remnant_id)
            .ok_or_else(|| {
                ErpError::NotFound(format!(
                    "bar remnant '{}' not found in company '{}'",
                    req.remnant_id, req.company
                ))
            })?
            .clone();

        Authorizer::check(actor, Permission::PostStock, &rec.company, Some(&rec.plant))?;

        let unit_cost = req
            .unit_cost_per_in_override
            .unwrap_or(rec.unit_cost_per_in);
        if unit_cost < Decimal::ZERO {
            return Err(ErpError::Validation(format!(
                "unit_cost_per_in cannot be negative, got {unit_cost}"
            )));
        }

        let new_remaining_len = rec
            .remaining_length_in
            .checked_add(req.returned_length_in)
            .ok_or_else(|| ErpError::Validation("returned remnant length overflow".into()))?;
        if new_remaining_len > rec.original_length_in {
            return Err(ErpError::Validation(format!(
                "returning {} in to remnant '{}' would exceed original_length_in ({} in > {} in)",
                req.returned_length_in,
                rec.remnant_id,
                new_remaining_len,
                rec.original_length_in
            )));
        }

        let dp = rec.currency.minor_units();
        let raw_credit = req
            .returned_length_in
            .checked_mul(unit_cost)
            .ok_or_else(|| ErpError::Validation("remnant return credit_value overflow".into()))?;
        let credit_value =
            raw_credit.round_dp_with_strategy(dp, RoundingStrategy::MidpointNearestEven);
        let new_remaining_val = rec.remaining_value + credit_value;
        let new_status = if new_remaining_len >= rec.min_usable_length_in {
            RemnantStatus::Available
        } else {
            rec.status
        };

        if let Some(rack) = req.rack_location_override {
            rec.rack_location = rack;
        }
        rec.remaining_length_in = new_remaining_len;
        rec.remaining_value = new_remaining_val;
        rec.status = new_status;

        let ret_ev_id = EventId::now();
        let ret_je_id = EventId::now();
        let occurred_at = next_remnant_timestamp(store, &rec.company, req.posting_date)?;

        let je = JournalEntry {
            id: format!("JE-REM-RET-{ret_ev_id}"),
            company: rec.company.clone(),
            posting_date: req.posting_date,
            document_date: req.posting_date,
            period: FiscalPeriod::from_date(req.posting_date),
            reference: req.reference.clone(),
            source_event_id: Some(ret_ev_id),
            reverses_entry_id: None,
            posted_by: actor.id.clone(),
            lines: vec![
                JournalLine::debit(
                    accounts::INVENTORY_RAW,
                    credit_value,
                    rec.currency,
                    format!(
                        "Bar remnant return {} from {} ({} in, heat {})",
                        rec.remnant_id, req.order_id, req.returned_length_in, rec.heat_number
                    ),
                )
                .with_wbs(req.wbs_id.clone())
                .with_part(Some(rec.part_id.clone()), rec.lot_id.clone()),
                JournalLine::credit(
                    accounts::INVENTORY_WIP,
                    credit_value,
                    rec.currency,
                    format!(
                        "WIP credit for bar remnant return {} from {}",
                        rec.remnant_id, req.order_id
                    ),
                )
                .with_wbs(req.wbs_id.clone())
                .with_part(Some(rec.part_id.clone()), rec.lot_id.clone()),
            ],
        };
        je.validate_balanced()?;

        let payload = RemnantReturnedPayload {
            remnant_id: rec.remnant_id.clone(),
            company: rec.company.clone(),
            plant: rec.plant.clone(),
            part_id: rec.part_id.clone(),
            posting_date: req.posting_date,
            order_id: req.order_id,
            returned_length_in: req.returned_length_in,
            credit_value,
            new_remaining_length_in: new_remaining_len,
            new_remaining_value: new_remaining_val,
            currency: rec.currency,
            new_status,
            reference: req.reference,
            wbs_id: req.wbs_id,
            journal_event_id: Some(ret_je_id),
            created_remnant: Some(rec.clone()),
        };

        let mut ret_env = EventEnvelope::new(
            rec.company.clone(),
            Some(rec.plant.clone()),
            &actor.id,
            writer_id,
            "remnant",
            &rec.remnant_id,
            "stock.remnant_returned",
            serde_json::to_value(&payload)?,
        )
        .with_occurred_at(occurred_at);
        ret_env.id = ret_ev_id;

        let mut je_env = EventEnvelope::new(
            rec.company.clone(),
            Some(rec.plant.clone()),
            &actor.id,
            writer_id,
            "journal",
            &je.id,
            "journal.posted",
            serde_json::to_value(&je)?,
        )
        .with_occurred_at(occurred_at + chrono::Duration::microseconds(1));
        je_env.id = ret_je_id;
        je_env.causation_id = Some(ret_ev_id);

        let appended = store.append(&[ret_env, je_env])?;
        Ok(ReturnRemnantResult {
            remnant: rec,
            returned_length_in: req.returned_length_in,
            credit_value: Money::new(credit_value, payload.currency),
            return_event: appended[0].clone(),
            journal_event: appended[1].clone(),
            journal_entry: je,
        })
    }
}

fn midnight_utc(date: NaiveDate) -> DateTime<Utc> {
    date.and_hms_opt(0, 0, 0)
        .expect("valid midnight")
        .and_utc()
}

fn next_remnant_timestamp(
    store: &dyn EventStore,
    company: &CompanyCode,
    posting_date: NaiveDate,
) -> ErpResult<DateTime<Utc>> {
    let base = midnight_utc(posting_date);
    let events = store.query(&EventFilter {
        company: Some(company.clone()),
        aggregate_type: Some("remnant".to_string()),
        ..Default::default()
    })?;
    let max_on_date = events
        .iter()
        .map(|e| e.occurred_at)
        .filter(|dt| dt.date_naive() == posting_date)
        .max();
    Ok(match max_on_date {
        Some(max_ts) if max_ts >= base => max_ts + chrono::Duration::milliseconds(1),
        _ => base,
    })
}
