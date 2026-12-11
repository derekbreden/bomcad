// bomcad.h: the C ABI between the Mac app and the engine (libbomcad_ffi.a).
//
// Text is UTF-8 and NUL-terminated. A `char *` or `uint8_t *` the engine returns belongs to
// the caller, who frees it with bc_free or bc_bytes_free. A NULL argument where text is
// expected is an error reply, never a crash; no function unwinds into the caller.
//
// Every function may be called from any thread. Functions marked [quick] return at once and
// may be called on the main thread; the rest may block and must not be.

#ifndef BOMCAD_H
#define BOMCAD_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct BCEngine BCEngine;
typedef struct BCView BCView;

// ── Engine ─────────────────────────────────────────────────────────────────────────────

// One per process. `options_json`: {"cache_dir": "/abs/path", "app_version": "1.0"}.
// The engine keeps its thumbnails, converted models and model history under cache_dir.
BCEngine *bc_engine_new(const char *options_json);
void bc_engine_free(BCEngine *engine);

// One request, one reply, as crates/service/API.md describes. Blocks until answered.
// The reply is always a JSON object with "ok".
char *bc_call(BCEngine *engine, const char *request_json);

// [quick] Things the engine reports by itself, as one JSON object each:
//   {"event": "view.changed", "view": 7}            a view has something new to draw
//   {"event": "view.loaded", "view": 7, ...}        what bc_view_show asked for is on screen
//   {"event": "view.failed", "view": 7, "error": {...}}
//   {"event": "thumb.ready", "project": "p1", "name": "...", "path": "/abs/x.png"}
//   {"event": "project.changed", "project": "p1", "changed": [...]}
//   {"event": "agent.request", ...}                 an agent asked something (for the activity list)
//   {"event": "step.converting", "file": "/abs/x.step"}  a STEP file is being read (see below)
//   {"event": "step.converted", "file": "/abs/x.step", "ok": true}
// `fn` is called on an engine thread; hop to the main thread before touching the interface.
typedef void (*BCEventFn)(void *context, const char *event_json);
void bc_engine_on_event(BCEngine *engine, BCEventFn fn, void *context);

// [quick]
void bc_free(char *text);
void bc_bytes_free(uint8_t *bytes, size_t length);

// ── STEP ───────────────────────────────────────────────────────────────────────────────
//
// STEP files hold exact surfaces; reading one means converting it to triangles first. Unless
// the app registers a converter, the engine runs `node step/import.mjs`, as the bomcad command
// does.

// Converts the STEP file at `step_path` into a flat scene file (crates/io/FORMATS.md) written
// at `out_path`. Returns true when the file is written; else writes why, in plain words, into
// `error` (NUL-terminated, at most `error_capacity` bytes) and returns false. Called on an
// engine thread, one conversion at a time, and may take as long as the conversion does.
typedef bool (*BCStepConvertFn)(void *context, const char *step_path, const char *out_path,
                                char *error, size_t error_capacity);

// [quick] Makes `fn` the way this process reads STEP files. Conversions are kept under the
// engine's cache_dir, keyed by the STEP file's digest and `version`, so each file converts once
// and again when it or `version` changes. `fn` and `context` are used until the process ends.
// "step.converting" and "step.converted" events bracket each conversion.
void bc_engine_set_step_converter(BCEngine *engine, const char *version, BCStepConvertFn fn,
                                  void *context);

// ── Views ──────────────────────────────────────────────────────────────────────────────
//
// A view draws one stage (3D, Print or Fit) into a CAMetalLayer. Geometry is shared between
// views: showing in a second view what a first already shows costs no memory and no time.

// [quick] `ca_metal_layer` is a CAMetalLayer *; the engine retains it. Returns the view; its
// number, used in events, is bc_view_id.
BCView *bc_view_new(BCEngine *engine, void *ca_metal_layer);
uint64_t bc_view_id(const BCView *view);
// [quick] Stops drawing and releases the layer. Geometry other views use stays.
void bc_view_free(BCView *view);

// [quick] The layer's drawable size in pixels, and pixels per point.
void bc_view_resize(BCView *view, uint32_t width_px, uint32_t height_px, double scale);

