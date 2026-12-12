//! Model Context Protocol transports and tool plumbing.
//!
//! The engine supplies a [`ToolSet`]: its tools with their schemas, the instructions an agent
//! reads when it connects, and the calls themselves. [`Server`] speaks the protocol over it;
//! [`serve_stdio`] and [`HttpServer`] carry it.
//!
//! ```no_run
//! # use bomcad_mcp::*;
//! # fn run(tools: impl ToolSet) -> std::io::Result<()> {
//! let server = Server::new("bomcad", "0.1.0", tools).expect("a valid tool set");
//! server.on_activity(|call| eprintln!("{} {:?} ok={}", call.tool, call.took, call.ok));
//! let http = HttpServer::start(server.clone(), HttpConfig { port: 0, token: generate_token()?, limits: Limits::default() })?;
//! let lines = setup_lines(http.port(), "<the token>", "bomcad");
//! http.stop();
//! # Ok(()) }
//! ```
//!
//! # Revisions
//!
//! - **2026-07-28**, stateless: every request names the revision and the client's
//!   capabilities in `params._meta`; `server/discover`, `tools/list` and `tools/call`;
//!   `UnsupportedProtocolVersionError` (-32022) for a revision it does not speak; on HTTP the
//!   `MCP-Protocol-Version`, `Mcp-Method` and `Mcp-Name` headers must match the body
//!   (`HeaderMismatch`, -32020, status 400) and an unknown method is 404.
//! - **2025-11-25** and **2025-06-18**, after an `initialize` handshake: `ping`, `tools/list`
//!   and `tools/call`; on HTTP a random `Mcp-Session-Id`, checked on every request and ended
//!   by DELETE.
//!
//! A server speaks both eras at once, choosing by how each request opens. No revision's
//! batches, server-to-client requests or streams are offered: every answer is one JSON
//! object. Argument errors are tool results with `isError` (the agent can fix them); an
//! unknown tool is a JSON-RPC error.

mod base64;
pub mod http;
mod schema;
mod server;
mod setup;
mod stdio;
mod tools;

pub use http::{HttpConfig, HttpServer, Limits, generate_token};
pub use schema::KEYWORDS;
pub use server::{Activity, InvalidTool, LEGACY, MODERN, SUPPORTED, Server, Transport};
pub use setup::{AgentApp, NAME, Paste, SetupLine, setup_lines};
pub use stdio::{MAX_LINE, serve_lines, serve_stdio};
pub use tools::{Annotations, Resource, ResourceContent, Tool, ToolResult, ToolSet};

/// Standard base64 (RFC 4648) encoding for binary payloads in MCP tool results.
pub fn encode_base64(bytes: &[u8]) -> String {
    base64::encode(bytes)
}
