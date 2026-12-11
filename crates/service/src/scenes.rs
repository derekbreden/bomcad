//! The scene questions: `where`, `around`, `features`, `gap`, `overlap`, `move`, `section`,
//! `ray`, `info`, `render`, `list` and `check`, answered from the scene store.
use crate::{rules, store};
use anyhow::{Context, Result, anyhow};
use bomcad_query::Query;
use bomcad_scene::Scene;
use serde_json::{Value, json};
use std::{sync::Arc, time::Instant};

/// Every op answered here.
pub const OPS: [&str; 12] = ["where", "around", "features", "gap", "overlap", "move", "section", "ray", "info", "render", "list", "check"];

/// What a scene request reads besides its question.
const SCENE_FIELDS: [&str; 3] = ["scene", "units", "up"];

/// The scene store and the renderer, shared by every caller.
pub struct Scenes {
    pub store: store::Store,
    renderer: Option<bomcad_render::Renderer>,
}

impl Scenes {
    pub fn new(cache_mb: u64) -> Result<Scenes> {
        Ok(Scenes { store: store::Store::new(cache_mb)?, renderer: None })
    }

    pub fn render_status(&self) -> Value {
        match &self.renderer {
            Some(renderer) => renderer.status(),
            None => json!({"warm": false}),
        }
    }

    /// Answers one scene question whose `scene` is an absolute path.
    pub fn answer(&mut self, request: &Value) -> Result<Value> {
        let op = request["op"].as_str().context("a request needs an op")?;
        let started = Instant::now();
        let (path, options) = store::scene_of(request)?;
        let (prepared, key, resident) = self.store.load(&path, &options, store::need(request))?;
        let load_ms = started.elapsed().as_secs_f64() * 1000.0;
        let mut result = match op {
            "info" => store::info(prepared.scene()),
            "check" => {
                let rules: Vec<bomcad_project::rules::Rule> = serde_json::from_value(request["rules"].clone()).context("check rules")?;
                rules::evaluate(&prepared, &rules)
            }
            "render" | "list" => self.render(op, prepared.scene(), request)?,
            _ => {
                let mut fields = request.as_object().cloned().context("a request is a JSON object")?;
                for key in SCENE_FIELDS {
                    fields.remove(key);
                }
                let query: Query = serde_json::from_value(Value::Object(fields)).map_err(|e| anyhow!("{op}: {e}"))?;
                bomcad_query::answer(&prepared, &query)?
            }
        };
        self.store.evict(Some(&key));
        if let Some(object) = result.as_object_mut() {
            object.insert("scene".into(), json!(path));
            object.insert("load_ms".into(), json!(load_ms));
            object.insert("resident".into(), json!(resident));
        }
        Ok(result)
    }

    fn render(&mut self, op: &str, scene: &Arc<Scene>, request: &Value) -> Result<Value> {
        let job: bomcad_render::job::Job = serde_json::from_value(request["job"].clone()).context("render job")?;
        self.draw(op == "list", scene, &job)
    }

    /// Draws one job, or lists the bodies it would draw.
    pub fn draw(&mut self, list: bool, scene: &Arc<Scene>, job: &bomcad_render::job::Job) -> Result<Value> {
        let renderer = self.renderer.get_or_insert_with(bomcad_render::Renderer::new);
        if list { renderer.list(scene, job) } else { renderer.render(scene, job) }
    }
}