// [quick] What to show. Either a view of an open project,
//   {"project": "p1", "view": { ...a View, as in crates/link/LINKS.md... }}
// or one file by itself,
//   {"file": "/abs/path/bracket.stl"}
// Loading happens on engine threads; "view.loaded" or "view.failed" follows. Showing the same
// thing with different options (camera, hide, section, layer) changes what is drawn without
// reloading. `keep_camera: true` leaves the camera where it is.
void bc_view_show(BCView *view, const char *show_json);

// [quick] Pointer input. Positions and deltas are in pixels from the layer's top-left corner.
void bc_view_orbit(BCView *view, double dx_px, double dy_px);
void bc_view_pan(BCView *view, double dx_px, double dy_px);
// `factor` above 1 moves closer; the point under (x, y) stays under the pointer.
void bc_view_zoom(BCView *view, double factor, double x_px, double y_px);
// What a click here would pick gets its outline. Pass a negative x to clear.
void bc_view_hover(BCView *view, double x_px, double y_px, const char *mode);

// What is under a pixel. `mode`: "part", "face" or "edge". Reply:
//   {"hit": false}
//   {"hit": true, "solid": "motor", "part": "BVM-0003" (when the catalog knows),
//    "point": [x, y, z], "pick": "…pick text…", "label": "Motor · plane"}
char *bc_view_pick(BCView *view, double x_px, double y_px, const char *mode);

// Anything else a view can be told, as {"do": "...", ...}. Reply is {"ok": ...}.
//   {"do": "frame"}                       fit everything shown
//   {"do": "frame", "solids": "motor"}    fit these
//   {"do": "look", "view": "top"}         a named camera, animated
//   {"do": "look", "dir": [1, -1, 0]}     from this direction, +Z up, animated
//   {"do": "select", "solids": "motor"}   or "picks": ["…"]; {"do": "select"} clears
//   {"do": "section.drag", "dx_px": .., "dy_px": ..}
//   {"do": "camera"}   result {"view_proj": [16 numbers, column-major, world to clip], "width",
//                      "height", "dir", "up", "ortho", "box": {"min", "max"} or null,
//                      "section": {"at", "normal"} or null}: for marks drawn over the stage
//   {"do": "solids"}   result {"solids": [{"name", "shown"}]}: every solid, in name order
//   {"do": "play", "speed": 30}           Print: time runs; {"do": "pause"}
//   {"do": "pose", "pose": "apart"}       Fit
char *bc_view_command(BCView *view, const char *command_json);

// [quick] The view as it stands (camera, hidden solids, section, layer, …): the View that
// Copy Link writes and a relaunch restores.
char *bc_view_state(BCView *view);

// Draws one frame if anything changed since the last, and presents it. Call from the display
// link's thread. Returns true while an animation or a load is still under way, so the caller
// may stop its display link when this returns false and restart it on "view.changed".
bool bc_view_draw(BCView *view);

// The stage as PNG bytes, drawn off screen with the view's current state.
uint8_t *bc_view_png(BCView *view, uint32_t width_px, uint32_t height_px, size_t *out_length);

// ── Files, for Quick Look ──────────────────────────────────────────────────────────────
//
// One file by itself, with no engine and no window, reading only that file (so a sandboxed
// extension may call them). A model file is drawn from the parts list's camera direction,
// framed so all of it fits, on a clear background with its contact shadow; a sliced file
// (.gcode, .gcode.3mf) shows the slicer's plate picture, read without its G-code, or for a small
// file with none, its toolpath's outline. A file too large to draw within an extension's memory
// is refused before it is read. One picture is drawn at a time; a second caller waits.

// The picture as PNG bytes of exactly width_px × height_px (1 to 4096 a side), or NULL when the
// file cannot be drawn: unreadable, too large, or a sliced file with nothing to show.
uint8_t *bc_file_png(const char *path, uint32_t width_px, uint32_t height_px, size_t *out_length);

// What a person reads beneath the picture:
//   {"ok": true, "kind": "model", "solids": 3, "triangles": 5120, "size_mm": [x, y, z],
//    "line": "3 solids · 120 × 80 × 45 mm"}
//   {"ok": true, "kind": "print", "plates": 1, "layers": 40, "seconds": 286, "grams": 0.65,
//    "picture": true, "line": "40 layers · 4 min 46 s · 0.65 g filament"}
// A fact the file does not state is null and left out of "line". Else {"ok": false, "error"}.
char *bc_file_facts(const char *path);

#ifdef __cplusplus
}
#endif

#endif
