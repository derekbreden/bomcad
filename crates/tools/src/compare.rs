//! What changed in a model since its version before: the comparison's summary, the link to the
//! compare view, and a picture of it.

use crate::place::{Place, text};
use crate::{Out, Tools, picture};
use bomcad_mcp::ToolResult;
use serde_json::{Map, Value, json};

pub(crate) fn tool(tools: &Tools, arguments: &Map<String, Value>) -> Out<ToolResult> {
    let opened = tools.open(text(arguments, "project").unwrap_or_default())?;
    let Some(name) = text(arguments, "name") else {
        return Err(ToolResult::error("compare needs name: the part or model file to compare", "Pass name, a part id or a file from the root."));
    };
    let mut request = json!({ "op": "compare.summary", "project": opened.handle, "name": name });
    if let Some(was) = text(arguments, "was") {
        request["was"] = json!(was);
    }
    let mut reply = tools.ask(request)?;
    let mut view = reply["view"].take();
    view["compare"] = json!(text(arguments, "mode").unwrap_or("difference"));
    if let Some(object) = reply.as_object_mut() {
        object.remove("view");
    }
    let handle = opened.handle.clone();
    let place = Place::Project(opened);
    let link = place.link(&view)?;
    if arguments.get("picture") == Some(&json!(true)) {
        let spec = tools
            .service
            .resolve_stage(&handle, &view)
            .map_err(|e| ToolResult::error(format!("{e:#}"), format!("Hand the person the link instead: {link}")))?;
        let png = picture::draw(&tools.stage, &tools.service, spec, picture::WIDTH, picture::HEIGHT)
            .map_err(|why| ToolResult::error(format!("the comparison could not be drawn: {why}"), format!("Hand the person the link instead: {link}")))?;
        let words = reply["summary"]["words"].as_str().unwrap_or_default();
        let caption = format!("{name}: {words}\n{link}\nThe compare view as the app draws it. Hand the person the link to open it live.");
        return Ok(ToolResult::png(png, caption));
    }
    reply["link"] = json!(link);
    Ok(ToolResult::Json(place.relative(reply)))
}
