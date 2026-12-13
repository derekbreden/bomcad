//! What the engine side supplies: tools, their schemas, and what a call returns.

use serde_json::{Map, Value, json};

/// The tools a server offers, and the text that tells an agent how to use them.
///
/// The server checks every call's arguments against the tool's input schema before
/// [`ToolSet::call`] sees them, so `call` receives only arguments of the declared types and
/// only keys the schema names. An object schema refuses keys it does not name unless it sets
/// `additionalProperties` to `true` or to a schema.
pub trait ToolSet: Send + Sync + 'static {
    /// Returned to the agent when it connects (`instructions` of `initialize` and
    /// `server/discover`): what the server is for and how to use its answers.
    fn instructions(&self) -> String;

    /// Every tool, in the order an agent should see them. Read once, when the server is made.
    fn tools(&self) -> Vec<Tool>;

    /// Runs the tool `name` with arguments that already match its input schema.
    fn call(&self, name: &str, arguments: &Map<String, Value>) -> ToolResult;

    /// Resources advertised by `resources/list`. Empty by default.
    fn resources(&self) -> Vec<Resource> {
        Vec::new()
    }

    /// Reads one resource by URI, or `None` when no resource has that URI.
    fn read_resource(&self, _uri: &str) -> Option<ResourceContent> {
        None
    }
}

/// One resource advertised in `resources/list`.
#[derive(Clone, Debug, PartialEq)]
pub struct Resource {
    pub uri: String,
    pub name: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub mime_type: String,
    pub meta: Option<Value>,
}

impl Resource {
    pub fn new(uri: impl Into<String>, name: impl Into<String>, mime_type: impl Into<String>) -> Resource {
        Resource {
            uri: uri.into(),
            name: name.into(),
            title: None,
            description: None,
            mime_type: mime_type.into(),
            meta: None,
        }
    }

    pub fn title(mut self, title: impl Into<String>) -> Resource {
        self.title = Some(title.into());
        self
    }

    pub fn description(mut self, description: impl Into<String>) -> Resource {
        self.description = Some(description.into());
        self
    }

    pub fn meta(mut self, meta: Value) -> Resource {
        self.meta = Some(meta);
        self
    }
}

/// One resource's contents, as `resources/read` returns them.
#[derive(Clone, Debug, PartialEq)]
pub enum ResourceContent {
    Text { text: String, mime_type: String, meta: Option<Value> },
    Blob { data: Vec<u8>, mime_type: String, meta: Option<Value> },
}

/// One tool as an agent sees it in `tools/list`.
#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    /// `A-Z a-z 0-9 _ - .`, 1 to 128 characters, unique within the set.
    pub name: String,
    /// A short name for people.
    pub title: Option<String>,
    pub description: String,
    /// A JSON Schema (2020-12) object schema for the arguments.
    pub input_schema: Value,
    /// A JSON Schema for [`ToolResult::Json`] values; an object schema.
    pub output_schema: Option<Value>,
    pub annotations: Annotations,
    /// Optional `_meta` object included in `tools/list` (for example, MCP Apps metadata).
    pub meta: Option<Value>,
}

impl Tool {
    /// A tool with no title, no output schema and no annotations.
    pub fn new(name: &str, description: &str, input_schema: Value) -> Tool {
        Tool {
            name: name.to_owned(),
            title: None,
            description: description.to_owned(),
            input_schema,
            output_schema: None,
            annotations: Annotations::default(),
            meta: None,
        }
    }

    pub fn title(mut self, title: &str) -> Tool {
        self.title = Some(title.to_owned());
        self
    }

    pub fn output_schema(mut self, schema: Value) -> Tool {
        self.output_schema = Some(schema);
        self
    }

    pub fn annotations(mut self, annotations: Annotations) -> Tool {
        self.annotations = annotations;
        self
    }

    pub fn meta(mut self, meta: Value) -> Tool {
        self.meta = Some(meta);
        self
    }
}

/// Hints about what a tool does. Unset hints are left out of `tools/list`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Annotations {
    /// The tool changes nothing.
    pub read_only: Option<bool>,
    /// A change it makes may destroy something (meaningful when not read-only).
    pub destructive: Option<bool>,
    /// Calling it twice with the same arguments does no more than calling it once.
    pub idempotent: Option<bool>,
    /// It reaches things outside this Mac's project files.
    pub open_world: Option<bool>,
}

impl Annotations {
    /// A tool that only reads the project or workspace on this Mac.
    pub fn reads() -> Annotations {
        Annotations { read_only: Some(true), destructive: Some(false), idempotent: Some(true), open_world: Some(false) }
    }

    /// A tool that deterministically validates and stages a proposal for human review without
    /// directly mutating posted ledgers, inventory, or CAD files.
    pub fn stages() -> Annotations {
        Annotations { read_only: Some(false), destructive: Some(false), idempotent: Some(true), open_world: Some(false) }
    }

    pub(crate) fn to_json(self) -> Option<Value> {
        let mut out = Map::new();
        for (key, value) in [
            ("readOnlyHint", self.read_only),
            ("destructiveHint", self.destructive),
            ("idempotentHint", self.idempotent),
            ("openWorldHint", self.open_world),
        ] {
            if let Some(value) = value {
                out.insert(key.to_owned(), json!(value));
            }
        }
        (!out.is_empty()).then_some(Value::Object(out))
    }
}

/// What one tool call returns.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolResult {
    /// Text for the agent.
    Text(String),
    /// A JSON value: sent as structured content and, for clients that read only text, as its
    /// serialised text.
    Json(Value),
    /// A picture with a caption. Sent as the image and the caption only, never with structured
    /// content, because some clients drop images from a result that has structured content.
    Image { data: Vec<u8>, mime_type: String, caption: String },
    /// The call did not do what was asked. `message` says what happened; `next` says what to do.
    Error { message: String, next: Option<String> },
}

impl ToolResult {
    pub fn error(message: impl Into<String>, next: impl Into<String>) -> ToolResult {
        ToolResult::Error { message: message.into(), next: Some(next.into()) }
    }

    pub fn png(data: Vec<u8>, caption: impl Into<String>) -> ToolResult {
        ToolResult::Image { data, mime_type: "image/png".to_owned(), caption: caption.into() }
    }

    pub fn is_error(&self) -> bool {
        matches!(self, ToolResult::Error { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotations_serialize_read_and_stage_hints() {
        assert_eq!(
            Annotations::reads().to_json(),
            Some(json!({
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }))
        );
        assert_eq!(
            Annotations::stages().to_json(),
            Some(json!({
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }))
        );
    }
}
