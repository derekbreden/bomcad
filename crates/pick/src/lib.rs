//! The pick grammar: text a person copies from a 3D view and an agent reads as exact geometry.
//!
//! [`GRAMMAR.md`](../GRAMMAR.md) states the grammar. [`compose`] writes typed picks as text,
//! [`parse`] reads text back, and [`read`] locates each pick on a [`bomcad_scene::Scene`].
//!
//! The cases in `fixtures/picks.json` hold every writer of picks (this crate and the web viewer's
//! `pick-text.js`) to one form: each writes a case's `text` from its `request` byte for byte, and
//! reads each `text` back. `fixtures/refused.json` lists texts a reader refuses, with the line it
//! names. Numbers round as JavaScript's `Number.prototype.toFixed(3)` rounds them.
pub mod format;
pub mod math;
pub mod parse;
pub mod read;

pub use format::{Compose, Pick, Source, Via, compose};
pub use parse::{parse, parse_lines};
pub use read::{Options, Report, read};

/// The cases every implementation of the grammar must write and read byte for byte.
pub const FIXTURE: &str = include_str!("../fixtures/picks.json");

pub mod cli {
    use crate::read::{self, DEFAULT_RADIUS};
    use anyhow::{Context, Result};
    use serde_json::Value;
    use std::io::Read;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    /// `bomcad pick ...`
    #[derive(clap::Args, Debug, Clone)]
    pub struct PickArgs {
        #[command(subcommand)]
        pub command: PickCommand,
    }

    #[derive(clap::Subcommand, Debug, Clone)]
    pub enum PickCommand {
        /// Write typed picks (JSON: {"file"?, "picks": [...]}) as pick text.
        Compose {
            /// The request file, or `-` for standard input.
            #[arg(default_value = "-")]
            request: PathBuf,
            /// Print the link to a 3d view that lights the picks instead of the text.
            #[arg(long)]
            link: bool,
        },
        /// The link to a 3d view of the file the text names (else the default scene) that
        /// lights the picks: the link `bomcad link 3d FILE pick=…` writes.
        Link {
            /// The pick text as pasted (quoted), or a file holding it; standard input when left out.
            #[arg(default_value = "-")]
            text: PathBuf,
        },
        /// Locate each pick on the scene: the solid and face it lies on, what made that face,
        /// and the values the mesh gives for it.
        Read {
            /// The pick text as pasted (quoted), or a file holding it; standard input when left out.
            #[arg(default_value = "-")]
            text: PathBuf,
            /// How far from a surface, in millimetres, a point may lie and still be on it.
            #[arg(long, default_value_t = DEFAULT_RADIUS)]
            radius: f64,
            /// Also read the picks against this printed STL.
            #[arg(long)]
            printed: Option<PathBuf>,
            /// Reply with the full reading as JSON.
            #[arg(long)]
            json: bool,
        },
        /// Print one pick of every kind.
        Demo,
    }

    /// The pick text an argument gives: the text itself when it reads as picks (several lines,
    /// or a line of the grammar), else the file it names, and standard input for `-`.
    pub fn input(argument: &Path) -> Result<String> {
        if argument.as_os_str() == "-" {
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text).context("reading standard input")?;
            return Ok(text);
        }
        let given = argument.to_string_lossy();
        if given.contains('\n') || crate::parse_lines(&given).is_ok() {
            return Ok(given.into_owned());
        }
        if argument.is_file() {
            return std::fs::read_to_string(argument).with_context(|| format!("reading {}", argument.display()));
        }
        anyhow::bail!("{given:?} is neither pick text nor a file; pass the pasted text in quotes, a file holding it, or the text on standard input")
    }

    /// The demo text: the fixture's case that holds every kind.
    pub fn demo() -> Result<String> {
        let cases: Vec<Value> = serde_json::from_str(crate::FIXTURE)?;
        let request = cases.first().context("the fixture holds no cases")?["request"].clone();
        crate::compose(&serde_json::from_value(request)?)
    }

    /// Runs one pick command. A string reply is text to print as it stands; `read --json`
    /// replies with the reading as a JSON object.
    ///
    /// `scene` is required by `read` and unused by the others. `link` writes the link that
    /// lights checked pick text.
    pub fn run(scene: Option<&Arc<bomcad_scene::Scene>>, args: &PickArgs, link: &dyn Fn(&crate::parse::Parsed) -> Result<String>) -> Result<Value> {
        Ok(match &args.command {
            PickCommand::Compose { request, link: linked } => {
                let source = input(request)?;
                let request: crate::Compose = serde_json::from_str(&source)
                    .with_context(|| format!("{}: not a pick request", request.display()))?;
                let text = crate::compose(&request)?;
                if *linked { Value::String(link(&crate::parse_lines(&text)?)?) } else { Value::String(text) }
            }
            PickCommand::Link { text } => Value::String(link(&crate::parse_lines(&input(text)?)?)?),
            PickCommand::Read { text, radius, printed, json } => {
                let scene = scene.context("pick read needs a scene to read against")?;
                let text = input(text)?;
                let printed_scene = match printed {
                    Some(path) => Some((
                        path.display().to_string(),
                        bomcad_io::load(path, &bomcad_io::LoadOptions::default())
                            .with_context(|| format!("reading the printed file {}", path.display()))?,
                    )),
                    None => None,
                };
                let report = read::read(
                    scene,
                    printed_scene.as_ref().map(|(name, s)| (name.as_str(), s)),
                    &text,
                    &read::Options { radius: *radius },
                )?;
                if *json { serde_json::to_value(&report)? } else { Value::String(read::print(&report)) }
            }
            PickCommand::Demo => Value::String(demo()?),
        })
    }
}
