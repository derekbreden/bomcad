use std::str::FromStr;

use bomcad_erp_core::{Actor, CompanyCode, ErpError, Permission};
use bomcad_platform_db::TenantDb;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::coa_templates::{MasterAccount, UpsertAccountInput};
use crate::governance::{
    FINANCE_MASTER_PERMS, MasterError, MasterResult, MasterWriteAction, WorkOrderWipLookup,
    authorize_any_for_company, authorize_read_for_company, is_agent_actor,
    is_bom_or_routing_released, parse_entity_slug, permissions_for_master_kind,
    permissions_for_sequence_prefix, require_human_with_any_permission,
    validate_master_create_governance, validate_master_update_governance,
    validate_sales_order_archive, validate_work_order_wip_archive,
};
use crate::schema::has_master_schema;
use crate::store::{ListPage, ListQuery, MasterStore, StoredEntity};
use crate::types::{
    BankConnectionRecord, BomRecord, BusinessProfile, CompanyRecord, CustomerRecord, EntityKind,
    FixedAssetRecord, ItemRecord, LoanRecord, MasterEntity, PlannedOrderRecord, PlantRecord,
    PurchaseOrderRecord, PurchaseRequisitionRecord, QuoteEstimateRecord, RecurringScheduleRecord,
    RoutingRecord, SalesOrderRecord, ServiceItemRecord, TaxProfileRecord, VendorRecord,
    WarehouseBinRecord, WorkCenterRecord, WorkOrderRecord,
};
use crate::where_used::compute_item_where_used;

