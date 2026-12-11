//! `bomcad mcp`: the agent tools over MCP on stdin and stdout, answered in this process. Nothing
//! else is written to stdout.
use crate::daemon;
use anyhow::Result;
use bomcad_mcp::{Server, serve_stdio};
use bomcad_render::model::Stage;
use bomcad_service::Service;
use bomcad_tools::{AnyFolder, Tools};
use std::sync::Arc;

pub fn serve(cache_mb: u64) -> Result<()> {
    daemon::private_directory(&daemon::runtime_dir())?;
    let service = Service::with_budget(&daemon::runtime_dir().join("cache"), cache_mb)?;
    let tools = Tools::new(service, Stage::new(), Arc::new(AnyFolder));
    let server = Server::new("bomcad", env!("CARGO_PKG_VERSION"), tools)?;
    serve_stdio(&server)?;
    Ok(())
}
