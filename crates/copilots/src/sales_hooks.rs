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
        let mut bus = ProposalBus::replay(db)?;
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
        let record = bus.propose(db, actor, stage_req, &ctx)?;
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