macro_rules! dispatch_master_entity {
    ($kind:expr, $func:ident, $($arg:expr),+ $(,)?) => {
        match $kind {
            EntityKind::Company => $func::<CompanyRecord>($($arg),+),
            EntityKind::Plant => $func::<PlantRecord>($($arg),+),
            EntityKind::WarehouseBin => $func::<WarehouseBinRecord>($($arg),+),
            EntityKind::Customer => $func::<CustomerRecord>($($arg),+),
            EntityKind::Vendor => $func::<VendorRecord>($($arg),+),
            EntityKind::Item => $func::<ItemRecord>($($arg),+),
            EntityKind::ServiceItem => $func::<ServiceItemRecord>($($arg),+),
            EntityKind::Bom => $func::<BomRecord>($($arg),+),
            EntityKind::Routing => $func::<RoutingRecord>($($arg),+),
            EntityKind::WorkCenter => $func::<WorkCenterRecord>($($arg),+),
            EntityKind::SalesOrder => $func::<SalesOrderRecord>($($arg),+),
            EntityKind::QuoteEstimate => $func::<QuoteEstimateRecord>($($arg),+),
            EntityKind::WorkOrder => $func::<WorkOrderRecord>($($arg),+),
            EntityKind::PurchaseOrder => $func::<PurchaseOrderRecord>($($arg),+),
            EntityKind::PurchaseRequisition => $func::<PurchaseRequisitionRecord>($($arg),+),
            EntityKind::PlannedOrder => $func::<PlannedOrderRecord>($($arg),+),
            EntityKind::FixedAsset => $func::<FixedAssetRecord>($($arg),+),
            EntityKind::Loan => $func::<LoanRecord>($($arg),+),
            EntityKind::TaxProfile => $func::<TaxProfileRecord>($($arg),+),
            EntityKind::RecurringSchedule => $func::<RecurringScheduleRecord>($($arg),+),
            EntityKind::BankConnection => $func::<BankConnectionRecord>($($arg),+),
        }
    };
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct MasterListParams {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub include_archived: bool,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct AccountsListParams {
    #[serde(default)]
    pub company: Option<String>,
    #[serde(default)]
    pub include_inactive: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApplyCoaTemplateRequest {
    pub company: String,
    #[serde(alias = "template")]
    pub business_profile: BusinessProfile,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NextSequenceRequest {
    pub company: String,
    pub prefix: String,
    #[serde(default)]
    pub year: Option<i32>,
}

/// Quotes change only through the quote engine, which keeps their revisions and lifecycle.
fn quote_engine_only() -> MasterError {
    MasterError::Validation("Save quotes from Quotes or Money In.".into())
}

fn procurement_only() -> MasterError {
    MasterError::Validation("Save purchase orders from Purchasing.".into())
}

/// Stateless domain engine for master-data CRUD, governance, Chart of Accounts, sequences,
/// and reverse-BOM where-used queries backed by [`TenantDb`].
pub struct MasterEngine;

impl MasterEngine {
    pub fn list_entities(
        db: &TenantDb,
        actor: &Actor,
        kind_slug: &str,
        params: &MasterListParams,
    ) -> MasterResult<Value> {
        let kind = parse_entity_slug(kind_slug).ok_or_else(|| {
            MasterError::NotFound(format!("unknown master entity kind '{kind_slug}'"))
        })?;
        dispatch_master_entity!(kind, list_typed, db, actor, params)
    }

    pub fn get_entity(
        db: &TenantDb,
        actor: &Actor,
        kind_slug: &str,
        id: &str,
    ) -> MasterResult<Value> {
        if !actor.has_permission(Permission::ReadAll) {
            return Err(MasterError::Forbidden(
                "insufficient permission: read_all".into(),
            ));
        }
        let kind = parse_entity_slug(kind_slug).ok_or_else(|| {
            MasterError::NotFound(format!("unknown master entity kind '{kind_slug}'"))
        })?;
        dispatch_master_entity!(kind, get_typed, db, actor, id)
    }

    pub fn create_entity(
        db: &TenantDb,
        actor: &Actor,
        kind_slug: &str,
        payload: Value,
    ) -> MasterResult<Value> {
        if is_agent_actor(actor) {
            return Err(MasterError::Forbidden(
                "agent tokens are read-only on master data mutations".into(),
            ));
        }
        let kind = parse_entity_slug(kind_slug).ok_or_else(|| {
            MasterError::NotFound(format!("unknown master entity kind '{kind_slug}'"))
        })?;
        if kind == EntityKind::SalesOrder
            && payload["lines"].as_array().is_some_and(|lines| {
                lines.iter().any(|line| line["configuration_json"].get("pickup_hold").is_some())
            })
        {
            return Err(MasterError::Validation(
                "Hold the item at the counter so the available stock can be checked.".into(),
            ));
        }
        dispatch_master_entity!(kind, create_typed, db, actor, payload)
    }

    /// Check a new master record before including it in a larger transaction.
    pub fn prepare_create<T: MasterEntity>(
        db: &TenantDb,
        actor: &Actor,
        payload: Value,
    ) -> MasterResult<T> {
        if T::KIND == EntityKind::QuoteEstimate {
            return Err(quote_engine_only());
        }
        if T::KIND == EntityKind::PurchaseOrder {
            return Err(procurement_only());
        }
        let perms = permissions_for_master_kind(T::KIND, MasterWriteAction::Create);
        require_human_with_any_permission(actor, perms)?;
        validate_master_create_governance(db, actor, T::KIND, &payload)?;
        let entity: T = serde_json::from_value(payload)
            .map_err(|e| MasterError::Validation(format!("invalid {} payload: {e}", T::KIND)))?;
        authorize_any_for_company(actor, &CompanyCode::new(entity.company_code()), perms)?;
        Ok(entity)
    }

    pub fn update_entity(
        db: &TenantDb,
        actor: &Actor,
        kind_slug: &str,
        id: &str,
        expected_version: u64,
        payload: Value,
    ) -> MasterResult<Value> {
        Self::update_entity_with_wip(db, actor, kind_slug, id, expected_version, payload, None)
    }

    pub fn update_entity_with_wip(
        db: &TenantDb,
        actor: &Actor,
        kind_slug: &str,
        id: &str,
        expected_version: u64,
        payload: Value,
        wip_lookup: Option<WorkOrderWipLookup<'_>>,
    ) -> MasterResult<Value> {
        if is_agent_actor(actor) {
            return Err(MasterError::Forbidden(
                "agent tokens are read-only on master data mutations".into(),
            ));
        }
        let kind = parse_entity_slug(kind_slug).ok_or_else(|| {
            MasterError::NotFound(format!("unknown master entity kind '{kind_slug}'"))
        })?;
        if kind == EntityKind::QuoteEstimate {
            return Err(quote_engine_only());
        }
        if kind == EntityKind::PurchaseOrder {
            return Err(procurement_only());
        }
        require_human_with_any_permission(
            actor,
            permissions_for_master_kind(kind, MasterWriteAction::Update),
        )?;
        validate_master_update_governance(db, actor, kind, id, &payload, wip_lookup)?;
        let payload = if kind == EntityKind::SalesOrder {
            crate::sales_prices::prepare_edit(db, actor, id, payload)?
        } else {
            payload
        };
        dispatch_master_entity!(kind, update_typed, db, actor, id, expected_version, payload)
    }

    /// Pre-checks Released BOM/Routing immutability before optimistic-concurrency version parsing
    /// so unauthorized callers fail closed with `Forbidden` and immutable released revisions
    /// return `ReleasedRevisionConflict` even when `expected_version` is omitted.
    pub fn check_released_revision_immutability(
        db: &TenantDb,
        actor: &Actor,
        kind_slug: &str,
        id: &str,
        action: MasterWriteAction,
    ) -> MasterResult<()> {
        let Some(kind) = parse_entity_slug(kind_slug) else {
            return Ok(());
        };
        if !matches!(kind, EntityKind::Bom | EntityKind::Routing) {
            return Ok(());
        }
        if is_agent_actor(actor) {
            return Err(MasterError::Forbidden(
                "agent tokens are read-only on master data mutations".into(),
            ));
        }
        let perms = permissions_for_master_kind(kind, action);
        require_human_with_any_permission(actor, perms)?;

        match kind {
            EntityKind::Bom => {
                if let Some(existing) = db.with_reader(|conn| {
                    if !has_master_schema(conn)? {
                        return Ok(None);
                    }
                    MasterStore::get::<BomRecord>(conn, id)
                })? {
                    authorize_any_for_company(actor, &existing.data.company, perms)?;
                    if is_bom_or_routing_released(
                        db,
                        &existing.data.company,
                        existing.data.parent_item_id.as_str(),
                        existing.data.revision.as_str(),
                        existing.data.valid_from,
                        existing.data.valid_to,
                    )? {
                        let message = match action {
                            MasterWriteAction::Archive => {
                                "Released BOM cannot be archived; supersede it through an ECO instead"
                            }
                            _ => {
                                "Released BOM/Routing cannot be edited in place; create an ECO or a new Draft revision"
                            }
                        };
                        return Err(MasterError::ReleasedRevisionConflict {
                            message: message.into(),
                            details: json!({
                                "entity_kind": "bom",
                                "id": existing.data.id,
                                "part_id": existing.data.parent_item_id.as_str(),
                                "revision": existing.data.revision.as_str(),
                            }),
                        });
                    }
                }
            }
            EntityKind::Routing => {
                if let Some(existing) = db.with_reader(|conn| {
                    if !has_master_schema(conn)? {
                        return Ok(None);
                    }
                    MasterStore::get::<RoutingRecord>(conn, id)
                })? {
                    authorize_any_for_company(actor, &existing.data.company, perms)?;
                    if is_bom_or_routing_released(
                        db,
                        &existing.data.company,
                        existing.data.item_id.as_str(),
                        existing.data.revision.as_str(),
                        None,
                        None,
                    )? {
                        let message = match action {
                            MasterWriteAction::Archive => {
                                "Released Routing cannot be archived; supersede it through an ECO instead"
                            }
                            _ => {
                                "Released BOM/Routing cannot be edited in place; create an ECO or a new Draft revision"
                            }
                        };
                        return Err(MasterError::ReleasedRevisionConflict {
                            message: message.into(),
                            details: json!({
                                "entity_kind": "routing",
                                "id": existing.data.id,
                                "part_id": existing.data.item_id.as_str(),
                                "revision": existing.data.revision.as_str(),
                            }),
                        });
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn archive_entity(
        db: &TenantDb,
        actor: &Actor,
        kind_slug: &str,
        id: &str,
        expected_version: u64,
    ) -> MasterResult<Value> {
        Self::archive_entity_with_wip(db, actor, kind_slug, id, expected_version, None)
    }

    pub fn archive_entity_with_wip(
        db: &TenantDb,
        actor: &Actor,
        kind_slug: &str,
        id: &str,
        expected_version: u64,
        wip_lookup: Option<WorkOrderWipLookup<'_>>,
    ) -> MasterResult<Value> {
        if is_agent_actor(actor) {
            return Err(MasterError::Forbidden(
                "agent tokens are read-only on master data mutations".into(),
            ));
        }
        let kind = parse_entity_slug(kind_slug).ok_or_else(|| {
            MasterError::NotFound(format!("unknown master entity kind '{kind_slug}'"))
        })?;
        let perms = permissions_for_master_kind(kind, MasterWriteAction::Archive);
        require_human_with_any_permission(actor, perms)?;

        if kind == EntityKind::WorkOrder
            && let Some(existing) = db.with_reader(|conn| {
                if !has_master_schema(conn)? {
                    return Ok(None);
                }
                MasterStore::get::<WorkOrderRecord>(conn, id)
            })?
        {
            authorize_any_for_company(actor, &existing.data.company, perms)?;
            let live_ops = wip_lookup.and_then(|f| f(&existing.data.company, &existing.data.id));
            validate_work_order_wip_archive(&existing.data, live_ops.as_ref())?;
        } else if kind == EntityKind::SalesOrder
            && let Some(existing) = db.with_reader(|conn| {
                if !has_master_schema(conn)? {
                    return Ok(None);
                }
                MasterStore::get::<SalesOrderRecord>(conn, id)
            })?
        {
            authorize_any_for_company(actor, &existing.data.company, perms)?;
            validate_sales_order_archive(&existing.data)?;
            if existing.data.is_pickup_hold()
                && existing.data.status != crate::SalesOrderStatus::Cancelled
            {
                return Err(MasterError::Validation(
                    "Release the hold at the counter before archiving this order.".into(),
                ));
            }
        } else if matches!(kind, EntityKind::Bom | EntityKind::Routing) {
            Self::check_released_revision_immutability(
                db,
                actor,
                kind_slug,
                id,
                MasterWriteAction::Archive,
            )?;
        }

        let new_version = db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            if let Some(existing) = MasterStore::get_raw(tx, kind, id)? {
                authorize_any_for_company_erp(actor, &existing.company, perms)?;
            }
            MasterStore::archive(tx, kind, id, expected_version)
        })?;

        Ok(json!({
            "entity_kind": kind,
            "id": id,
            "status": "archived",
            "archived": true,
            "version": new_version,
        }))
    }

    pub fn restore_entity(
        db: &TenantDb,
        actor: &Actor,
        kind_slug: &str,
        id: &str,
        supplied_version: Option<u64>,
    ) -> MasterResult<Value> {
        if is_agent_actor(actor) {
            return Err(MasterError::Forbidden(
                "agent tokens are read-only on master data mutations".into(),
            ));
        }
        let kind = parse_entity_slug(kind_slug).ok_or_else(|| {
            MasterError::NotFound(format!("unknown master entity kind '{kind_slug}'"))
        })?;
        let perms = permissions_for_master_kind(kind, MasterWriteAction::Restore);
        require_human_with_any_permission(actor, perms)?;

        let (new_version, restored_status) = db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            let existing = MasterStore::get_raw(tx, kind, id)?
                .ok_or_else(|| ErpError::NotFound(format!("{kind}:{id}")))?;
            authorize_any_for_company_erp(actor, &existing.company, perms)?;
            let target_version = match supplied_version {
                Some(v) => v,
                None => {
                    if existing.status != "archived" {
                        return Err(ErpError::Validation(format!(
                            "{kind}:{id} is not archived (current status: '{}')",
                            existing.status
                        )));
                    }
                    existing.version
                }
            };
            let ver = MasterStore::restore(tx, kind, id, target_version)?;
            let status = MasterStore::get_raw(tx, kind, id)?
                .map(|r| r.status)
                .unwrap_or_else(|| "active".to_string());
            Ok((ver, status))
        })?;

        Ok(json!({
            "entity_kind": kind,
            "id": id,
            "restored": true,
            "archived": false,
            "status": restored_status,
            "version": new_version,
        }))
    }

    pub fn list_accounts(
        db: &TenantDb,
        actor: &Actor,
        params: &AccountsListParams,
    ) -> MasterResult<Value> {
        if !actor.has_permission(Permission::ReadAll) {
            return Err(MasterError::Forbidden(
                "insufficient permission: read_all".into(),
            ));
        }
        let Some(company) = resolve_company_for_accounts(
            db,
            actor,
            params.company.as_deref(),
            &[Permission::ReadAll],
        )?
        else {
            return Ok(json!({
                "company": Value::Null,
                "count": 0,
                "accounts": [],
            }));
        };
        let accounts = db.with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(Vec::new());
            }
            MasterStore::list_accounts(conn, &company, params.include_inactive)
        })?;
        Ok(json!({
            "company": company,
            "count": accounts.len(),
            "accounts": accounts,
        }))
    }

    pub fn get_account(
        db: &TenantDb,
        actor: &Actor,
        code: &str,
        company_opt: Option<&str>,
    ) -> MasterResult<MasterAccount> {
        if !actor.has_permission(Permission::ReadAll) {
            return Err(MasterError::Forbidden(
                "insufficient permission: read_all".into(),
            ));
        }
        let company =
            resolve_company_for_accounts(db, actor, company_opt, &[Permission::ReadAll])?
                .ok_or_else(|| {
                    MasterError::Validation("company query parameter is required".into())
                })?;
        let account = db
            .with_reader(|conn| {
                if !has_master_schema(conn)? {
                    return Ok(None);
                }
                MasterStore::get_account(conn, &company, code)
            })?
            .ok_or_else(|| {
                MasterError::NotFound(format!("account '{code}' not found in company '{company}'"))
            })?;
        Ok(account)
    }

    pub fn upsert_account(
        db: &TenantDb,
        actor: &Actor,
        input: &UpsertAccountInput,
    ) -> MasterResult<MasterAccount> {
        require_human_with_any_permission(actor, FINANCE_MASTER_PERMS)?;
        authorize_any_for_company(actor, &input.company, FINANCE_MASTER_PERMS)?;
        let account = db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::upsert_account(tx, input)
        })?;
        Ok(account)
    }

    pub fn put_account(
        db: &TenantDb,
        actor: &Actor,
        path_code: &str,
        input: &UpsertAccountInput,
    ) -> MasterResult<MasterAccount> {
        require_human_with_any_permission(actor, FINANCE_MASTER_PERMS)?;
        if input.code.as_str().trim() != path_code.trim() {
            return Err(MasterError::Validation(format!(
                "account code '{}' in body does not match path code '{}'",
                input.code.as_str(),
                path_code
            )));
        }
        authorize_any_for_company(actor, &input.company, FINANCE_MASTER_PERMS)?;
        let account = db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::upsert_account(tx, input)
        })?;
        Ok(account)
    }

    pub fn apply_coa_template(
        db: &TenantDb,
        actor: &Actor,
        req: &ApplyCoaTemplateRequest,
    ) -> MasterResult<Value> {
        require_human_with_any_permission(actor, FINANCE_MASTER_PERMS)?;
        let company = req.company.trim().to_string();
        if company.is_empty() {
            return Err(MasterError::Validation("company cannot be empty".into()));
        }
        authorize_any_for_company(actor, &CompanyCode::new(&company), FINANCE_MASTER_PERMS)?;
        let accounts = db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::seed_coa_for_profile(tx, &company, req.business_profile)
        })?;
        Ok(json!({
            "company": company,
            "business_profile": req.business_profile,
            "count": accounts.len(),
            "accounts": accounts,
        }))
    }

    pub fn deactivate_account(
        db: &TenantDb,
        actor: &Actor,
        code: &str,
        company_opt: Option<&str>,
    ) -> MasterResult<MasterAccount> {
        require_human_with_any_permission(actor, FINANCE_MASTER_PERMS)?;
        let company = resolve_company_for_accounts(db, actor, company_opt, FINANCE_MASTER_PERMS)?
            .ok_or_else(|| {
                MasterError::Validation("company query parameter is required".into())
            })?;

        let trimmed_code = code.trim();
        let balance = db
            .query_gl_balances(&CompanyCode::new(&company), None)?
            .into_iter()
            .filter(|row| row.account_code == trimmed_code)
            .fold(Decimal::ZERO, |acc, row| {
                let dr = Decimal::from_str(&row.functional_debit_str).unwrap_or(Decimal::ZERO);
                let cr = Decimal::from_str(&row.functional_credit_str).unwrap_or(Decimal::ZERO);
                acc + (dr - cr)
            });

        let deactivated = db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            MasterStore::deactivate_account(tx, &company, trimmed_code, balance)
        })?;
        Ok(deactivated)
    }

    pub fn next_sequence_number(
        db: &TenantDb,
        actor: &Actor,
        req: &NextSequenceRequest,
    ) -> MasterResult<Value> {
        if is_agent_actor(actor) {
            return Err(MasterError::Forbidden(
                "agent tokens are read-only on master data mutations".into(),
            ));
        }
        let company = req.company.trim().to_string();
        let prefix = req.prefix.trim().to_ascii_uppercase();
        if company.is_empty() {
            return Err(MasterError::Validation("company cannot be empty".into()));
        }
        if prefix.is_empty() {
            return Err(MasterError::Validation("prefix cannot be empty".into()));
        }
        let seq_perms = permissions_for_sequence_prefix(&prefix);
        require_human_with_any_permission(actor, seq_perms)?;
        authorize_any_for_company(actor, &CompanyCode::new(&company), seq_perms)?;

        let number = db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            match req.year {
                Some(year) => MasterStore::next_number_for_year(tx, &company, &prefix, year),
                None => MasterStore::next_number(tx, &company, &prefix),
            }
        })?;
        Ok(json!({
            "company": company,
            "prefix": prefix,
            "number": number,
        }))
    }

    pub fn item_where_used(
        db: &TenantDb,
        actor: &Actor,
        part_id: &str,
        company_opt: Option<&str>,
    ) -> MasterResult<Value> {
        if !actor.has_permission(Permission::ReadAll) {
            return Err(MasterError::Forbidden(
                "insufficient permission: read_all".into(),
            ));
        }
        let company =
            resolve_company_for_accounts(db, actor, company_opt, &[Permission::ReadAll])?
                .ok_or_else(|| {
                    MasterError::Validation("company query parameter is required".into())
                })?;
        compute_item_where_used(db, &company, part_id)
    }
}

