//! The tools an agent is offered over MCP, each one a request to the engine.
//!
//! [`Tools`] is a [`ToolSet`] over a [`Service`]: it reads a project folder (opening it when
//! needed) or one model file, answers in millimetres with paths from the project root, and
//! hands back the link to every view it describes. No tool changes a file or what the app
//! shows. [`TOOLS.md`](../TOOLS.md) lists them.

mod answers;
mod compare;
mod erp;
mod pick;
pub mod picture;
mod place;
mod schema;
pub mod viewer;

use bomcad_mcp::{Resource, ResourceContent, ToolResult, ToolSet};
use bomcad_render::model::Stage;
use bomcad_service::{Failure, Service};
use serde_json::{Map, Value};
use std::{path::Path, sync::Arc};

/// What an agent reads when it connects.
pub const INSTRUCTIONS: &str = "\
bomcad answers questions about a hardware project on this Mac, and makes links the person opens in the bomcad app.

- A project is a folder: pass its absolute path as `project`. A git worktree is a project of its own, so answers are about the files in that worktree. `scene` takes one model file instead. Paths in replies are from the project root. Lengths are millimetres, volumes mm³, in the world frame with +Z up.
- To show the person something, hand them the `link` from a reply (or make one with `link`) instead of describing the view in words. A link never opens anything by itself: the person opens it when they choose, as often as they like, and it shows the files as they are then. `picture` lets you see a view as the app draws it.
- After you change a model file, `compare` says what changed since the version the app last read (solids changed, added or removed; volume added and removed; how far surfaces moved) and hands back the link to the compare view; `picture` draws it.
- The person points back by pasting a pick: lines such as `face: plane · n x=0.000 y=0.000 z=1.000 · thru x=… y=… z=…` or `click: x=… y=… z=…`, often after `file:` and `solid:` lines. Pass the whole text to `pick`: it names the solid, the face, where it lies and, when the file records it, what made that face.
- A project is described by `bomcad.toml` (name, id, the default `scene`, `[scenes]`, `[[fit]]`s, and `[costs]`: the currency and what an hour of work costs), the catalog `parts.json` (parts with id, name, kind, models, bom, prints, documents, and for costs: the `unit` a part is counted in, where it is bought and at what price under `buy`, and `labor_minutes`), `stock.json` (each part's balance on hand, on order and reserved) and `bomcad.rules.toml` (gap, overlap and move rules). Nothing has to exist for bomcad to read a folder. `reference` returns each format in full, so you can write these files.
- `bom` with `plan: true` answers what a build costs, what stock covers and what to buy.
- No tool changes a file or what the app shows.";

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
