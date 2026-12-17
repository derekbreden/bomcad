use bomcad_erp_core::{Currency, ErpError, ErpResult, Unit};
use bomcad_master::PostalAddress;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{InvoiceLineInput, InvoiceLineV2};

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
    pub(super) fn validate(
        &self,
        kind: &str,
        id: &str,
        currency: Currency,
        line_count: usize,
    ) -> ErpResult<()> {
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

    pub(super) fn for_invoice(&self, source: &[InvoiceLineInput], lines: &[InvoiceLineV2]) -> Self {
        let units = lines
            .iter()
            .enumerate()
            .map(|(index, line)| match source.get(index) {
                Some(prior) if prior.description == line.description => self.unit(index),
                _ => Unit::Ea,
            })
            .collect();
        Self {
            seller: self.seller.clone(),
            job: self.job.clone(),
            notes: self.notes.clone(),
            units,
            address: self.address.clone(),
            editable_copy: None,
        }
    }

    pub(crate) fn unit(&self, index: usize) -> Unit {
        self.units.get(index).copied().unwrap_or(Unit::Ea)
    }

    pub(super) fn source_estimate(&self) -> Option<&str> {
        self.editable_copy.as_ref()?["from"].as_str()
    }

    fn revisions(&self) -> Option<&[Value]> {
        self.editable_copy.as_ref()?["revisions"]
            .as_array()
            .map(Vec::as_slice)
    }

    pub(crate) fn revision_number(&self) -> Option<usize> {
        self.revisions()
            .map(|history| history.len())
            .filter(|number| *number > 1)
    }

    pub(super) fn follows(&self, previous: &Self) -> bool {
        match (self.revisions(), previous.revisions()) {
            (Some(next), Some(prior)) => next.len() > prior.len() && next.starts_with(prior),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bomcad_erp_core::CompanyCode;
    use bomcad_master::BusinessProfile;
    use bomcad_platform_db::TenantDb;
    use chrono::NaiveDate;
    use rust_decimal::Decimal;
    use serde_json::json;

    use super::super::{
        CreateEstimateV2Request, CreateInvoiceRequest, CreateInvoiceV4Request, EstimateMode,
        create_customer_invoice, create_estimate, list_customer_invoices, list_estimates,
    };
    use super::*;
    use crate::types::ActionSignOff;
    use crate::vault::BooksWorkspace;

    const ESTIMATE: &str = "EST-20261012-A1B2C3D4";
    const INVOICE: &str = "INV-20261012-A1B2C3D4";
    const CUSTOMER: &str = "CUST-MORGAN";

    fn date() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 10, 12).unwrap()
    }

    fn workspace(in_memory: bool) -> (tempfile::TempDir, BooksWorkspace) {
        let directory = tempfile::tempdir().unwrap();
        let db = Arc::new(if in_memory {
            TenantDb::open_in_memory()
        } else {
            TenantDb::open(&directory.path().join("team.sqlite"))
        }.unwrap());
        let ws = BooksWorkspace::open_on_tenant_db(
            db,
            CompanyCode::new("US01"),
            directory.path().join("attachments"),
            Some(BusinessProfile::LocalService),
        )
        .unwrap();
        (directory, ws)
    }

    fn document(kind: &str, id: &str, hours: &[u32], source: Option<&str>) -> CustomerDocument {
        let revisions: Vec<_> = hours.iter().enumerate().map(|(index, hours)| json!({
            "revision": index + 1,
            "savedAt": "2026-10-12T09:00:00.000Z",
            "fields": {
                "customer": "Morgan Ellis", "seller": "Willow Electric", "job": "Garage outlet",
                "date": "2026-10-12", "dueDate": "2026-11-11", "notes": "Includes testing",
                "tax": "8.50",
                "lines": [{"description": "Install outlet", "unit": "hr", "quantity": hours.to_string(), "unitPrice": "100.00"}],
            },
        })).collect();
        let mut record = json!({
            "format": "bomcad-work", "kind": kind, "id": id, "updatedAt": "2026-10-12T09:00:00.000Z",
            "draft": revisions.last().unwrap()["fields"], "revisions": revisions,
        });
        if let Some(estimate_id) = source {
            record["from"] = json!(estimate_id);
        }
        CustomerDocument {
            seller: "Willow Electric".to_owned(),
            job: "Garage outlet".to_owned(),
            notes: "Includes testing".to_owned(),
            units: vec![Unit::Hr],
            address: Some(PostalAddress {
                street: "48 Elm Avenue".to_owned(),
                city: "Allston".to_owned(),
                state: "MA".to_owned(),
                postal_code: "02134".to_owned(),
                country_iso2: "US".to_owned(),
                ..Default::default()
            }),
            editable_copy: Some(record),
        }
    }

    fn labor(hours: u32) -> InvoiceLineInput {
        InvoiceLineInput {
            part_id: String::new(),
            description: "Install outlet".to_owned(),
            quantity: Decimal::from(hours),
            unit_price: Decimal::from(100),
            is_service: true,
        }
    }

    fn estimate(hours: &[u32]) -> CreateEstimateV2Request {
        CreateEstimateV2Request {
            estimate_id: ESTIMATE.to_owned(),
            date: date(),
            valid_until: None,
            customer_id: CUSTOMER.to_owned(),
            customer_name: "Morgan Ellis".to_owned(),
            mode: EstimateMode::Standard,
            lines: vec![labor(*hours.last().unwrap()).into()],
            estimated_tax: Some(Decimal::new(850, 2)),
            customer_document: Some(document("estimate", ESTIMATE, hours, None)),
            sign_off: ActionSignOff::owner_confirmed("ray"),
        }
    }

    fn invoice() -> CreateInvoiceV4Request {
        CreateInvoiceRequest {
            invoice_id: INVOICE.to_owned(),
            date: date(),
            due_date: None,
            customer_id: CUSTOMER.to_owned(),
            customer_name: "Morgan Ellis".to_owned(),
            shipment_id: None,
            estimate_id: Some(ESTIMATE.to_owned()),
            revenue_account: None,
            lines: vec![],
            tax_amount: None,
            tax_note: String::new(),
            sign_off: ActionSignOff::owner_confirmed("ray"),
        }
        .into()
    }

    #[test]
    fn editable_estimate_revisions_keep_history_and_bill_the_current_copy() {
        let (_directory, ws) = workspace(true);
        let original = create_estimate(&ws, estimate(&[3])).unwrap();
        assert_eq!(original.total, Decimal::new(30850, 2));
        assert!(create_estimate(&ws, estimate(&[5, 6])).is_err());

        let revision = create_estimate(&ws, estimate(&[3, 4])).unwrap();
        assert_eq!(revision.estimate_id, original.estimate_id);
        assert_eq!(revision.total, Decimal::new(40850, 2));
        assert_eq!(revision, create_estimate(&ws, estimate(&[3, 4])).unwrap());
        assert!(create_estimate(&ws, estimate(&[3])).is_err());
        let (name, pdf) = crate::pdf::render_estimate_pdf(&ws, ESTIMATE).unwrap();
        assert!(name.ends_with("-revision-2"), "{name}");
        assert!(pdf.starts_with(b"%PDF"));

        let current = create_estimate(&ws, estimate(&[3, 4, 5, 6])).unwrap();
        assert_eq!(current.total, Decimal::new(60850, 2));
        let posted = create_customer_invoice(&ws, invoice()).unwrap();
        assert_eq!(posted.grand_total, current.total);
        assert_eq!(posted.lines, current.lines);
        let copy = posted.customer_document.as_ref().unwrap();
        assert_eq!(copy.units, vec![Unit::Hr]);
        assert_eq!(copy.address.as_ref().map(|address| address.postal_code.as_str()), Some("02134"));
        assert_eq!(copy.job, "Garage outlet");
        assert_eq!(copy.notes, "Includes testing");
        assert_eq!(
            create_customer_invoice(&ws, invoice()).unwrap().invoice_id,
            INVOICE
        );
        let mut duplicate = invoice();
        duplicate.invoice_id = "INV-OTHER".into();
        assert!(
            create_customer_invoice(&ws, duplicate)
                .unwrap_err()
                .to_string()
                .contains(INVOICE)
        );
        assert!(create_estimate(&ws, estimate(&[3, 4, 5, 6, 7])).is_err());
        assert_eq!(
            list_customer_invoices(&ws, date()).unwrap().invoices.len(),
            1
        );
    }

    #[test]
    fn guest_invoice_first_links_a_later_estimate_to_the_same_customer() {
        let (_directory, ws) = workspace(false);
        let mut incoming = invoice();
        incoming.lines = vec![labor(3).into()];
        incoming.tax_amount = Some(Decimal::new(850, 2));
        incoming.customer_document = Some(document("invoice", INVOICE, &[3], Some(ESTIMATE)));
        let posted = create_customer_invoice(&ws, incoming.clone()).unwrap();
        let mut wrong_customer = estimate(&[3]);
        wrong_customer.customer_id = "CUST-OTHER".into();
        assert!(
            create_estimate(&ws, wrong_customer)
                .unwrap_err()
                .to_string()
                .contains(INVOICE)
        );
        let arrived = create_estimate(&ws, estimate(&[3])).unwrap();
        assert_eq!(arrived.converted_invoice_id.as_deref(), Some(INVOICE));
        assert_eq!(arrived.total, posted.grand_total);
        assert_eq!(list_estimates(&ws).unwrap(), vec![arrived]);
        assert_eq!(
            create_customer_invoice(&ws, incoming).unwrap().invoice_id,
            INVOICE
        );
    }
}