fn authorize_any_for_company_erp(
    actor: &Actor,
    company: &CompanyCode,
    perms: &[Permission],
) -> bomcad_erp_core::ErpResult<()> {
    if is_agent_actor(actor) {
        let joined = perms
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("|");
        return Err(ErpError::Unauthorized {
            actor: actor.id.clone(),
            permission: joined,
            company: company.to_string(),
        });
    }
    bomcad_erp_core::Authorizer::check_any(actor, perms, company, None)
}

fn resolve_company_for_accounts(
    db: &TenantDb,
    actor: &Actor,
    requested: Option<&str>,
    perms: &[Permission],
) -> MasterResult<Option<String>> {
    let check = |co: &CompanyCode| -> MasterResult<()> {
        if perms == [Permission::ReadAll] {
            authorize_read_for_company(actor, co)
        } else {
            authorize_any_for_company(actor, co, perms)
        }
    };

    if let Some(co) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        check(&CompanyCode::new(co))?;
        return Ok(Some(co.to_string()));
    }
    if actor.allowed_companies.len() == 1 {
        let co = actor.allowed_companies[0].clone();
        check(&co)?;
        return Ok(Some(co.as_str().to_string()));
    }
    if let Ok(known) = db.known_companies() {
        for co in known {
            if check(&co).is_ok() {
                return Ok(Some(co.as_str().to_string()));
            }
        }
    }
    let companies: Vec<CompanyCode> = db.with_reader(|conn| {
        if !has_master_schema(conn)? {
            return Ok(Vec::new());
        }
        let page = MasterStore::list::<CompanyRecord>(conn, &ListQuery::default())?;
        Ok(page.items.into_iter().map(|i| i.company).collect())
    })?;
    for co in companies {
        if check(&co).is_ok() {
            return Ok(Some(co.as_str().to_string()));
        }
    }
    Ok(None)
}

