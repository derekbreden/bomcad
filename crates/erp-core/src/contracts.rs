//! Frozen cross-domain contracts shared across Books, Finance, Manufacturing, CAD, MRP, and MCP.

use std::collections::BTreeMap;
use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::accounting::JournalEntry;
use crate::error::ErpResult;
use crate::event::EventEnvelope;
use crate::money::UnitCost;
use crate::org::{BinId, CompanyCode, LotId, PartId, PlantId, SerialNo, StorageLocation, WbsId};
use crate::rbac::{Actor, Role};
use crate::uom::Qty;

/// High-level business archetype governing default Chart of Accounts, terminology, compliance
/// packs, and enabled workspace workflows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusinessProfile {
    AgFarm,
    LocalService,
    #[default]
    SmbGeneral,
    HardwareD2c,
    CncJobShop,
    EnterpriseMfg,
}

impl BusinessProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AgFarm => "ag_farm",
            Self::LocalService => "local_service",
            Self::SmbGeneral => "smb_general",
            Self::HardwareD2c => "hardware_d2c",
            Self::CncJobShop => "cnc_job_shop",
            Self::EnterpriseMfg => "enterprise_mfg",
        }
    }
}

impl fmt::Display for BusinessProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Top-level product area used for navigation, deep links, and unified proposal routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceArea {
    Engineering,
    Operations,
    Books,
}

impl WorkspaceArea {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Engineering => "engineering",
            Self::Operations => "operations",
            Self::Books => "books",
        }
    }
}

impl fmt::Display for WorkspaceArea {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Customer-configurable company identity and document branding for invoices, purchase orders,
/// statements, and printed shop packets.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyBranding {
    #[serde(default)]
    pub legal_name: String,
    #[serde(default)]
    pub street: String,
    #[serde(default)]
    pub city: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub postal_code: String,
    #[serde(default)]
    pub country_iso2: String,
    #[serde(default)]
    pub phone: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub website: String,
    #[serde(default)]
    pub tax_id: String,
    #[serde(default)]
    pub remit_to_note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo_png_base64: Option<String>,
    #[serde(default)]
    pub show_barcode: bool,
}

impl CompanyBranding {
    pub fn minimal(legal_name: impl Into<String>) -> Self {
        Self {
            legal_name: legal_name.into(),
            ..Self::default()
        }
    }

    /// Formats non-empty postal address fields into a clean single-line address string.
    pub fn formatted_address(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.street.trim().is_empty() {
            parts.push(self.street.trim().to_string());
        }
        let mut city_state_zip = String::new();
        if !self.city.trim().is_empty() {
            city_state_zip.push_str(self.city.trim());
        }
        if !self.state.trim().is_empty() {
            if !city_state_zip.is_empty() {
                city_state_zip.push_str(", ");
            }
            city_state_zip.push_str(self.state.trim());
        }
        if !self.postal_code.trim().is_empty() {
            if !city_state_zip.is_empty() {
                city_state_zip.push(' ');
            }
            city_state_zip.push_str(self.postal_code.trim());
        }
        if !city_state_zip.is_empty() {
            parts.push(city_state_zip);
        }
        if !self.country_iso2.trim().is_empty() {
            parts.push(self.country_iso2.trim().to_string());
        }
        parts.join(" · ")
    }
}

/// Canonical inventory bucket classification shared across WMS, Ledger, MRP, and Books.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StockBucketKind {
    Unrestricted,
    ProjectQStock,
    Quarantine,
    Blocked,
    InTransit,
    AtSubcontractor,
    SalesOrderEStock,
    VendorConsignmentKStock,
    CustomerReturns,
}

impl StockBucketKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unrestricted => "unrestricted",
            Self::ProjectQStock => "project_q_stock",
            Self::Quarantine => "quarantine",
            Self::Blocked => "blocked",
            Self::InTransit => "in_transit",
            Self::AtSubcontractor => "at_subcontractor",
            Self::SalesOrderEStock => "sales_order_e_stock",
            Self::VendorConsignmentKStock => "vendor_consignment_k_stock",
            Self::CustomerReturns => "customer_returns",
        }
    }

    pub fn is_available_for_mrp(self) -> bool {
        matches!(self, Self::Unrestricted)
    }
}

