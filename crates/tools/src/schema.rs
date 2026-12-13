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
             keeps the nesting instead. With `plan: true` it answers what a build costs, what stock covers and what to buy: \
             line costs, labor, stock and shortages, the order to place and how many builds the stock on hand makes. \
             Example: {\"project\": \"/path/to/pump-mount\", \"quantity\": 10}.",
            object(
                vec![
                    ("project", project()),
                    ("name", text("The assembly: a part id, name or alias. Default: the project's products. Example: \"PM-0001\".")),
                    ("quantity", count("How many of the assembly to build. Default 1.")),
                    ("plan", json!({ "type": "boolean", "description": "true or false (default false). true answers the build plan of one assembly: costs, labor, stock, shortages, what to buy and how many builds the stock covers. `name` picks the assembly; without it, the project's first product. Overrides tree." })),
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
             gap (shortest surface distance and solid clearance between `a` and `b`, with the closest points, or where they touch); \
             overlap (the volume `a` and `b` share, in mm³); \
             gap and overlap take globs (`*`, `?`) as rules files do: overlap with a: \"*\", b: \"*\" lists every pair that cuts in, worst first; gap the least clearance among the pairs and which; \
             move (try moving `solid` by `by` without changing anything: what it would cut into, optionally only `against`); \
             section (cut `solid` with the plane normal·p = offset: the segments); \
             ray (the first surface hit from `origin` along `direction`, with its outward normal and whether the ray starts inside and leaves there, optionally only on `solid`, within `max_distance`). \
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
                    ("a", text("gap and overlap: the first solid, or a glob of solids. Example: \"pump\" or \"*\".")),
                    ("b", text("gap and overlap: the second solid, or a glob of solids. Example: \"cover\" or \"screw_*\".")),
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
             prints.json, fits, checks, changes, guides), costs (prices, labor and stock: the [costs] of bomcad.toml, \
             unit, buy and labor_minutes in parts.json, and stock.json, each with a whole example), rules \
             (bomcad.rules.toml), links (every view and option), \
             picks (the pick grammar) or requests (every request the engine answers, for `bomcad request`). \
             Example: {\"topic\": \"project\"}.",
            object(vec![("topic", json!({ "enum": ["project", "costs", "rules", "links", "picks", "requests"], "description": "Which format." }))], &["topic"]),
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

/// Horizon 4 & v2 Unified ERP Agent Operator tools offered over MCP alongside [`tools`] and [`app_tools`].
pub(crate) fn erp_tools() -> Vec<Tool> {
    let reads = Annotations::reads();
    let tenant_dir = || {
        text("Absolute path to a v2 Bomcad tenant directory containing workspace.sqlite. Pass either tenant_dir or workspace. Example: \"/path/to/tenants/acme\".")
    };
    let workspace = || {
        text("Absolute path to a v2 tenant directory (workspace.sqlite) or legacy BOMCAD Enterprise Workspace directory (server.sqlite / state/erp_state.json). Example: \"/path/to/volttrack-workspace\".")
    };
    let company = || {
        text("Optional company code (e.g. \"US01\") when querying a v2 TenantDb.")
    };
    vec![
        Tool::new(
            "erp_overview",
            "Executive KPIs replayed LIVE from a v2 TenantDb (`workspace.sqlite`: MasterStore, BooksWorkspace, StockLedger, \
             RemnantLedger, live MRP II MD07, QualityEngine, ProposalBus, and HANA Sandbox) or a legacy Enterprise Workspace's \
             EventStore and state/erp_state.json. Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"company\": \"US01\"}.",
            object(
                vec![
                    ("tenant_dir", tenant_dir()),
                    ("workspace", workspace()),
                    ("company", company()),
                ],
                &[],
            ),
        )
        .title("ERP executive overview")
        .annotations(reads),
        Tool::new(
            "erp_configure",
            "Run the live 3D geometry-coupled CPQ configurator (`VT-MCR` VoltTrack Motorized Cable Reel or `HSM-CFG` \
             Kitchen Soda Dispenser): solves declarative constraint rules, explodes Super-BOM and Super-Routing, builds a \
             watertight parametric 3D assembly, and proves physical clearances via real `bomcad-fit` — returning status \
             (`verified`, `blocked_by_geometry`, or `invalid_constraints`), exact clearances, interference volumes, cost, \
             price, margin, and lead time. Example: {\"family_id\": \"VT-MCR\", \"selections\": {\"drum_diameter_mm\": 600, \"motor_frame\": \"IEC132\", \"bracket_profile\": \"Standard\", \"travel_length_m\": 100, \"voltage\": \"400V\", \"slip_ring_poles\": 8, \"atex_zone\": \"Zone1\"}}.",
            object(
                vec![
                    ("family_id", json!({ "enum": ["VT-MCR", "HSM-CFG"], "description": "Product family code: VT-MCR (VoltTrack Motorized Cable Reel) or HSM-CFG (Kitchen Soda Dispenser)." })),
                    ("selections", json!({ "type": "object", "additionalProperties": true, "description": "Map of characteristic names to selected values (strings, integers, decimals, or booleans)." })),
                ],
                &["family_id", "selections"],
            ),
        )
        .title("Configure 3D CPQ quote")
        .annotations(reads),
        Tool::new(
            "erp_what_if",
            "Run a live, isolated branchable MRP II + Finite-Capacity APS What-If simulation against a v2 TenantDb or \
             legacy workspace without mutating state: inject a rush sales order, supplier lead-time spike, and/or \
             work-center outage and receive the exact `MrpDiff` (new shortages, delayed root orders, spend delta, and \
             work-center capacity bottlenecks). Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"scenario_name\": \"Rush 8 Reels\", \"rush_part_id\": \"VT-MCR-600\", \"rush_qty\": 8, \"rush_due_date\": \"2026-06-12\", \"lead_time_delta_days\": 14, \"outage_work_center\": \"WC-CNC-01\"}.",
            object(
                vec![
                    ("tenant_dir", tenant_dir()),
                    ("workspace", workspace()),
                    ("company", company()),
                    ("planning_date", text("Optional planning date in ISO YYYY-MM-DD format (default today UTC).")),
                    ("scenario_name", text("Descriptive label for the what-if branch. Example: \"Rush Order + CNC Outage\".")),
                    ("rush_part_id", text("Optional part ID for an injected rush sales order. Example: \"VT-MCR-600\".")),
                    ("rush_qty", positive("Optional quantity for the injected rush order.")),
                    ("rush_due_date", text("Optional due date (YYYY-MM-DD) for the injected rush order.")),
                    ("rush_plant", text("Optional plant code for the rush order (e.g. \"US-01\").")),
                    ("lead_time_part_id", text("Optional specific part ID to apply the supplier lead-time spike to (defaults to buy parts).")),
                    ("lead_time_delta_days", json!({ "type": "integer", "minimum": 0, "description": "Additional supplier lead-time working days to simulate." })),
                    ("outage_work_center", text("Optional work center ID to take down or derate (e.g. \"WC-CNC-01\").")),
                    ("outage_start_date", text("Optional outage start date (YYYY-MM-DD).")),
                    ("outage_end_date", text("Optional outage end date (YYYY-MM-DD).")),
                    ("outage_capacity_minutes", json!({ "type": "integer", "minimum": 0, "description": "Remaining daily capacity minutes during the outage (0 = full outage)." })),
                ],
                &[],
            ),
        )
        .title("Run MRP what-if simulation")
        .annotations(reads),
        Tool::new(
            "erp_atp",
            "Run live Multi-Plant Available-to-Promise and Finite-Capacity Capable-to-Promise (`evaluate_atp_ctp`) across \
             all plants, live StockLedger unrestricted balances, scheduled receipts, and intercompany STO transfer lanes \
             on a v2 TenantDb or legacy workspace. Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"requesting_plant\": \"US-01\", \"part_id\": \"VT-MCR-600\", \"quantity\": 5, \"requested_date\": \"2026-06-15\"}.",
            object(
                vec![
                    ("tenant_dir", tenant_dir()),
                    ("workspace", workspace()),
                    ("company", company()),
                    ("requesting_plant", text("Plant code requesting fulfillment (e.g. \"MX-01\", \"US-01\", \"DE-01\").")),
                    ("requesting_company", text("Optional legal entity company code override (inferred from requesting_plant when omitted).")),
                    ("part_id", text("Part ID to promise. Example: \"VT-MCR-600\".")),
                    ("quantity", positive("Requested order quantity.")),
                    ("requested_date", text("Customer requested delivery date in ISO YYYY-MM-DD format.")),
                    ("request_date", text("Optional planning/order date in ISO YYYY-MM-DD format.")),
                    ("allow_split", json!({ "type": "boolean", "description": "Allow splitting fulfillment across multiple plants/legs (default true)." })),
                    ("allow_ctp", json!({ "type": "boolean", "description": "Allow finite-capacity manufacturing CTP when stock is insufficient (default true)." })),
                ],
                &["requesting_plant", "part_id", "quantity", "requested_date"],
            ),
        )
        .title("Check multi-plant ATP/CTP")
        .annotations(reads),
        Tool::new(
            "erp_pick_spare",
            "Resolve a 3D solid pick on a shipped serialized field digital twin (`InstalledAsset`) through multi-hop ECO \
             supersession chains and required retrofit adapter kits, returning a priced spare-parts quote (`4200` Spare \
             Parts Revenue) without mutating the workspace. Example: {\"workspace\": \"/path/to/volttrack-workspace\", \"serial_no\": \"SN-VT-2016-0042\", \"picked_solid\": \"slip_ring_brush_01@face:3\"}.",
            object(
                vec![
                    ("tenant_dir", tenant_dir()),
                    ("workspace", workspace()),
                    ("serial_no", text("Shipped asset serial number (e.g. \"SN-VT-2016-0042\").")),
                    ("picked_solid", text("3D solid name or viewer pick selector (e.g. \"slip_ring_brush_01@face:3\").")),
                    ("as_of", text("Optional effective date (YYYY-MM-DD) for ECO supersession and warranty checks.")),
                ],
                &["serial_no", "picked_solid"],
            ),
        )
        .title("Resolve 3D pick spare part")
        .annotations(reads),
        Tool::new(
            "erp_reconcile_hsm",
            "Run live strictly read-only reconciliation of a `homesodamachine` hardware ledger (`materials.json`, \
             `stock.json`, `purchases.export.json`, `labor.md`, `machine-time.md`, `fitted.json`) into an isolated \
             temporary event store, proving acyclic BOM integrity and exact-cent spend reconciliation. \
             Example: {\"path\": \"/path/to/homesodamachine\"}.",
            object(
                vec![(
                    "path",
                    text("Optional absolute path to a hardware ledger repository (defaults to the BOMCAD_HSM_ROOT environment variable when set)."),
                )],
                &[],
            ),
        )
        .title("Reconcile homesodamachine ledger")
        .annotations(reads),
        Tool::new(
            "erp_copilot_shortage",
            "Run the live Shortage / Reschedule + 3D Substitute Fit Copilot (`bomcad-copilots`) read-only against a v2 \
             TenantDb or legacy workspace without mutating state: evaluates MRP shortages, checks cross-plant unrestricted \
             excess (strictly excluding Project Q-Stock) and vendor sourcing, verifies candidate 3D substitutes via real \
             `bomcad-fit`, and returns deterministic remediation recommendations. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"rush_part_id\": \"VT-MCR-600\", \"rush_qty\": 6}.",
            object(
                vec![
                    ("tenant_dir", tenant_dir()),
                    ("workspace", workspace()),
                    ("company", text("Optional legal entity company code (defaults to tenant primary company).")),
                    ("plant", text("Optional plant code (defaults to primary plant for the company).")),
                    ("planning_date", text("Optional planning date in ISO YYYY-MM-DD format (default today UTC).")),
                    ("rush_part_id", text("Optional part ID for an injected rush demand to analyze shortages for.")),
                    ("rush_qty", positive("Optional rush demand quantity.")),
                    ("rush_due_date", text("Optional rush due date in ISO YYYY-MM-DD format.")),
                    ("lead_time_delta_days", json!({ "type": "integer", "minimum": 0, "description": "Optional extra supplier lead-time working days to simulate." })),
                    ("include_3d_substitutes", json!({ "type": "boolean", "description": "Evaluate real watertight 3D substitute candidates via bomcad-fit (default true)." })),
                ],
                &[],
            ),
        )
        .title("Run shortage and 3D substitute copilot")
        .annotations(reads),
        Tool::new(
            "erp_copilot_invoice_match",
            "Run the live XML / EDI Invoice 3-Way Match Copilot (`bomcad-copilots`) in an isolated in-memory fork \
             without mutating the tenant or workspace: validates an incoming XRechnung UBL 2.1 XML, SAT CFDI 4.0 XML, \
             ANSI X12 810, or SAP IDoc INVOIC02 supplier invoice, performs real PO <-> GR <-> Invoice 3-way matching, \
             and returns either a balanced AP posting proposal or a blocked exception proposal with line discrepancies. \
             Example: {\"workspace\": \"/path/to/volttrack-workspace\", \"format\": \"x12_810\", \"sample_filename\": \"wire/x12-810-invoice-2026-001.edi\"}.",
            object(
                vec![
                    ("tenant_dir", tenant_dir()),
                    ("workspace", workspace()),
                    ("format", json!({ "enum": ["auto", "xrechnung", "cfdi", "x12_810", "idoc_invoic02"], "description": "Incoming electronic invoice format (default auto)." })),
                    ("payload", text("Raw incoming invoice string (XRechnung XML, CFDI 4.0 XML, ANSI X12 810, or SAP IDoc INVOIC02).")),
                    ("sample_filename", text("Optional workspace-relative path to an invoice file when payload is omitted (e.g. \"wire/x12-810-invoice-2026-001.edi\").")),
                    ("company", text("Optional legal entity company code.")),
                    ("plant", text("Optional plant code.")),
                    ("po_id_hint", text("Optional explicit Purchase Order ID when the invoice format omits an order reference.")),
                    ("vendor_id", text("Optional explicit vendor ID override.")),
                    ("posting_date", text("Optional AP posting date in ISO YYYY-MM-DD format.")),
                    ("price_tolerance_pct", json!({ "type": "number", "minimum": 0, "description": "Maximum allowed fractional unit-price variance (e.g. 0.05 for 5%)." })),
                    ("qty_tolerance_pct", json!({ "type": "number", "minimum": 0, "description": "Maximum allowed fractional quantity over-billing tolerance (e.g. 0.02 for 2%)." })),
                ],
                &[],
            ),
        )
        .title("Match supplier XML/EDI invoice")
        .annotations(reads),
        Tool::new(
            "erp_copilot_sap_repair",
            "Run the live SAP S/4HANA + Business One Dirty-Data Repair Copilot (or live HANA Sandbox audit summary on \
             v2 tenants) in an isolated non-mutating view: audits `<workspace>/sap/s4/*.csv` and `sap/b1/*.csv` (or \
             live HANA Sandbox coverage/deltas) and synthesizes human-approval-gated repair proposals. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\"}.",
            object(
                vec![
                    ("tenant_dir", tenant_dir()),
                    ("workspace", workspace()),
                    ("company", company()),
                ],
                &[],
            ),
        )
        .title("Synthesize SAP dirty-data repairs")
        .annotations(reads),
        Tool::new(
            "erp_approval_queue",
            "Inspect all PendingApproval, Approved, Executed, and Rejected proposals replayed live from a v2 TenantDb's \
             `ProposalBus` or a legacy workspace's `ApprovalQueue`, with RBAC metadata, structured verification evidence, \
             and queue status summary counts. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"status\": \"pending_approval\"}.",
            object(
                vec![
                    ("tenant_dir", tenant_dir()),
                    ("workspace", workspace()),
                    ("status", json!({ "enum": ["draft", "verified", "pending_approval", "approved", "rejected", "executed"], "description": "Optional proposal lifecycle status filter." })),
                    ("area", json!({ "enum": ["books", "operations", "engineering"], "description": "Optional workspace area filter (v2 TenantDb)." })),
                    ("copilot", text("Optional copilot kind or proposal kind filter (e.g. \"shortage_reschedule\", \"purchase_order\", \"journal\").")),
                    ("kind", text("Optional canonical proposal kind filter (v2 TenantDb).")),
                    ("company", text("Optional legal entity company code filter (e.g. \"US01\").")),
                ],
                &[],
            ),
        )
        .title("Inspect ERP approval queue")
        .annotations(reads),
    ]
}

fn decimal_input(description: &str) -> Value {
    json!({ "type": ["number", "string"], "minLength": 1, "description": description })
}

fn dimensions_map(description: &str) -> Value {
    json!({
        "type": "object",
        "additionalProperties": { "type": "string" },
        "description": description
    })
}

fn books_location_properties() -> Vec<(&'static str, Value)> {
    vec![
        (
            "tenant_dir",
            text("Absolute path to a Bomcad tenant directory containing workspace.sqlite and/or books_vaults/<company>/. Pass either tenant_dir, vault_path, or workspace. Example: \"/path/to/tenants/acme\"."),
        ),
        (
            "vault_path",
            text("Absolute path to a standalone Books company directory containing vault.json and server.sqlite. Example: \"/path/to/acme-books\"."),
        ),
        (
            "workspace",
            text("Alias for tenant_dir or vault_path (absolute path to a tenant folder or standalone Books company directory)."),
        ),
        (
            "company",
            text("Optional company code (e.g. \"US01\"). Selects the matching company vault under books_vaults/<company>/ or filters TenantDb rows."),
        ),
    ]
}

fn proposal_common_properties() -> Vec<(&'static str, Value)> {
    let mut props = books_location_properties();
    props.push((
        "proposal_id",
        text("Optional deterministic proposal ID for idempotent retries (auto-generated from payload fingerprint when omitted)."),
    ));
    props.push((
        "proposed_by",
        text("Optional external agent or operator identifier recorded as proposal provenance (default \"external_agent\")."),
    ));
    props.push((
        "title",
        text("Optional concise human-facing title displayed in Bomcad's Pending Review inbox."),
    ));
    props.push((
        "summary",
        text("Optional one-sentence review summary shown alongside deterministic verification checks."),
    ));
    props
}

/// Strictly read-only Books, Master Data (21 entities), and Proposal Inbox MCP tools.
pub(crate) fn books_tools() -> Vec<Tool> {
    let reads = Annotations::reads();

    let mut summary_props = books_location_properties();
    summary_props.push(("as_of", text("Optional as-of date in ISO YYYY-MM-DD format (default today UTC).")));

    let mut statements_props = books_location_properties();
    statements_props.push(("from", text("Optional period start date in ISO YYYY-MM-DD format (default Jan 1 of `to` year).")));
    statements_props.push(("to", text("Optional period end date in ISO YYYY-MM-DD format (default today UTC).")));
    statements_props.push(("basis", json!({ "enum": ["accrual", "cash"], "description": "Accounting basis for statements: \"accrual\" (default) or IRS \"cash\"." })));

    let mut dim_pnl_props = books_location_properties();
    dim_pnl_props.push(("dimension_key", text("Analytical dimension key to group P&L columns by (e.g. \"enterprise\", \"job_id\", \"property_id\", \"cost_center\", \"class\", \"field_tract\", \"crew_id\", \"wbs\").")));
    dim_pnl_props.push(("from", text("Optional period start date in ISO YYYY-MM-DD format (default Jan 1 of `to` year).")));
    dim_pnl_props.push(("to", text("Optional period end date in ISO YYYY-MM-DD format (default today UTC).")));
    dim_pnl_props.push(("basis", json!({ "enum": ["accrual", "cash"], "description": "Accounting basis: \"accrual\" (default) or \"cash\"." })));

    let mut stock_props = books_location_properties();
    stock_props.push(("as_of", text("Optional cutoff date in ISO YYYY-MM-DD format (default live current balances).")));
    stock_props.push(("part_id", text("Optional part ID substring filter (e.g. \"6061-BAR\" or \"PM-0001\").")));

    let mut invoices_props = books_location_properties();
    invoices_props.push(("as_of", text("Optional aging cutoff date in ISO YYYY-MM-DD format (default live).")));
    invoices_props.push(("status", json!({ "enum": ["open", "partial", "overdue", "paid"], "description": "Optional invoice status filter." })));
    invoices_props.push(("customer_id", text("Optional customer ID or name substring filter.")));
    invoices_props.push(("include_estimates", json!({ "type": "boolean", "description": "Include open customer estimates/quotes alongside invoices (default true)." })));

    let mut bills_props = books_location_properties();
    bills_props.push(("as_of", text("Optional AP aging cutoff date in ISO YYYY-MM-DD format (default live).")));
    bills_props.push(("status", json!({ "enum": ["open", "partial", "overdue", "paid"], "description": "Optional bill status filter." })));
    bills_props.push(("vendor_id", text("Optional vendor ID or name substring filter.")));

    let mut bank_lines_props = books_location_properties();
    bank_lines_props.push(("account_code", text("Optional bank or credit-card GL account code (e.g. \"1100\" or \"2050\"). Omit to scan all reconcilable cash/card accounts.")));
    bank_lines_props.push(("status", json!({ "enum": ["matched", "unmatched", "pending", "removed"], "description": "Optional statement line match status filter." })));
    bank_lines_props.push(("include_suggestions", json!({ "type": "boolean", "description": "Include deterministic payee-rule categorization suggestions for unmatched lines (default true)." })));

    let mut f1099_props = books_location_properties();
    f1099_props.push(("tax_year", json!({ "type": "integer", "minimum": 1990, "maximum": 2100, "description": "Calendar tax year for 1099-NEC / 1099-MISC thresholds (default current year)." })));

    let mut job_prof_props = books_location_properties();
    job_prof_props.push(("from", text("Optional start date in ISO YYYY-MM-DD format (default first day of `to` month).")));
    job_prof_props.push(("to", text("Optional end date in ISO YYYY-MM-DD format (default today UTC).")));
    job_prof_props.push(("crew_hourly_rate", decimal_input("Optional crew labor rate per hour override for profitability calculation.")));
    job_prof_props.push(("mileage_rate", decimal_input("Optional vehicle mileage rate override for profitability calculation.")));

    let mut master_props = books_location_properties();
    master_props.push((
        "kind",
        json!({
            "enum": [
                "all", "company", "plant", "warehouse_bin", "customer", "vendor", "item",
                "service_item", "bom", "routing", "work_center", "sales_order", "quote_estimate",
                "work_order", "purchase_order", "purchase_requisition", "planned_order",
                "fixed_asset", "loan", "tax_profile", "recurring_schedule", "bank_connection"
            ],
            "description": "Master entity kind to search (any of the 21 MasterStore entity kinds, or \"all\" to search across all 21 kinds)."
        }),
    ));
    master_props.push(("search", text("Optional case-insensitive substring query against indexed master search text.")));
    master_props.push(("code", text("Optional exact entity code filter (e.g. SKU, customer code, work center code).")));
    master_props.push(("status", text("Optional exact status filter (e.g. \"active\", \"draft\", \"archived\").")));
    master_props.push(("parent_id", text("Optional parent entity ID filter.")));
    master_props.push(("include_archived", json!({ "type": "boolean", "description": "Include archived records (default false)." })));
    master_props.push(("limit", json!({ "type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum records to return (default 50, max 500)." })));
    master_props.push(("offset", json!({ "type": "integer", "minimum": 0, "description": "Pagination offset (default 0)." })));

    let mut proposals_props = books_location_properties();
    proposals_props.push(("area", json!({ "enum": ["engineering", "operations", "books"], "description": "Optional workspace area filter." })));
    proposals_props.push(("status", json!({ "enum": ["draft", "verified", "pending_approval", "approved", "rejected", "executed"], "description": "Optional proposal lifecycle status filter." })));
    proposals_props.push(("kind", text("Optional exact proposal kind filter (e.g. \"books.vendor_bill\", \"books.manual_journal\", \"operations.purchase_order\").")));
    proposals_props.push(("limit", json!({ "type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum proposals to return (default 100)." })));

    vec![
        Tool::new(
            "books_summary",
            "Read a Books company's executive summary: company profile, cash & credit-card balances, AR/AP aging \
             summaries verified against GL, uncategorized bank statement lines, receipts inbox count, and open \
             fiscal period status. Works with either a tenant directory (`tenant_dir`) or a standalone Books vault \
             (`vault_path`). Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"company\": \"US01\"}.",
            object(summary_props, &[]),
        )
        .title("Books company summary")
        .annotations(reads),
        Tool::new(
            "books_statements",
            "Compute real dual-basis (`basis`: \"accrual\" or IRS \"cash\") Profit & Loss, full expanded Balance \
             Sheet, Multi-Bank Cash Flow reconciled to GL, and Trial Balance for a date range. \
             Example: {\"vault_path\": \"/path/to/acme-books\", \"from\": \"2026-01-01\", \"to\": \"2026-06-30\", \"basis\": \"cash\"}.",
            object(statements_props, &[]),
        )
        .title("Dual-basis financial statements")
        .annotations(reads),
        Tool::new(
            "books_dimension_pnl",
            "Compute Profit & Loss grouped by an analytical dimension (enterprise such as \"Corn-2026\", job_id, \
             property_id such as \"Oakridge HOA\", cost_center, class, field_tract, crew_id, or wbs) under Accrual \
             or Cash basis, reconciling column sums to the total Income Statement. \
             Example: {\"vault_path\": \"/path/to/farm-books\", \"dimension_key\": \"enterprise\", \"from\": \"2026-01-01\", \"to\": \"2026-12-31\"}.",
            object(dim_pnl_props, &["dimension_key"]),
        )
        .title("Dimension Profit & Loss")
        .annotations(reads),
        Tool::new(
            "books_stock",
            "Read live FIFO inventory positions, lot valuation, WIP balance, GL inventory reconciliation, and \
             bar-stock remnants summary from a Books vault. \
             Example: {\"vault_path\": \"/path/to/cnc-shop-books\", \"part_id\": \"6061\"}.",
            object(stock_props, &[]),
        )
        .title("Live FIFO stock and remnants")
        .annotations(reads),
        Tool::new(
            "books_invoices",
            "List customer invoices and estimates/quotes (including Qty-Break quotes) with status, customer, \
             open/overdue balances, and GL AR reconciliation. \
             Example: {\"vault_path\": \"/path/to/acme-books\", \"status\": \"open\"}.",
            object(invoices_props, &[]),
        )
        .title("List invoices and quotes")
        .annotations(reads),
        Tool::new(
            "books_bills",
            "List multi-line vendor bills and open/overdue Accounts Payable balances verified against GL 2100. \
             Example: {\"vault_path\": \"/path/to/acme-books\", \"status\": \"open\"}.",
            object(bills_props, &[]),
        )
        .title("List vendor bills and AP")
        .annotations(reads),
        Tool::new(
            "books_bank_lines",
            "List imported bank and credit-card statement lines (matched, unmatched, pending) across one or all \
             reconcilable accounts, together with deterministic payee-rule categorization suggestions. \
             Example: {\"vault_path\": \"/path/to/acme-books\", \"account_code\": \"1100\", \"status\": \"unmatched\"}.",
            object(bank_lines_props, &[]),
        )
        .title("List bank statement lines")
        .annotations(reads),
        Tool::new(
            "books_1099",
            "Compute IRS 1099-NEC and 1099-MISC vendor threshold summaries for a tax year, automatically excluding \
             card / third-party network (1099-K) payments and corporate-exempt vendors. \
             Example: {\"vault_path\": \"/path/to/acme-books\", \"tax_year\": 2026}.",
            object(f1099_props, &[]),
        )
        .title("1099-NEC / 1099-MISC summary")
        .annotations(reads),
        Tool::new(
            "books_job_profitability",
            "Compute recurring service route and job profitability P&L (revenue, crew labor, mileage, materials, \
             and margin) alongside active recurring service schedules. \
             Example: {\"vault_path\": \"/path/to/lawn-books\", \"from\": \"2026-05-01\", \"to\": \"2026-05-31\"}.",
            object(job_prof_props, &[]),
        )
        .title("Service routes and job profitability")
        .annotations(reads),
        Tool::new(
            "master_search",
            "Search any or all 21 master entity types in a tenant's TenantDb (`MasterStore`: company, plant, \
             warehouse_bin, customer, vendor, item, service_item, bom, routing, work_center, sales_order, \
             quote_estimate, work_order, purchase_order, purchase_requisition, planned_order, fixed_asset, loan, \
             tax_profile, recurring_schedule, bank_connection) by kind, company, code, status, and substring search. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"kind\": \"vendor\", \"search\": \"steel\"}.",
            object(master_props, &[]),
        )
        .title("Search 21 master entities")
        .annotations(reads),
        Tool::new(
            "proposals_list",
            "Read pending, verified, approved, rejected, and executed proposals from a tenant's TenantDb \
             (`proj_proposals`) Pending Review inbox, with deterministic verification status and clickable deep links. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"status\": \"pending_approval\"}.",
            object(proposals_props, &[]),
        )
        .title("List Pending Review proposals")
        .annotations(reads),
    ]
}

/// Deterministic write-staging MCP tools (`propose_*`): pre-flight verified in Rust, appending
/// ONLY `proposal.created` into `TenantDb` (`proj_proposals`) for 1-click human approval.
pub(crate) fn propose_tools() -> Vec<Tool> {
    let stages = Annotations::stages();

    // 1. propose_bank_categorizations
    let mut bank_cat_props = proposal_common_properties();
    bank_cat_props.push(("account_code", text("Bank or credit-card GL account code whose statement lines are being categorized (e.g. \"1100\" checking or \"2050\" credit card).")));
    bank_cat_props.push(("account_type", json!({ "enum": ["asset", "liability", "credit_card"], "description": "Optional explicit account classification override (auto-detected from live COA; \"liability\"/\"credit_card\" for 2050 CC)." })));
    bank_cat_props.push(("currency", text("Optional 3-letter ISO currency code (default \"USD\").")));
    bank_cat_props.push((
        "items",
        json!({
            "type": "array",
            "minItems": 1,
            "description": "Non-empty batch of bank-line categorizations (each with either `offset_account`/`account_code` OR multi-line `splits`).",
            "items": {
                "type": "object",
                "required": ["line_id"],
                "properties": {
                    "line_id": text("Imported bank statement line ID."),
                    "amount": decimal_input("Optional signed statement line amount (preferred; auto-loaded from live statement when present)."),
                    "expected_amount": decimal_input("Optional statement line amount for split-sum verification when no statement line is imported."),
                    "account_code": text("Canonical alias for offset_account: target expense/revenue/transfer GL account code."),
                    "offset_account": text("Target expense/revenue/transfer GL account code for a single-line categorization."),
                    "date": text("Optional statement posting date (YYYY-MM-DD)."),
                    "memo": text("Optional line memo."),
                    "dimensions": dimensions_map("Optional analytical dimension tags (e.g. {\"enterprise\": \"Corn-2026\"})."),
                    "splits": {
                        "type": "array",
                        "minItems": 2,
                        "description": "Multi-account split lines whose amounts must sum exactly to the statement line amount.",
                        "items": {
                            "type": "object",
                            "required": ["account", "amount"],
                            "properties": {
                                "account": text("Active GL account code for this split line."),
                                "amount": decimal_input("Positive split amount."),
                                "memo": text("Optional split memo."),
                                "dimensions": dimensions_map("Optional analytical dimension tags for this split.")
                            }
                        }
                    }
                }
            }
        }),
    ));

    // 2. propose_vendor_bill
    let mut bill_props = proposal_common_properties();
    bill_props.push(("bill_id", text("Supplier invoice/bill number (e.g. \"INV-88412\").")));
    bill_props.push(("vendor_id", text("Vendor identifier.")));
    bill_props.push(("vendor_name", text("Optional vendor display name.")));
    bill_props.push(("date", text("Bill date in ISO YYYY-MM-DD format.")));
    bill_props.push(("due_date", text("Optional due date in ISO YYYY-MM-DD format (must be >= date).")));
    bill_props.push(("currency", text("Optional 3-letter ISO currency code (default \"USD\").")));
    bill_props.push(("po_id", text("Optional Purchase Order ID linked to this bill.")));
    bill_props.push(("receipt_id", text("Optional PO goods receipt ID linked to this bill.")));
    bill_props.push(("printed_reference", text("Optional supplier printed reference number.")));
    bill_props.push(("source_document", text("Optional receipt/invoice filename or reference inspected by the agent.")));
    bill_props.push(("notes", text("Optional bill notes.")));
    bill_props.push(("dimensions", dimensions_map("Optional header-level analytical dimension tags.")));
    bill_props.push((
        "lines",
        json!({
            "type": "array",
            "minItems": 1,
            "description": "Non-empty list of vendor bill expense/asset lines (each amount/line_total > 0 is the extended total, never multiplied by quantity).",
            "items": {
                "type": "object",
                "properties": {
                    "account": text("Active GL expense/asset/clearing account code (cannot be 2100 AP control)."),
                    "account_code": text("Canonical alias for account."),
                    "description": text("Optional line description."),
                    "part_id": text("Optional item/part identifier."),
                    "amount": decimal_input("Positive extended line total."),
                    "line_total": decimal_input("Canonical alias for extended line total (never multiplied by quantity)."),
                    "quantity": decimal_input("Optional line quantity (verified against line_total when unit_price is also given)."),
                    "unit_price": decimal_input("Optional unit price."),
                    "dimensions": dimensions_map("Optional analytical dimension tags (e.g. {\"job_id\": \"JOB-42\"}).")
                }
            }
        }),
    ));

    // 3. propose_quote
    let mut quote_props = proposal_common_properties();
    quote_props.push(("estimate_id", text("Quote / estimate identifier (e.g. \"QT-2026-042\").")));
    quote_props.push(("quote_id", text("Canonical alias for estimate_id.")));
    quote_props.push(("customer_id", text("Customer identifier.")));
    quote_props.push(("customer_name", text("Optional customer display name.")));
    quote_props.push(("date", text("Quote date in ISO YYYY-MM-DD format.")));
    quote_props.push(("valid_until", text("Optional expiration date in ISO YYYY-MM-DD format (>= date).")));
    quote_props.push(("mode", json!({ "enum": ["standard", "quantity_breaks", "qty_breaks"], "description": "Pricing mode: \"standard\" (sum lines) or \"quantity_breaks\"/\"qty_breaks\" (mutually exclusive CNC quantity-break tiers, never summed)." })));
    quote_props.push(("part_id", text("Optional primary quoted part ID.")));
    quote_props.push(("currency", text("Optional 3-letter ISO currency code (default \"USD\").")));
    quote_props.push(("setup_fee", decimal_input("Optional header-level one-time setup/NRE fee.")));
    quote_props.push(("estimated_tax", decimal_input("Optional estimated sales tax amount.")));
    quote_props.push(("notes", text("Optional quote notes or lead-time assumptions.")));
    quote_props.push((
        "lines",
        json!({
            "type": "array",
            "minItems": 1,
            "description": "Quote lines (or mutually exclusive tiers when mode is quantity_breaks; qty > 0, unit_price > 0).",
            "items": {
                "type": "object",
                "required": ["quantity", "unit_price"],
                "properties": {
                    "description": text("Optional line or tier description."),
                    "option_label": text("Optional quantity-break tier label (e.g. \"Qty 50\")."),
                    "part_id": text("Optional part ID."),
                    "quantity": decimal_input("Positive quantity (> 0)."),
                    "unit": text("Optional unit of measure (default \"ea\")."),
                    "unit_price": decimal_input("Positive unit price (> 0)."),
                    "setup_fee": decimal_input("Optional non-negative one-time setup/NRE fee for this line or tier."),
                    "lead_time": text("Optional lead time label for this tier."),
                    "is_service": json!({ "type": "boolean", "description": "Whether this line represents a non-inventory service." }),
                    "revenue_account": text("Optional active revenue GL account code (e.g. \"4000\" or \"4300\").")
                }
            }
        }),
    ));

    // 4. propose_batch_invoices
    let mut batch_inv_props = proposal_common_properties();
    batch_inv_props.push(("batch_id", text("Optional batch invoicing run identifier.")));
    batch_inv_props.push(("billing_date", text("Invoice billing date in ISO YYYY-MM-DD format.")));
    batch_inv_props.push(("invoice_date", text("Canonical alias for billing_date.")));
    batch_inv_props.push(("due_date", text("Optional due date in ISO YYYY-MM-DD format (>= billing_date).")));
    batch_inv_props.push(("period_from", text("Optional service period start date (YYYY-MM-DD).")));
    batch_inv_props.push(("period_to", text("Optional service period end date (YYYY-MM-DD, >= period_from).")));
    batch_inv_props.push(("through_date", text("Optional cutoff date for completed visits (YYYY-MM-DD).")));
    batch_inv_props.push(("currency", text("Optional 3-letter ISO currency code (default \"USD\").")));
    batch_inv_props.push(("mode", text("Optional batch mode (e.g. \"completed_visits\" or \"recurring_due\").")));
    batch_inv_props.push(("route_id", text("Optional recurring service route identifier.")));
    batch_inv_props.push((
        "invoices",
        json!({
            "type": "array",
            "minItems": 1,
            "description": "Non-empty list of customer/property service invoices to stage for batch billing.",
            "items": {
                "type": "object",
                "required": ["customer_id", "service_description"],
                "properties": {
                    "invoice_id": text("Optional explicit invoice ID."),
                    "customer_id": text("Customer identifier."),
                    "customer_name": text("Optional customer display name."),
                    "property_id": text("Optional service property / site identifier (e.g. \"Oakridge HOA\")."),
                    "route_id": text("Optional route identifier override."),
                    "service_description": text("Description of completed recurring service."),
                    "quantity": decimal_input("Optional visit/service quantity (default 1, must be > 0)."),
                    "unit_price": decimal_input("Positive unit service rate (> 0)."),
                    "line_total": decimal_input("Optional pre-extended line total (> 0)."),
                    "tax_amount": decimal_input("Optional explicit sales tax amount."),
                    "tax_rate": decimal_input("Optional fractional tax rate (e.g. 0.0825)."),
                    "tax_zone": text("Optional tax zone code."),
                    "ship_to_state": text("Optional 2-letter US state code for destination sales tax."),
                    "ship_to_city": text("Optional destination city."),
                    "ship_to_postal_code": text("Optional destination postal code."),
                    "revenue_account": text("Optional active revenue GL account code (default \"4300\")."),
                    "visit_ids": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1 },
                        "description": "Optional completed route visit IDs covered by this invoice (deduplicated across batch)."
                    },
                    "dimensions": dimensions_map("Optional analytical dimension tags (e.g. {\"property_id\": \"Oakridge HOA\"}).")
                }
            }
        }),
    ));

    // 5. propose_po
    let mut po_props = proposal_common_properties();
    po_props.push(("po_id", text("Purchase Order identifier (e.g. \"PO-2026-0108\").")));
    po_props.push(("vendor_id", text("Supplier / vendor identifier.")));
    po_props.push(("vendor_name", text("Optional vendor display name.")));
    po_props.push(("plant", text("Optional receiving plant code (e.g. \"US-01\").")));
    po_props.push(("date", text("PO issue date in ISO YYYY-MM-DD format.")));
    po_props.push(("expected_delivery", text("Optional expected delivery date (YYYY-MM-DD, >= date).")));
    po_props.push(("currency", text("Optional 3-letter ISO currency code (default \"USD\").")));
    po_props.push(("notes", text("Optional purchasing notes.")));
    po_props.push((
        "landed_cost_estimate",
        json!({
            "type": "object",
            "description": "Optional estimated freight/duty/handling/brokerage/insurance landed costs allocated across PO lines.",
            "properties": {
                "freight": decimal_input("Non-negative estimated freight cost."),
                "duty": decimal_input("Non-negative estimated customs/duty cost."),
                "handling": decimal_input("Non-negative estimated handling cost."),
                "brokerage": decimal_input("Non-negative estimated customs brokerage cost."),
                "insurance": decimal_input("Non-negative estimated transit insurance cost."),
                "allocation_method": { "enum": ["value", "quantity", "by_value", "by_quantity", "equal"], "description": "How landed cost allocates across lines (default \"value\")." },
                "method": { "enum": ["value", "quantity", "by_value", "by_quantity", "equal"], "description": "Canonical alias for allocation_method." }
            }
        }),
    ));
    po_props.push((
        "lines",
        json!({
            "type": "array",
            "minItems": 1,
            "description": "Non-empty PO line items with exact 6-decimal-place unit costs.",
            "items": {
                "type": "object",
                "required": ["part_id", "quantity", "unit_cost_6dp"],
                "properties": {
                    "part_id": text("Part / material identifier."),
                    "description": text("Optional line description."),
                    "quantity": decimal_input("Positive order quantity (> 0)."),
                    "unit": text("Optional unit of measure (default \"ea\")."),
                    "unit_cost_6dp": decimal_input("Positive exact unit cost rounded to 6 decimal places (e.g. \"1.333333\")."),
                    "expected_delivery": text("Optional line-level expected delivery date (YYYY-MM-DD)."),
                    "target_storage_location": text("Optional receiving storage location (e.g. \"RAW\")."),
                    "wbs": text("Optional ETO WBS / project Q-stock element."),
                    "require_mtr_cert": json!({ "type": "boolean", "description": "Require Mill Test Report (MTR) certificate at goods receipt." })
                }
            }
        }),
    ));

    // 6. propose_build
    let mut build_props = proposal_common_properties();
    build_props.push(("work_order_id", text("Work order identifier (e.g. \"WO-2026-009\").")));
    build_props.push(("finished_part", text("Finished assembly or manufactured part ID.")));
    build_props.push(("revision", text("Optional part revision (default \"A\").")));
    build_props.push(("plant", text("Optional manufacturing plant code.")));
    build_props.push(("date", text("Build date in ISO YYYY-MM-DD format.")));
    build_props.push(("units", decimal_input("Positive number of finished units to build (> 0).")));
    build_props.push(("labor_cost", decimal_input("Optional direct labor absorption cost (>= 0).")));
    build_props.push(("overhead_cost", decimal_input("Optional manufacturing overhead cost (>= 0).")));
    build_props.push(("outside_process_cost", decimal_input("Optional outside processing/subcontract cost (>= 0).")));
    build_props.push(("scrap_qty", decimal_input("Optional expected or actual scrap quantity (>= 0).")));
    build_props.push((
        "serials",
        json!({
            "type": "array",
            "items": { "type": "string", "minLength": 1 },
            "description": "Optional finished-unit serial numbers (when supplied, count must equal `units` with no duplicates)."
        }),
    ));
    build_props.push(("require_stock_available", json!({ "type": "boolean", "description": "When true and a Books vault is present, fail closed if live FIFO stock cannot cover all components (default false)." })));
    build_props.push(("notes", text("Optional shop-floor build notes.")));
    build_props.push((
        "components",
        json!({
            "type": "array",
            "minItems": 1,
            "description": "Non-empty BOM components consumed by this build.",
            "items": {
                "type": "object",
                "required": ["part_id", "qty_per_unit"],
                "properties": {
                    "part_id": text("Component part ID (cannot equal finished_part)."),
                    "qty_per_unit": decimal_input("Positive component quantity required per finished unit (> 0)."),
                    "unit": text("Optional unit of measure (default \"ea\")."),
                    "lot_id": text("Optional component FIFO lot identifier."),
                    "scrap_pct": decimal_input("Optional component scrap percentage in [0, 100).")
                }
            }
        }),
    ));

    // 7. propose_journal
    let mut journal_props = proposal_common_properties();
    journal_props.push(("entry_id", text("Journal entry identifier (e.g. \"JE-ADJ-2026-01\").")));
    journal_props.push(("date", text("Posting date in ISO YYYY-MM-DD format.")));
    journal_props.push(("reference", text("Optional document reference.")));
    journal_props.push(("memo", text("Optional entry-level memo.")));
    journal_props.push(("currency", text("Optional 3-letter ISO currency code (default \"USD\").")));
    journal_props.push(("period_13_adjustment", json!({ "type": "boolean", "description": "Set true for a December Year-End Period 13 CPA adjustment (default false)." })));
    journal_props.push(("period_13", json!({ "type": "boolean", "description": "Canonical alias for period_13_adjustment." })));
    journal_props.push(("cost_center", text("Optional header-level cost center code.")));
    journal_props.push(("wbs", text("Optional header-level WBS element.")));
    journal_props.push(("dimensions", dimensions_map("Optional header-level analytical dimension tags.")));
    journal_props.push((
        "lines",
        json!({
            "type": "array",
            "minItems": 2,
            "description": "Balanced double-entry lines (at least 2 lines; fails closed deterministically if total_debits != total_credits).",
            "items": {
                "type": "object",
                "required": ["account"],
                "properties": {
                    "account": text("Active GL account code (direct manual postings to 1300..1390 inventory control accounts are prohibited)."),
                    "debit": decimal_input("Positive debit amount (specify either debit OR credit per line)."),
                    "credit": decimal_input("Positive credit amount (specify either debit OR credit per line)."),
                    "memo": text("Optional line memo."),
                    "dimensions": dimensions_map("Optional analytical dimension tags (e.g. {\"enterprise\": \"Corn-2026\"})."),
                    "cost_center": text("Optional cost center code."),
                    "wbs": text("Optional WBS element.")
                }
            }
        }),
    ));

    // 8. propose_eco
    let mut eco_props = proposal_common_properties();
    eco_props.push(("eco_id", text("Engineering Change Order identifier (e.g. \"ECO-2026-014\").")));
    eco_props.push(("part_id", text("Affected part or assembly ID.")));
    eco_props.push(("from_revision", text("Current released revision (e.g. \"A\").")));
    eco_props.push(("to_revision", text("Proposed target revision (must differ from from_revision, e.g. \"B\").")));
    eco_props.push(("effective_date", text("Optional effective date in ISO YYYY-MM-DD format.")));
    eco_props.push(("plant", text("Optional manufacturing plant code.")));
    eco_props.push(("reason", text("Engineering justification for the change order.")));
    eco_props.push((
        "bom_changes",
        json!({
            "type": "array",
            "description": "Optional BOM redline changes validated for acyclic integrity.",
            "items": {
                "type": "object",
                "required": ["action", "component_part_id"],
                "properties": {
                    "action": { "enum": ["add", "remove", "replace", "update_qty"], "description": "BOM mutation type." },
                    "component_part_id": text("Target component part ID."),
                    "replacement_part_id": text("Required for action \"replace\": replacement component part ID."),
                    "old_qty": decimal_input("Optional previous component quantity."),
                    "new_qty": decimal_input("Required positive quantity for \"add\" or \"update_qty\".")
                }
            }
        }),
    ));
    eco_props.push(("cad_project", text("Optional absolute path to a Bomcad CAD project folder for live 3D bomcad-fit / bomcad-compare verification.")));
    eco_props.push(("cad_model", text("Optional part ID or model file in cad_project for 3D fit or compare.")));
    eco_props.push(("cad_digest", text("Optional CAD content digest pinned to the ECO.")));
    eco_props.push(("process_kind", json!({ "enum": ["subtractive_cnc", "additive_print", "assembly"], "description": "Optional manufacturing process kind for blast-radius cutover rules." })));
    eco_props.push(("before_file_id", text("Optional tenant before-revision CAD file ID.")));
    eco_props.push(("after_file_id", text("Optional tenant after-revision CAD file ID.")));
    eco_props.push(("place_mes_hold", json!({ "type": "boolean", "description": "When true, place an MES stop-work hold on affected open work orders upon ECO release (default false)." })));
    eco_props.push(("fit_id", text("Optional [[fit]] ID in cad_project to verify via real bomcad-fit (fails closed on clash).")));
    eco_props.push(("fit_a", text("Optional moving solid name in cad_model (pair with fit_b) for real bomcad-fit check.")));
    eco_props.push(("fit_b", text("Optional fixed solid name in cad_model (pair with fit_a) for real bomcad-fit check.")));
    eco_props.push(("run_compare", json!({ "type": "boolean", "description": "When true with cad_project, capture real 3D bomcad-compare geometry diff evidence (default false)." })));

    vec![
        Tool::new(
            "propose_bank_categorizations",
            "Stage a deterministically verified batch of bank/credit-card statement categorizations (single-line or \
             exact-sum splits) into the tenant's Pending Review inbox (`proposal.created`). Validates active GL \
             accounts, unmatched statement lines, and exact split totals — NEVER posts directly to the ledger. \
             Returns the verified ProposalRecord and clickable deep_link for 1-click human approval. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"account_code\": \"1100\", \"items\": [{\"line_id\": \"STL-1\", \"offset_account\": \"6320\", \"memo\": \"Shop supplies\"}]}.",
            object(bank_cat_props, &["account_code", "items"]),
        )
        .title("Propose bank categorizations")
        .annotations(stages),
        Tool::new(
            "propose_vendor_bill",
            "Stage a deterministically verified multi-line vendor bill or OCR-extracted supplier receipt into the \
             tenant's Pending Review inbox (`proposal.created`). Validates positive line totals, active GL accounts, \
             open fiscal period, and duplicate bills — NEVER posts directly to AP or the GL. Returns the verified \
             ProposalRecord and clickable deep_link for 1-click human approval. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"bill_id\": \"INV-88412\", \"vendor_id\": \"V-METALS\", \"date\": \"2026-04-18\", \"lines\": [{\"account\": \"6320\", \"description\": \"End mills\", \"amount\": 245.50}]}.",
            object(bill_props, &["bill_id", "vendor_id", "date", "lines"]),
        )
        .title("Propose vendor bill")
        .annotations(stages),
        Tool::new(
            "propose_quote",
            "Stage a deterministically verified standard or mutually exclusive CNC Qty-Break customer quote into the \
             tenant's Pending Review inbox (`proposal.created`). Validates distinct quantity breaks, non-negative \
             rates, and active revenue accounts (keeping Qty-Break tiers strictly separate, never summed) — NEVER \
             posts directly. Returns the verified ProposalRecord and clickable deep_link. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"estimate_id\": \"QT-2026-042\", \"customer_id\": \"CUST-1\", \"date\": \"2026-04-18\", \"mode\": \"quantity_breaks\", \"lines\": [{\"quantity\": 10, \"unit_price\": 45.00, \"setup_fee\": 150.00}, {\"quantity\": 100, \"unit_price\": 28.50, \"setup_fee\": 150.00}]}.",
            object(quote_props, &["estimate_id", "customer_id", "date", "lines"]),
        )
        .title("Propose customer quote")
        .annotations(stages),
        Tool::new(
            "propose_batch_invoices",
            "Stage a deterministically verified recurring-route batch invoicing run into the tenant's Pending Review \
             inbox (`proposal.created`). Validates customer/property lines, positive rates, open fiscal period, and \
             duplicate property/visit billing guards — NEVER posts directly to AR or the GL. Returns the verified \
             ProposalRecord and clickable deep_link. \
             Example: {\"tenant_dir\": \"/path/to/tenants/lawn\", \"billing_date\": \"2026-05-31\", \"invoices\": [{\"customer_id\": \"C-OAK\", \"property_id\": \"Oakridge HOA\", \"service_description\": \"May turf care\", \"quantity\": 4, \"unit_price\": 225.00}]}.",
            object(batch_inv_props, &["billing_date", "invoices"]),
        )
        .title("Propose batch route invoices")
        .annotations(stages),
        Tool::new(
            "propose_po",
            "Stage a deterministically verified Purchase Order with exact 6-decimal-place unit costs and optional \
             allocated landed-cost estimate into the tenant's Pending Review inbox (`proposal.created`). NEVER \
             directly creates or receives a PO. Returns the verified ProposalRecord and clickable deep_link. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"po_id\": \"PO-2026-0108\", \"vendor_id\": \"V-METALS\", \"date\": \"2026-04-18\", \"lines\": [{\"part_id\": \"6061-BAR-12FT\", \"quantity\": 144, \"unit\": \"in\", \"unit_cost_6dp\": \"1.333333\"}]}.",
            object(po_props, &["po_id", "vendor_id", "date", "lines"]),
        )
        .title("Propose purchase order")
        .annotations(stages),
        Tool::new(
            "propose_build",
            "Stage a deterministically verified multi-component BOM build (with direct labor, overhead, outside \
             processing, scrap, and optional serial validation + live FIFO stock coverage check) into the tenant's \
             Pending Review inbox (`proposal.created`). NEVER directly posts inventory issues or WIP/FG movements. \
             Returns the verified ProposalRecord and clickable deep_link. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"work_order_id\": \"WO-2026-009\", \"finished_part\": \"PM-0001\", \"date\": \"2026-04-18\", \"units\": 5, \"components\": [{\"part_id\": \"PM-0003\", \"qty_per_unit\": 1}]}.",
            object(build_props, &["work_order_id", "finished_part", "date", "units", "components"]),
        )
        .title("Propose BOM build")
        .annotations(stages),
        Tool::new(
            "propose_journal",
            "Stage a deterministically verified manual or Period-13 adjusting General Journal entry into the tenant's \
             Pending Review inbox (`proposal.created`). FAILS CLOSED deterministically if total_debits != total_credits, \
             if any account is inactive, if an inventory control account (1300..1390) is targeted directly, or if the \
             fiscal period is closed — NEVER posts directly to the GL. Returns the verified ProposalRecord and \
             clickable deep_link. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"entry_id\": \"JE-ADJ-01\", \"date\": \"2026-04-30\", \"lines\": [{\"account\": \"6520\", \"debit\": 500.00}, {\"account\": \"1590\", \"credit\": 500.00}]}.",
            object(journal_props, &["entry_id", "date", "lines"]),
        )
        .title("Propose manual journal entry")
        .annotations(stages),
        Tool::new(
            "propose_eco",
            "Stage a deterministically verified Engineering Change Order (part revision progression, acyclic BOM \
             redlines, and optional live 3D bomcad-fit clearance + bomcad-compare geometry diff verification) into \
             the tenant's Pending Review inbox (`proposal.created`). Fails closed if 3D bomcad-fit detects a clash \
             — NEVER directly mutates released revisions or BOMs. Returns the verified ProposalRecord and clickable \
             deep_link. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"eco_id\": \"ECO-2026-014\", \"part_id\": \"PM-0003\", \"from_revision\": \"A\", \"to_revision\": \"B\", \"reason\": \"Increase wall thickness 1 mm\"}.",
            object(eco_props, &["eco_id", "part_id", "from_revision", "to_revision", "reason"]),
        )
        .title("Propose Engineering Change Order")
        .annotations(stages),
    ]
}

/// Production LLM-Era MCP tools for CNC/Job Shop analysis, Live v2 MRP II & Supply Chain
/// (read + OMDU/STO/Substitute write-staging), and Read-Only SAP HANA Sandbox introspection.
pub(crate) fn cnc_mrp_hana_tools() -> Vec<Tool> {
    let reads = Annotations::reads();
    let stages = Annotations::stages();

    let mut remnants_props = books_location_properties();
    remnants_props.push(("part_id", text("Optional bar-stock part ID filter (e.g. \"6061-BAR-12FT\").")));
    remnants_props.push(("alloy", text("Optional alloy substring filter (e.g. \"17-4PH\", \"7075\", \"6061\").")));
    remnants_props.push(("status", text("Optional remnant status filter (e.g. \"available\", \"reserved\", \"consumed\", \"scrapped\").")));
    remnants_props.push(("min_length_in", decimal_input("Optional minimum remaining usable length in inches.")));
    remnants_props.push(("dfars_only", json!({ "type": "boolean", "description": "When true, return only DFARS-compliant melt-country remnants (default false)." })));
    remnants_props.push(("limit", json!({ "type": "integer", "minimum": 1, "maximum": 500, "description": "Maximum remnants to return (default 100)." })));

    let mut wo_cost_props = books_location_properties();
    wo_cost_props.push(("work_order_id", text("Work order identifier (e.g. \"WO-2026-009\").")));
    wo_cost_props.push(("quoted_revenue", decimal_input("Optional quoted selling revenue override for margin comparison.")));
    wo_cost_props.push(("quoted_cost_total", decimal_input("Optional total quoted cost override.")));
    wo_cost_props.push((
        "quoted_breakdown",
        json!({
            "type": "object",
            "description": "Optional per-element quoted cost baseline ({ material, labor, machine_overhead, outside_process, scrap, tooling }).",
            "properties": {
                "material": decimal_input("Quoted material cost."),
                "labor": decimal_input("Quoted labor cost."),
                "machine_overhead": decimal_input("Quoted machine overhead cost."),
                "outside_process": decimal_input("Quoted outside processing cost."),
                "scrap": decimal_input("Quoted scrap allowance cost."),
                "tooling": decimal_input("Quoted consumable tooling cost.")
            }
        }),
    ));

    let mut coc_props = books_location_properties();
    coc_props.push(("work_order_id", text("Work order identifier to validate Certificate of Conformance (CoC) inspection readiness for.")));

    let mut blast_props = books_location_properties();
    blast_props.push(("eco_id", text("Engineering Change Order identifier (e.g. \"ECO-2026-014\").")));
    blast_props.push(("part_id", text("Primary part ID affected by the ECO.")));
    blast_props.push(("from_revision", text("Current released revision (e.g. \"A\").")));
    blast_props.push(("to_revision", text("Target new revision (e.g. \"B\").")));
    blast_props.push(("plant", text("Optional plant code (defaults to tenant primary plant).")));
    blast_props.push(("title", text("Optional ECO title.")));
    blast_props.push(("description", text("Optional ECO description.")));
    blast_props.push(("reason", json!({ "enum": ["safety", "quality_defect", "regulatory_compliance", "customer_request", "design_improvement", "cost_reduction", "supplier_obsolescence"], "description": "Engineering driver controlling mandatory vs optional cutover disposition." })));
    blast_props.push(("interchangeability", json!({ "enum": ["interchangeable", "backward_compatible", "non_interchangeable"], "description": "Form-fit-function interchangeability between from_revision and to_revision." })));
    blast_props.push(("process_kind", json!({ "enum": ["subtractive_cnc", "additive_print", "assembly"], "description": "Physical manufacturing process (subtractive_cnc forces scrap on added solid volume past affected op)." })));
    blast_props.push(("wbs_id", text("Optional ETO WBS element ID for Q-stock scoping.")));
    blast_props.push(("effective_date", text("Optional effective date in ISO YYYY-MM-DD format.")));
    blast_props.push(("currency", text("Optional 3-letter ISO currency code (default \"USD\").")));
    blast_props.push(("before_scene_path", text("Optional absolute path to the before-revision 3D CAD file (.step/.stl/.3mf/.glb/.mesh).")));
    blast_props.push(("after_scene_path", text("Optional absolute path to the after-revision 3D CAD file (.step/.stl/.3mf/.glb/.mesh).")));
    blast_props.push(("before_bom", json!({ "type": "array", "description": "Optional before-revision BOM lines.", "items": { "type": "object", "additionalProperties": true } })));
    blast_props.push(("after_bom", json!({ "type": "array", "description": "Optional after-revision BOM lines.", "items": { "type": "object", "additionalProperties": true } })));
    blast_props.push(("before_unit_cost", decimal_input("Optional before-revision unit cost.")));
    blast_props.push(("after_unit_cost", decimal_input("Optional after-revision unit cost.")));
    blast_props.push(("rework_cost_per_unit", decimal_input("Optional estimated rework cost per unit.")));
    blast_props.push(("affected_op_seq", json!({ "type": "integer", "minimum": 1, "description": "Optional routing operation sequence where changed geometry is machined." })));
    blast_props.push(("wip_op_splits", json!({ "type": "object", "additionalProperties": true, "description": "Optional map of work_order_id -> { affected_op_seq, qty_past_affected_op, qty_raw_unstarted }." })));
    blast_props.push(("replacement_bar_stock_unit_cost", decimal_input("Optional replacement bar-stock unit cost for Customer Change Order Delta.")));
    blast_props.push(("change_order_setup_reprogram_fee", decimal_input("Optional CAM reprogramming & fixture setup fee.")));
    blast_props.push(("change_order_markup_pct", decimal_input("Optional quote markup percentage (e.g. 25 for 25%).")));
    blast_props.push(("include_all_company_plants", json!({ "type": "boolean", "description": "Scan stock/POs/WOs across all plants in company (default true)." })));
    blast_props.push(("cancel_open_pos_for_resourcing", json!({ "type": "boolean", "description": "Recommend PO cancellation instead of revision amendment when re-sourcing (default false)." })));

    let mut md04_props = books_location_properties();
    md04_props.push(("plant", text("Optional plant code filter (e.g. \"US-01\").")));
    md04_props.push(("part_id", text("Optional exact part ID filter for a single material's MD04 Stock/Requirements list.")));
    md04_props.push(("planning_date", text("Optional planning date in ISO YYYY-MM-DD format (default today UTC).")));
    md04_props.push(("limit", json!({ "type": "integer", "minimum": 1, "maximum": 200, "description": "Maximum MD04 lists to return (default 50, max 200)." })));
    md04_props.push(("offset", json!({ "type": "integer", "minimum": 0, "description": "Pagination offset (default 0)." })));

    let mut md07_props = books_location_properties();
    md07_props.push(("plant", text("Optional plant code filter.")));
    md07_props.push(("mrp_controller", text("Optional SAP DISPO MRP controller code filter (e.g. \"M01\").")));
    md07_props.push(("planning_date", text("Optional planning date in ISO YYYY-MM-DD format (default today UTC).")));

    let mut pegging_props = books_location_properties();
    pegging_props.push(("doc_id", text("Supply or planned-order document ID to trace upward to root Sales Orders / WBS / PIR demands (e.g. \"PO-100-L1\", \"WO-50\", \"PLO-1\").")));
    pegging_props.push(("plant", text("Optional plant code filter.")));
    pegging_props.push(("planning_date", text("Optional planning date in ISO YYYY-MM-DD format (default today UTC).")));

    let mut resch_props = proposal_common_properties();
    resch_props.push(("action", json!({ "enum": ["reschedule_po", "cancel_po", "reschedule_wo"], "description": "OMDU action kind: reschedule_po (OMDU 10/15), cancel_po (OMDU 20), or reschedule_wo." })));
    resch_props.push(("plant", text("Optional plant code.")));
    resch_props.push(("po_id", text("Purchase Order ID (required for reschedule_po and cancel_po).")));
    resch_props.push(("line_no", json!({ "type": "integer", "minimum": 1, "description": "Optional specific PO line number to reschedule." })));
    resch_props.push(("new_expected_delivery", text("Target delivery date in ISO YYYY-MM-DD format (required for reschedule_po).")));
    resch_props.push(("previous_expected_delivery", text("Optional previous PO delivery date for audit diff.")));
    resch_props.push(("work_order_id", text("Work Order ID (required for reschedule_wo).")));
    resch_props.push(("new_planned_start", text("Target planned start date in ISO YYYY-MM-DD format (required for reschedule_wo).")));
    resch_props.push(("new_planned_due", text("Target planned due date in ISO YYYY-MM-DD format (required for reschedule_wo).")));
    resch_props.push(("previous_planned_due", text("Optional previous WO due date for audit diff.")));
    resch_props.push(("reason", text("Optional MRP exception / planner rationale.")));

    let mut sto_props = proposal_common_properties();
    sto_props.push(("sto_id", text("Optional Stock Transfer Order ID.")));
    sto_props.push(("from_company", text("Optional supplying company code (defaults to tenant company).")));
    sto_props.push(("from_plant", text("Supplying source plant code with verified unrestricted stock (Project Q-Stock strictly excluded).")));
    sto_props.push(("from_storage_location", text("Optional source storage location.")));
    sto_props.push(("to_company", text("Optional receiving company code (defaults to tenant company).")));
    sto_props.push(("to_plant", text("Receiving destination plant code.")));
    sto_props.push(("to_storage_location", text("Optional destination storage location.")));
    sto_props.push(("part_id", text("Part ID to transfer.")));
    sto_props.push(("quantity", decimal_input("Positive transfer quantity (> 0).")));
    sto_props.push(("due_date", text("Optional target arrival date in ISO YYYY-MM-DD format.")));
    sto_props.push(("segment", text("Optional planning segment (e.g. \"plant_unrestricted\" or \"project_wbs:WBS-1\").")));

    let mut sub_props = proposal_common_properties();
    sub_props.push(("parent_part_id", text("Parent assembly part ID whose BOM is being updated.")));
    sub_props.push(("original_part_id", text("Original BOM component part ID being replaced.")));
    sub_props.push(("substitute_part_id", text("Candidate substitute part ID (must differ from original_part_id).")));
    sub_props.push(("plant", text("Optional plant code.")));
    sub_props.push(("qty_per", decimal_input("Optional positive quantity per parent unit.")));
    sub_props.push(("measured_min_gap_mm", json!({ "type": "number", "description": "Pre-measured minimum clearance in mm (must be >= 0) when cad_project is not supplied." })));
    sub_props.push(("measured_interference_mm3", json!({ "type": "number", "description": "Pre-measured interference volume in mm³ (must be <= contact residue) when cad_project is not supplied." })));
    sub_props.push(("cad_project", text("Optional absolute path to a Bomcad CAD project folder for live 3D bomcad-fit clearance verification.")));
    sub_props.push(("cad_model", text("Optional model filename/part ID inside cad_project.")));
    sub_props.push(("fit_id", text("Optional [[fit]] ID in cad_project to measure via real bomcad-fit.")));
    sub_props.push(("fit_a", text("Optional moving solid name in cad_model (pair with fit_b).")));
    sub_props.push(("fit_b", text("Optional fixed solid name in cad_model (pair with fit_a).")));

    let mut hana_cov_props = books_location_properties();
    hana_cov_props.push(("custom_table", text("Optional specific Z* custom or raw preserved SAP table name to preview (e.g. \"ZBK_ECO_REDLINE\").")));
    hana_cov_props.push(("max_preview_rows", json!({ "type": "integer", "minimum": 1, "maximum": 100, "description": "Maximum inline preview rows per custom table (default 25, max 100)." })));

    let mut hana_lin_props = books_location_properties();
    hana_lin_props.push(("entity_kind", text("Entity kind for lineage lookup (e.g. \"item\", \"sales_order\", \"purchase_order\", or \"*\" wildcard).")));
    hana_lin_props.push(("entity_id", text("Bomcad entity ID or SAP key to retrieve raw SAP columns and ZZ_* append extensions for.")));
    hana_lin_props.push(("sap_table", text("Alternative to entity_id: SAP table name to list all lineage records for (e.g. \"MARA\", \"VBAP\").")));
    hana_lin_props.push(("limit", json!({ "type": "integer", "minimum": 1, "maximum": 200, "description": "Maximum lineage records to return (default 50, max 200)." })));

    let mut hana_search_props = books_location_properties();
    hana_search_props.push(("query", text("Case-insensitive search term across all preserved ZZ_* append columns and Z* custom tables (e.g. \"2B201\", \"REDLINE\", \"DIESEL\").")));
    hana_search_props.push(("limit", json!({ "type": "integer", "minimum": 1, "maximum": 200, "description": "Maximum extension hits to return (default 50, max 200)." })));

    let mut hana_cmp_props = books_location_properties();
    hana_cmp_props.push(("source_sqlite_path", text("Optional absolute path to a read-only SQLite HANA mirror for live source-vs-sandbox reconciliation.")));
    hana_cmp_props.push(("source_csv_dir", text("Optional absolute path to a HANA CSV export directory for live source-vs-sandbox reconciliation.")));

    vec![
        // 1. cnc_analyze_part
        Tool::new(
            "cnc_analyze_part",
            "Run deterministic 3D CNC manufacturability, OBB billet sizing, standard bar-stock recommendation, \
             hole/pocket/DFM feature extraction, alloy machinability (including 17-4PH, 7075-T6, 316L, 4140, \
             Ti-6Al-4V, Inconel 718), and lathe turning cycle-time analysis (`bomcad-query::cnc_analysis`) on a CAD \
             file (.step, .stp, .stl, .3mf, .glb, .obj, .mesh). \
             Example: {\"scene\": \"/path/to/bracket.step\", \"alloy\": \"17-4PH\", \"display_units\": \"imperial\"}.",
            object(
                vec![
                    ("scene", text("Absolute path to a 3D CAD file (.step, .stp, .stl, .3mf, .glb, .obj, .mesh).")),
                    ("project", text("Alternative to `scene`: absolute path to a Bomcad CAD project folder (use with `model`).")),
                    ("model", text("Model filename or part stem inside `project` when `scene` is omitted.")),
                    ("alloy", text("Optional alloy preset (e.g. \"6061-T6\", \"7075-T6\", \"2024-T3\", \"304\", \"316L\", \"17-4PH\", \"1018\", \"4140\", \"Ti-6Al-4V\", \"C360\", \"Delrin\", \"Inconel 718\").")),
                    ("display_units", json!({ "enum": ["imperial", "metric"], "description": "Display unit convention for billet sizing and dimensions (default \"imperial\")." })),
                    ("facing_per_side_mm", json!({ "type": "number", "minimum": 0, "description": "Optional XY facing allowance per side in mm (default 1.5875 mm = 1/16 in)." })),
                    ("saw_kerf_mm", json!({ "type": "number", "minimum": 0, "description": "Optional saw kerf allowance in mm (default 3.175 mm = 1/8 in)." })),
                    ("workholding_grip_mm", json!({ "type": "number", "minimum": 0, "description": "Optional Z vise-jaw/hat grip allowance in mm (default 3.175 mm = 1/8 in)." })),
                    ("round_to_standard_imperial_stock", json!({ "type": "boolean", "description": "Snap recommended billet up to standard US imperial bar stock sizes (default true)." })),
                ],
                &[],
            ),
        )
        .title("Analyze 3D part for CNC machining")
        .annotations(reads),
        // 2. cnc_analyze_gcode
        Tool::new(
            "cnc_analyze_gcode",
            "Parse and analyze Fanuc/Haas/Mazak/Siemens NC G-code programs (`bomcad-print::nc_gcode`) from a file \
             (`path`) or inline text (`gcode`): extracts tool table, spindle RPMs, feed rates, Z-depths, rapid vs \
             cutting distances, estimated cycle time, and verifies CAD SHA-256 staleness (`cad_path` or \
             `expected_cad_sha256`). Example: {\"path\": \"/path/to/O1042.nc\", \"cad_path\": \"/path/to/bracket.step\"}.",
            object(
                vec![
                    ("path", text("Absolute path to an NC G-code file (.nc, .tap, .gcode, .ngc).")),
                    ("gcode", text("Alternative to `path`: inline G-code program text.")),
                    ("cad_path", text("Optional absolute path to the linked 3D CAD file to verify embedded CAD SHA-256 staleness.")),
                    ("expected_cad_sha256", text("Optional expected hex SHA-256 digest of the linked CAD revision.")),
                    ("rapid_rate_mm_per_min", json!({ "type": "number", "exclusiveMinimum": 0, "description": "Optional rapid traverse rate in mm/min (default 25400 = 1000 IPM)." })),
                    ("tool_change_seconds", json!({ "type": "number", "minimum": 0, "description": "Optional ATC tool swap duration in seconds (default 9.0)." })),
                    ("default_units", json!({ "enum": ["inch", "mm"], "description": "Fallback units before G20/G21 (default \"inch\")." })),
                    ("fallback_feed_mm_per_min", json!({ "type": "number", "exclusiveMinimum": 0, "description": "Optional fallback cutting feed rate in mm/min." })),
                ],
                &[],
            ),
        )
        .title("Analyze CNC G-code and CAD staleness")
        .annotations(reads),
        // 3. remnants_list
        Tool::new(
            "remnants_list",
            "List live bar-stock remnants projected from `RemnantLedger` and `StockLedger::unified_stock_positions` \
             in a tenant's `TenantDb`, including remaining usable length, saw kerf, valuation, rack location, heat \
             number, MTR attachment, and DFARS melt-country compliance. \
             Example: {\"tenant_dir\": \"/path/to/tenants/cnc-shop\", \"alloy\": \"17-4PH\", \"dfars_only\": true}.",
            object(remnants_props, &[]),
        )
        .title("List live bar-stock remnants")
        .annotations(reads),
        // 4. quote_matrix_evaluate
        Tool::new(
            "quote_matrix_evaluate",
            "Evaluate a multi-quantity CNC job-shop RFQ pricing matrix (`JobQuoteCostModelV2`) across mutually \
             exclusive quantity tiers (never summed): amortizes setup + CAM/FAI NRE, prices attended vs lights-out \
             spindle hours, carbide tooling wear, primary + multi-step outside-processing min-lot floors, material \
             scrap factor, and target gross margin. \
             Example: {\"part_id\": \"PM-0003\", \"material_per_pc_with_kerf\": 14.50, \"setup_hours\": 2.5, \"setup_rate_per_hr\": 110, \"cam_nre_flat\": 250, \"cycle_minutes_per_pc\": 18, \"machine_rate_per_hr\": 95, \"outside_process_min_lot_charge\": 150, \"outside_process_per_pc\": 4.50, \"material_scrap_factor\": 0.05, \"target_margin_pct\": 35, \"qtys\": [5, 25, 100, 500]}.",
            object(
                vec![
                    ("part_id", text("Quoted part identifier.")),
                    ("revision", text("Optional part revision (default \"A\").")),
                    ("currency", text("Optional 3-letter ISO currency code (default \"USD\").")),
                    ("material_per_pc_with_kerf", decimal_input("Raw material cost per piece including saw kerf / bar drop.")),
                    ("setup_hours", decimal_input("Optional fixed machine setup hours per lot.")),
                    ("setup_rate_per_hr", decimal_input("Optional dedicated setup programmer/technician hourly rate.")),
                    ("cam_nre_flat", decimal_input("Optional flat one-time CAM programming / soft-jaw fixturing NRE cost.")),
                    ("fai_nre_flat", decimal_input("Optional AS9102 FAI / CMM programming flat NRE cost.")),
                    ("cycle_minutes_per_pc", decimal_input("Optional attended machining cycle minutes per piece.")),
                    ("machine_rate_per_hr", decimal_input("Optional attended machine + operator hourly rate.")),
                    ("unattended_spindle_minutes_per_pc", decimal_input("Optional lights-out / unattended spindle minutes per piece.")),
                    ("unattended_spindle_rate_per_hr", decimal_input("Optional lights-out / unattended spindle hourly rate.")),
                    ("tooling_cost_per_part", decimal_input("Optional consumable carbide insert / tooling wear cost per part.")),
                    ("outside_process_min_lot_charge", decimal_input("Optional primary outside process minimum lot floor (e.g. anodize min lot).")),
                    ("outside_process_per_pc", decimal_input("Optional primary outside process per-piece rate.")),
                    ("extra_outside_processes", json!({ "type": "array", "description": "Optional additional outside-process steps ({ name, min_lot_charge, per_pc_rate, lead_days? }).", "items": { "type": "object", "additionalProperties": true } })),
                    ("material_scrap_factor", decimal_input("Optional fractional scrap factor in [0, 1) (e.g. 0.05 = 5%).")),
                    ("target_margin_pct", decimal_input("Target gross margin percentage points in [0, 100) (e.g. 35 for 35%).")),
                    ("lead_days_base", json!({ "type": "integer", "minimum": 0, "description": "Optional base lead time in days (default 10)." })),
                    ("qtys", json!({ "type": "array", "minItems": 1, "items": { "type": "integer", "minimum": 1 }, "description": "Positive integer quantity-break tiers to evaluate independently (e.g. [5, 25, 100, 500])." })),
                ],
                &["part_id", "material_per_pc_with_kerf", "target_margin_pct", "qtys"],
            ),
        )
        .title("Evaluate CNC Qty-Break quote matrix")
        .annotations(reads),
        // 5. work_order_costing
        Tool::new(
            "work_order_costing",
            "Compute the live Quoted-vs-Actual `JobCostingSheet` for a manufacturing Work Order directly from \
             `TenantDb` (`OpsEngine` + `EventStore`), aggregating net material (less bar remnant credits), setup vs \
             run labor, machine overhead, lights-out spindle hours, outside processing (5020/1315), scrap (5120), \
             tooling (6410), effective shop rate per hour, and per-element variances. \
             Example: {\"tenant_dir\": \"/path/to/tenants/cnc-shop\", \"work_order_id\": \"WO-2026-009\"}.",
            object(wo_cost_props, &["work_order_id"]),
        )
        .title("Compute live work-order job costing")
        .annotations(reads),
        // 6. quality_coc_status
        Tool::new(
            "quality_coc_status",
            "Evaluate fail-closed Certificate of Conformance (CoC) inspection readiness (`QualityEngine::validate_coc_readiness`) \
             for a Work Order directly from `TenantDb`: verifies physical inspection evidence exists (blocking with \
             `COC_EVIDENCE_MISSING` if uninspected or `COC_INSPECTION_FAILED` if rejected), lists recorded \
             inspections, calibrated gauges, and open NCRs. \
             Example: {\"tenant_dir\": \"/path/to/tenants/cnc-shop\", \"work_order_id\": \"WO-2026-009\"}.",
            object(coc_props, &["work_order_id"]),
        )
        .title("Check work-order CoC quality readiness")
        .annotations(reads),
        // 7. eco_blast_radius
        Tool::new(
            "eco_blast_radius",
            "Run the live 3D CAD + ERP ECO Blast-Radius Analyzer (`bomcad-ecm::compute_blast_radius`) against a \
             tenant's live `StockLedger`, open Purchase Orders, open Work Orders, and optional before/after 3D CAD \
             models: quantifies subtractive-CNC rework impossibility, per-op WIP splits, scrap write-offs, Customer \
             Change Order quote delta, and concrete disposition actions. \
             Example: {\"tenant_dir\": \"/path/to/tenants/cnc-shop\", \"eco_id\": \"ECO-2026-014\", \"part_id\": \"PM-0003\", \"from_revision\": \"A\", \"to_revision\": \"B\", \"process_kind\": \"subtractive_cnc\"}.",
            object(blast_props, &["eco_id", "part_id", "from_revision", "to_revision"]),
        )
        .title("Compute live ECO blast radius")
        .annotations(reads),
        // 8. mrp_md04
        Tool::new(
            "mrp_md04",
            "Run live SAP-grade multi-plant MRP II (`run_mrp_v2`) directly over `TenantDb` (`MasterStore`, \
             `StockLedger` with Q/E/O/InTransit isolation, batch FEFO `vfdat`, open POs/PRs/STOs/WOs/RESB/SOs/PIRs, \
             EORD source lists, EQUK quota arrangements, and firmed PLOs) and return paginated `MD04` \
             Stock/Requirements lists, planned orders, and OMDU exceptions. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"part_id\": \"PM-0001\"}.",
            object(md04_props, &[]),
        )
        .title("Query live MRP II MD04 list")
        .annotations(reads),
        // 9. mrp_md07
        Tool::new(
            "mrp_md07",
            "Run live multi-plant MRP II and build the SAP `MD07` Collective MRP Controller Exception Cockpit \
             (`build_md07_cockpit`) together with persisted exception triage records from `TenantDb`, filterable by \
             plant and `mrp_controller` (`DISPO`). \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"mrp_controller\": \"M01\"}.",
            object(md07_props, &[]),
        )
        .title("Query live MRP II MD07 cockpit")
        .annotations(reads),
        // 10. mrp_pegging
        Tool::new(
            "mrp_pegging",
            "Trace any supply or planned-order document (`PO-*-L*`, `WO-*`, `PLO-*`, `STO-*`) upward through \
             multi-level BOM explosion to its exact root Sales Order, ETO WBS, or PIR forecast demands \
             (`trace_supply_to_root_demands`). \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"doc_id\": \"PLO-1\"}.",
            object(pegging_props, &["doc_id"]),
        )
        .title("Trace MRP multi-level upward pegging")
        .annotations(reads),
        // 11. propose_mrp_reschedule (write-staging)
        Tool::new(
            "propose_mrp_reschedule",
            "Stage a deterministically verified MRP II OMDU reschedule or cancellation proposal (`reschedule_po`, \
             `cancel_po`, or `reschedule_wo`) into the tenant's Pending Review inbox (`ProposalBus::propose`) for \
             1-click human approval — NEVER mutates POs or WOs directly. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"action\": \"reschedule_po\", \"po_id\": \"PO-100\", \"new_expected_delivery\": \"2026-06-10\", \"reason\": \"OMDU 10 expedite for SO-501\"}.",
            object(resch_props, &["action"]),
        )
        .title("Propose MRP OMDU reschedule/cancel")
        .annotations(stages),
        // 12. propose_stock_transfer (write-staging)
        Tool::new(
            "propose_stock_transfer",
            "Stage a deterministically verified `SOBSL=40` cross-plant Stock Transfer Order (`StockTransferPayload`) \
             into the tenant's Pending Review inbox (`ProposalBus::propose`). Verifies live source plant unrestricted \
             stock (STRICTLY excluding Project Q-Stock) and fails closed with 0 events if stock is insufficient. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"from_plant\": \"US-01\", \"to_plant\": \"MX-01\", \"part_id\": \"PM-0003\", \"quantity\": 10}.",
            object(sto_props, &["from_plant", "to_plant", "part_id", "quantity"]),
        )
        .title("Propose cross-plant stock transfer (STO)")
        .annotations(stages),
        // 13. propose_bom_substitute (write-staging)
        Tool::new(
            "propose_bom_substitute",
            "Stage a deterministically verified BOM substitute swap (`BomSubstitutePayload`) into the tenant's \
             Pending Review inbox (`ProposalBus::propose`), gated by either live 3D `bomcad-fit` clearance checking \
             (`cad_project` + `fit_id`/`fit_a`+`fit_b`) or verified `measured_min_gap_mm`/`measured_interference_mm3`. \
             Fails closed on any 3D clash or missing clearance evidence. \
             Example: {\"tenant_dir\": \"/path/to/tenants/acme\", \"parent_part_id\": \"PM-0001\", \"original_part_id\": \"PM-0005\", \"substitute_part_id\": \"PM-0005-SS\", \"measured_min_gap_mm\": 0.45, \"measured_interference_mm3\": 0.0}.",
            object(sub_props, &["parent_part_id", "original_part_id", "substitute_part_id"]),
        )
        .title("Propose 3D-verified BOM substitute")
        .annotations(stages),
        // 14. hana_coverage
        Tool::new(
            "hana_coverage",
            "Read the SAP HANA Sandbox import coverage scorecard (`HanaSandboxStore::latest_coverage`), GDPR/policy \
             exclusions, 0L/2L/MBEW/TCURX/MANDT tie-out checks, and bounded inline previews (<= 100 rows) of \
             preserved `Z*` custom tables from `TenantDb` (strictly read-only). \
             Example: {\"tenant_dir\": \"/path/to/tenants/nhp-sandbox\", \"max_preview_rows\": 25}.",
            object(hana_cov_props, &[]),
        )
        .title("Read SAP HANA sandbox coverage")
        .annotations(reads),
        // 15. hana_lineage
        Tool::new(
            "hana_lineage",
            "Read lossless SAP source column lineage and `ZZ_*` append extension fields (`HanaSandboxStore::get_lineage` \
             / `list_lineage_for_table`) for a Bomcad entity or SAP table in a tenant's HANA Sandbox (strictly read-only). \
             Example: {\"tenant_dir\": \"/path/to/tenants/nhp-sandbox\", \"sap_table\": \"MARA\", \"limit\": 20}.",
            object(hana_lin_props, &[]),
        )
        .title("Read SAP HANA column lineage")
        .annotations(reads),
        // 16. hana_search_extensions
        Tool::new(
            "hana_search_extensions",
            "Search across every preserved SAP `ZZ_*` append column and every `Z*` custom table row \
             (`HanaSandboxStore::search_extensions`) in a tenant's HANA Sandbox (strictly read-only). \
             Example: {\"tenant_dir\": \"/path/to/tenants/nhp-sandbox\", \"query\": \"2B201\", \"limit\": 25}.",
            object(hana_search_props, &["query"]),
        )
        .title("Search SAP HANA ZZ_* extensions")
        .annotations(reads),
        // 17. hana_compare_source
        Tool::new(
            "hana_compare_source",
            "Reconcile live `TenantDb` HANA Sandbox balances (GL ACDOCA, open POs, open SOs, stock buckets) against \
             the baseline SAP HANA snapshot — or directly against a live read-only SQLite/CSV HANA mirror \
             (`compare_vs_source_live`) — proving exact source parity or surfacing real sandbox deltas (strictly read-only). \
             Example: {\"tenant_dir\": \"/path/to/tenants/nhp-sandbox\"}.",
            object(hana_cmp_props, &[]),
        )
        .title("Compare HANA sandbox vs source")
        .annotations(reads),
    ]
}