fn create_typed<T: MasterEntity>(
    db: &TenantDb,
    actor: &Actor,
    payload: Value,
) -> MasterResult<Value> {
    let entity = MasterEngine::prepare_create::<T>(db, actor, payload)?;

    let stored: StoredEntity<T> = db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        MasterStore::create(tx, &entity)
    })?;
    Ok(serde_json::to_value(&stored).map_err(ErpError::from)?)
}

fn get_typed<T: MasterEntity>(db: &TenantDb, actor: &Actor, id: &str) -> MasterResult<Value> {
    let stored = db
        .with_reader(|conn| {
            if !has_master_schema(conn)? {
                return Ok(None);
            }
            MasterStore::get::<T>(conn, id)
        })?
        .ok_or_else(|| MasterError::NotFound(format!("{}:{id} not found", T::KIND)))?;

    authorize_read_for_company(actor, &stored.company)?;
    Ok(serde_json::to_value(&stored).map_err(ErpError::from)?)
}

fn update_typed<T: MasterEntity>(
    db: &TenantDb,
    actor: &Actor,
    path_id: &str,
    expected_version: u64,
    payload: Value,
) -> MasterResult<Value> {
    let entity: T = serde_json::from_value(payload)
        .map_err(|e| MasterError::Validation(format!("invalid {} payload: {e}", T::KIND)))?;
    if entity.entity_id().trim() != path_id.trim() {
        return Err(MasterError::Validation(format!(
            "entity id '{}' in body does not match path id '{}'",
            entity.entity_id(),
            path_id
        )));
    }
    let incoming_company = CompanyCode::new(entity.company_code());
    let perms = permissions_for_master_kind(T::KIND, MasterWriteAction::Update);
    authorize_any_for_company(actor, &incoming_company, perms)?;

    let stored: StoredEntity<T> = db.with_writer_tx(|tx| {
        MasterStore::init_schema(tx)?;
        if let Some(existing) = MasterStore::get_raw(tx, T::KIND, path_id)? {
            authorize_any_for_company_erp(actor, &existing.company, perms)?;
        }
        MasterStore::update(tx, &entity, expected_version)
    })?;
    Ok(serde_json::to_value(&stored).map_err(ErpError::from)?)
}

