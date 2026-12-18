//! Unified 21-entity transactional CRUD master data layer, auto-numbering sequences,
//! and industry-specific Chart of Accounts templates over tenant SQLite WAL connections.

pub mod coa_templates;
mod customer_document;
pub mod eco_workflows;
pub mod governance;
mod sales_prices;
pub mod schema;
pub mod service;
pub mod store;
pub mod types;
pub mod where_used;

pub use coa_templates::{
    CoaTemplateAccount, MasterAccount, UpsertAccountInput, account_type_from_str,
    account_type_to_str, ag_farm_schedule_f_line_hint, ag_farm_template_account,
    coa_template_for_profile, template_account_for_profile,
};
pub use customer_document::CustomerDocument;
pub use eco_workflows::{
    EcoWorkflowChecklistTemplate, EcoWorkflowSnapshot, EcoWorkflowStage,
    capture_eco_workflow_snapshot, encode_workflow_stages_json, ensure_default_eco_workflows,
    extract_at_mentions, load_all_eco_workflow_snapshots, load_eco_workflow_snapshot,
    parse_workflow_artifacts, parse_workflow_checklist_templates, parse_workflow_stages,
    parse_workflow_stages_and_sla, parse_workflow_stages_sla_and_version, serialize_eco_comment,
    serialize_eco_workflow, snapshot_from_workflow_row, workflow_row_from_snapshot,
};
pub use governance::{
    FINANCE_MASTER_PERMS, LiveWorkOrderWipSnapshot, MASTER_ANY_WRITE_PERMS, MasterError,
    MasterResult, MasterWriteAction, WorkOrderWipLookup, check_item_mmsta_block,
    check_item_mmsta_block_db, parse_entity_slug, permissions_for_master_kind,
    permissions_for_sequence_prefix,
};
pub use schema::{MASTER_SCHEMA_SQL, ensure_master_schema, has_master_schema};
pub use service::{
    AccountsListParams, ApplyCoaTemplateRequest, MasterEngine, MasterListParams,
    NextSequenceRequest,
};
pub use store::{ListPage, ListQuery, MasterStore, StoredEntity};
pub use types::*;
pub use where_used::compute_item_where_used;
