//! A command for every agent tool: `bomcad print PM-0003` asks the `print` tool exactly as an
//! agent asks it over MCP, through the same checks and the same code, and prints its answer as
//! short lines, or with `--json` as the tool's reply.
//!
//! Words name the tool's main arguments in order (`bomcad picture 3d PM-0001`); every other
//! argument is `KEY=VALUE`, its value read as the tool's schema types it: numbers, `x,y,z`, globs
//! separated by commas, `1` or `0`, and `section` and `clip` as links write them.
use crate::{Invocation, daemon::Client, places, project, say};
use anyhow::{Context, Result, bail};
use bomcad_mcp::Tool;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// The tools that are commands of their own here; the rest are `project`, `parts`,
/// `link`, `checks` and `pick`.
pub const COMMANDS: [&str; 8] = ["part", "bom", "picture", "measure", "compare", "fit", "print", "reference"];

/// The tool named `name`, as the tool set lists it.
pub fn tool(name: &str) -> Option<Tool> {
    bomcad_tools::listing().into_iter().find(|t| t.name == name)
}

/// The arguments the words before any `KEY=VALUE` name, in order.
fn leading(tool: &str, so_far: &Map<String, Value>) -> Vec<&'static str> {
    match tool {
        "part" | "print" | "compare" | "bom" => vec!["name"],
        "fit" => vec!["fit"],
        "reference" => vec!["topic"],
        "picture" | "link" => vec!["view", "name"],
        "measure" => match so_far.get("question").and_then(Value::as_str) {
            None => vec!["question"],
            Some("gap" | "overlap") => vec!["question", "a", "b"],
            Some("around" | "move" | "section") => vec!["question", "solid"],
            Some("where" | "features") => vec!["question", "pattern"],
            Some(_) => vec!["question"],
        },
        _ => Vec::new(),
    }
}

/// The keys that are arguments of the place a tool reads, filled in from the command line.
const PLACE: [&str; 4] = ["project", "scene", "units", "up"];

/// The edit distance between two words, for naming the key meant.
pub fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut last = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (row[j + 1] + 1).min(row[j] + 1).min(last + usize::from(ca != *cb));
            last = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

/// The word of `known` nearest `word`, when one is near enough to be a slip.
pub fn nearest<'a>(word: &str, known: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    known.into_iter().map(|k| (distance(word, k), k)).filter(|(d, k)| *d <= 2.max(k.len() / 3) || k.starts_with(word) || word.starts_with(k)).min().map(|(_, k)| k)
}

/// `text` as the value of `key`, typed as `schema` (the key's property) says.
fn typed(key: &str, text: &str, schema: &Value) -> Result<Value> {
    let kind = schema["type"].as_str().unwrap_or("string");
    let number = |t: &str| t.trim().parse::<f64>().ok().filter(|n| n.is_finite()).with_context(|| format!("{key} takes a number, not {t:?}"));
    Ok(match kind {
        "number" => json!(number(text)?),
        "integer" => json!(text.trim().parse::<u64>().with_context(|| format!("{key} takes a whole number, not {text:?}"))?),
        "boolean" => match text {
            "1" | "true" | "yes" | "on" => json!(true),
            "0" | "false" | "no" | "off" => json!(false),
            _ => bail!("{key} is yes or no: write {key}=1 or {key}=0, not {key}={text}"),
        },
        "array" if schema["items"]["type"] == "number" => json!(text.split(',').map(number).collect::<Result<Vec<f64>>>()?),
        "array" if key == "pick" => json!([text]),
        "array" => json!(text.split(',').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>()),
        "object" => {
            let view = bomcad_link::parse(&format!("{}3d/x?{key}={}", bomcad_link::DIRECT, bomcad_link::encode(text, false))).map_err(|e| anyhow::anyhow!("{e}"))?;
            view.get(key).cloned().with_context(|| format!("{key} {text:?} cannot be read"))?
        }
        _ => json!(text),
    })
}