fn list_typed<T: MasterEntity>(
    db: &TenantDb,
    actor: &Actor,
    params: &MasterListParams,
) -> MasterResult<Value> {
    if !actor.has_permission(Permission::ReadAll) {
        return Err(MasterError::Forbidden(
            "insufficient permission: read_all".into(),
        ));
    }
    let requested_company = params
        .company
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref co) = requested_company {
        authorize_read_for_company(actor, &CompanyCode::new(co))?;
    }

    let limit = params.limit.unwrap_or(50).min(1_000);
    let offset = params.offset.unwrap_or(0);

    let has_schema = db.with_reader(has_master_schema)?;
    if !has_schema {
        let empty = ListPage::<StoredEntity<T>> {
            items: Vec::new(),
            total: 0,
            limit,
            offset,
        };
        return Ok(serde_json::to_value(&empty).map_err(ErpError::from)?);
    }

    let multi_company_restricted =
        requested_company.is_none() && actor.allowed_companies.len() > 1;
    if multi_company_restricted {
        let query = ListQuery {
            company: None,
            status: params.status.clone(),
            include_archived: params.include_archived,
            parent_id: params.parent_id.clone(),
            code: params.code.clone(),
            search: params.search.clone(),
            limit: Some(1_000),
            offset: 0,
        };
        let all_page = db.with_reader(|conn| MasterStore::list::<T>(conn, &query))?;
        let filtered: Vec<StoredEntity<T>> = all_page
            .items
            .into_iter()
            .filter(|item| actor.can_access_scope(&item.company, None))
            .collect();
        let total = filtered.len() as u64;
        let items: Vec<StoredEntity<T>> = filtered.into_iter().skip(offset).take(limit).collect();
        let page = ListPage {
            items,
            total,
            limit,
            offset,
        };
        return Ok(serde_json::to_value(&page).map_err(ErpError::from)?);
    }

    let effective_company = requested_company.or_else(|| {
        if actor.allowed_companies.len() == 1 {
            Some(actor.allowed_companies[0].as_str().to_string())
        } else {
            None
        }
    });

    let query = ListQuery {
        company: effective_company,
        status: params.status.clone(),
        include_archived: params.include_archived,
        parent_id: params.parent_id.clone(),
        code: params.code.clone(),
        search: params.search.clone(),
        limit: params.limit,
        offset,
    };
    let page = db.with_reader(|conn| MasterStore::list::<T>(conn, &query))?;
    Ok(serde_json::to_value(&page).map_err(ErpError::from)?)
}