impl fmt::Display for StockBucketKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Canonical double-entry posting boundary decoupling domain services from concrete finance
/// engines while enforcing RBAC via [`Actor`].
pub trait JournalPoster: Send + Sync {
    fn post_journal(&self, actor: &Actor, entry: JournalEntry) -> ErpResult<EventEnvelope>;
}

/// Minimal cross-domain stock movement request accepted by [`StockMovementService`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockMovementRequest {
    pub company: CompanyCode,
    pub plant: PlantId,
    pub storage_location: StorageLocation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin: Option<BinId>,
    pub part_id: PartId,
    pub movement_type: String,
    pub bucket: StockBucketKind,
    pub quantity: Qty,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_cost: Option<UnitCost>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs: Option<WbsId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lot_id: Option<LotId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_no: Option<SerialNo>,
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memo: Option<String>,
}

/// Canonical inventory movement posting boundary shared across Ledger, WMS, MRP, Ops, and Books.
pub trait StockMovementService: Send + Sync {
    fn post_movement(
        &self,
        actor: &Actor,
        request: StockMovementRequest,
    ) -> ErpResult<EventEnvelope>;
}

/// Request payload passed to [`DocumentRenderer::render_document`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentRenderRequest {
    pub company: CompanyCode,
    pub document_kind: String,
    pub document_id: String,
    pub branding: CompanyBranding,
    pub payload: serde_json::Value,
}

/// Rendered binary output returned by [`DocumentRenderer::render_document`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedDocument {
    pub filename: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// Canonical document rendering boundary (PDF invoices, purchase orders, work-order packets,
/// statements) parameterized by customer [`CompanyBranding`].
pub trait DocumentRenderer: Send + Sync {
    fn render_document(
        &self,
        actor: &Actor,
        request: DocumentRenderRequest,
    ) -> ErpResult<RenderedDocument>;
}

/// Unified lifecycle state for proposals flowing through the cross-domain `ProposalBus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    Draft,
    Verified,
    PendingApproval,
    Approved,
    Rejected,
    Executed,
}

impl ProposalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Verified => "verified",
            Self::PendingApproval => "pending_approval",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Executed => "executed",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Rejected | Self::Executed)
    }
}

impl fmt::Display for ProposalStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Provenance identifying who or what authored a [`ProposalRecord`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalSource {
    Human,
    DeterministicAnalyzer,
    ExternalAgent,
}

impl ProposalSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::DeterministicAnalyzer => "deterministic_analyzer",
            Self::ExternalAgent => "external_agent",
        }
    }
}

impl fmt::Display for ProposalSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Single deterministic pre-flight check recorded inside [`ProposalVerification`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationCheck {
    pub name: String,
    pub passed: bool,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl VerificationCheck {
    pub fn pass(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            passed: true,
            message: message.into(),
            code: None,
        }
    }

    pub fn fail(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            passed: false,
            message: message.into(),
            code: None,
        }
    }

    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }
}

/// Deterministic verification report attached to a [`ProposalRecord`] prior to human sign-off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposalVerification {
    pub passed: bool,
    #[serde(default)]
    pub checks: Vec<VerificationCheck>,
    pub diff_summary: String,
    #[serde(default)]
    pub evidence: serde_json::Value,
}

impl ProposalVerification {
    pub fn from_checks(
        checks: Vec<VerificationCheck>,
        diff_summary: impl Into<String>,
        evidence: serde_json::Value,
    ) -> Self {
        let passed = checks.iter().all(|c| c.passed);
        Self {
            passed,
            checks,
            diff_summary: diff_summary.into(),
            evidence,
        }
    }
}

/// Agent-delivered navigation link resolving to both a web path and a native `bomcad://` URI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeepLink {
    pub area: WorkspaceArea,
    pub scope: String,
    pub route: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, String>,
    pub web_path: String,
    pub direct_uri: String,
}

