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
// `fn` is called on an engine thread; hop to the main thread before touching the interface.
typedef void (*BCEventFn)(void *context, const char *event_json);
void bc_engine_on_event(BCEngine *engine, BCEventFn fn, void *context);

// [quick]
void bc_free(char *text);
void bc_bytes_free(uint8_t *bytes, size_t length);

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
//   {"do": "select", "solids": "motor"}   or "picks": ["…"]; {"do": "select"} clears
//   {"do": "section.drag", "dx_px": .., "dy_px": ..}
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

#ifdef __cplusplus
}
#endif

#endif