#[cfg(test)]
mod tests {
    use bomcad_erp_core::{Actor, CompanyCode, Role};
    use bomcad_platform_db::TenantDb;
    use serde_json::json;

    use super::*;

    #[test]
    fn archive_blocks_released_bom_and_routing_but_allows_draft_revisions() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let eng = Actor {
            id: "eng-1".into(),
            display_name: "Kelly Engineer".into(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![CompanyCode::new("US01")],
            allowed_plants: vec![],
        };

        MasterEngine::create_entity(
            &db,
            &eng,
            "items",
            json!({
                "id": "BRK-200",
                "company": "US01",
                "sku": "BRK-200",
                "name": "Mounting Bracket",
                "kind": "manufactured",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "12.000000",
                "default_sell_price": "30.00",
                "revision": "A"
            }),
        )
        .expect("create item");

        MasterEngine::create_entity(
            &db,
            &eng,
            "boms",
            json!({
                "id": "BOM-BRK-A",
                "company": "US01",
                "plant_id": "US-01",
                "parent_item_id": "BRK-200",
                "revision": "A",
                "base_qty": "1",
                "lines": []
            }),
        )
        .expect("create released bom");
        MasterEngine::create_entity(
            &db,
            &eng,
            "boms",
            json!({
                "id": "BOM-BRK-DRAFT",
                "company": "US01",
                "plant_id": "US-01",
                "parent_item_id": "BRK-200",
                "revision": "DRAFT",
                "base_qty": "1",
                "lines": []
            }),
        )
        .expect("create draft bom");
        MasterEngine::create_entity(
            &db,
            &eng,
            "routings",
            json!({
                "id": "RTG-BRK-A",
                "company": "US01",
                "plant_id": "US-01",
                "item_id": "BRK-200",
                "revision": "A",
                "ops": []
            }),
        )
        .expect("create released routing");
        MasterEngine::create_entity(
            &db,
            &eng,
            "routings",
            json!({
                "id": "RTG-BRK-DRAFT",
                "company": "US01",
                "plant_id": "US-01",
                "item_id": "BRK-200",
                "revision": "DRAFT",
                "ops": []
            }),
        )
        .expect("create draft routing");

        assert!(matches!(
            MasterEngine::archive_entity(&db, &eng, "boms", "BOM-BRK-A", 1),
            Err(MasterError::ReleasedRevisionConflict { .. })
        ));
        assert!(matches!(
            MasterEngine::archive_entity(&db, &eng, "routings", "RTG-BRK-A", 1),
            Err(MasterError::ReleasedRevisionConflict { .. })
        ));

        let archived_bom =
            MasterEngine::archive_entity(&db, &eng, "boms", "BOM-BRK-DRAFT", 1).expect("draft bom");
        assert_eq!(archived_bom["archived"], true);
        let archived_rtg = MasterEngine::archive_entity(&db, &eng, "routings", "RTG-BRK-DRAFT", 1)
            .expect("draft routing");
        assert_eq!(archived_rtg["archived"], true);

        // Pre-version immutability check enforces ReleasedRevisionConflict for released revisions
        // and Forbidden for unauthorized roles.
        assert!(matches!(
            MasterEngine::check_released_revision_immutability(
                &db,
                &eng,
                "boms",
                "BOM-BRK-A",
                MasterWriteAction::Archive,
            ),
            Err(MasterError::ReleasedRevisionConflict { .. })
        ));
        assert!(matches!(
            MasterEngine::check_released_revision_immutability(
                &db,
                &eng,
                "routings",
                "RTG-BRK-A",
                MasterWriteAction::Update,
            ),
            Err(MasterError::ReleasedRevisionConflict { .. })
        ));
        let sales_rep = Actor {
            id: "shari".into(),
            display_name: "Shari Sales".into(),
            roles: vec![Role::SalesRep],
            allowed_companies: vec![CompanyCode::new("US01")],
            allowed_plants: vec![],
        };
        assert!(matches!(
            MasterEngine::check_released_revision_immutability(
                &db,
                &sales_rep,
                "boms",
                "BOM-BRK-A",
                MasterWriteAction::Archive,
            ),
            Err(MasterError::Forbidden(_))
        ));
    }

