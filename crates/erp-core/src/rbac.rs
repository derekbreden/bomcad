use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{ErpError, ErpResult};
use crate::org::{CompanyCode, PlantId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Admin,
    Engineer,
    Buyer,
    Planner,
    WarehouseOperator,
    ShopFloorOperator,
    SalesRep,
    Cashier,
    Accountant,
    QualityInspector,
    Auditor,
    Agent,
}

impl Role {
    /// Exhaustive list of every built-in RBAC role (used by authorization matrices and tests).
    pub const ALL: &'static [Role] = &[
        Role::Admin,
        Role::Engineer,
        Role::Buyer,
        Role::Planner,
        Role::WarehouseOperator,
        Role::ShopFloorOperator,
        Role::SalesRep,
        Role::Cashier,
        Role::Accountant,
        Role::QualityInspector,
        Role::Auditor,
        Role::Agent,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    ReadAll,
    WriteDraft,
    PostStock,
    /// Inventory counts, shrinkage/scrap write-offs, internal use, opening stock, cost revaluations,
    /// and stock movement reversals — separated from `PostStock` so counter cashiers can sell and
    /// reserve stock without writing off or reversing inventory.
    AdjustStock,
    ApprovePo,
    PostJournal,
    ClosePeriod,
    ApproveEco,
    ReleaseProduction,
    PostInvoice,
    /// Collect customer payments at the counter or against open AR invoices without granting
    /// general ledger journal, period-close, or financial export privileges.
    CollectPayment,
    /// Override a catalog sell price or sell below item cost at the counter without manager sign-off.
    OverridePrice,
    ConfigureQuote,
    WriteSales,
    /// Engineering master data: Parts/Items, BOMs, Routings, Revisions, CAD/PDM.
    EditEngineeringMaster,
    /// Planning & scheduling master data: MM02 MRP 1–4 fields, Work Centers, Requisitions, WOs.
    EditPlanningParams,
    /// Procurement master data: Vendors, PIRs, Purchase Orders.
    ManageProcurementMaster,
    /// Finance master data: Chart of Accounts, Tax settings, Fixed Assets, Loans.
    ManageFinanceMaster,
    /// Quality Management: Inspections, Gauges, NCRs, MRB Dispositions, CAPAs, Quality Holds.
    /// Explicitly decoupled from `PostStock` so QA cannot ship/receive inventory and
    /// Warehouse/ShopFloor cannot issue MRB concessions or close CAPAs.
    ManageQuality,
    /// Read company financial statements, general ledger, bank statements, AP/bills, and attachments.
    /// Separated from `ReadAll` so counter cashiers and shop-floor staff cannot view owner earnings or bank activity.
    ReadFinancials,
    /// Sensitive financial & statutory exports: CPA ZIP, 1099-IRIS/TINs, Payroll summaries.
    ExportFinancials,
    /// Legacy broad master-data permission reserved exclusively for `Role::Admin`.
    ManageMasterData,
    RunSimulation,
    Admin,
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::ReadAll => "read_all",
            Self::WriteDraft => "write_draft",
            Self::PostStock => "post_stock",
            Self::AdjustStock => "adjust_stock",
            Self::ApprovePo => "approve_po",
            Self::PostJournal => "post_journal",
            Self::ClosePeriod => "close_period",
            Self::ApproveEco => "approve_eco",
            Self::ReleaseProduction => "release_production",
            Self::PostInvoice => "post_invoice",
            Self::CollectPayment => "collect_payment",
            Self::OverridePrice => "override_price",
            Self::ConfigureQuote => "configure_quote",
            Self::WriteSales => "write_sales",
            Self::EditEngineeringMaster => "edit_engineering_master",
            Self::EditPlanningParams => "edit_planning_params",
            Self::ManageProcurementMaster => "manage_procurement_master",
            Self::ManageFinanceMaster => "manage_finance_master",
            Self::ManageQuality => "manage_quality",
            Self::ReadFinancials => "read_financials",
            Self::ExportFinancials => "export_financials",
            Self::ManageMasterData => "manage_master_data",
            Self::RunSimulation => "run_simulation",
            Self::Admin => "admin",
        };
        f.write_str(s)
    }
}

