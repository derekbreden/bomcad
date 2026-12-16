//! Sales workbench integration bridge backed by `ProposalBus` and `BooksWorkspace`.

use std::path::Path;
use std::sync::Arc;

use bomcad_books::list_customer_invoices;
use bomcad_erp_core::{Actor, CompanyCode};
use bomcad_platform_db::TenantDb;
use bomcad_sales::workbench::{
    BooksCustomerInvoiceRow, SalesProposalStageInput, SalesWorkbenchHooks, StagedProposalSummary,
    WorkbenchError, WorkbenchResult,
};
use chrono::NaiveDate;

use crate::proposal_bus::{ProposalBus, ProposalKind, StageProposalRequest, VerificationContext};
use crate::service::open_tenant_books_workspace;

/// Default `SalesWorkbenchHooks` implementation wiring proposal staging to `ProposalBus`
/// and customer AR invoice queries to `BooksWorkspace`.
#[derive(Debug, Default, Clone, Copy)]
pub struct CopilotSalesWorkbenchHooks;

impl SalesWorkbenchHooks for CopilotSalesWorkbenchHooks {
    fn stage_proposal(
        &self,
        db: &TenantDb,
        actor: &Actor,
        input: SalesProposalStageInput,
    ) -> WorkbenchResult<StagedProposalSummary> {
        let ctx = VerificationContext::from_tenant_db(db, &input.company)?;
        let mut bus = ProposalBus::for_tenant(db)?;
        let required_roles = if input.required_roles.is_empty() {
            ProposalKind::parse(&input.kind)
                .map(ProposalKind::default_required_roles)
                .unwrap_or_default()
        } else {
            input.required_roles
        };
        let stage_req = StageProposalRequest {
            id: None,
            area: input.area,
            kind: input.kind,
            company: input.company,
            plant: input.plant,
            title: input.title,
            summary: input.summary,
            source: input.source,
            required_roles,
            payload: input.payload,
            tenant_slug: Some(input.tenant_slug),
        };
        let pending = (stage_req.kind == "pricing_approval")
            .then(|| {
                bus.list().into_iter().find(|prior| {
                    !prior.status.is_terminal()
                        && prior.company == stage_req.company
                        && prior.kind == stage_req.kind
                        && prior.payload["sales_order_id"] == stage_req.payload["sales_order_id"]
                        && prior.payload["terms"] == stage_req.payload["terms"]
                })
            })
            .flatten();
        let record = match pending {
            Some(record) => record,
            None => bus.propose(db, actor, stage_req, &ctx)?,
        };
        let proposal_json = serde_json::to_value(&record)
            .map_err(|e| WorkbenchError::Internal(format!("serializing proposal: {e}")))?;
        let verification_json = serde_json::to_value(&record.verification)
            .map_err(|e| WorkbenchError::Internal(format!("serializing verification: {e}")))?;
        let deep_link_json = serde_json::to_value(&record.deep_link)
            .map_err(|e| WorkbenchError::Internal(format!("serializing deep link: {e}")))?;
        Ok(StagedProposalSummary {
            id: record.id,
            area: record.area.as_str().to_string(),
            kind: record.kind,
            company: record.company.as_str().to_string(),
            status: record.status.as_str().to_string(),
            proposal_json,
            verification_json,
            deep_link_json,
        })
    }

