//! Conformance of the MCP server: a real server on a real loopback socket and on real pipes,
//! over a small demo tool set. Each test names the requirement it checks: the revision, the
//! specification page and its section, or the security rule of the loopback transport.

mod common;
mod http_legacy;
mod http_modern;
mod security;
mod stdio;
mod tools;
