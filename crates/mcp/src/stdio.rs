//! The stdio transport: one JSON-RPC message per line in, one per line out, nothing else on
//! the output. Notes on what was ignored go to the log (stderr).

use crate::server::{self, Fault, INVALID_REQUEST, Message, Server, Transport};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

/// The longest message read, in bytes; a longer line is answered with an error and skipped.
pub const MAX_LINE: usize = 8 << 20;

/// Serves `server` on this process's stdin and stdout until stdin closes, logging to stderr.
pub fn serve_stdio(server: &Server) -> io::Result<()> {
    serve_lines(server, io::stdin().lock(), io::stdout().lock(), io::stderr().lock())
}

/// Serves `server` on any line-oriented pair of streams until `input` ends.
pub fn serve_lines(server: &Server, mut input: impl BufRead, mut output: impl Write, mut log: impl Write) -> io::Result<()> {
    let mut session = Session::default();
    let mut line = Vec::new();
    loop {
        let read = read_line(&mut input, &mut line)?;
        let reply = match read {
            Line::End => return Ok(()),
            Line::TooLong => Some(Fault::new(INVALID_REQUEST, &format!("Invalid Request: a message is at most {MAX_LINE} bytes")).to_json(None)),
            Line::Text if line.iter().all(u8::is_ascii_whitespace) => None,
            Line::Text => session.answer(server, &line, &mut log),
        };
        if let Some(reply) = reply {
            serde_json::to_writer(&mut output, &reply)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
}

/// The legacy handshake's state for this process; the modern revision keeps none.
#[derive(Default)]
struct Session {
    version: Option<&'static str>,
}

impl Session {
    fn answer(&mut self, server: &Server, line: &[u8], log: &mut impl Write) -> Option<Value> {
        let message = match server::parse(line) {
            Ok(message) => message,
            Err(unreadable) if unreadable.notification => {
                let _ = writeln!(log, "bomcad mcp: ignored a notification: {}", unreadable.fault.message);
                return None;
            }
            Err(unreadable) => return Some(unreadable.fault.to_json(unreadable.id.as_ref())),
        };
        let (id, method, params) = match message {
            Message::Request { id, method, params } => (id, method, params),
            Message::Notification { .. } => return None,
            Message::Response => {
                let _ = writeln!(log, "bomcad mcp: ignored a response; this server sends no requests");
                return None;
            }
        };
        let result = if method == "initialize" {
            match self.version {
                Some(_) => Err(Fault::new(INVALID_REQUEST, "this process is already initialized; start a new one to initialize again")),
                None => server.initialize(params.as_ref()).map(|(version, result)| {
                    self.version = Some(version);
                    result
                }),
            }
        } else if server::speaks_modern(params.as_ref()) {
            server.modern(&method, params.as_ref().unwrap_or(&Default::default()), Transport::Stdio)
        } else if self.version.is_some() {
            server.legacy(&method, params.as_ref(), Transport::Stdio)
        } else if method == "ping" {
            Ok(json!({}))
        } else {
            Err(server::missing_version())
        };
        Some(match result {
            Ok(result) => server::success(&id, result),
            Err(fault) => fault.to_json(Some(&id)),
        })
    }
}

enum Line {
    Text,
    TooLong,
    End,
}

/// Reads up to the next newline into `line` (without it), never holding more than
/// [`MAX_LINE`] bytes.
fn read_line(input: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<Line> {
    line.clear();
    let mut too_long = false;
    let mut any = false;
    loop {
        let buffer = match input.fill_buf() {
            Ok(buffer) => buffer,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if buffer.is_empty() {
            return Ok(match (any, too_long) {
                (false, _) => Line::End,
                (true, true) => Line::TooLong,
                (true, false) => Line::Text,
            });
        }
        any = true;
        let (chunk, done) = match buffer.iter().position(|&b| b == b'\n') {
            Some(end) => (&buffer[..end], Some(end + 1)),
            None => (buffer, None),
        };
        if !too_long {
            if line.len() + chunk.len() > MAX_LINE {
                too_long = true;
                line.clear();
            } else {
                line.extend_from_slice(chunk);
            }
        }
        let used = done.unwrap_or(buffer.len());
        input.consume(used);
        if done.is_some() {
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(if too_long { Line::TooLong } else { Line::Text });
        }
    }
}