    fn list_customer_ar_invoices(
        &self,
        db: &Arc<TenantDb>,
        _tenant_slug: &str,
        tenant_dir: &Path,
        company: &CompanyCode,
        as_of: NaiveDate,
    ) -> Vec<BooksCustomerInvoiceRow> {
        let Ok(ws) = open_tenant_books_workspace(db, tenant_dir, company) else {
            return Vec::new();
        };
        let Ok(report) = list_customer_invoices(&ws, as_of) else {
            return Vec::new();
        };
        report
            .invoices
            .into_iter()
            .map(|inv| BooksCustomerInvoiceRow {
                invoice_id: inv.invoice_id,
                customer_id: inv.customer_id,
                customer_name: inv.customer_name,
                date: inv.date,
                due_date: inv.due_date,
                subtotal: inv.subtotal,
                tax_amount: inv.tax_amount,
                grand_total: inv.grand_total,
                open_amount: inv.open_amount,
                status: inv.status,
                days_past_due: inv.days_past_due,
                customer_po: inv.customer_po,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bomcad_books::ActionSignOff;
    use bomcad_erp_core::{Currency, Unit};
    use bomcad_master::{MasterEngine, MasterStore, SalesOrderRecord, SalesOrderStatus};
    use bomcad_sales::workbench::{
        UpsertPriceListRequest, WorkbenchCaller, evaluate_sales_order_diagnostics,
        request_pricing_approval, upsert_price_list,
    };
    use serde_json::json;

    #[test]
    fn only_the_current_line_price_can_be_approved_and_applied() {
        let db = TenantDb::open_in_memory().unwrap();
        let actor = Actor::system_admin("shari");
        let caller = WorkbenchCaller {
            actor: &actor,
            display_name: "Shari",
            is_agent: false,
        };
        let id = "SO-2026-1003";
        upsert_price_list(&db, &caller, UpsertPriceListRequest {
            company: Some("MH01".into()), id: "LIST".into(), name: "Catalog".into(),
            currency: Some("USD".into()), valid_from: None, valid_to: None,
            entries: json!([{"part_id":"MHC-SOL-01", "base_unit_price":"78.00","max_discount_pct":"15"}]),
            discount_rules: vec![],
        }).unwrap();
        let order: SalesOrderRecord = serde_json::from_value(json!({
            "id": id, "company":"MH01", "plant_id":"P100", "customer_id":"NORTHSTAR",
            "order_date":"2026-12-15", "requested_date":"2026-12-30",
            "currency":Currency::USD, "status":SalesOrderStatus::Confirmed,
            "lines":[
                {"line_no":1,"item_id":"MHC-SOL-01","description":"Solenoid", "unit":Unit::Ea,
                 "qty_ordered":"3","qty_shipped":"0","unit_price":"78"},
                {"line_no":2,"item_id":"MHC-SOL-01","description":"Spare", "unit":Unit::Ea,
                 "qty_ordered":"2","qty_shipped":"0","unit_price":"7.80"}
            ]
        }))
        .unwrap();
        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::create(tx, &order)?;
            Ok(())
        })
        .unwrap();
        let read = || {
            db.with_reader(|conn| MasterStore::get::<SalesOrderRecord>(conn, id))
                .unwrap()
                .unwrap()
        };
        let edit = |value: &str| {
            let current = read();
            let mut data = serde_json::to_value(current.data).unwrap();
            data["lines"][1]["unit_price"] = json!(value);
            data["notes"] = json!([]);
            MasterEngine::update_entity(&db, &actor, "sales-orders", id, current.version, data)
                .unwrap();
        };
        let diagnostics = || evaluate_sales_order_diagnostics(&db, "MH01", &read().data).unwrap();
        let request = |line: u32| {
            request_pricing_approval(
                &db,
                "factory",
                &caller,
                id,
                serde_json::from_value(
                    json!({"company":"MH01","line_no":line, "item_id":"MHC-SOL-01"}),
                )
                .unwrap(),
                &CopilotSalesWorkbenchHooks,
            )
        };
        assert!(request(1).is_err());
        let old = request(2).unwrap().payload["proposal_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(request(2).unwrap().payload["proposal_id"], old);
        assert_eq!(read().data.notes.len(), 1);
        assert!(
            diagnostics()
                .blockers
                .iter()
                .any(|b| b.line_no == Some(2) && b.price_request.as_ref() == Some(&old))
        );
        let mut stale = ProposalBus::for_tenant(&db).unwrap();
        let approver = Actor::system_admin("finance");
        stale.approve(&db, &old, &approver, None).unwrap();
        edit("78");
        assert!(read().data.notes[0].resolved);
        assert!(!diagnostics().price_pending);
        assert!(ProposalBus::for_tenant(&db).unwrap().get(&old).is_none());
        edit("7.80");
        assert!(
            stale
                .execute_on_tenant(
                    &db,
                    None,
                    &old,
                    &approver,
                    ActionSignOff::owner_confirmed(&approver.id)
                )
                .is_err()
        );
        assert!(diagnostics().price_pending);
        edit("5");
        let valid = request(2).unwrap().payload["proposal_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(old, valid);
        let mut bus = ProposalBus::for_tenant(&db).unwrap();
        bus.approve(&db, &valid, &approver, None).unwrap();
        bus.execute_on_tenant(
            &db,
            None,
            &valid,
            &approver,
            ActionSignOff::owner_confirmed(&approver.id),
        )
        .unwrap();
        assert!(!diagnostics().price_pending);
        assert!(
            read()
                .data
                .notes
                .iter()
                .any(|n| n.body.contains("7.80") && n.body.contains("78 USD"))
        );
        edit("78");
        edit("5");
        assert!(diagnostics().price_pending);
    }
}
