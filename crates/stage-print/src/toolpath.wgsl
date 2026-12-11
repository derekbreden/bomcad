// A print's plate and toolpaths, after common.wgsl and surface.wgsl: drawn with the stage's
// frame (group 0) and lit as the stage lights a solid's faces.
//
// A bead is drawn as a low tent along its axis, turned to face the camera: its two edges lie on
// the bead's silhouette and its ridge on the point of its elliptical section (width by height)
// nearest the camera, reaching a half width past each end to overlap the next bead's. So beads
// cover one another as plastic would, with no depth written by the fragment and nothing
// discarded, and the GPU shades only what is seen. Its normal turns from the silhouette at its
// edges to the camera on its ridge, so it lights as a rounded bead. A bead a few pixels wide is
// one flat quad; one narrower than a pixel stays a pixel wide: a line.

struct Params {
  // The point move ends count from, mm (xyz); w unused.
  origin: vec4<f32>,
  // Where the first move starts, mm.
  start: vec4<f32>,
  // The bed's corners, mm: x, y of the low corner and of the high corner.
  bed: vec4<f32>,
  // Height low and high (mm), speed low and high (mm/s): what the ramps span.
  ranges: vec4<f32>,
  // The move in progress (or 0xffffffff), the share of it drawn (f32 bits), the colouring
  // (0 type, 1 height, 2 speed, 3 filament), the hidden groups (bits).
  state: vec4<u32>,
  // Linear colours: the groups, the features' shades (16 in 4), the filaments, the ramps.
  groups: array<vec4<f32>, 8>,
  shades: array<vec4<f32>, 4>,
  tools: array<vec4<f32>, 16>,
  height_ramp: array<vec4<f32>, 4>,
  speed_ramp: array<vec4<f32>, 4>,
  plate: array<vec4<f32>, 4>,
}

@group(3) @binding(0) var<uniform> params: Params;
// Every move: time (f32 bits), x | y << 16, z | layer << 16, width | height << 8 | kind << 16 |
// flags << 24. Ends in hundredths of a millimetre from `origin`.
@group(3) @binding(1) var<storage, read> moves: array<vec4<u32>>;
@group(3) @binding(2) var<storage, read> listed: array<u32>;
// Each arc: its move, its centre (f32 bits) and its sweep (f32 bits).
@group(3) @binding(3) var<storage, read> arcs: array<vec4<u32>>;
// Each arc piece: its arc, and its number | the arc's count of pieces << 16.
@group(3) @binding(4) var<storage, read> pieces: array<vec2<u32>>;
@group(3) @binding(5) var<storage, read> travels: array<u32>;

const MOVE_EXTRUDES: u32 = 1u;
const MOVE_ARC: u32 = 2u;
const NO_MOVE: u32 = 0xffffffffu;
// Group bits: as palette.rs numbers the groups.
const GROUP_PART: u32 = 0u;
const GROUP_SUPPORT: u32 = 1u;
const GROUP_INTERFACE: u32 = 2u;
const GROUP_BRIDGE: u32 = 3u;
const GROUP_SKIRT: u32 = 4u;
const GROUP_TOWER: u32 = 5u;
const GROUP_TRAVEL: u32 = 6u;
const BEAD_ROUGHNESS: f32 = 0.5;

fn group_of(feature: u32) -> u32 {
  switch feature {
    case 0u, 1u, 2u, 3u, 4u, 5u, 12u: { return GROUP_PART; }
    case 6u, 7u: { return GROUP_BRIDGE; }
    case 8u: { return GROUP_SUPPORT; }
    case 9u: { return GROUP_INTERFACE; }
    case 11u: { return GROUP_TOWER; }
    case 13u, 14u: { return GROUP_TRAVEL; }
    default: { return GROUP_SKIRT; }
  }
}

fn end_of(i: u32) -> vec3<f32> {
  let m = moves[i];
  let q = vec3<f32>(f32(m.y & 0xffffu), f32(m.y >> 16u), f32(m.z & 0xffffu));
  return params.origin.xyz + q * 0.01;
}

fn start_of(i: u32) -> vec3<f32> {
  if (i == 0u) {
    return params.start.xyz;
  }
  return end_of(i - 1u);
}

fn ended(i: u32) -> f32 {
  return bitcast<f32>(moves[i].x);
}

fn begun(i: u32) -> f32 {
  if (i == 0u) {
    return 0.0;
  }
  return ended(i - 1u);
}

fn ramp(stops: array<vec4<f32>, 4>, t: f32) -> vec3<f32> {
  let x = clamp(t, 0.0, 1.0) * 3.0;
  let i = u32(min(floor(x), 2.0));
  return mix(stops[i].rgb, stops[i + 1u].rgb, x - f32(i));
}

