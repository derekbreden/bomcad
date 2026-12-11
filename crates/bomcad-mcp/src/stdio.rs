use crate::protocol::{DispatchOutcome, McpDispatcher};
use crate::types::UiEventCallback;
use anyhow::Result;
use bomcad_project::ProjectSession;
use std::io::{self, BufRead, Write};
use std::sync::{Arc, Mutex};

/// Runs the MCP JSON-RPC 2.0 server over process `stdin`/`stdout` (newline-delimited JSON).
///
/// Shares the exact same [`McpDispatcher`] and 15 tools as the embedded HTTP MCP server.
pub fn run_stdio_server(
    session: Arc<Mutex<ProjectSession>>,
    ui_callback: Option<UiEventCallback>,
) -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let reader = stdin.lock();
    let writer = stdout.lock();
    let dispatcher = McpDispatcher::new(session, ui_callback);
    run_stdio_with_io(&dispatcher, reader, writer)
}

/// Runs the stdio JSON-RPC loop over arbitrary `BufRead` + `Write` streams (used in unit tests).
pub fn run_stdio_with_io<R: BufRead, W: Write>(
    dispatcher: &McpDispatcher,
    mut reader: R,
    mut writer: W,
) -> Result<()> {
    let mut line = String::new();
    let mut active_proto: Option<String> = None;

    loop {
        line.clear();
        let bytes_read = reader.read_line(&mut line)?;
        if bytes_read == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Also gracefully handle LSP-style Content-Length framing if a client sends it.
        let payload = if let Some(rest) = trimmed
            .strip_prefix("Content-Length:")
            .or_else(|| trimmed.strip_prefix("content-length:"))
        {
            let Ok(content_len) = rest.trim().parse::<usize>() else {
                continue;
            };
            // Drain remaining header lines until empty line.
            loop {
                line.clear();
                if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
                    break;
                }
            }
            let mut body = vec![0u8; content_len];
            reader.read_exact(&mut body)?;
            match String::from_utf8(body) {
                Ok(s) => s,
                Err(_) => continue,
            }
        } else {
            trimmed.to_string()
        };

        match dispatcher.dispatch_str(&payload, active_proto.as_deref(), None) {
            DispatchOutcome::Accepted {
                protocol_version, ..
            } => {
                active_proto = Some(protocol_version);
            }
            DispatchOutcome::Json {
                value,
                protocol_version,
                ..
            } => {
                active_proto = Some(protocol_version);
                let out = serde_json::to_string(&value)?;
                writer.write_all(out.as_bytes())?;
                writer.write_all(b"\n")?;
                writer.flush()?;
            }
            DispatchOutcome::ParseError {
                value,
                protocol_version,
            } => {
                active_proto = Some(protocol_version);
                let out = serde_json::to_string(&value)?;
                writer.write_all(out.as_bytes())?;
                writer.write_all(b"\n")?;
                writer.flush()?;
            }
        }
    }

    Ok(())
}
