use std::path::PathBuf;

use anyhow::Result;
use bomcad_server::{DefaultActorConfig, ServerConfig, parse_role, serve};
use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "bomcad-server",
    version,
    about = "Horizon 4 BOMCAD ERP HTTP + SSE server with live 3D CPQ, MRP what-if, multi-plant ATP, and RBAC."
)]
struct Cli {
    /// Enterprise workspace directory (with server.sqlite or ledger/events/, or bare project folder).
    #[arg(long, default_value = ".")]
    workspace: PathBuf,

    /// TCP port to listen on.
    #[arg(long, default_value_t = 3480)]
    port: u16,

    /// Interface address to bind to.
    #[arg(long, default_value = "127.0.0.1")]
    host: String,

    /// Optional explicit directory containing the unified Web Application bundle (`web/app/dist/`).
    #[arg(long)]
    web_dir: Option<PathBuf>,

    /// Default RBAC role when requests omit X-Bomcad-Role.
    #[arg(long, default_value = "admin")]
    default_role: String,

    /// Default actor ID when requests omit X-Bomcad-Actor.
    #[arg(long, default_value = "local-admin")]
    default_actor: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let role = parse_role(&cli.default_role).map_err(|e| anyhow::anyhow!(e))?;
    let cfg = ServerConfig::new(cli.workspace)
        .with_web_dir(cli.web_dir)
        .with_default_actor(DefaultActorConfig {
            actor_id: cli.default_actor.clone(),
            display_name: cli.default_actor,
            role,
        });
    serve(cfg, &cli.host, cli.port).await
}