fn shade_of(feature: u32) -> f32 {
  return params.shades[feature / 4u][feature % 4u];
}

// The colour move `i` is drawn in, `length` mm long.
fn color_of(i: u32, length: f32, z: f32) -> vec3<f32> {
  let word = moves[i].w;
  let feature = (word >> 16u) & 15u;
  let tool = (word >> 20u) & 15u;
  switch params.state.z {
    case 1u: {
      return ramp(params.height_ramp, (z - params.ranges.x) / max(params.ranges.y - params.ranges.x, 1e-3));
    }
    case 2u: {
      let seconds = ended(i) - begun(i);
      let speed = select(0.0, length / seconds, seconds > 0.0);
      return ramp(params.speed_ramp, (speed - params.ranges.z) / max(params.ranges.w - params.ranges.z, 1e-3));
    }
    case 3u: {
      return params.tools[tool].rgb * shade_of(feature);
    }
    default: {
      return params.groups[group_of(feature)].rgb * shade_of(feature);
    }
  }
}

// Whether move `i` is hidden by the legend.
fn hidden(i: u32) -> bool {
  let feature = (moves[i].w >> 16u) & 15u;
  return (params.state.w & (1u << group_of(feature))) != 0u;
}

// How much of move `i` is drawn: all of it, or of the move in progress the share done.
fn share(i: u32) -> f32 {
  if (i == params.state.x) {
    return bitcast<f32>(params.state.y);
  }
  return 1.0;
}

// A bead as drawn: its axis (the centre of its section) from `a` to `b`, its width and height,
// its move, and what it is coloured by.
struct Bead {
  a: vec3<f32>,
  b: vec3<f32>,
  w: f32,
  h: f32,
  index: u32,
  // The whole move's length (mm) and the height of its end (mm), for colouring.
  length: f32,
  top: f32,
  shown: bool,
}

fn no_bead() -> Bead {
  var bead: Bead;
  bead.shown = false;
  return bead;
}

fn sized(i: u32, a_top: vec3<f32>, b_top: vec3<f32>, length: f32, top: f32) -> Bead {
  let word = moves[i].w;
  var bead: Bead;
  bead.w = f32(word & 255u) * 0.01;
  bead.h = f32((word >> 8u) & 255u) * 0.01;
  let down = vec3<f32>(0.0, 0.0, bead.h * 0.5);
  bead.a = a_top - down;
  bead.b = b_top - down;
  bead.index = i;
  bead.length = length;
  bead.top = top;
  bead.shown = bead.w > 0.0 && bead.h > 0.0 && !hidden(i);
  return bead;
}

// The bead of straight move `i`.
fn straight(i: u32) -> Bead {
  if ((moves[i].w >> 24u) & (MOVE_EXTRUDES | MOVE_ARC)) != MOVE_EXTRUDES {
    return no_bead();
  }
  let a = start_of(i);
  let full = end_of(i);
  return sized(i, a, mix(a, full, share(i)), distance(a, full), full.z);
}

// The bead of arc piece `k`.
fn arc_piece(k: u32) -> Bead {
  let piece = pieces[k];
  let arc = arcs[piece.x];
  let i = arc.x;
  let j = f32(piece.y & 0xffffu);
  let n = f32(piece.y >> 16u);
  let t0 = j / n;
  let t1 = min((j + 1.0) / n, share(i));
  if (t1 <= t0) {
    return no_bead();
  }
  let centre = vec2<f32>(bitcast<f32>(arc.y), bitcast<f32>(arc.z));
  let sweep = bitcast<f32>(arc.w);
  let a = start_of(i);
  let b = end_of(i);
  let r0 = distance(a.xy, centre);
  let r1 = distance(b.xy, centre);
  let angle0 = atan2(a.y - centre.y, a.x - centre.x);
  let at = vec2<f32>(t0, t1);
  let angles = angle0 + sweep * at;
  let radii = mix(vec2<f32>(r0), vec2<f32>(r1), at);
  let zs = mix(vec2<f32>(a.z), vec2<f32>(b.z), at);
  let p0 = vec3<f32>(centre + radii.x * vec2<f32>(cos(angles.x), sin(angles.x)), zs.x);
  let p1 = vec3<f32>(centre + radii.y * vec2<f32>(cos(angles.y), sin(angles.y)), zs.y);
  return sized(i, p0, p1, abs(sweep) * 0.5 * (r0 + r1), b.z);
}

