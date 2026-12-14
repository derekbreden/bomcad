//! Customer Relationship Management (CRM) domain engine backed by `TenantDb`.
//!
//! Covers opportunities & weighted sales forecast, customer activity logs & overdue follow-ups,
//! account owner assignments & ship-to locations, blanket purchase orders with `SalesOrderRecord`
//! releases, quote revision lifecycles, and RMAs with `StockLedger` receipts and AR credit memos.

#![forbid(unsafe_code)]

pub mod accounts;
pub mod activities;
pub mod blankets;
pub mod opportunities;
pub mod quotes;
pub mod rmas;
pub mod shared;

pub use accounts::{AssignCustomerOwnerRequest, FlexAddressInput, ShipToRecord, UpsertShipToRequest};
pub use activities::{CreateActivityRequest, ListFollowUpsQuery, UpdateActivityRequest};
pub use blankets::{
    BlanketLineInput, BlanketReleaseLineInput, CreateBlanketOrderRequest,
    CreateBlanketReleaseRequest,
};
pub use opportunities::{
    CreateOpportunityRequest, ListOpportunitiesQuery, OPPORTUNITY_STAGES, UpdateOpportunityRequest,
};
pub use quotes::{QuoteActionRequest, QuoteLineOverrideInput, ReviseQuoteRequest};
pub use rmas::{
    CreateRmaLineInput, CreateRmaRequest, IssueCreditMemoRequest, ReceiveRmaLineInput,
    ReceiveRmaRequest,
};
pub use shared::{CrmContext, MemberInfo};

/// Stateless CRM domain engine operating on a tenant's [`bomcad_platform_db::TenantDb`].
pub struct CrmEngine;