/// The tool's arguments from the command's words.
pub fn arguments(context: &Invocation, name: &str, words: &[String]) -> Result<Map<String, Value>> {
    let tool = tool(name).with_context(|| format!("no tool named {name}"))?;
    let properties = tool.input_schema["properties"].as_object().cloned().unwrap_or_default();
    let mut arguments = Map::new();
    let mut picks = Vec::new();
    for word in words {
        match word.split_once('=').filter(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
            Some((key, value)) => {
                let Some(schema) = properties.get(key).filter(|_| !PLACE.contains(&key)) else {
                    let keys: Vec<&str> = properties.keys().map(String::as_str).filter(|k| !PLACE.contains(k)).collect();
                    let near = nearest(key, keys.iter().copied()).map(|k| format!("did you mean {k}? ")).unwrap_or_default();
                    bail!("{name} takes no {key}; {near}it takes {}", keys.join(", "));
                };
                if key == "pick" {
                    picks.push(json!(value));
                } else {
                    arguments.insert(key.to_owned(), typed(key, value, schema)?);
                }
            }
            None => {
                let next = leading(name, &arguments).into_iter().find(|k| !arguments.contains_key(*k));
                match next {
                    Some(key) => {
                        let value = typed(key, word, &properties[key])?;
                        arguments.insert(key.to_owned(), value);
                    }
                    None => bail!("{name} does not know what {word:?} is; write it as KEY=VALUE (bomcad {name} --help lists the keys)"),
                }
            }
        }
    }
    if !picks.is_empty() {
        arguments.insert("pick".into(), json!(picks));
    }
    let scene = context.scene.is_some() || std::env::var("BOMCAD_SCENE").is_ok_and(|v| !v.is_empty());
    if properties.contains_key("scene") && scene && !arguments.contains_key("model") {
        let spec = context.spec()?;
        arguments.insert("scene".into(), json!(spec.path));
        if let Some(units) = spec.units.filter(|_| properties.contains_key("units")) {
            arguments.insert("units".into(), json!(units.name()));
        }
        if let Some(up) = spec.up.filter(|_| properties.contains_key("up")) {
            arguments.insert("up".into(), json!(project::up_name(up)));
        }
    } else if properties.contains_key("project") {
        arguments.insert("project".into(), json!(places::root(context, None)?));
    }
    Ok(arguments)
}

/// Where a picture is written: `--out`, else a name from what it shows, in the working folder.
fn picture_path(context: &Invocation, name: &str, arguments: &Map<String, Value>, out: Option<&Path>) -> PathBuf {
    match out {
        Some(out) => context.start.join(out),
        None => {
            let what = [arguments.get("view"), arguments.get("name")].into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join("-");
            let what: String = what.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect();
            context.start.join(format!("{name}-{}.png", if what.is_empty() { "view" } else { &what }))
        }
    }
}

/// Asks the tool and returns its reply: `{"ok", "result" | "error"}`.
pub fn ask(client: &Client, context: &Invocation, name: &str, arguments: Map<String, Value>, out: Option<&Path>) -> Result<Value> {
    let draws = name == "picture" || (name == "compare" && arguments.get("picture") == Some(&json!(true)));
    let mut request = json!({"op": "tool", "name": name});
    if draws {
        let path = picture_path(context, name, &arguments, out);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).with_context(|| format!("making {}", parent.display()))?;
        }
        request["out"] = json!(path);
    }
    request["arguments"] = Value::Object(arguments);
    client.call(&request)
}

/// `bomcad TOOL WORDS…`: the tool's answer as lines, its JSON, or its link.
pub fn command(client: &Client, context: &Invocation, name: &str, words: &[String], out: Option<&Path>) -> Result<places::Printed> {
    let arguments = arguments(context, name, words)?;
    let question = arguments.get("question").and_then(Value::as_str).unwrap_or_default().to_owned();
    let reply = ask(client, context, name, arguments, out)?;
    printed(context, name, &question, &reply)
}