    #[test]
    fn archive_blocks_shipped_sales_orders_and_allows_unshipped_orders() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let admin = Actor::system_admin("admin-1");

        db.with_writer_tx(|tx| {
            MasterStore::init_schema(tx)?;
            Ok(())
        })
        .expect("init schema");

        for (so_id, status, qty_shipped) in [
            ("SO-ARCH-PARTIAL", "partially_shipped", "4"),
            ("SO-ARCH-SHIPPED", "shipped", "10"),
            ("SO-ARCH-INVOICED", "invoiced", "10"),
            ("SO-ARCH-LINE-SHIP", "confirmed", "2"),
        ] {
            let so: SalesOrderRecord = serde_json::from_value(json!({
                "id": so_id,
                "company": "US01",
                "plant_id": "P100",
                "customer_id": "CUST-01",
                "order_date": "2026-06-01",
                "requested_date": "2026-06-15",
                "currency": "USD",
                "status": status,
                "lines": [{
                    "line_no": 1,
                    "item_id": "PART-A",
                    "description": "Valve",
                    "qty_ordered": "10",
                    "qty_shipped": qty_shipped,
                    "unit": "ea",
                    "unit_price": "100.00"
                }]
            }))
            .expect("so fixture");
            db.with_writer_tx(|tx| MasterStore::create(tx, &so).map(|_| ()))
                .expect("seed sales order");
            assert!(
                matches!(
                    MasterEngine::archive_entity(&db, &admin, "sales-orders", so_id, 1),
                    Err(MasterError::Conflict { .. })
                ),
                "expected Conflict archiving {so_id}"
            );
        }