impl Role {
    pub fn permissions(self) -> &'static [Permission] {
        use Permission::*;
        match self {
            Role::Admin => &[
                ReadAll,
                WriteDraft,
                PostStock,
                AdjustStock,
                ApprovePo,
                PostJournal,
                ClosePeriod,
                ApproveEco,
                ReleaseProduction,
                PostInvoice,
                CollectPayment,
                OverridePrice,
                ConfigureQuote,
                WriteSales,
                EditEngineeringMaster,
                EditPlanningParams,
                ManageProcurementMaster,
                ManageFinanceMaster,
                ManageQuality,
                ReadFinancials,
                ExportFinancials,
                ManageMasterData,
                RunSimulation,
                Admin,
            ],
            Role::Engineer => &[
                ReadAll,
                WriteDraft,
                ApproveEco,
                ConfigureQuote,
                EditEngineeringMaster,
                ManageQuality,
                RunSimulation,
            ],
            Role::Buyer => &[
                ReadAll,
                WriteDraft,
                ApprovePo,
                ManageProcurementMaster,
                RunSimulation,
            ],
            Role::Planner => &[
                ReadAll,
                WriteDraft,
                ReleaseProduction,
                EditPlanningParams,
                RunSimulation,
            ],
            Role::WarehouseOperator => &[ReadAll, WriteDraft, PostStock, AdjustStock],
            Role::ShopFloorOperator => &[ReadAll, WriteDraft, PostStock, AdjustStock, ReleaseProduction],
            Role::SalesRep => &[
                ReadAll,
                WriteDraft,
                ConfigureQuote,
                WriteSales,
                PostInvoice,
            ],
            Role::Cashier => &[
                ReadAll,
                WriteDraft,
                WriteSales,
                PostStock,
                PostInvoice,
                CollectPayment,
            ],
            Role::Accountant => &[
                ReadAll,
                WriteDraft,
                PostJournal,
                ClosePeriod,
                PostInvoice,
                CollectPayment,
                WriteSales,
                ManageFinanceMaster,
                ReadFinancials,
                ExportFinancials,
            ],
            Role::QualityInspector => &[ReadAll, WriteDraft, ManageQuality],
            Role::Auditor => &[ReadAll, ReadFinancials, ExportFinancials, RunSimulation],
            // Agents can inspect, draft, configure, and simulate freely; posting, financial
            // exports, quality disposition, and approvals require a human actor.
            Role::Agent => &[ReadAll, ReadFinancials, WriteDraft, ConfigureQuote, RunSimulation],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actor {
    pub id: String,
    pub display_name: String,
    pub roles: Vec<Role>,
    /// Empty means unrestricted across all companies (for global admin / solo mode).
    #[serde(default)]
    pub allowed_companies: Vec<CompanyCode>,
    /// Empty means unrestricted across all plants of allowed companies.
    #[serde(default)]
    pub allowed_plants: Vec<PlantId>,
}

impl Actor {
    pub fn system_admin(id: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            display_name: id.clone(),
            id,
            roles: vec![Role::Admin],
            allowed_companies: vec![],
            allowed_plants: vec![],
        }
    }

    pub fn effective_permissions(&self) -> BTreeSet<Permission> {
        let mut set = BTreeSet::new();
        for role in &self.roles {
            for p in role.permissions() {
                set.insert(*p);
            }
        }
        set
    }

    pub fn has_permission(&self, perm: Permission) -> bool {
        self.effective_permissions().contains(&perm)
    }

    pub fn can_access_scope(&self, company: &CompanyCode, plant: Option<&PlantId>) -> bool {
        let company_ok = self.allowed_companies.is_empty()
            || self.allowed_companies.iter().any(|c| c == company);
        let plant_ok = match plant {
            None => true,
            Some(p) => {
                self.allowed_plants.is_empty() || self.allowed_plants.iter().any(|ap| ap == p)
            }
        };
        company_ok && plant_ok
    }
}

pub struct Authorizer;

impl Authorizer {
    pub fn check(
        actor: &Actor,
        perm: Permission,
        company: &CompanyCode,
        plant: Option<&PlantId>,
    ) -> ErpResult<()> {
        if !actor.has_permission(perm) || !actor.can_access_scope(company, plant) {
            return Err(ErpError::Unauthorized {
                actor: actor.id.clone(),
                permission: perm.to_string(),
                company: company.to_string(),
            });
        }
        Ok(())
    }

