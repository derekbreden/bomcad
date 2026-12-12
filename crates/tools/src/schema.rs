//! Every tool as an agent sees it: name, title, description and input schema.

use bomcad_mcp::{Annotations, Tool};
use crate::viewer::{FILE_URI, PANEL_URI};
use serde_json::{Map, Value, json};

fn text(description: &str) -> Value {
    json!({ "type": "string", "minLength": 1, "description": description })
}

fn number(description: &str) -> Value {
    json!({ "type": "number", "description": description })
}

fn positive(description: &str) -> Value {
    json!({ "type": "number", "exclusiveMinimum": 0, "description": description })
}

fn count(description: &str) -> Value {
    json!({ "type": "integer", "minimum": 1, "description": description })
}

fn point(description: &str) -> Value {
    json!({ "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3, "description": description })
}

fn globs(description: &str) -> Value {
    json!({ "type": "array", "items": { "type": "string", "minLength": 1 }, "minItems": 1, "description": description })
}

fn project() -> Value {
    text("The project folder, as an absolute path: the folder holding bomcad.toml, or any folder of model files. A git worktree is a project of its own. Example: \"/path/to/pump-mount\".")
}

fn scene() -> Value {
    text("Instead of project: one model file, as an absolute path (.mesh .step .stp .glb .gltf .stl .3mf .obj). Its links are made in the nearest folder above it that holds bomcad.toml, else its own folder.")
}

fn units() -> Value {
    json!({ "enum": ["mm", "cm", "m", "in", "ft"], "description": "With scene: the unit of length for a file that states none (STL, OBJ; glTF's standard is metres). Default mm." })
}

fn up() -> Value {
    json!({ "enum": ["y", "z"], "description": "With scene: the axis that points up, for a file that states none (glTF's standard is y). Default z." })
}

fn model() -> Value {
    text("The model to read: a part (id, name or alias) or a model file (path from the project root, with or without its extension, or its bare name); see reference topic links, How a NAME is found. Default: the project's scene (scene in bomcad.toml, else the first root part's model). Example: \"PM-0003\" or \"cad/bracket.stl\".")
}

fn object(properties: Vec<(&str, Value)>, required: &[&str]) -> Value {
    let properties: Map<String, Value> = properties.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    json!({ "type": "object", "properties": properties, "required": required })
}

fn described(description: &str, mut schema: Value) -> Value {
    schema["description"] = json!(description);
    schema
}

/// The arguments that name a view: what `link` and `picture` take.
fn view_properties() -> Vec<(&'static str, Value)> {
    vec![
        ("project", project()),
        ("scene", scene()),
        ("view", json!({ "enum": ["3d", "print", "fit", "check", "change", "guide", "parts"], "description": "What the view shows. 3d: a model, live. print: a sliced file's toolpaths, layer by layer. fit: two parts where they meet, with clearance colours. check: one check and its evidence, or every check. change: a recorded change before and after, or the list. guide: a PDF guide, or the shelf. parts: the catalog." })),
        ("name", text("What the view shows. 3d and print: a part (id, name or alias), a [scenes] name, or a model file (path from the root, with or without its extension, or its bare name); print also takes a sliced file. fit: a part or model file with moving and fixed, a [[fit]] id, or two solids as \"A+B\". check: a check id. change: a change id. guide: a PDF from the root. Not used by parts. With scene it defaults to that file.")),
        ("camera", json!({ "enum": ["front", "back", "left", "right", "top", "bottom", "iso"], "description": "A named camera (+Z up, -Y front)." })),
        ("cam", point("The direction from the target to the camera, [x, y, z]. Example: [1, -1, 0.6].")),
        ("up", point("The camera's up direction, [x, y, z]. Default [0, 0, 1].")),
        ("target", point("The point looked at, [x, y, z] in mm.")),
        ("distance", positive("The camera's distance from the target, mm.")),
        ("span", positive("Orthographic half-height in mm; makes the camera orthographic.")),
        ("only", globs("Solids drawn solid; the rest faint. Globs (* and ?) over whole solid names. Example: [\"pump\", \"screw-*\"].")),
        ("hide", globs("Solids not drawn. Globs.")),
        ("xray", globs("Solids drawn as faint faces and edges. Globs; [\"*\"] is everything.")),
        ("ghost", globs("Solids drawn as faint edges alone. Globs.")),
        ("highlight", globs("Solids drawn in the selection colour. Globs.")),
        ("select", globs("Solids in the selection colour through everything. Globs.")),
        ("section", described("Cut by the plane through `at`, removing the side `normal` points to. Example: {\"at\": [0, 0, 20], \"normal\": [0, 0, 1]}.", object(
            vec![
                ("at", point("A point on the cutting plane, [x, y, z] in mm.")),
                ("normal", point("The plane's normal; the side it points to is removed.")),
            ],
            &["at", "normal"],
        ))),
        ("clip", described("Keep only geometry whose coordinate on `axis` lies between `lo` and `hi`. Example: {\"axis\": \"z\", \"lo\": 0, \"hi\": 40}.", object(
            vec![
                ("axis", json!({ "enum": ["x", "y", "z"], "description": "The axis." })),
                ("lo", number("Keep geometry above this coordinate, mm.")),
                ("hi", number("Keep geometry below this coordinate, mm; above lo.")),
            ],
            &["axis", "lo", "hi"],
        ))),
        ("edges", json!({ "type": "boolean", "description": "Feature edges on (default) or off." })),
        ("pick", json!({ "type": "array", "items": { "type": "string", "minLength": 1 }, "minItems": 1, "description": "Geometry to light and frame: pick lines, one per item, as the pick tool reads them. Example: [\"face: x=50.000 y=30.000 z=5.000\"]." })),
        ("compare", json!({ "enum": ["difference", "wipe", "flip"], "description": "3d: the model as it is now against an earlier version (was, default the version before its last change), from the same camera. difference: the current surface blue where it stands outside the earlier one, orange where inside; re-meshing alone tints nothing. wipe: the earlier version left of a divider, the current right. flip: one version at a time." })),
        ("was", text("3d: an earlier version of the model the engine keeps: \"previous\" (the version before the file last changed) or the first digits of a version's digest, as compare's reply gives it. Without compare, the view shows that version by itself.")),
        ("wipe", json!({ "type": "number", "minimum": 0, "maximum": 1, "description": "3d with compare wipe: where the divider stands across the picture, from 0 (left) to 1. Default 0.5." })),
        ("component", text("Printable component ID in the assembly named by a print view.")),
        ("solid", text("Prefer the printable component for this solid in the assembly.")),
        ("plate", count("print: which plate of a sliced file, from 1.")),
        ("layer", count("print: the layer shown, from 1.")),
        ("time", json!({ "type": "number", "minimum": 0, "description": "print: the moment shown, in seconds from the start; wins over layer." })),
        ("color", json!({ "enum": ["type", "height", "speed", "filament"], "description": "print: what the toolpath colours mean. Default type." })),
        ("moving", text("First solid in the model named by a fit view. Pair with fixed.")),
        ("fixed", text("Second solid in the same model. Use the solid names displayed in Fit.")),
        ("pose", json!({ "enum": ["seated", "apart"], "description": "fit: the parts as assembled (default), or drawn apart along the fit's pull." })),
        ("map", json!({ "type": "boolean", "description": "fit: clearance colours on the meeting surfaces, on (default) or off." })),
        ("page", count("guide: the page shown, from 1.")),
    ]
}

/// Every CLI-visible tool, in the order an agent should meet them.
pub(crate) fn tools() -> Vec<Tool> {
    let reads = Annotations::reads();
    let mut picture = view_properties();
    picture.push(("width", json!({ "type": "integer", "minimum": 64, "maximum": 2048, "description": "The picture's width in pixels. Default 1200." })));
    picture.push(("height", json!({ "type": "integer", "minimum": 64, "maximum": 2048, "description": "The picture's height in pixels. Default 900." })));
    picture.push(("units", units()));
    vec![
        Tool::new(
            "project",
            "What a project folder holds: its name and id, the places the app shows (parts, checks, changes, guides), \
             how many parts of each kind, fits, rules, changes, guides and files, its default scene, and every problem \
             in bomcad.toml, parts.json and the other files with the file and line, and where the checks stand as the \
             engine already knows them (`checks`: how many pass, fail, are unmeasured and are not measured yet, and the \
             ids that fail; the checks tool measures them). Call it first for a folder. Returns the link to the \
             project's parts. Example: {\"project\": \"/path/to/pump-mount\"}.",
            object(vec![("project", project())], &["project"]),
        )
        .title("Open a project")
        .annotations(reads),
        Tool::new(
            "parts",
            "Find parts: the project's parts in the sections of the app's sidebar (the roots first, then by kind with a \
             catalog, or by folder without one). `query` keeps the parts whose id, name, description, alias, maker \
             number or model file holds it, ignoring case. Each part has its `name` (what other tools and links take), \
             title, kind, the views it has, and the link to it. Example: {\"project\": \"/path/to/pump-mount\", \"query\": \"screw\"}.",
            object(vec![("project", project()), ("query", text("Keep the parts that hold this text, ignoring case. Example: \"bracket\"."))], &["project"]),
        )
        .title("Find parts")
        .annotations(reads),
        Tool::new(
            "part",
            "Describe one part: its identity, its model (file, size in mm, solids, triangles), what it contains and is \
             used in, its print, fits and documents, and any keys the catalog adds. Returns the link to each view it \
             has. Example: {\"project\": \"/path/to/pump-mount\", \"name\": \"PM-0003\"}.",
            object(
                vec![("project", project()), ("name", text("A part (id, name or alias) or a file (path from the project root, with or without its model extension, or its bare name). Example: \"PM-0003\", \"Bracket\" or \"cad/bracket\"."))],
                &["project", "name"],
            ),
        )
        .title("Describe a part")
        .annotations(reads),
        Tool::new(
            "bom",
            "The bill of materials: every part an assembly takes, rolled up through its sub-assemblies, with the \
             quantity, id, name, kind and maker number, grouped as to make, to buy and tools (with every tool of the \
             catalog); a part used in several sub-assemblies is one line with its total and where it is used. `name` \
             is the assembly (default: the project's products); `quantity` multiplies for that many units; `tree: true` \
             keeps the nesting instead. Example: {\"project\": \"/path/to/pump-mount\", \"quantity\": 10}.",
            object(
                vec![
                    ("project", project()),
                    ("name", text("The assembly: a part id, name or alias. Default: the project's products. Example: \"PM-0001\".")),
                    ("quantity", count("How many of the assembly to build. Default 1.")),
                    ("plan", json!({ "type": "boolean", "description": "Open Materials for one assembly. Include quantities, project ledger costs, labor and stock when available. Defaults to the cost root. Overrides tree." })),
                    ("tree", json!({ "type": "boolean", "description": "Keep the nesting of sub-assemblies instead of rolling them up. Default false." })),
                ],
                &["project"],
            ),
        )
        .title("Bill of materials")
        .annotations(reads),
        Tool::new(
            "link",
            "Make the link to a view, to hand to the person: they open it in the bomcad app when they choose, as often \
             as they like, and it shows the files as they are then. A link never opens anything by itself, and this \
             tool changes nothing on screen. 3d, print and fit need a name. A name is optional for check, change, guide and parts. \
             Use parts with a name for a catalog record. The other arguments set the camera and how each solid is drawn, as in the app. \
             Example: {\"project\": \"/path/to/pump-mount\", \"view\": \"3d\", \"name\": \"PM-0001\", \"camera\": \"iso\", \"highlight\": [\"bracket\"]}.",
            object(view_properties(), &["view"]),
        )
        .title("Link to a view")
        .annotations(reads),
        Tool::new(
            "picture",
            "See a 3d, print or fit view yourself: the PNG the app draws for it, from the same camera and with the same \
             look, with the view's link in the caption. Takes link's arguments, and width and height in pixels. Hand \
             the person the link, not a description of the picture. Example: {\"project\": \"/path/to/pump-mount\", \
             \"view\": \"3d\", \"name\": \"PM-0001\", \"camera\": \"top\", \"xray\": [\"cover\"]}.",
            object(picture, &["view"]),
        )
        .title("Picture of a view")
        .annotations(reads),
        Tool::new(
            "measure",
            "Measure a model, in mm and mm³ in the world frame (+Z up). `question`: \
             info (the file: format, digest, units, solids, triangles, bounds); \
             where (solids matching `pattern`: bounds, size, colour, faces; no pattern lists every solid); \
             around (solids whose clearance to `solid` is at most `within` mm, default 25, nearest first); \
             features (named construction features matching `pattern`); \
             gap (shortest surface distance and solid clearance between `a` and `b`, with the closest points); \
             overlap (the volume `a` and `b` share, in mm³); \
             move (try moving `solid` by `by` without changing anything: what it would cut into, optionally only `against`); \
             section (cut `solid` with the plane normal·p = offset: the segments); \
             ray (the first surface hit from `origin` along `direction`, optionally only on `solid`, within `max_distance`). \
             A solid is named by its name ignoring case (an exact name beats a partial one), by #index (#3 is the fourth), \
             or as body::feature. The model is `model`, else the project's default scene; pass `scene` for one file. \
             Returns the link to a view of what was measured. Example: {\"project\": \"/path/to/pump-mount\", \"question\": \"gap\", \"a\": \"pump\", \"b\": \"cover\"}.",
            object(
                vec![
                    ("project", project()),
                    ("scene", scene()),
                    ("model", model()),
                    ("units", units()),
                    ("up", up()),
                    ("question", json!({ "enum": ["info", "where", "around", "features", "gap", "overlap", "move", "section", "ray"], "description": "What to measure; the tool's description says what each takes." })),
                    ("pattern", json!({ "type": "string", "description": "where and features: part of a name, an exact name, #index, or body::feature. Empty or left out lists all." })),
                    ("solid", text("around, move and section: the solid measured. ray: test only this solid. Example: \"pump\" or \"#2\".")),
                    ("a", text("gap and overlap: the first solid. Example: \"pump\".")),
                    ("b", text("gap and overlap: the second solid. Example: \"cover\".")),
                    ("within", json!({ "type": "number", "minimum": 0, "description": "around: the farthest clearance listed, mm. Default 25." })),
                    ("by", point("move: the translation [x, y, z] in mm. Example: [20, 0, 0].")),
                    ("against", text("move: test only against this solid.")),
                    ("min_volume", json!({ "type": "number", "minimum": 0, "description": "move: the smallest intersection reported, mm³. Default 0.000001." })),
                    ("normal", point("section: the plane's normal [x, y, z]. Example: [0, 0, 1].")),
                    ("offset", number("section: the plane's offset along the normal, mm (normal·p = offset). Example: 20.")),
                    ("origin", point("ray: where the ray starts, [x, y, z] in mm.")),
                    ("direction", point("ray: the ray's direction [x, y, z]; need not be unit length.")),
                    ("max_distance", positive("ray: the farthest hit, mm.")),
                ],
                &["question"],
            ),
        )
        .title("Measure a model")
        .annotations(reads),
        Tool::new(
            "compare",
            "What changed in a model since an earlier version: the engine keeps each model file's last few versions as it \
             reads them, so after you change a file this says what changed since the version the app last read. Solids \
             are matched by name: which changed shape, were added or were removed, and which were only re-meshed \
             (their surfaces apart by no more than their facets explain); shape_changed says whether the shape changed \
             at all. Also the volume added and removed in mm³, stated only as finely as the meshes allow (closed \
             solids), the farthest a surface moved beyond what tessellation explains in mm, and the size before and \
             after, in numbers and in words. Returns the link to the compare view for the person; picture: true \
             returns that view drawn as the app draws it instead (difference by default: blue where the surface now \
             stands outside the earlier one, orange where inside). Example: {\"project\": \"/path/to/pump-mount\", \"name\": \"PM-0003\"}.",
            object(
                vec![
                    ("project", project()),
                    ("name", text("The part or model file that changed: a part (id, name or alias) or a model file (path from the project root, with or without its extension, or its bare name). Example: \"PM-0003\" or \"cad/bracket.stl\".")),
                    ("was", text("The version to compare with: \"previous\" (default), or the first digits of a version's digest.")),
                    ("mode", json!({ "enum": ["difference", "wipe", "flip"], "description": "How the link's view shows the two versions. Default difference." })),
                    ("picture", json!({ "type": "boolean", "description": "Return the compare view as a PNG with the summary and link in its caption, instead of the summary as JSON." })),
                ],
                &["project", "name"],
            ),
        )
        .title("What changed in a model")
        .annotations(reads),
        Tool::new(
            "fit",
            "Measure clearance, overlap volume and travel from the current geometry. Use `fit` for a declared fit, \
             or `a` and `b` for a pair in the default scene. To measure the two solids seen in the app, pass `model` \
             with their names in `a` and `b`. An explicit model reports geometric clearance without a target tolerance. \
             The result links back to the same pair. Example: {\"project\": \"/path/to/pump-mount\", \"model\": \"PM-0001\", \"a\": \"pump\", \"b\": \"cover\"}.",
            object(
                vec![
                    ("project", project()),
                    ("fit", text("A [[fit]] id from bomcad.toml. Example: \"pump-on-bracket\".")),
                    ("model", text("Optional assembly part ID or model file. Use with a and b to choose solids within this assembly.")),
                    ("a", text("The moving solid's name. In the default scene this may also be a part ID, alias or solid glob.")),
                    ("b", text("The fixed solid's name. In the default scene this may also be a part ID, alias or solid glob.")),
                ],
                &["project"],
            ),
        )
        .title("How two parts meet")
        .annotations(reads),
        Tool::new(
            "print",
            "A sliced print's summary, read from the file: plates, layers, time in seconds, filament (grams, metres, \
             material), time by feature, nozzle, printer, slicer, and whether the slice is of the part's model as it is now: \
             `stale` (true, false, or null when that could not be told) and `slice.said`, the evidence (the model the \
             sliced file carries against the model now; file times only when nothing else decides). A recording is preview only and has no filament weight. Returns the link to the print view. Example: {\"project\": \"/path/to/pump-mount\", \"name\": \"PM-0003\"}.",
            object(
                vec![
                    ("project", project()),
                    ("name", text("A part that has a print, or a sliced file from the root (.gcode, .gcode.3mf). Example: \"PM-0003\".")),
                    ("component", text("A printable component ID within the named assembly.")),
                    ("solid", text("Prefer the component for this solid if component is omitted.")),
                    ("plate", count("Which plate of the file, from 1. Default: the part's.")),
                ],
                &["project", "name"],
            ),
        )
        .title("Summarise a print")
        .annotations(reads),
        Tool::new(
            "checks",
            "The project's checks: each rule of bomcad.rules.toml, each [[fit]], the catalog holding together, each \
             print against its model, and the solids an assembly's bom accounts for. Each is pass, fail, measuring or \
             unmeasured (never counted as a pass), with what was measured and what was meant, the evidence when it did \
             not pass, and its link. bomcad measures every check in the background after a project opens and whenever \
             its files change; this answers at once with those states. `measure: true` measures now and waits, for the \
             checks still measuring. Example: {\"project\": \"/path/to/pump-mount\"}.",
            object(
                vec![
                    ("project", project()),
                    ("id", text("Only this check. Example: \"fit:pump-on-bracket\" or \"rule:pump-clears-the-cover-by-1-mm\".")),
                    ("measure", json!({ "type": "boolean", "description": "Measure now and wait (default false: the states measured in the background, at once, some perhaps still measuring)." })),
                ],
                &["project"],
            ),
        )
        .title("Run the checks")
        .annotations(reads),
        Tool::new(
            "pick",
            "Read a pick the person pasted: the text the app copies when they click geometry, such as \
             `file: cad/pump-mount.mesh`, `solid: pump`, `face: plane · n x=0.000 y=0.000 z=1.000 · thru x=… y=… z=…`, \
             `edge: … → … · len 17.000 · straight · dir …`, `click: x=… y=… z=…`, `view: az=-70 el=25`. For each pick: \
             the solid and CAD face it lies on and how far, what the mesh measures there (a plane's normal and \
             flatness, an edge's length, a circle's diameter, a cylinder's radius), and what made the face when the \
             file records it. The model is `model`, else `scene`, else the text's file: line, else the default scene. \
             Returns the link that lights the picks. Example: {\"project\": \"/path/to/pump-mount\", \"text\": \"face: x=50.000 y=30.000 z=5.000\"}.",
            object(
                vec![
                    ("project", project()),
                    ("scene", scene()),
                    ("model", model()),
                    ("units", units()),
                    ("up", up()),
                    ("text", text("The pick text as pasted, every line.")),
                    ("radius", positive("How far from a surface a point may lie and still be on it, mm. Default 1.")),
                ],
                &["text"],
            ),
        )
        .title("Read a pick")
        .annotations(reads),
        Tool::new(
            "reference",
            "The full text of a format, to read or write a project's files: project (bomcad.toml, parts.json, \
             prints.json, fits, checks, changes, guides), rules (bomcad.rules.toml), links (every view and option), \
             picks (the pick grammar) or requests (every request the engine answers, for `bomcad request`). \
             Example: {\"topic\": \"project\"}.",
            object(vec![("topic", json!({ "enum": ["project", "rules", "links", "picks", "requests"], "description": "Which format." }))], &["topic"]),
        )
        .title("Format reference")
        .annotations(reads),
    ]
}

/// Interactive 3D MCP App tools offered over MCP alongside [`tools`].
pub(crate) fn app_tools() -> Vec<Tool> {
    let reads = Annotations::reads();
    vec![
        Tool::new(
            "view_3d",
            "Show a 3D model interactively in the host's side panel (with orbit, x-ray, face/edge pick mode, and an \
             Open in Bomcad handoff). Calling it again updates the open panel in place. Leave all arguments empty to \
             open the panel ready for a model or dropped file. Example: {\"project\": \"/path/to/pump-mount\", \"model\": \"PM-0001\"}.",
            object(
                vec![
                    ("project", project()),
                    ("scene", scene()),
                    ("model", model()),
                    ("units", units()),
                    ("up", up()),
                    ("find", text("A body name, body::feature, or pick text to light and frame. Example: \"pump\".")),
                    ("view", text("Camera direction as \"az,el\" in degrees, azimuth from +X toward +Y and elevation up from level. Example: \"-45,35\".")),
                    ("highlight", globs("Solids drawn in the selection colour.")),
                    ("xray", globs("Solids drawn as faint faces and edges.")),
                    ("only", globs("Solids drawn solid while the rest turn to x-ray.")),
                ],
                &[],
            ),
        )
        .title("View in 3D")
        .annotations(reads)
        .meta(json!({
            "ui": { "resourceUri": PANEL_URI },
            "com.google.antigravity/ui": {
                "entrypoints": [
                    { "type": "aux_pane", "title": "Bomcad 3D" }
                ]
            },
            "openai/ui": {
                "entrypoints": [
                    { "type": "thread" }
                ]
            }
        })),
        Tool::new(
            "open_model_file",
            "Custom 3D file viewer invoked by the host when the person opens a .mesh, .glb, or .stl file. \
             Example: {\"file\": {\"name\": \"bracket.stl\", \"resourceUri\": \"host-resource://bracket\"}}.",
            object(
                vec![(
                    "file",
                    json!({
                        "type": "object",
                        "description": "The file opened by the host: its display name and opaque resourceUri.",
                        "properties": {
                            "name": text("The opened file's name including extension."),
                            "resourceUri": text("Host-provided opaque URI read via resources/read.")
                        },
                        "required": ["name", "resourceUri"],
                        "additionalProperties": true
                    }),
                )],
                &["file"],
            ),
        )
        .title("Bomcad 3D File Viewer")
        .annotations(reads)
        .meta(json!({
            "ui": { "resourceUri": FILE_URI, "visibility": ["app"] },
            "com.google.antigravity/ui": {
                "entrypoints": [
                    {
                        "type": "file",
                        "title": "Bomcad 3D",
                        "extensions": [".mesh", ".glb", ".stl"]
                    }
                ]
            },
            "openai/ui": {
                "entrypoints": [
                    {
                        "type": "file",
                        "extensions": [".mesh", ".glb", ".stl"]
                    }
                ]
            }
        })),
        Tool::new(
            "viewer_bytes",
            "App-only helper called by the Bomcad 3D viewer iframe to fetch geometry bytes for a project model or scene \
             file without storing megabytes on the conversation trajectory. Example: {\"project\": \"/path/to/pump-mount\", \"model\": \"PM-0001\"}.",
            object(
                vec![
                    ("project", project()),
                    ("scene", scene()),
                    ("model", model()),
                    ("units", units()),
                    ("up", up()),
                ],
                &[],
            ),
        )
        .title("Load 3D viewer geometry")
        .annotations(reads)
        .meta(json!({
            "ui": { "visibility": ["app"] }
        })),
    ]
}