impl DeepLink {
    pub fn new(
        area: WorkspaceArea,
        scope: impl Into<String>,
        route: impl Into<String>,
        params: BTreeMap<String, String>,
    ) -> Self {
        let scope = scope.into();
        let route = route.into();
        let clean_route = route.trim_start_matches('/');

        let mut segments: Vec<String> = vec![area.as_str().to_string()];
        if !scope.is_empty() {
            segments.push(percent_encode(&scope));
        }
        for seg in clean_route.split('/').filter(|s| !s.is_empty()) {
            segments.push(percent_encode(seg));
        }
        let joined = segments.join("/");

        let query = if params.is_empty() {
            String::new()
        } else {
            let pairs: Vec<String> = params
                .iter()
                .map(|(k, v)| format!("{}={}", percent_encode(k), percent_encode(v)))
                .collect();
            format!("?{}", pairs.join("&"))
        };

        let web_path = format!("/{joined}{query}");
        let direct_uri = format!("bomcad://{joined}{query}");

        Self {
            area,
            scope,
            route,
            params,
            web_path,
            direct_uri,
        }
    }
}

fn percent_encode(input: &str) -> String {
    use fmt::Write as _;

    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Canonical unified `ProposalBus` envelope shared by Books, Operations, Engineering, and MCP.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposalRecord {
    pub id: String,
    pub area: WorkspaceArea,
    pub kind: String,
    pub company: CompanyCode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantId>,
    pub title: String,
    pub summary: String,
    pub source: ProposalSource,
    pub status: ProposalStatus,
    pub proposed_by: String,
    pub proposed_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_roles: Vec<Role>,
    pub payload: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<ProposalVerification>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deep_link: Option<DeepLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executed_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executed_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_result: Option<serde_json::Value>,
}

impl ProposalRecord {
    #[allow(clippy::too_many_arguments)]
    pub fn draft(
        area: WorkspaceArea,
        kind: impl Into<String>,
        company: impl Into<CompanyCode>,
        title: impl Into<String>,
        summary: impl Into<String>,
        source: ProposalSource,
        proposed_by: impl Into<String>,
        payload: serde_json::Value,
    ) -> Self {
        Self {
            id: format!("PROP-{}", Uuid::now_v7()),
            area,
            kind: kind.into(),
            company: company.into(),
            plant: None,
            title: title.into(),
            summary: summary.into(),
            source,
            status: ProposalStatus::Draft,
            proposed_by: proposed_by.into(),
            proposed_at: Utc::now(),
            required_roles: Vec::new(),
            payload,
            verification: None,
            deep_link: None,
            decided_by: None,
            decided_at: None,
            decision_note: None,
            executed_by: None,
            executed_at: None,
            execution_result: None,
        }
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    pub fn with_plant(mut self, plant: Option<PlantId>) -> Self {
        self.plant = plant;
        self
    }

    pub fn with_required_roles(mut self, roles: Vec<Role>) -> Self {
        self.required_roles = roles;
        self
    }

    pub fn with_verification(mut self, verification: ProposalVerification) -> Self {
        self.verification = Some(verification);
        self
    }

    pub fn with_deep_link(mut self, deep_link: DeepLink) -> Self {
        self.deep_link = Some(deep_link);
        self
    }

    pub fn with_status(mut self, status: ProposalStatus) -> Self {
        self.status = status;
        self
    }
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use rust_decimal::Decimal;
    use serde_json::json;

    use super::*;
    use crate::accounting::{DimensionTags, JournalLine, accounts};
    use crate::calendar::FiscalPeriod;
    use crate::money::Currency;
    use crate::uom::Unit;

    struct MockPoster;

    impl JournalPoster for MockPoster {
        fn post_journal(&self, actor: &Actor, entry: JournalEntry) -> ErpResult<EventEnvelope> {
            entry.validate_balanced()?;
            Ok(EventEnvelope::new(
                entry.company.clone(),
                None,
                actor.id.clone(),
                "mock-poster",
                "journal",
                entry.id.clone(),
                "journal.posted",
                serde_json::to_value(&entry)?,
            ))
        }
    }

    struct MockStockService;

    impl StockMovementService for MockStockService {
        fn post_movement(
            &self,
            actor: &Actor,
            request: StockMovementRequest,
        ) -> ErpResult<EventEnvelope> {
            Ok(EventEnvelope::new(
                request.company.clone(),
                Some(request.plant.clone()),
                actor.id.clone(),
                "mock-stock",
                "stock",
                request.part_id.as_str(),
                "stock.moved",
                serde_json::to_value(&request)?,
            ))
        }
    }

    struct MockRenderer;

    impl DocumentRenderer for MockRenderer {
        fn render_document(
            &self,
            _actor: &Actor,
            request: DocumentRenderRequest,
        ) -> ErpResult<RenderedDocument> {
            Ok(RenderedDocument {
                filename: format!("{}-{}.pdf", request.document_kind, request.document_id),
                mime_type: "application/pdf".into(),
                bytes: request.branding.legal_name.into_bytes(),
            })
        }
    }

    #[test]
    fn dimension_tags_serialization_omits_empty_and_round_trips() {
        let empty = DimensionTags::default();
        assert!(empty.is_empty());
        assert_eq!(serde_json::to_string(&empty).unwrap(), "{}");
        let parsed_empty: DimensionTags = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed_empty, empty);

        let farm_tags = DimensionTags::new()
            .with_class("grain")
            .with_enterprise("corn_2026")
            .with_field_tract("north_80")
            .with_tax_line_hint("schedule_f_line_17")
            .with_custom("crop_year", "2026")
            .with_custom("hybrid", "P1197");

        assert!(!farm_tags.is_empty());
        let encoded = serde_json::to_string(&farm_tags).unwrap();
        assert!(encoded.contains("\"enterprise\":\"corn_2026\""));
        assert!(encoded.contains("\"field_tract\":\"north_80\""));
        assert!(encoded.contains("\"tax_line_hint\":\"schedule_f_line_17\""));
        assert!(!encoded.contains("crew_id"));
        assert!(!encoded.contains("property_id"));
        assert!(!encoded.contains("job_id"));

        let decoded: DimensionTags = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, farm_tags);

        // JournalLine omits `dimensions` when None, attaches via builder, and preserves on reversal.
        let plain_line = JournalLine::debit(
            accounts::FUEL_OIL_EXPENSE,
            Decimal::new(25_000, 2),
            Currency::USD,
            "Diesel fill",
        );
        let plain_json = serde_json::to_string(&plain_line).unwrap();
        assert!(!plain_json.contains("dimensions"));
        assert_eq!(
            serde_json::from_str::<JournalLine>(&plain_json).unwrap(),
            plain_line
        );

        let tagged_line = plain_line.with_dimensions(farm_tags.clone());
        let tagged_json = serde_json::to_string(&tagged_line).unwrap();
        assert!(tagged_json.contains("\"dimensions\""));
        assert_eq!(
            serde_json::from_str::<JournalLine>(&tagged_json).unwrap(),
            tagged_line
        );

        let date = NaiveDate::from_ymd_opt(2026, 4, 20).unwrap();
        let je = JournalEntry {
            id: "JE-FARM-1".into(),
            company: CompanyCode::from("US01"),
            posting_date: date,
            document_date: date,
            period: FiscalPeriod::from_date(date),
            reference: "FUEL-001".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                tagged_line,
                JournalLine::credit(
                    accounts::CASH,
                    Decimal::new(25_000, 2),
                    Currency::USD,
                    "Diesel paid",
                ),
            ],
            posted_by: "derek".into(),
        };
        let rev = je.reversal("JE-FARM-1-REV", date, "derek");
        rev.validate_balanced().unwrap();
        assert_eq!(rev.lines[0].dimensions, Some(farm_tags));
        assert_eq!(rev.lines[1].dimensions, None);
    }

    #[test]
    fn proposal_record_round_trip_and_verification() {
        let verification = ProposalVerification::from_checks(
            vec![
                VerificationCheck::pass("balanced_journal", "Debits equal credits ($192.00)")
                    .with_code("GL-BAL-001"),
                VerificationCheck::pass("period_open", "Fiscal period 2026-04 is open"),
            ],
            "Post 12-ft 6061 bar stock receipt ($192.00 @ $1.333333/in)",
            json!({ "entry_id": "JE-1042", "delta": "0.00" }),
        );
        assert!(verification.passed);

        let link = DeepLink::new(
            WorkspaceArea::Books,
            "US01",
            "/proposals/PROP-1042",
            BTreeMap::from([
                ("focus".to_string(), "journal".to_string()),
                ("ref".to_string(), "PO 1042".to_string()),
            ]),
        );
        assert_eq!(
            link.web_path,
            "/books/US01/proposals/PROP-1042?focus=journal&ref=PO%201042"
        );
        assert_eq!(
            link.direct_uri,
            "bomcad://books/US01/proposals/PROP-1042?focus=journal&ref=PO%201042"
        );

        let record = ProposalRecord::draft(
            WorkspaceArea::Books,
            "books.post_bill",
            "US01",
            "Approve bar stock supplier bill",
            "Verified 3-way match with zero rounding drift.",
            ProposalSource::ExternalAgent,
            "agent:books-assistant",
            json!({ "bill_id": "BILL-1042", "total": "192.00" }),
        )
        .with_id("PROP-1042")
        .with_plant(Some(PlantId::from("US-01")))
        .with_required_roles(vec![Role::Accountant, Role::Admin])
        .with_verification(verification)
        .with_deep_link(link)
        .with_status(ProposalStatus::PendingApproval);

        let encoded = serde_json::to_string(&record).unwrap();
        assert!(encoded.contains("\"area\":\"books\""));
        assert!(encoded.contains("\"source\":\"external_agent\""));
        assert!(encoded.contains("\"status\":\"pending_approval\""));
        assert!(!encoded.contains("decided_by"));
        assert!(!encoded.contains("executed_by"));

        let decoded: ProposalRecord = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, record);

        let failed = ProposalVerification::from_checks(
            vec![
                VerificationCheck::pass("schema", "Valid JSON"),
                VerificationCheck::fail("period_open", "Period 2025-12 is closed"),
            ],
            "Blocked by closed fiscal period",
            json!({}),
        );
        assert!(!failed.passed);
    }

    #[test]
    fn company_branding_profiles_buckets_and_journal_poster() {
        let mut branding = CompanyBranding::minimal("Prairie Creek Farms LLC");
        branding.street = "412 County Rd 14".into();
        branding.city = "Ames".into();
        branding.state = "IA".into();
        branding.postal_code = "50010".into();
        branding.country_iso2 = "US".into();
        branding.show_barcode = true;

        assert_eq!(
            branding.formatted_address(),
            "412 County Rd 14 · Ames, IA 50010 · US"
        );
        let encoded = serde_json::to_string(&branding).unwrap();
        assert!(!encoded.contains("logo_png_base64"));
        let decoded: CompanyBranding = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, branding);

        let profiles = [
            BusinessProfile::AgFarm,
            BusinessProfile::LocalService,
            BusinessProfile::SmbGeneral,
            BusinessProfile::HardwareD2c,
            BusinessProfile::CncJobShop,
            BusinessProfile::EnterpriseMfg,
        ];
        for profile in profiles {
            let s = serde_json::to_string(&profile).unwrap();
            let back: BusinessProfile = serde_json::from_str(&s).unwrap();
            assert_eq!(back, profile);
        }

        assert!(StockBucketKind::Unrestricted.is_available_for_mrp());
        assert!(!StockBucketKind::AtSubcontractor.is_available_for_mrp());
        assert!(!StockBucketKind::Quarantine.is_available_for_mrp());
        assert!(!StockBucketKind::SalesOrderEStock.is_available_for_mrp());
        assert!(!StockBucketKind::VendorConsignmentKStock.is_available_for_mrp());
        assert!(!StockBucketKind::CustomerReturns.is_available_for_mrp());
        assert_eq!(StockBucketKind::AtSubcontractor.as_str(), "at_subcontractor");
        assert_eq!(
            StockBucketKind::SalesOrderEStock.as_str(),
            "sales_order_e_stock"
        );
        assert_eq!(
            StockBucketKind::VendorConsignmentKStock.as_str(),
            "vendor_consignment_k_stock"
        );
        assert_eq!(StockBucketKind::CustomerReturns.as_str(), "customer_returns");

        // Verify JournalPoster is object-safe and posts cleanly using canonical account constants.
        let poster: &dyn JournalPoster = &MockPoster;
        let actor = Actor::system_admin("derek");
        let date = NaiveDate::from_ymd_opt(2026, 4, 15).unwrap();
        let entry = JournalEntry {
            id: "JE-POSTER-1".into(),
            company: CompanyCode::from("US01"),
            posting_date: date,
            document_date: date,
            period: FiscalPeriod::from_date(date),
            reference: "PAYROLL-2026-04".into(),
            source_event_id: None,
            reverses_entry_id: None,
            lines: vec![
                JournalLine::debit(
                    accounts::PAYROLL_EXPENSE,
                    Decimal::new(50_000, 2),
                    Currency::USD,
                    "Employer payroll tax",
                ),
                JournalLine::credit(
                    accounts::EMPLOYER_PAYROLL_TAX_PAYABLE,
                    Decimal::new(50_000, 2),
                    Currency::USD,
                    "Employer payroll tax payable",
                ),
            ],
            posted_by: actor.id.clone(),
        };
        let ev = poster.post_journal(&actor, entry).unwrap();
        assert_eq!(ev.event_type, "journal.posted");
        assert_eq!(accounts::ACCUMULATED_DEPRECIATION, "1590");
        assert_eq!(accounts::EMPLOYER_PAYROLL_TAX_PAYABLE, "2230");
        assert_ne!(accounts::EMPLOYER_PAYROLL_TAX_PAYABLE, accounts::TAX_PAYABLE);

        // Verify StockMovementService and DocumentRenderer are dyn-compatible.
        let stock_svc: &dyn StockMovementService = &MockStockService;
        let move_ev = stock_svc
            .post_movement(
                &actor,
                StockMovementRequest {
                    company: CompanyCode::from("US01"),
                    plant: PlantId::from("US-01"),
                    storage_location: StorageLocation::from("RAW"),
                    bin: None,
                    part_id: PartId::from("BAR-6061-1X12FT"),
                    movement_type: "101".into(),
                    bucket: StockBucketKind::Unrestricted,
                    quantity: Qty::new(Decimal::from(144), Unit::In),
                    unit_cost: Some(
                        UnitCost::from_total_and_qty(
                            Decimal::new(19_200, 2),
                            Decimal::from(144),
                            Currency::USD,
                        )
                        .unwrap(),
                    ),
                    wbs: None,
                    lot_id: None,
                    serial_no: None,
                    reference: "PO-1042".into(),
                    memo: Some("12-ft bar receipt".into()),
                },
            )
            .unwrap();
        assert_eq!(move_ev.event_type, "stock.moved");

        let renderer: &dyn DocumentRenderer = &MockRenderer;
        let rendered = renderer
            .render_document(
                &actor,
                DocumentRenderRequest {
                    company: CompanyCode::from("US01"),
                    document_kind: "invoice".into(),
                    document_id: "INV-1001".into(),
                    branding,
                    payload: json!({ "total": "192.00" }),
                },
            )
            .unwrap();
        assert_eq!(rendered.filename, "invoice-INV-1001.pdf");
        assert_eq!(rendered.mime_type, "application/pdf");
        assert_eq!(rendered.bytes, b"Prairie Creek Farms LLC");
    }
}
