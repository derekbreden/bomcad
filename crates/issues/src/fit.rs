use bomcad_erp_core::{ErpError, ErpResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FitBody {
    pub index: u32,
    pub name: String,
    pub bounds: [[f64; 3]; 2],
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FitSnapshot {
    pub file: String,
    pub digest: String,
    pub unit: String,
    pub part: FitBody,
    pub neighbor: FitBody,
    pub clearance_mm: Option<f64>,
    pub intersection_volume_mm3: Option<f64>,
    pub surface_distance_mm: f64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FitReview {
    earlier: FitSnapshot,
    later: FitSnapshot,
    minimum_mm: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FitVerification {
    pub baseline: FitSnapshot,
    pub candidate: FitSnapshot,
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-7
}

impl FitBody {
    fn valid(&self) -> bool {
        self.index > 0
            && !self.name.trim().is_empty()
            && self.bounds[0]
                .iter()
                .zip(self.bounds[1])
                .all(|(&low, high)| low.is_finite() && high.is_finite() && low < high)
    }

    fn matches(&self, other: &Self) -> bool {
        self.name == other.name
            && self.index == other.index
            && self
                .bounds
                .iter()
                .flatten()
                .zip(other.bounds.iter().flatten())
                .all(|(&a, &b)| close(a, b))
    }
}

impl FitSnapshot {
    fn measured(&self) -> bool {
        let (Some(gap), Some(volume)) = (self.clearance_mm, self.intersection_volume_mm3) else {
            return false;
        };
        !self.file.trim().is_empty()
            && self.digest.len() == 64
            && self
                .digest
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            && matches!(self.unit.as_str(), "mm" | "in" | "m")
            && self.part.valid()
            && self.neighbor.valid()
            && self.part.index != self.neighbor.index
            && self.part.name.trim() != self.neighbor.name.trim()
            && [gap, volume, self.surface_distance_mm]
                .iter()
                .all(|&n| n.is_finite() && n >= 0.)
            && if volume > 0. {
                gap == 0.
            } else {
                close(gap, self.surface_distance_mm)
            }
    }

    fn same_reading(&self, other: &Self) -> bool {
        self.digest == other.digest
            && self.unit == other.unit
            && self.part.matches(&other.part)
            && self.neighbor.matches(&other.neighbor)
            && self
                .clearance_mm
                .zip(other.clearance_mm)
                .is_some_and(|(a, b)| close(a, b))
            && self
                .intersection_volume_mm3
                .zip(other.intersection_volume_mm3)
                .is_some_and(|(a, b)| close(a, b))
            && close(self.surface_distance_mm, other.surface_distance_mm)
    }

    fn clears(&self, minimum: f64) -> bool {
        self.intersection_volume_mm3 == Some(0.)
            && self.surface_distance_mm > 0.
            && self
                .clearance_mm
                .is_some_and(|gap| gap > 0. && (gap >= minimum || close(gap, minimum)))
    }
}

fn invalid(message: &str) -> ErpError {
    ErpError::Validation(message.into())
}

impl FitReview {
    pub(crate) fn read(value: &Value) -> ErpResult<Self> {
        let review = Self::deserialize(value)
            .map_err(|_| invalid("Submit both measured revisions and the minimum clearance."))?;
        if !review.minimum_mm.is_finite() || review.minimum_mm <= 0. {
            return Err(invalid("Enter a positive minimum clearance."));
        }
        if !review.earlier.measured()
            || !review.later.measured()
            || review.earlier.digest == review.later.digest
        {
            return Err(invalid(
                "Measure both solids on two distinct revisions before filing a fit review.",
            ));
        }
        if review.later.clears(review.minimum_mm) {
            return Err(invalid("The later revision meets the minimum clearance."));
        }
        Ok(review)
    }

    pub(crate) fn verify(&self, evidence: &FitVerification) -> ErpResult<()> {
        if !evidence.baseline.measured() || !self.later.same_reading(&evidence.baseline) {
            return Err(invalid(
                "Start with the failed revision and the same two solids.",
            ));
        }
        let next = &evidence.candidate;
        if !next.measured()
            || self.earlier.digest == next.digest
            || self.later.digest == next.digest
            || self.later.part.name != next.part.name
            || self.later.neighbor.name != next.neighbor.name
        {
            return Err(invalid(
                "Measure the same two named solids in a new revision.",
            ));
        }
        if !next.clears(self.minimum_mm) {
            return Err(invalid(&format!(
                "The new revision must clear the required {} mm without overlap.",
                self.minimum_mm
            )));
        }
        Ok(())
    }
}

pub(crate) fn verified(review: &Value, log: Option<&Value>) -> bool {
    let Some(check) = log.and_then(Value::as_array).and_then(|entries| {
        entries.iter().rev().find(|entry| {
            matches!(
                entry["action"].as_str(),
                Some("Record verification" | "Reopen")
            )
        })
    }) else {
        return false;
    };
    check["action"] == "Record verification"
        && FitVerification::deserialize(&check["fit_verification"]).is_ok_and(|evidence| {
            FitReview::read(review)
                .and_then(|request| request.verify(&evidence))
                .is_ok()
        })
}
