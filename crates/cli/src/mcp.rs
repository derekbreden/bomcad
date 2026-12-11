//! `bomcad mcp`: the agent tools over MCP on stdin and stdout, answered in this process. Nothing
//! else is written to stdout.
use crate::daemon;
use anyhow::Result;
use bomcad_mcp::{Server, serve_stdio};
use bomcad_service::Service;
use bomcad_tools::{AnyFolder, Tools};
use std::sync::Arc;

/// The agent tools over `service`, reading any folder: what `bomcad mcp` serves and what each
/// tool's command asks.
pub fn server(service: Service) -> Result<Server> {
    let stage = service.stage();
    let tools = Tools::new(service, stage, Arc::new(AnyFolder));
    Ok(Server::new("bomcad", env!("CARGO_PKG_VERSION"), tools)?)
}

pub fn serve(cache_mb: u64) -> Result<()> {
    daemon::private_directory(&daemon::runtime_dir())?;
    let service = Service::with_budget(&daemon::runtime_dir().join("cache"), cache_mb)?;
    serve_stdio(&server(service)?)?;
    Ok(())
}
