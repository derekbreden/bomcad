//! Calibrated inspection gauge registry with hard fail-closed calibration expiration gating.

use std::collections::BTreeMap;

use bomcad_erp_core::{ErpError, ErpResult};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// Calibrated metrology instrument / inspection gauge record (micrometer, CMM probe, thread plug,
/// bore gauge, pin set, profilometer, torque wrench, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GaugeRecord {
    pub gauge_id: String,
    pub name: String,
    pub serial_no: String,
    pub calibration_due_date: NaiveDate,
    pub cert_ref: String,
}

impl GaugeRecord {
    pub fn validate(&self) -> ErpResult<()> {
        if self.gauge_id.trim().is_empty() {
            return Err(ErpError::Validation("gauge_id must not be empty".into()));
        }
        if self.name.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "gauge '{}' name must not be empty",
                self.gauge_id
            )));
        }
        if self.serial_no.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "gauge '{}' serial_no must not be empty",
                self.gauge_id
            )));
        }
        if self.cert_ref.trim().is_empty() {
            return Err(ErpError::Validation(format!(
                "gauge '{}' cert_ref must not be empty",
                self.gauge_id
            )));
        }
        Ok(())
    }

    /// Returns `true` when `inspection_date` is strictly past `calibration_due_date`.
    pub fn is_expired_on(&self, inspection_date: NaiveDate) -> bool {
        inspection_date > self.calibration_due_date
    }
}

/// Metrology calibration registry enforcing NIST-traceable calibration currency on every
/// shop-floor & FAI inspection measurement.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GaugeRegistry {
    gauges: BTreeMap<String, GaugeRecord>,
}

impl GaugeRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, record: GaugeRecord) -> ErpResult<()> {
        record.validate()?;
        self.gauges.insert(record.gauge_id.clone(), record);
        Ok(())
    }

    pub fn get(&self, gauge_id: &str) -> Option<&GaugeRecord> {
        self.gauges.get(gauge_id)
    }

    pub fn all(&self) -> &BTreeMap<String, GaugeRecord> {
        &self.gauges
    }

    pub fn len(&self) -> usize {
        self.gauges.len()
    }

    pub fn is_empty(&self) -> bool {
        self.gauges.is_empty()
    }

    /// Returns `Some(true)` if the gauge is registered and expired on `inspection_date`,
    /// `Some(false)` if registered and valid, or `None` if unregistered.
    pub fn is_expired(&self, gauge_id: &str, inspection_date: NaiveDate) -> Option<bool> {
        self.gauges
            .get(gauge_id)
            .map(|g| g.is_expired_on(inspection_date))
    }

    /// Strictly validates that `gauge_id` is registered AND calibrated on `inspection_date`.
    /// Returns `Err(ErpError::Validation("GAUGE_CALIBRATION_EXPIRED: ..."))` whenever
    /// `inspection_date > calibration_due_date`.
    pub fn validate_gauge(
        &self,
        gauge_id: &str,
        inspection_date: NaiveDate,
    ) -> ErpResult<&GaugeRecord> {
        let record = self.gauges.get(gauge_id).ok_or_else(|| {
            ErpError::NotFound(format!(
                "gauge '{gauge_id}' is not registered in GaugeRegistry"
            ))
        })?;
        if record.is_expired_on(inspection_date) {
            return Err(ErpError::Validation(format!(
                "GAUGE_CALIBRATION_EXPIRED: gauge '{}' ({}, S/N {}) calibration expired on {} (inspection date {}, cert {})",
                record.gauge_id,
                record.name,
                record.serial_no,
                record.calibration_due_date,
                inspection_date,
                record.cert_ref
            )));
        }
        Ok(record)
    }

    /// Validates calibration when `gauge_id` is present in the registry; returns
    /// `Err(ErpError::Validation("GAUGE_CALIBRATION_EXPIRED: ..."))` if expired,
    /// `Ok(Some(record))` if valid, or `Ok(None)` if not registered.
    pub fn validate_if_registered(
        &self,
        gauge_id: &str,
        inspection_date: NaiveDate,
    ) -> ErpResult<Option<&GaugeRecord>> {
        let Some(record) = self.gauges.get(gauge_id) else {
            return Ok(None);
        };
        if record.is_expired_on(inspection_date) {
            return Err(ErpError::Validation(format!(
                "GAUGE_CALIBRATION_EXPIRED: gauge '{}' ({}, S/N {}) calibration expired on {} (inspection date {}, cert {})",
                record.gauge_id,
                record.name,
                record.serial_no,
                record.calibration_due_date,
                inspection_date,
                record.cert_ref
            )));
        }
        Ok(Some(record))
    }
}