/// What a command prints for a tool's reply; `question` is what `measure` asked.
pub fn printed(context: &Invocation, name: &str, question: &str, reply: &Value) -> Result<places::Printed> {
    if context.json {
        return Ok(places::Printed { code: if reply["ok"] == true { 0 } else { 1 }, text: places::pretty(reply) });
    }
    if reply["ok"] != true {
        let error = &reply["error"];
        let hint = error["hint"].as_str().filter(|h| !h.is_empty()).map(|h| format!("\n{}", h.replace("tools/list has this tool's input schema", &format!("bomcad {name} --help lists its keys")))).unwrap_or_default();
        bail!("{}{hint}", error["message"].as_str().unwrap_or("the tool failed"));
    }
    let result = &reply["result"];
    if context.link {
        let link = result["link"].as_str().map(str::to_owned).or_else(|| say::caption_link(result)).context("this answer has no link")?;
        return Ok(places::Printed { text: format!("{link}\n"), code: 0 });
    }
    let text = if name == "measure" { say::scene(question, result) + &say::link_line(result) } else { say::tool(name, result) };
    Ok(places::Printed { text, code: 0 })
}

/// The `--help` text of a tool's command: its description and its arguments, from its schema.
pub fn help(tool: &Tool) -> String {
    let mut text = tool.description.split(" Example: {").next().unwrap_or(&tool.description).trim().to_owned();
    let properties = tool.input_schema["properties"].as_object().cloned().unwrap_or_default();
    let required: Vec<&str> = tool.input_schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let words = leading(&tool.name, &Map::new());
    text += "\n\nArguments, as KEY=VALUE (the first may be written alone, in order: ";
    text += &if words.is_empty() { "none".to_owned() } else { words.join(", ") };
    text += "):";
    for (key, schema) in &properties {
        if ["project", "units", "up"].contains(&key.as_str()) {
            continue;
        }
        let what = if key == "scene" { "Instead of the project: the scene, from -s or BOMCAD_SCENE." } else { schema["description"].as_str().unwrap_or("") };
        let choices = schema["enum"].as_array().map(|e| format!(" One of: {}.", e.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))).unwrap_or_default();
        let need = if required.contains(&key.as_str()) && key != "project" { " Required." } else { "" };
        text += &format!("\n  {key}: {what}{choices}{need}");
    }
    text += "\n\nThe project is the nearest folder above here holding bomcad.toml (else here). --json prints the tool's whole reply; --link prints the link it carries.";
    text
}

/// The link that lights `parsed`'s picks: the `link` tool's `3d` view of the file the text
/// names, else the project's default scene, with each line that places geometry as a `pick`.
pub fn pick_link(client: &Client, context: &Invocation, parsed: &bomcad_pick::parse::Parsed) -> Result<String> {
    let root = places::root(context, None)?;
    let name = match &parsed.file {
        Some(file) => Path::new(file).strip_prefix(&root).map_or_else(|_| file.clone(), |p| p.to_string_lossy().into_owned()),
        None => {
            let reply = client.call(&json!({"op": "tool", "name": "project", "arguments": {"project": root}}))?;
            reply["result"]["scene"].as_str().map(str::to_owned).context("the text names no file: and the project has no default scene; add a file: line")?
        }
    };
    let picks: Vec<&str> = parsed.lines.iter().filter(|l| l.pick.locates()).map(|l| l.text.as_str()).collect();
    let mut arguments = Map::new();
    arguments.insert("project".into(), json!(root));
    arguments.insert("view".into(), json!("3d"));
    arguments.insert("name".into(), json!(name));
    if !picks.is_empty() {
        arguments.insert("pick".into(), json!(picks));
    }
    let reply = client.call(&json!({"op": "tool", "name": "link", "arguments": arguments}))?;
    if reply["ok"] != true {
        bail!("{}", places::error_text(&reply));
    }
    reply["result"]["link"].as_str().map(str::to_owned).context("the link tool answered no link")
}

/// `bomcad pick read`: the `pick` tool's reading of the text.
pub fn pick_read(client: &Client, context: &Invocation, text: &str, radius: f64) -> Result<places::Printed> {
    let mut arguments = arguments(context, "pick", &[])?;
    arguments.insert("text".into(), json!(text));
    if radius != bomcad_pick::read::DEFAULT_RADIUS {
        arguments.insert("radius".into(), json!(radius));
    }
    let reply = ask(client, context, "pick", arguments, None)?;
    printed(context, "pick", "", &reply)
}
