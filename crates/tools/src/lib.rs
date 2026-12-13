//! The tools an agent is offered over MCP, each one a request to the engine.
//!
//! [`Tools`] is a [`ToolSet`] over a [`Service`]: read tools inspect CAD projects, 3D models,
//! ERP workspaces, Books vaults, Master Data, and Pending Review proposals without mutating files,
//! while `propose_*` tools run deterministic Rust pre-flight checks and stage ONLY
//! `proposal.created` records into a tenant's Pending Review inbox (`proj_proposals`) for 1-click
//! human approval. [`TOOLS.md`](../TOOLS.md) lists every tool.

mod answers;
mod books_tools;
mod cnc_mrp_hana_tools;
mod compare;
mod erp;
mod pick;
pub mod picture;
mod place;
mod propose_tools;
mod schema;
pub mod viewer;

use bomcad_mcp::{Resource, ResourceContent, ToolResult, ToolSet};
use bomcad_render::model::Stage;
use bomcad_service::{Failure, Service};
use serde_json::{Map, Value};
use std::{path::Path, sync::Arc};

/// What an agent reads when it connects.
pub const INSTRUCTIONS: &str = "\
bomcad connects external agent harnesses (Claude Code, Antigravity, Codex, OpenCode) to Bomcad across Engineering (3D CAD), Operations (MRP & inventory), and Books (dual-basis accounting), and returns clickable links the person opens in Bomcad.

- Engineering & 3D: a project is a folder — pass its absolute path as `project`. A git worktree is a project of its own, so answers are about the files in that worktree. `scene` takes one model file instead. Paths in replies are from the project root. Lengths are millimetres, volumes mm³, in the world frame with +Z up.
- To show the person a 3D view, hand them the `link` from a reply (or make one with `link`) instead of describing the view in words. A link never opens anything by itself: the person opens it when they choose, as often as they like, and it shows the files as they are then. `picture` lets you see a view as the app draws it.
- After you change a model file, `compare` says what changed since the version the app last read (solids changed, added or removed; volume added and removed; how far surfaces moved) and hands back the link to the compare view; `picture` draws it.
- When the person shares a pick (`face: plane · n x=0.000 y=0.000 z=1.000 · thru x=… y=… z=…` or `click: x=… y=… z=…`, often after `file:` and `solid:` lines), pass the whole text to `pick`: it names the solid, the face, where it lies and, when the file records it, what made that face.
- A CAD project is described by `bomcad.toml` (name, id, the default `scene`, `[scenes]`, `[[fit]]`s, and `[costs]`: the currency and what an hour of work costs), the catalog `parts.json` (parts with id, name, kind, models, bom, prints, documents, and for costs: the `unit` a part is counted in, where it is bought and at what price under `buy`, and `labor_minutes`), `stock.json` (each part's balance on hand, on order and reserved) and `bomcad.rules.toml` (gap, overlap and move rules). Nothing has to exist for bomcad to read a folder. `reference` returns each format in full, so you can write these files.
- `bom` with `plan: true` answers what a build costs, what stock covers and what to buy.
- Books, Master & Operations reads: use strictly read-only `books_*` (`books_summary`, `books_statements`, `books_dimension_pnl`, `books_stock`, `books_invoices`, `books_bills`, `books_bank_lines`, `books_1099`, `books_job_profitability`), `master_search` (all 21 MasterStore entities), `proposals_list`, `erp_*` (live v2 `TenantDb` + legacy v1 fallback), CNC/Job-Shop (`cnc_analyze_part`, `cnc_analyze_gcode`, `remnants_list`, `quote_matrix_evaluate`, `work_order_costing`, `quality_coc_status`, `eco_blast_radius`), MRP II (`mrp_md04`, `mrp_md07`, `mrp_pegging`), and SAP HANA Sandbox read-only tools (`hana_coverage`, `hana_lineage`, `hana_search_extensions`, `hana_compare_source`) against a tenant directory (`tenant_dir` with `workspace.sqlite`) or standalone Books vault (`vault_path`).
- Human-gated write staging (`propose_*`): use `propose_bank_categorizations`, `propose_vendor_bill`, `propose_quote`, `propose_batch_invoices`, `propose_po`, `propose_build`, `propose_journal`, `propose_eco`, `propose_mrp_reschedule`, `propose_stock_transfer`, and `propose_bom_substitute` to stage deterministically verified drafts via `ProposalBus::propose`. Every `propose_*` tool constructs a canonical `ProposalPayload`, runs Rust pre-flight verification (failing closed on unbalanced journals, invalid accounts, missing stock, or 3D clashes), and appends ONLY a `proposal.created` record into the tenant's Pending Review inbox (`proj_proposals`) — it NEVER posts directly to ledgers, invoices, bills, POs, or inventory. Always return the clickable `deep_link` (`web_route` / `bomcad_uri`) so the person approves with one click in Bomcad's Pending Review inbox.";

/// Every tool as an agent is offered it, in the order an agent should meet them: what the
/// command line makes a command of each.
pub fn listing() -> Vec<bomcad_mcp::Tool> {
    schema::tools()
}

/// Which paths the tools may read.
pub trait Folders: Send + Sync + 'static {
    /// `Ok` when the tools may read `path`, a folder or a file; otherwise what the agent should do.
    fn check(&self, path: &Path) -> Result<(), String>;
}

