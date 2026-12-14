use std::str::FromStr;

use bomcad_erp_core::{Actor, CompanyCode, ErpError, Permission};
use bomcad_platform_db::TenantDb;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::coa_templates::{MasterAccount, UpsertAccountInput};
use crate::governance::{
    FINANCE_MASTER_PERMS, MasterError, MasterResult, MasterWriteAction, WorkOrderWipLookup,
    authorize_any_for_company, authorize_read_for_company, is_agent_actor, parse_entity_slug,
    permissions_for_master_kind, permissions_for_sequence_prefix,
    require_human_with_any_permission, validate_master_create_governance,
    validate_master_update_governance, validate_work_order_wip_archive,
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
        require_human_with_any_permission(
            actor,
            permissions_for_master_kind(kind, MasterWriteAction::Create),
        )?;
        validate_master_create_governance(db, actor, kind, &payload)?;
        dispatch_master_entity!(kind, create_typed, db, actor, payload)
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
        require_human_with_any_permission(
            actor,
            permissions_for_master_kind(kind, MasterWriteAction::Update),
        )?;
        validate_master_update_governance(db, actor, kind, id, &payload, wip_lookup)?;
        dispatch_master_entity!(kind, update_typed, db, actor, id, expected_version, payload)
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
    let entity: T = serde_json::from_value(payload)
        .map_err(|e| MasterError::Validation(format!("invalid {} payload: {e}", T::KIND)))?;
    let company = CompanyCode::new(entity.company_code());
    let perms = permissions_for_master_kind(T::KIND, MasterWriteAction::Create);
    authorize_any_for_company(actor, &company, perms)?;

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
