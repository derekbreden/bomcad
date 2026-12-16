use super::*;
use bomcad_books::{
    CreateInvoiceV4Request, finance_service::open_books_workspace, prepare_customer_invoice,
};
use bomcad_erp_core::ErpError;
use bomcad_master::{ItemKind, ItemRecord};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc};

#[derive(Debug, Deserialize, Serialize)]
pub struct DeliveryLine {
    pub line_no: u32,
    pub part_id: String,
    pub description: String,
    #[serde(with = "rust_decimal::serde::str")]
    pub quantity: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    pub unit_price: Decimal,
    pub is_service: bool,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct DeliveryInvoice {
    pub expected_version: u64,
    pub company: String,
    pub currency: Currency,
    pub invoice_id: String,
    pub date: NaiveDate,
    pub due_date: Option<NaiveDate>,
    pub customer_id: String,
    pub customer_name: String,
    pub customer_po: Option<String>,
    pub revenue_account: String,
    pub lines: Vec<DeliveryLine>,
    pub tax_amount: String,
    #[serde(default)]
    pub tax_note: String,
    pub ship_to_street: Option<String>,
    pub ship_to_city: Option<String>,
    pub ship_to_state: Option<String>,
    pub ship_to_postal_code: Option<String>,
    pub ship_to_country: Option<String>,
    pub deposit_credit_applied: Option<String>,
}

fn stale() -> Error {
    Error::Conflict("Check the current order and its invoices before posting this delivery.".into())
}

impl DeliveryInvoice {
    fn check(&self, db: &TenantDb, order: &SalesOrderRecord, view: &OrderMargin) -> Result<()> {
        let expected = view
            .entries
            .iter()
            .filter(|e| matches!(e.kind.as_str(), "invoice" | "reversed"))
            .count()
            + 1;
        if self.expected_version != view.version
            || !view.can_invoice
            || self.invoice_id != format!("INV-{}-{expected}", order.id)
            || self.customer_id != order.customer_id.as_str()
            || self.currency != order.currency
            || self.lines.is_empty()
            || self.lines.len()
                != view
                    .lines
                    .iter()
                    .filter(|l| l.unbilled > Decimal::ZERO)
                    .count()
        {
            return Err(stale());
        }
        let mut checked = BTreeSet::new();
        for line in &self.lines {
            let source = order
                .lines
                .iter()
                .find(|l| l.line_no == line.line_no)
                .ok_or_else(stale)?;
            let delivered = view
                .lines
                .iter()
                .find(|l| l.line_no == line.line_no)
                .ok_or_else(stale)?;
            let service = source.service_visit().is_some()
                || db
                    .with_reader(|conn| {
                        MasterStore::get::<ItemRecord>(conn, source.item_id.as_str())
                    })?
                    .is_some_and(|row| {
                        row.company == order.company && row.data.kind == ItemKind::Service
                    });
            if !checked.insert(line.line_no)
                || line.quantity <= Decimal::ZERO
                || line.quantity != delivered.unbilled
                || line.unit_price != source.unit_price
                || line.part_id != source.item_id.as_str()
                || line.is_service != service
            {
                return Err(stale());
            }
        }
        Ok(())
    }
}

pub fn post_delivery_invoice(
    db: &Arc<TenantDb>,
    tenant_dir: &Path,
    caller: SalesOrdersCaller<'_>,
    id: &str,
    req: DeliveryInvoice,
) -> Result<OrderMargin> {
    if caller.is_agent {
        return Err(Error::Forbidden(
            "A person must post a delivery invoice.".into(),
        ));
    }
    let file = open(db, caller, id, Some(&req.company))?;
    let company = &file.order.company;
    check_permission(
        caller.actor,
        Permission::PostInvoice,
        company,
        Some(&file.order.plant_id),
    )?;
    let view = file.project(db, caller)?;
    let bytes = serde_json::to_vec(&req).map_err(|e| Error::Validation(e.to_string()))?;
    let digest = format!("{:x}", Sha256::digest(&bytes));
    for prior in &file.records {
        if let Evidence::Delivery {
            document_id,
            fingerprint,
            ..
        } = &prior.evidence
            && document_id == &req.invoice_id
        {
            if prior.order == id
                && fingerprint == &digest
                && view
                    .entries
                    .iter()
                    .any(|e| e.reference == *document_id && e.kind == "invoice")
            {
                return Ok(view);
            }
            return Err(stale());
        }
    }
    req.check(db, &file.order, &view)?;
    let ws = open_books_workspace(db, tenant_dir, company)
        .map_err(|e| Error::Internal(e.to_string()))?;
    let draft: CreateInvoiceV4Request = serde_json::from_slice(&bytes)
        .map_err(|e| Error::Validation(format!("Check the invoice details: {e}")))?;
    let (invoice, mut batch) = prepare_customer_invoice(&ws, caller.actor, draft)?;
    if batch.is_empty() {
        return Err(stale());
    }
    let delivery = Evidence::Delivery {
        document_id: invoice.invoice_id.clone(),
        line_numbers: req.lines.iter().map(|line| line.line_no).collect(),
        fingerprint: digest,
    };
    batch.push(EventEnvelope::new(
        company.clone(),
        Some(file.order.plant_id.clone()),
        &caller.actor.id,
        "sales",
        STREAM,
        company.as_str(),
        "margin.recorded",
        json!({"order_id": id, "evidence": delivery}),
    ));
    db.with_writer_tx(|tx| {
        if !MasterStore::get::<SalesOrderRecord>(tx, id)?
            .is_some_and(|row| row.version == file.order_version && row.status != "archived")
        {
            return Err(ErpError::Validation(
                "Delivery changed. Review the order before invoicing.".into(),
            ));
        }
        TenantDb::append_expected_in_tx(
            tx,
            &[
                (STREAM, company.as_str(), file.version),
                ("books_invoice", &invoice.invoice_id, 0),
                ("ar", &invoice.invoice_id, 0),
                ("journal", &invoice.journal_entry_id, 0),
            ],
            &batch,
        )?;
        Ok(())
    })?;
    order_margin(
        db,
        caller,
        id,
        MarginQuery {
            company: Some(req.company),
        },
    )
}
