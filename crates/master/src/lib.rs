//! Unified 21-entity transactional CRUD master data layer, auto-numbering sequences,
//! and industry-specific Chart of Accounts templates over tenant SQLite WAL connections.

pub mod coa_templates;
pub mod schema;
pub mod store;
pub mod types;

pub use coa_templates::{
    CoaTemplateAccount, MasterAccount, UpsertAccountInput, account_type_from_str,
    account_type_to_str, ag_farm_schedule_f_line_hint, ag_farm_template_account,
    coa_template_for_profile, template_account_for_profile,
};
pub use schema::{MASTER_SCHEMA_SQL, ensure_master_schema};
pub use store::{ListPage, ListQuery, MasterStore, StoredEntity};
pub use types::*;