// A bead as the camera sees it: its axis, its section's axes (across, level with the bed, and
// up out of it), and in the section the direction toward the camera (`q`) and across the
// silhouette (`p`), the silhouette's half width, how far it is drawn, how far its ends reach and
// how far its nearest point stands toward the camera.
struct Seen {
  axis: vec3<f32>,
  side: vec3<f32>,
  lift: vec3<f32>,
  length: f32,
  q: vec2<f32>,
  p: vec2<f32>,
  half: f32,
  drawn: f32,
  reach: f32,
  rise: f32,
  // Under a few pixels wide: drawn flat, with square ends.
  small: bool,
}

// Millimetres a pixel spans at `p`.
fn pixel_at(p: vec3<f32>) -> f32 {
  let scale = 2.0 / (view.proj[1][1] * view.screen.y);
  if (view.eye.w > 0.5) {
    return scale * max(-(view.view * vec4<f32>(p, 1.0)).z, 1e-3);
  }
  return scale;
}

// Beads narrower than this many pixels are drawn flat.
const SMALL_PX: f32 = 4.0;

fn seen_of(bead: Bead) -> Seen {
  var s: Seen;
  let d = bead.b - bead.a;
  s.length = length(d);
  s.axis = d / max(s.length, 1e-6);
  var side = cross(s.axis, vec3<f32>(0.0, 0.0, 1.0));
  if (dot(side, side) < 1e-8) {
    side = vec3<f32>(1.0, 0.0, 0.0);
  }
  s.side = normalize(side);
  s.lift = cross(s.side, s.axis);
  let middle = (bead.a + bead.b) * 0.5;
  var v = view.back.xyz;
  if (view.eye.w > 0.5) {
    v = normalize(view.eye.xyz - middle);
  }
  var q = vec2<f32>(dot(v, s.side), dot(v, s.lift));
  if (dot(q, q) < 1e-8) {
    q = vec2<f32>(0.0, 1.0);
  }
  s.q = normalize(q);
  s.p = vec2<f32>(-s.q.y, s.q.x);
  let ha = bead.w * 0.5;
  let hb = bead.h * 0.5;
  s.half = sqrt(ha * ha * s.p.x * s.p.x + hb * hb * s.p.y * s.p.y);
  let pixel = pixel_at(middle);
  s.drawn = max(s.half, pixel * 0.5);
  s.reach = max(ha, pixel * 0.5);
  s.small = s.drawn * 2.0 < pixel * SMALL_PX;
  s.rise = select(sqrt(ha * ha * s.q.x * s.q.x + hb * hb * s.q.y * s.q.y), 0.0, s.small);
  return s;
}

struct BeadOut {
  @builtin(position) clip: vec4<f32>,
  // The bead's normal, as its section's at this point of the tent.
  @location(0) normal: vec3<f32>,
  @location(1) depth: f32,
  @location(2) @interpolate(flat) color: vec3<f32>,
}

fn nothing() -> BeadOut {
  var o: BeadOut;
  o.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
  return o;
}

// Point `corner` of a bead's tent, which reaches a half width past each end: 0 to 3 its edges
// at the start and end, 4 and 5 its ridge at the start and end. A small bead folds the ridge
// onto its left edge, leaving one flat quad.
fn bead_corner(bead: Bead, corner: u32) -> BeadOut {
  if (!bead.shown) {
    return nothing();
  }
  let s = seen_of(bead);
  if (s.length < 1e-4) {
    return nothing();
  }
  let end = corner == 2u || corner == 3u || corner == 5u;
  let along = select(-s.reach, s.length + s.reach, end);
  var across = select(-1.0, 1.0, corner == 1u || corner == 3u);
  var up = 0.0;
  if (corner >= 4u) {
    across = select(0.0, -1.0, s.small);
    up = 1.0;
  }
  let across_dir = s.side * s.p.x + s.lift * s.p.y;
  let toward = s.side * s.q.x + s.lift * s.q.y;
  let world = bead.a + s.axis * along + across_dir * (across * s.drawn) + toward * (up * s.rise);
  // The section's normal: toward the camera on the ridge, turning out to the silhouette at the
  // edges; a small bead, with no ridge, turns less so its middle still faces the camera.
  let tilt = select(EDGE_TILT, SMALL_TILT, s.small);
  var o: BeadOut;
  o.clip = view.view_proj * vec4<f32>(world, 1.0);
  o.normal = select(across_dir * across + toward * tilt, toward, up > 0.5 && !s.small);
  o.depth = -(view.view * vec4<f32>(world, 1.0)).z;
  o.color = color_of(bead.index, bead.length, bead.top);
  return o;
}

// How far toward the camera a bead's normal leans at its edges: a little on a bead drawn with its
// ridge, more on a flat one.
const EDGE_TILT: f32 = 0.3;
const SMALL_TILT: f32 = 1.4;

@vertex
fn vs_listed(@builtin(instance_index) instance: u32, @builtin(vertex_index) corner: u32) -> BeadOut {
  let i = listed[instance];
  return bead_corner(straight(i), corner);
}

