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
    Accountant,
    QualityInspector,
    Auditor,
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    ReadAll,
    WriteDraft,
    PostStock,
    ApprovePo,
    PostJournal,
    ClosePeriod,
    ApproveEco,
    ReleaseProduction,
    PostInvoice,
    ConfigureQuote,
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
            Self::ApprovePo => "approve_po",
            Self::PostJournal => "post_journal",
            Self::ClosePeriod => "close_period",
            Self::ApproveEco => "approve_eco",
            Self::ReleaseProduction => "release_production",
            Self::PostInvoice => "post_invoice",
            Self::ConfigureQuote => "configure_quote",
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
                ReadAll, WriteDraft, PostStock, ApprovePo, PostJournal, ClosePeriod, ApproveEco,
                ReleaseProduction, PostInvoice, ConfigureQuote, ManageMasterData, RunSimulation,
                Admin,
            ],
            Role::Engineer => &[ReadAll, WriteDraft, ApproveEco, ConfigureQuote, RunSimulation],
            Role::Buyer => &[ReadAll, WriteDraft, ApprovePo, ManageMasterData, RunSimulation],
            Role::Planner => &[ReadAll, WriteDraft, ReleaseProduction, RunSimulation],
            Role::WarehouseOperator => &[ReadAll, WriteDraft, PostStock],
            Role::ShopFloorOperator => &[ReadAll, WriteDraft, PostStock, ReleaseProduction],
            Role::SalesRep => &[ReadAll, WriteDraft, ConfigureQuote, PostInvoice],
            Role::Accountant => &[
                ReadAll, WriteDraft, PostJournal, ClosePeriod, PostInvoice, ManageMasterData,
            ],
            Role::QualityInspector => &[ReadAll, WriteDraft, PostStock],
            Role::Auditor => &[ReadAll, RunSimulation],
            // Agents can inspect, draft, configure, and simulate freely; posting requires an
            // explicit elevated role or human approval.
            Role::Agent => &[ReadAll, WriteDraft, ConfigureQuote, RunSimulation],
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
}