        let unshipped: SalesOrderRecord = serde_json::from_value(json!({
            "id": "SO-ARCH-UNSHIPPED",
            "company": "US01",
            "plant_id": "P100",
            "customer_id": "CUST-01",
            "order_date": "2026-06-01",
            "requested_date": "2026-06-15",
            "currency": "USD",
            "status": "cancelled",
            "lines": [{
                "line_no": 1,
                "item_id": "PART-A",
                "description": "Valve",
                "qty_ordered": "10",
                "qty_shipped": "0",
                "unit": "ea",
                "unit_price": "100.00"
            }]
        }))
        .expect("unshipped so fixture");
        db.with_writer_tx(|tx| MasterStore::create(tx, &unshipped).map(|_| ()))
            .expect("seed unshipped order");
        let archived = MasterEngine::archive_entity(&db, &admin, "sales-orders", "SO-ARCH-UNSHIPPED", 1)
            .expect("unshipped order archives cleanly");
        assert_eq!(archived["archived"], true);
    }

    #[test]
    fn create_rejects_duplicate_released_bom_and_routing_but_allows_new_revision_or_plant() {
        let db = TenantDb::open_in_memory().expect("in-memory db");
        let eng = Actor {
            id: "eng-create".into(),
            display_name: "Kelly Engineer".into(),
            roles: vec![Role::Engineer],
            allowed_companies: vec![CompanyCode::new("US01")],
            allowed_plants: vec![],
        };

        MasterEngine::create_entity(
            &db,
            &eng,
            "items",
            json!({
                "id": "VLV-100",
                "company": "US01",
                "sku": "VLV-100",
                "name": "Control Valve",
                "kind": "manufactured",
                "base_unit": "ea",
                "standard_unit_cost_6dp": "40.000000",
                "default_sell_price": "95.00",
                "revision": "A"
            }),
        )
        .expect("create released item");

        MasterEngine::create_entity(
            &db,
            &eng,
            "boms",
            json!({
                "id": "BOM-P100-VLV-A",
                "company": "US01",
                "plant_id": "P100",
                "parent_item_id": "VLV-100",
                "revision": "A",
                "alt_bom": "",
                "base_qty": "1",
                "lines": []
            }),
        )
        .expect("create initial released bom");

        for (dup_id, rev) in [("BOM-P100-VLV-A-DUP", "A"), ("BOM-P100-VLV-REVA", "Rev A")] {
            let err = MasterEngine::create_entity(
                &db,
                &eng,
                "boms",
                json!({
                    "id": dup_id,
                    "company": "US01",
                    "plant_id": "P100",
                    "parent_item_id": "VLV-100",
                    "revision": rev,
                    "alt_bom": "",
                    "base_qty": "1",
                    "lines": []
                }),
            )
            .expect_err("duplicate released bom rejected");
            assert!(
                matches!(err, MasterError::ReleasedRevisionConflict { ref message, .. } if message.contains("ECO")),
                "expected ReleasedRevisionConflict mentioning ECO for {dup_id}, got {err:?}"
            );
        }

        // New revision, alternate BOM, and different plant remain allowed.
        for (id, plant, rev, alt_bom) in [
            ("BOM-P100-VLV-B", "P100", "B", ""),
            ("BOM-P100-VLV-DRAFT", "P100", "DRAFT", ""),
            ("BOM-P200-VLV-A", "P200", "A", ""),
            ("BOM-P100-VLV-A-ALT2", "P100", "A", "02"),
        ] {
            MasterEngine::create_entity(
                &db,
                &eng,
                "boms",
                json!({
                    "id": id,
                    "company": "US01",
                    "plant_id": plant,
                    "parent_item_id": "VLV-100",
                    "revision": rev,
                    "alt_bom": alt_bom,
                    "base_qty": "1",
                    "lines": []
                }),
            )
            .unwrap_or_else(|e| panic!("expected BOM {id} to succeed: {e:?}"));
        }

        MasterEngine::create_entity(
            &db,
            &eng,
            "routings",
            json!({
                "id": "RTG-P100-VLV-A",
                "company": "US01",
                "plant_id": "P100",
                "item_id": "VLV-100",
                "revision": "A",
                "ops": []
            }),
        )
        .expect("create initial released routing");

        for (dup_id, rev) in [("RTG-P100-VLV-A-DUP", "A"), ("RTG-P100-VLV-REVA", "Rev A")] {
            let err = MasterEngine::create_entity(
                &db,
                &eng,
                "routings",
                json!({
                    "id": dup_id,
                    "company": "US01",
                    "plant_id": "P100",
                    "item_id": "VLV-100",
                    "revision": rev,
                    "ops": []
                }),
            )
            .expect_err("duplicate released routing rejected");
            assert!(
                matches!(err, MasterError::ReleasedRevisionConflict { ref message, .. } if message.contains("ECO")),
                "expected ReleasedRevisionConflict mentioning ECO for {dup_id}, got {err:?}"
            );
        }

        for (id, plant, rev) in [
            ("RTG-P100-VLV-B", "P100", "B"),
            ("RTG-P100-VLV-DRAFT", "P100", "DRAFT"),
            ("RTG-P200-VLV-A", "P200", "A"),
        ] {
            MasterEngine::create_entity(
                &db,
                &eng,
                "routings",
                json!({
                    "id": id,
                    "company": "US01",
                    "plant_id": plant,
                    "item_id": "VLV-100",
                    "revision": rev,
                    "ops": []
                }),
            )
            .unwrap_or_else(|e| panic!("expected Routing {id} to succeed: {e:?}"));
        }

        // Unreleased BOM (effective date in the past releases it even without item.revision).
        MasterEngine::create_entity(
            &db,
            &eng,
            "boms",
            json!({
                "id": "BOM-P100-UNREL-1",
                "company": "US01",
                "plant_id": "P100",
                "parent_item_id": "PROTO-9",
                "revision": "A",
                "valid_from": "2026-01-01",
                "base_qty": "1",
                "lines": []
            }),
        )
        .expect("create dated released bom");
        let dated_dup = MasterEngine::create_entity(
            &db,
            &eng,
            "boms",
            json!({
                "id": "BOM-P100-UNREL-2",
                "company": "US01",
                "plant_id": "P100",
                "parent_item_id": "PROTO-9",
                "revision": "A",
                "base_qty": "1",
                "lines": []
            }),
        )
        .expect_err("duplicate of effective-dated released bom rejected");
        assert!(matches!(
            dated_dup,
            MasterError::ReleasedRevisionConflict { .. }
        ));
    }
}