/// Every path on this Mac: the command line.
pub struct AnyFolder;

impl Folders for AnyFolder {
    fn check(&self, _path: &Path) -> Result<(), String> {
        Ok(())
    }
}

/// The tool set over one engine.
pub struct Tools {
    service: Service,
    stage: Arc<Stage>,
    folders: Arc<dyn Folders>,
}

impl Tools {
    /// Tools over `service`, drawing pictures on `stage`'s GPU and reading what `folders` allows.
    pub fn new(service: Service, stage: Arc<Stage>, folders: Arc<dyn Folders>) -> Tools {
        Tools { service, stage, folders }
    }

    /// One request to the service: its result, or the failure as a tool error.
    pub(crate) fn ask(&self, request: Value) -> Out<Value> {
        self.service.answer(&request).map_err(failed)
    }
}

impl ToolSet for Tools {
    fn instructions(&self) -> String {
        INSTRUCTIONS.to_owned()
    }

    fn tools(&self) -> Vec<bomcad_mcp::Tool> {
        let mut all = schema::tools();
        all.extend(schema::app_tools());
        all.extend(schema::erp_tools());
        all.extend(schema::books_tools());
        all.extend(schema::propose_tools());
        all.extend(schema::cnc_mrp_hana_tools());
        all
    }

    fn resources(&self) -> Vec<Resource> {
        viewer::resources()
    }

    fn read_resource(&self, uri: &str) -> Option<ResourceContent> {
        viewer::read_resource(uri)
    }

