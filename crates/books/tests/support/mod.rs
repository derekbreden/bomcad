//! A company's books in a new workspace, for the Books integration tests.

use std::path::Path;
use std::sync::Arc;

use bomcad_books::{BooksWorkspace, CompanyDetails, default_books_accounts};
use bomcad_erp_core::ErpResult;
use bomcad_master::{BusinessProfile, CompanyRecord, MasterStore, UpsertAccountInput};
use bomcad_platform_db::TenantDb;

/// A company with `details`, its record and the Books chart of accounts in a new workspace
/// under `dir`.
pub fn books(dir: impl AsRef<Path>, details: CompanyDetails) -> ErpResult<BooksWorkspace> {
    let dir = dir.as_ref();
    std::fs::create_dir_all(dir)?;
    let db = Arc::new(TenantDb::open(dir.join("workspace.sqlite"))?);
    let record = CompanyRecord {
        company_code: details.company_code.clone(),
        legal_name: details.legal_name,
        business_profile: BusinessProfile::SmbGeneral,
        base_currency: details.currency,
        fiscal_year_start_month: details.fiscal_year_start_month,
        tax_id: details.tax_id.unwrap_or_default(),
        street: details.street.unwrap_or_default(),
        city: details.city.unwrap_or_default(),
        state: details.state.unwrap_or_default(),
        postal_code: details.postal_code.unwrap_or_default(),
        country_iso2: details.country_iso2,
        phone: None,
        email: None,
        website: None,
        remit_to_note: None,
        logo_base64: None,
        show_barcode: false,
        multi_entity_group_id: None,
    };
    db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::create(tx, &record)?;
        for account in default_books_accounts().into_values() {
            MasterStore::upsert_account(
                tx,
                &UpsertAccountInput {
                    code: account.code,
                    company: record.company_code.clone(),
                    name: account.name,
                    account_type: account.account_type,
                    parent_code: account.parent_code,
                    role: Some(account.role.to_master_role_str().to_string()),
                    tax_line_hint: account.tax_line_hint,
                    is_control: account.is_system,
                    is_active: account.active,
                },
            )?;
        }
        Ok(())
    })?;
    BooksWorkspace::open_on_tenant_db(db, details.company_code, dir.join("attachments"), None)
}

/// `company`'s books opened again from the workspace under `dir`.
pub fn reopen(dir: impl AsRef<Path>, company: &str) -> ErpResult<BooksWorkspace> {
    let dir = dir.as_ref();
    let db = Arc::new(TenantDb::open(dir.join("workspace.sqlite"))?);
    BooksWorkspace::open_on_tenant_db(db, company.into(), dir.join("attachments"), None)
}
