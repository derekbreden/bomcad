//! The copy a customer reads: who it is from, the job, where it is mailed, the unit of each line
//! and, when it was written with the no-account estimate tool, the record that tool keeps with
//! every revision the person reviewed. A quote carries one, and so does the invoice billed from it.

use bomcad_erp_core::{Currency, ErpError, ErpResult, Unit};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::PostalAddress;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerDocument {
    pub seller: String,
    pub job: String,
    #[serde(default)]
    pub notes: String,
    pub units: Vec<Unit>,
    /// Where the customer gets mail, as the copy addressed them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<PostalAddress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editable_copy: Option<Value>,
}

impl CustomerDocument {
    /// Checks that the copy names a seller and a unit for each line, and that any editable copy
    /// is this `kind` and number and holds the draft the person last reviewed.
    pub fn validate(&self, kind: &str, id: &str, currency: Currency, line_count: usize) -> ErpResult<()> {
        if self.seller.trim().is_empty() || self.units.len() != line_count {
            return Err(ErpError::Validation(
                "The customer copy needs a business name and a unit for each line.".into(),
            ));
        }
        if let Some(copy) = &self.editable_copy {
            if currency != Currency::USD {
                return Err(ErpError::Validation(
                    "Bring this USD document into a USD workspace.".into(),
                ));
            }
            if copy["format"] != "bomcad-work"
                || copy["kind"] != kind
                || copy["id"] != id
                || serde_json::to_vec(copy)?.len() > 1_000_000
            {
                return Err(ErpError::Validation(
                    "The editable copy does not match this customer document.".into(),
                ));
            }
            let history = self.revisions().filter(|history| {
                history.iter().enumerate().all(|(index, revision)| {
                    revision["revision"].as_u64() == Some(index as u64 + 1)
                })
            });
            let reviewed = history
                .and_then(|history| history.last())
                .and_then(|reviewed| reviewed.get("fields"))
                .filter(|fields| fields.is_object());
            if reviewed.is_none() || reviewed != copy.get("draft") {
                return Err(ErpError::Validation(
                    "Review the working copy before saving it to this workspace.".into(),
                ));
            }
        }
        Ok(())
    }

    pub fn unit(&self, index: usize) -> Unit {
        self.units.get(index).copied().unwrap_or(Unit::Ea)
    }

    /// The estimate an invoice's editable copy was made from.
    pub fn source_estimate(&self) -> Option<&str> {
        self.editable_copy.as_ref()?["from"].as_str()
    }

    fn revisions(&self) -> Option<&[Value]> {
        self.editable_copy.as_ref()?["revisions"]
            .as_array()
            .map(Vec::as_slice)
    }

    /// How many revisions the editable copy holds.
    pub fn revision_count(&self) -> Option<u32> {
        self.revisions()
            .and_then(|history| u32::try_from(history.len()).ok())
            .filter(|count| *count > 0)
    }

    /// Whether this copy holds every revision of `previous` and at least one more.
    pub fn follows(&self, previous: &Self) -> bool {
        match (self.revisions(), previous.revisions()) {
            (Some(next), Some(prior)) => next.len() > prior.len() && next.starts_with(prior),
            _ => false,
        }
    }
}