    pub fn check_any(
        actor: &Actor,
        perms: &[Permission],
        company: &CompanyCode,
        plant: Option<&PlantId>,
    ) -> ErpResult<()> {
        let has_perm = perms.iter().any(|p| actor.has_permission(*p));
        if !has_perm || !actor.can_access_scope(company, plant) {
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
        Ok(())
    }
}

/// Server-computed UI & API capability flags derived directly from [`Actor`] roles and `is_agent`.
/// Emitted per-tenant in `GET /api/auth/me` so frontend views and backend routes share a single
/// source of truth and never drift into role-specific `403` traps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityMap {
    pub is_admin: bool,
    pub is_agent: bool,
    pub can_read_all: bool,
    pub can_write_draft: bool,
    pub can_edit_engineering_master: bool,
    pub can_edit_planning_params: bool,
    pub can_manage_procurement: bool,
    pub can_manage_finance_master: bool,
    pub can_manage_quality: bool,
    pub can_post_stock: bool,
    #[serde(default)]
    pub can_adjust_stock: bool,
    pub can_release_production: bool,
    pub can_approve_po: bool,
    pub can_approve_eco: bool,
    /// Can review, comment, reject, or request changes on an ECO CCB stage
    /// (`Engineer`, `QualityInspector`, `Planner`, `Buyer`, `Admin`).
    pub can_review_eco: bool,
    pub can_write_sales: bool,
    pub can_configure_quote: bool,
    pub can_post_invoice: bool,
    #[serde(default)]
    pub can_collect_payment: bool,
    #[serde(default)]
    pub can_override_price: bool,
    pub can_post_journal: bool,
    pub can_close_period: bool,
    pub can_export_financials: bool,
    pub can_download_backup: bool,
    pub can_restore_backup: bool,
    pub can_manage_members: bool,
    pub can_manage_agents: bool,
    /// Can edit customer credit limits, delivery blocks, and billing blocks (`Accountant`, `Admin`).
    pub can_manage_credit_and_blocks: bool,
    /// Can create Draft POs (`Planner`, `Buyer`, `Admin`).
    pub can_create_draft_po: bool,
    /// Can create Stock or Non-Stock Purchase Requisitions (`Planner`, `Buyer`, `Engineer`, `Admin`).
    pub can_create_requisition: bool,
}

/// Computes the canonical [`CapabilityMap`] for `actor` given whether the caller authenticated as
/// an AI agent token (`is_agent = true`). Agents are strictly limited to read/draft/configure/sim
/// and never receive human commit, approval, financial export, or quality disposition capabilities.
pub fn capabilities_for_actor(actor: &Actor, is_agent: bool) -> CapabilityMap {
    let perms = actor.effective_permissions();
    let human = !is_agent && !actor.roles.iter().all(|r| *r == Role::Agent);
    let has = |p: Permission| perms.contains(&p);
    let human_has = |p: Permission| human && has(p);

    let is_admin = human_has(Permission::Admin);
    let can_edit_engineering_master =
        human_has(Permission::EditEngineeringMaster) || human_has(Permission::ManageMasterData);
    let can_edit_planning_params =
        human_has(Permission::EditPlanningParams) || human_has(Permission::ManageMasterData);
    let can_manage_procurement =
        human_has(Permission::ManageProcurementMaster) || human_has(Permission::ManageMasterData);
    let can_manage_finance_master =
        human_has(Permission::ManageFinanceMaster) || human_has(Permission::ManageMasterData);
    let can_manage_quality = human_has(Permission::ManageQuality);
    let can_approve_po = human_has(Permission::ApprovePo);
    let can_approve_eco = human_has(Permission::ApproveEco);
    let can_post_journal = human_has(Permission::PostJournal);

    CapabilityMap {
        is_admin,
        is_agent,
        can_read_all: has(Permission::ReadAll),
        can_write_draft: has(Permission::WriteDraft),
        can_edit_engineering_master,
        can_edit_planning_params,
        can_manage_procurement,
        can_manage_finance_master,
        can_manage_quality,
        can_post_stock: human_has(Permission::PostStock),
        can_adjust_stock: human_has(Permission::AdjustStock),
        can_release_production: human_has(Permission::ReleaseProduction),
        can_approve_po,
        can_approve_eco,
        can_review_eco: human
            && (can_approve_eco
                || can_manage_quality
                || can_edit_planning_params
                || can_manage_procurement
                || is_admin),
        can_write_sales: human_has(Permission::WriteSales),
        can_configure_quote: has(Permission::ConfigureQuote),
        can_post_invoice: human_has(Permission::PostInvoice),
        can_collect_payment: human_has(Permission::CollectPayment),
        can_override_price: human_has(Permission::OverridePrice),
        can_post_journal,
        can_close_period: human_has(Permission::ClosePeriod),
        can_export_financials: human_has(Permission::ExportFinancials),
        can_download_backup: is_admin || can_manage_finance_master || can_post_journal,
        can_restore_backup: is_admin,
        can_manage_members: is_admin,
        can_manage_agents: is_admin,
        can_manage_credit_and_blocks: is_admin || can_post_journal || can_manage_finance_master,
        can_create_draft_po: is_admin || can_approve_po || can_manage_procurement || can_edit_planning_params,
        can_create_requisition: is_admin
            || can_edit_planning_params
            || can_manage_procurement
            || can_edit_engineering_master,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actor_with(role: Role) -> Actor {
        Actor {
            id: format!("user-{role:?}").to_lowercase(),
            display_name: format!("{role:?}"),
            roles: vec![role],
            allowed_companies: vec![CompanyCode::from("US01")],
            allowed_plants: vec![],
        }
    }

    #[test]
    fn sales_rep_has_sales_write_without_finance_or_eng_or_admin_privileges() {
        let rep = actor_with(Role::SalesRep);
        let co = CompanyCode::from("US01");
        assert!(Authorizer::check(&rep, Permission::ReadAll, &co, None).is_ok());
        assert!(Authorizer::check(&rep, Permission::WriteDraft, &co, None).is_ok());
        assert!(Authorizer::check(&rep, Permission::ConfigureQuote, &co, None).is_ok());
        assert!(Authorizer::check(&rep, Permission::WriteSales, &co, None).is_ok());
        assert!(Authorizer::check(&rep, Permission::PostInvoice, &co, None).is_ok());

        for forbidden in [
            Permission::PostJournal,
            Permission::ApproveEco,
            Permission::ApprovePo,
            Permission::PostStock,
            Permission::AdjustStock,
            Permission::OverridePrice,
            Permission::ClosePeriod,
            Permission::ReleaseProduction,
            Permission::EditEngineeringMaster,
            Permission::EditPlanningParams,
            Permission::ManageProcurementMaster,
            Permission::ManageFinanceMaster,
            Permission::ManageQuality,
            Permission::ExportFinancials,
            Permission::ManageMasterData,
            Permission::Admin,
        ] {
            assert!(
                Authorizer::check(&rep, forbidden, &co, None).is_err(),
                "Role::SalesRep must NOT have {forbidden}"
            );
        }

        let caps = capabilities_for_actor(&rep, false);
        assert!(caps.can_write_sales && caps.can_post_invoice && caps.can_configure_quote);
        assert!(!caps.can_manage_credit_and_blocks);
        assert!(!caps.can_post_stock);
        assert!(!caps.can_export_financials);
        assert!(!caps.can_manage_agents);

        let agent = actor_with(Role::Agent);
        let agent_caps = capabilities_for_actor(&agent, true);
        assert!(!agent.has_permission(Permission::WriteSales));
        assert!(!agent_caps.can_export_financials);
        assert!(!agent_caps.can_manage_quality);
        assert!(!agent_caps.can_post_stock);
        assert!(!agent_caps.can_post_journal);
    }

    #[test]
    fn domain_permissions_and_quality_decoupling_hold_for_every_role() {
        let eng = capabilities_for_actor(&actor_with(Role::Engineer), false);
        assert!(eng.can_edit_engineering_master && eng.can_approve_eco && eng.can_manage_quality);
        assert!(!eng.can_post_stock && !eng.can_post_journal && !eng.can_export_financials);

        let planner = capabilities_for_actor(&actor_with(Role::Planner), false);
        assert!(
            planner.can_edit_planning_params
                && planner.can_release_production
                && planner.can_create_draft_po
                && planner.can_create_requisition
                && planner.can_review_eco
        );
        assert!(!planner.can_approve_po && !planner.can_post_journal && !planner.can_export_financials);

        let qa = capabilities_for_actor(&actor_with(Role::QualityInspector), false);
        assert!(qa.can_manage_quality && qa.can_review_eco);
        assert!(!qa.can_post_stock, "QualityInspector must NOT be able to ship/receive stock");
        assert!(!qa.can_export_financials);

        let wh = capabilities_for_actor(&actor_with(Role::WarehouseOperator), false);
        assert!(wh.can_post_stock && wh.can_adjust_stock);
        assert!(!wh.can_manage_quality, "WarehouseOperator must NOT disposition MRB or close CAPAs");
        assert!(!wh.can_export_financials);

        let shop = capabilities_for_actor(&actor_with(Role::ShopFloorOperator), false);
        assert!(shop.can_post_stock && shop.can_adjust_stock && shop.can_release_production);
        assert!(!shop.can_manage_quality, "ShopFloorOperator must NOT disposition MRB or close CAPAs");
        assert!(!shop.can_export_financials);

        let acct = capabilities_for_actor(&actor_with(Role::Accountant), false);
        assert!(
            acct.can_post_journal
                && acct.can_manage_finance_master
                && acct.can_export_financials
                && acct.can_download_backup
                && acct.can_manage_credit_and_blocks
        );
        assert!(!acct.can_manage_agents && !acct.can_restore_backup);

        let auditor = capabilities_for_actor(&actor_with(Role::Auditor), false);
        assert!(auditor.can_read_all && auditor.can_export_financials);
        assert!(!auditor.can_write_draft && !auditor.can_post_journal && !auditor.can_post_stock);

        let cashier = capabilities_for_actor(&actor_with(Role::Cashier), false);
        assert!(!actor_with(Role::Cashier).has_permission(Permission::ReadFinancials));
        assert!(actor_with(Role::Accountant).has_permission(Permission::ReadFinancials));
        assert!(actor_with(Role::Auditor).has_permission(Permission::ReadFinancials));
        assert!(
            cashier.can_write_sales
                && cashier.can_post_stock
                && cashier.can_post_invoice
                && cashier.can_collect_payment
        );
        assert!(
            !cashier.can_adjust_stock
                && !cashier.can_override_price
                && !cashier.can_post_journal
                && !cashier.can_close_period
                && !cashier.can_manage_finance_master
                && !cashier.can_export_financials
                && !cashier.can_download_backup
                && !cashier.can_manage_members
        );
        assert!(!actor_with(Role::Cashier).has_permission(Permission::AdjustStock));
        assert!(!actor_with(Role::Cashier).has_permission(Permission::OverridePrice));
    }
}