    fn call(&self, name: &str, arguments: &Map<String, Value>) -> ToolResult {
        let answer = match name {
            "project" => answers::project(self, arguments),
            "parts" => answers::parts(self, arguments),
            "part" => answers::part(self, arguments),
            "bom" => answers::bom(self, arguments),
            "link" => answers::link(self, arguments),
            "picture" => picture::tool(self, arguments),
            "measure" => answers::measure(self, arguments),
            "compare" => compare::tool(self, arguments),
            "fit" => answers::fit(self, arguments),
            "print" => answers::print(self, arguments),
            "checks" => answers::checks(self, arguments),
            "pick" => pick::tool(self, arguments),
            "reference" => answers::reference(arguments),
            "view_3d" => viewer::view_3d(self, arguments),
            "open_model_file" => viewer::open_model_file(arguments),
            "viewer_bytes" => viewer::viewer_bytes(self, arguments),
            "erp_overview" => erp::overview(self, arguments),
            "erp_configure" => erp::configure(self, arguments),
            "erp_what_if" => erp::what_if(self, arguments),
            "erp_atp" => erp::atp(self, arguments),
            "erp_pick_spare" => erp::pick_spare(self, arguments),
            "erp_reconcile_hsm" => erp::reconcile_hsm(self, arguments),
            "erp_copilot_shortage" => erp::copilot_shortage(self, arguments),
            "erp_copilot_invoice_match" => erp::copilot_invoice_match(self, arguments),
            "erp_copilot_sap_repair" => erp::copilot_sap_repair(self, arguments),
            "erp_approval_queue" => erp::approval_queue(self, arguments),
            "books_summary" => books_tools::books_summary(self, arguments),
            "books_statements" => books_tools::books_statements(self, arguments),
            "books_dimension_pnl" => books_tools::books_dimension_pnl(self, arguments),
            "books_stock" => books_tools::books_stock(self, arguments),
            "books_invoices" => books_tools::books_invoices(self, arguments),
            "books_bills" => books_tools::books_bills(self, arguments),
            "books_bank_lines" => books_tools::books_bank_lines(self, arguments),
            "books_1099" => books_tools::books_1099(self, arguments),
            "books_job_profitability" => books_tools::books_job_profitability(self, arguments),
            "master_search" => books_tools::master_search(self, arguments),
            "proposals_list" => books_tools::proposals_list(self, arguments),
            "propose_bank_categorizations" => propose_tools::propose_bank_categorizations(self, arguments),
            "propose_vendor_bill" => propose_tools::propose_vendor_bill(self, arguments),
            "propose_quote" => propose_tools::propose_quote(self, arguments),
            "propose_batch_invoices" => propose_tools::propose_batch_invoices(self, arguments),
            "propose_po" => propose_tools::propose_po(self, arguments),
            "propose_build" => propose_tools::propose_build(self, arguments),
            "propose_journal" => propose_tools::propose_journal(self, arguments),
            "propose_eco" => propose_tools::propose_eco(self, arguments),
            "cnc_analyze_part" => cnc_mrp_hana_tools::cnc_analyze_part(self, arguments),
            "cnc_analyze_gcode" => cnc_mrp_hana_tools::cnc_analyze_gcode(self, arguments),
            "remnants_list" => cnc_mrp_hana_tools::remnants_list(self, arguments),
            "quote_matrix_evaluate" => cnc_mrp_hana_tools::quote_matrix_evaluate(self, arguments),
            "work_order_costing" => cnc_mrp_hana_tools::work_order_costing(self, arguments),
            "quality_coc_status" => cnc_mrp_hana_tools::quality_coc_status(self, arguments),
            "eco_blast_radius" => cnc_mrp_hana_tools::eco_blast_radius(self, arguments),
            "mrp_md04" => cnc_mrp_hana_tools::mrp_md04(self, arguments),
            "mrp_md07" => cnc_mrp_hana_tools::mrp_md07(self, arguments),
            "mrp_pegging" => cnc_mrp_hana_tools::mrp_pegging(self, arguments),
            "propose_mrp_reschedule" => cnc_mrp_hana_tools::propose_mrp_reschedule(self, arguments),
            "propose_stock_transfer" => cnc_mrp_hana_tools::propose_stock_transfer(self, arguments),
            "propose_bom_substitute" => cnc_mrp_hana_tools::propose_bom_substitute(self, arguments),
            "hana_coverage" => cnc_mrp_hana_tools::hana_coverage(self, arguments),
            "hana_lineage" => cnc_mrp_hana_tools::hana_lineage(self, arguments),
            "hana_search_extensions" => cnc_mrp_hana_tools::hana_search_extensions(self, arguments),
            "hana_compare_source" => cnc_mrp_hana_tools::hana_compare_source(self, arguments),
            other => Err(ToolResult::error(format!("no tool named {other}"), "Call tools/list for the tools.")),
        };
        answer.unwrap_or_else(|refused| refused)
    }
}

/// A tool's answer so far, or the error the agent gets.
pub(crate) type Out<T> = Result<T, ToolResult>;

/// A service failure as the agent reads it: what happened, then what to do.
pub(crate) fn failed(failure: Failure) -> ToolResult {
    let next = match (failure.code, failure.hint) {
        ("not_found", Some(hint)) if hint.starts_with("nearest") => format!("Did you mean one of these? {hint}. The parts tool lists every name."),
        (_, Some(hint)) => sentence(&hint),
        ("not_found", None) => "The parts tool lists every name; measure with question where lists a model's solids.".to_owned(),
        ("ambiguous", None) => "Name one of them exactly.".to_owned(),
        ("unreadable", None) => "Check the file exists and is one bomcad reads: .mesh .step .stp .glb .gltf .stl .3mf .obj.".to_owned(),
        ("unsupported", None) => "This build does not answer that; tell the person what you wanted to see.".to_owned(),
        ("could_not_measure", None) => "The geometry could not be measured as asked; say so rather than guess.".to_owned(),
        ("internal", None) => "Try again; if it fails the same way, tell the person what you asked.".to_owned(),
        _ => "Fix that argument and call again; tools/list has this tool's input schema.".to_owned(),
    };
    ToolResult::error(failure.message, next)
}

/// `text` with a capital first letter and a closing full stop.
fn sentence(text: &str) -> String {
    let mut chars = text.trim().trim_end_matches('.').chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}
