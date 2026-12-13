//! The line a person pastes into each agent app to connect it to the running app.

/// An agent app the person may connect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentApp {
    ClaudeCode,
    Codex,
    Antigravity,
    OpenCode,
    VsCode,
    Cursor,
    ClaudeDesktop,
}

impl AgentApp {
    pub const ALL: [AgentApp; 7] = [
        AgentApp::ClaudeCode,
        AgentApp::Codex,
        AgentApp::Antigravity,
        AgentApp::OpenCode,
        AgentApp::VsCode,
        AgentApp::Cursor,
        AgentApp::ClaudeDesktop,
    ];

    /// The app's name as people know it.
    pub fn name(self) -> &'static str {
        match self {
            AgentApp::ClaudeCode => "Claude Code",
            AgentApp::Codex => "Codex",
            AgentApp::Antigravity => "Antigravity",
            AgentApp::OpenCode => "OpenCode",
            AgentApp::VsCode => "VS Code",
            AgentApp::Cursor => "Cursor",
            AgentApp::ClaudeDesktop => "Claude Desktop",
        }
    }
}

/// Where the text goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Paste {
    /// A command to run in Terminal.
    Command,
    /// JSON to merge into the file at this path (`~` is the person's home folder).
    ConfigFile(&'static str),
}

/// What to paste into one agent app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetupLine {
    pub app: AgentApp,
    pub paste: Paste,
    pub text: String,
    /// One sentence on anything the person must know, such as a restart.
    pub note: Option<&'static str>,
    /// The line runs the `bomcad` command, so it works only where that is installed.
    pub needs_command: bool,
    /// Optional commands to install the first-party plugin for this app.
    pub plugin_text: Option<&'static str>,
    /// One sentence describing what the first-party plugin adds.
    pub plugin_note: Option<&'static str>,
}

/// The server name every app is given.
pub const NAME: &str = "bomcad";

/// What to paste into each agent app to reach the loopback server on `port` with `token`.
///
/// Claude Desktop starts only command-line servers from its configuration file, so its entry
/// runs `command` (the `bomcad` command, by name or path) over stdio instead.
pub fn setup_lines(port: u16, token: &str, command: &str) -> Vec<SetupLine> {
    let url = format!("http://127.0.0.1:{port}/mcp");
    let url_with_token = format!("http://127.0.0.1:{port}/{token}/mcp");
    let bearer = format!("Bearer {token}");
    let http_entry = |extra: &str| {
        format!(
            "{{\n  \"mcpServers\": {{\n    \"{NAME}\": {{\n{extra}      \"url\": \"{url}\",\n      \"headers\": {{ \"Authorization\": \"{bearer}\" }}\n    }}\n  }}\n}}"
        )
    };
    AgentApp::ALL
        .iter()
        .map(|&app| {
            let (paste, text, note) = match app {
                AgentApp::ClaudeCode => (
                    Paste::Command,
                    format!("claude mcp add --scope user --transport http {NAME} {url} --header \"Authorization: {bearer}\""),
                    None,
                ),
                AgentApp::Codex => (Paste::Command, format!("codex mcp add {NAME} --url {url_with_token}"), None),
                AgentApp::Antigravity => (
                    Paste::Command,
                    format!("agy mcp add --header \"Authorization: {bearer}\" {NAME} {url}"),
                    None,
                ),
                AgentApp::OpenCode => (Paste::Command, format!("opencode mcp add {NAME} --global --url {url_with_token}"), None),
                AgentApp::VsCode => (
                    Paste::ConfigFile("~/.copilot/mcp-config.json"),
                    http_entry("      \"type\": \"http\",\n      \"tools\": [\"*\"],\n"),
                    None,
                ),
                AgentApp::Cursor => (Paste::ConfigFile("~/.cursor/mcp.json"), http_entry(""), None),
                AgentApp::ClaudeDesktop => (
                    Paste::ConfigFile("~/Library/Application Support/Claude/claude_desktop_config.json"),
                    format!(
                        "{{\n  \"mcpServers\": {{\n    \"{NAME}\": {{\n      \"command\": {},\n      \"args\": [\"mcp\"]\n    }}\n  }}\n}}",
                        serde_json::Value::String(command.to_owned())
                    ),
                    Some("It needs the bomcad command installed; quit and reopen Claude Desktop after saving the file."),
                ),
            };
            let needs_command = app == AgentApp::ClaudeDesktop;
            let (plugin_text, plugin_note) = match app {
                AgentApp::ClaudeCode => (
                    Some("claude plugin marketplace add derekbreden/bomcad\nclaude plugin install bomcad@bomcad-local"),
                    Some("Adds the bomcad-3d, bomcad-books, and bomcad-ops skills, and bomcad's tools keep answering while this app is closed. Claude Code shows pictures and links in place of 3D tabs. Needs the bomcad command installed; start a new Claude Code session afterwards."),
                ),
                AgentApp::Codex => (
                    Some("codex plugin marketplace add derekbreden/bomcad\ncodex plugin add bomcad@bomcad-local"),
                    Some("Adds 3D file tabs (.mesh, .glb, .stl), the Bomcad 3D thread panel, and the bomcad-3d, bomcad-books, and bomcad-ops skills. Needs the bomcad command installed; start a new Codex session afterwards."),
                ),
                AgentApp::Antigravity => (
                    Some("agy plugin install ./plugin"),
                    Some("Run from the bomcad checkout. Adds 3D file tabs (.mesh, .glb, .stl), the Bomcad 3D side panel, and the bomcad-3d, bomcad-books, and bomcad-ops skills. Needs the bomcad command installed."),
                ),
                _ => (None, None),
            };
            SetupLine { app, paste, text, note, needs_command, plugin_text, plugin_note }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_app_gets_a_line_with_the_port_and_token() {
        let lines = setup_lines(48123, "0123456789abcdef0123456789abcdef", "bomcad");
        assert_eq!(lines.len(), AgentApp::ALL.len());
        for line in &lines {
            assert_eq!(line.needs_command, line.app == AgentApp::ClaudeDesktop);
            if line.app == AgentApp::ClaudeDesktop {
                assert!(line.text.contains("\"command\": \"bomcad\""), "{}", line.text);
            } else {
                assert!(line.text.contains("127.0.0.1:48123"), "{}", line.text);
                assert!(line.text.contains("0123456789abcdef0123456789abcdef"), "{}", line.text);
            }
            if let Paste::ConfigFile(_) = line.paste {
                serde_json::from_str::<serde_json::Value>(&line.text).unwrap();
            }
        }
        assert_eq!(
            lines[0].text,
            "claude mcp add --scope user --transport http bomcad http://127.0.0.1:48123/mcp \
             --header \"Authorization: Bearer 0123456789abcdef0123456789abcdef\""
        );
        let codex = lines.iter().find(|l| l.app == AgentApp::Codex).unwrap();
        assert!(codex.plugin_text.unwrap().contains("codex plugin add bomcad@bomcad-local"));
        assert!(codex.plugin_note.is_some());
        let agy = lines.iter().find(|l| l.app == AgentApp::Antigravity).unwrap();
        assert!(agy.plugin_text.unwrap().contains("agy plugin install"));
        assert!(agy.plugin_note.is_some());
        assert!(lines[0].plugin_text.unwrap().contains("claude plugin install bomcad@bomcad-local"));
        assert!(lines[0].plugin_note.is_some());
        for line in &lines {
            let has_plugin = matches!(line.app, AgentApp::ClaudeCode | AgentApp::Codex | AgentApp::Antigravity);
            assert_eq!(line.plugin_text.is_some(), has_plugin, "{:?}", line.app);
        }
    }
}