@vertex
fn vs_direct(@builtin(instance_index) instance: u32, @builtin(vertex_index) corner: u32) -> BeadOut {
  return bead_corner(straight(instance), corner);
}

@vertex
fn vs_arc(@builtin(instance_index) instance: u32, @builtin(vertex_index) corner: u32) -> BeadOut {
  return bead_corner(arc_piece(instance), corner);
}

@fragment
fn fs_bead(in: BeadOut) -> @location(0) vec4<f32> {
  let n = normalize(in.normal);
  let roughness = clamp(length(fwidth(n)) * 0.5, 0.0, 0.5);
  var m: Material;
  m.color = vec4<f32>(in.color, 1.0);
  m.params = vec4<f32>(BEAD_ROUGHNESS, 0.0, 0.0, 1.0);
  let lit = standard(m, in.color, n, view.back.xyz, roughness);
  return vec4<f32>(fogged(srgb(tone_map(lit)), in.depth), 1.0);
}

struct LineOut {
  @builtin(position) clip: vec4<f32>,
  @location(0) depth: f32,
}

@vertex
fn vs_travel(@builtin(instance_index) instance: u32, @builtin(vertex_index) corner: u32) -> LineOut {
  var o: LineOut;
  o.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
  let i = travels[instance];
  if ((params.state.w & (1u << GROUP_TRAVEL)) != 0u) {
    return o;
  }
  let a = start_of(i);
  let b = mix(a, end_of(i), share(i));
  let d = b - a;
  if (dot(d, d) < 1e-8) {
    return o;
  }
  let middle = (a + b) * 0.5;
  var v = view.back.xyz;
  if (view.eye.w > 0.5) {
    v = normalize(view.eye.xyz - middle);
  }
  var across = cross(normalize(d), v);
  if (dot(across, across) < 1e-8) {
    return o;
  }
  across = normalize(across) * pixel_at(middle) * 0.6;
  let s = select(-1.0, 1.0, (corner & 1u) == 1u);
  let world = select(a, b, corner >= 2u) + across * s;
  o.clip = view.view_proj * vec4<f32>(world, 1.0);
  o.depth = -(view.view * vec4<f32>(world, 1.0)).z;
  return o;
}

@fragment
fn fs_travel(in: LineOut) -> @location(0) vec4<f32> {
  return vec4<f32>(fogged(srgb(params.groups[GROUP_TRAVEL].rgb), in.depth), 1.0);
}

struct PlateOut {
  @builtin(position) clip: vec4<f32>,
  @location(0) at: vec2<f32>,
  @location(1) depth: f32,
}

// The bed sits a hair under z 0, so the first layer's beads rest on it without touching.
const PLATE_DROP: f32 = 0.05;

@vertex
fn vs_plate(@builtin(vertex_index) corner: u32) -> PlateOut {
  let x = select(params.bed.x, params.bed.z, (corner & 1u) == 1u);
  let y = select(params.bed.y, params.bed.w, corner >= 2u);
  let world = vec3<f32>(x, y, -PLATE_DROP);
  var o: PlateOut;
  o.clip = view.view_proj * vec4<f32>(world, 1.0);
  o.at = vec2<f32>(x, y);
  o.depth = -(view.view * vec4<f32>(world, 1.0)).z;
  return o;
}

// How much of a line `width` pixels wide, every `every` mm, covers the pixel at `at`.
fn grid_line(at: vec2<f32>, every: f32, width: f32) -> f32 {
  let w = fwidth(at);
  let d = abs(fract(at / every + 0.5) - 0.5) * every / max(w, vec2<f32>(1e-6));
  let line = 1.0 - min(min(d.x, d.y) / width, 1.0);
  // Lines closer than a few pixels apart fade out rather than shimmer.
  let fade = clamp((every / max(w.x, w.y) - 3.0) / 6.0, 0.0, 1.0);
  return line * fade;
}

@fragment
fn fs_plate(in: PlateOut) -> @location(0) vec4<f32> {
  let minor = grid_line(in.at, 10.0, 1.0);
  let major = grid_line(in.at, 50.0, 1.2);
  let w = fwidth(in.at);
  let inside = min(in.at - params.bed.xy, params.bed.zw - in.at) / max(w, vec2<f32>(1e-6));
  let edge = 1.0 - clamp(min(inside.x, inside.y) / 1.5, 0.0, 1.0);
  var color = params.plate[0].rgb;
  color = mix(color, params.plate[1].rgb, minor);
  color = mix(color, params.plate[2].rgb, major);
  color = mix(color, params.plate[3].rgb, edge);
  return vec4<f32>(fogged(srgb(color), in.depth), 1.0);
}
