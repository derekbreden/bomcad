//! Standalone local / self-hostable coordinator relay speaking `bomcad-remote-v1`.
//!
//! Usage:
//!   bomcad-relay [--bind 127.0.0.1:8787] [--static-dir ./docs]

use anyhow::{Context, Result, bail};
use bomcad_remote::relay::LocalRelay;
use std::{net::SocketAddr, path::PathBuf};

#[tokio::main]
async fn main() -> Result<()> {
    let mut bind: SocketAddr = "127.0.0.1:8787".parse()?;
    let mut static_dir: Option<PathBuf> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--bind" | "-b" => {
                let value = args.next().context("--bind needs an address such as 127.0.0.1:8787")?;
                bind = value.parse().with_context(|| format!("invalid bind address {value:?}"))?;
            }
            "--static-dir" | "-s" => {
                let value = args.next().context("--static-dir needs a directory path")?;
                let path = PathBuf::from(&value);
                if !path.is_dir() {
                    bail!("--static-dir path does not exist or is not a directory: {}", path.display());
                }
                static_dir = Some(path);
            }
            "--help" | "-h" => {
                println!("bomcad-relay — self-hostable Bomcad Remote Access coordinator relay");
                println!();
                println!("Usage: bomcad-relay [--bind <addr>] [--static-dir <dir>]");
                println!("  --bind <addr>       Listen address (default 127.0.0.1:8787)");
                println!("  --static-dir <dir>  Optional directory to serve over HTTP on the same port");
                return Ok(());
            }
            other => bail!("unknown argument {other:?} (try --help)"),
        }
    }

    let relay = LocalRelay::start(bind, static_dir.clone()).await?;
    println!("bomcad-relay listening on {}", relay.addr());
    println!("  health: {}/v1/health", relay.http_url());
    println!("  relay:  {}", relay.ws_url());
    if let Some(dir) = &static_dir {
        println!("  static: {} -> {}/", dir.display(), relay.http_url());
    }

    tokio::signal::ctrl_c().await.context("wait for ctrl-c")?;
    relay.stop();
    Ok(())
}
