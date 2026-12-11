// Shared by every draw: the frame, the materials, and the output transform
// (three.js r170: ACES filmic at exposure 0.6, sRGB encoding, then the fog mixed in sRGB).

struct View {
  view_proj: mat4x4<f32>,
  view: mat4x4<f32>,
  proj: mat4x4<f32>,
  // xyz the camera; w is 1 for a perspective camera, 0 for an orthographic one.
  eye: vec4<f32>,
  // Unit vector from the scene toward the camera.
  back: vec4<f32>,
  // width, height, near, far
  screen: vec4<f32>,
  // near, far, on, strength
  fog: vec4<f32>,
  fog_color: vec4<f32>,
  // The contact shadow's centre (z is its height), its half extents (xy) and its opacity (z).
  shadow_center: vec4<f32>,
  shadow_half: vec4<f32>,
  // World centre and reciprocal span of the overhead softbox's depth map.
  light: vec4<f32>,
  // Centre, middle and edge colours, sRGB-encoded.
  backdrop: array<vec4<f32>, 3>,
  // Keep where dot(xyz, p) + w >= 0.
  clip: array<vec4<f32>, 8>,
  // x: clip planes in use, y: overhead shadow enabled, w: planes that also cut the ground.
  counts: vec4<u32>,
  // The translation MOVED draws move by, mm.
  moved: vec4<f32>,
  // Where the frame sits in the backdrop it continues: xy the offset of its top-left corner, zw
  // the backdrop's size, in pixels.
  backdrop_frame: vec4<f32>,
  // x: a wipe's divider, in pixels from the frame's left edge.
  wipe: vec4<f32>,
}

struct Material {
  // Linear RGB and opacity.
  color: vec4<f32>,
  // roughness, metalness, line width in pixels, back-face darkening
  params: vec4<f32>,
  // clearcoat, clearcoat roughness
  coat: vec4<f32>,
  // x: flag bits below
  flags: vec4<u32>,
}

const UNLIT: u32 = 1u;
const FRONT_ONLY: u32 = 2u;
const BACK_ONLY: u32 = 4u;
const NO_FOG: u32 = 8u;
const VERTEX_COLOR: u32 = 16u;
const NO_TONE_MAP: u32 = 32u;
const TEXTURE: u32 = 64u;
const MOVED: u32 = 128u;
const WIPE_BEFORE: u32 = 256u;
const WIPE_AFTER: u32 = 512u;

// On the far side of the wipe's divider from a draw's own, at pixel column `x`.
fn wiped(x: f32, flags: u32) -> bool {
  return ((flags & WIPE_BEFORE) != 0u && x >= view.wipe.x) || ((flags & WIPE_AFTER) != 0u && x < view.wipe.x);
}

// Where a draw in `flags` puts a point of its solid.
fn placed(p: vec3<f32>, flags: u32) -> vec3<f32> {
  return select(p, p + view.moved.xyz, (flags & MOVED) != 0u);
}

struct VertexAux {
  color: vec4<f32>,
  uv: vec4<f32>,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<storage, read> materials: array<Material>;
@group(0) @binding(2) var env_main: texture_cube<f32>;
@group(0) @binding(3) var env_extra: texture_cube_array<f32>;
@group(0) @binding(4) var linear_clamp: sampler;
@group(0) @binding(5) var shadow_map: texture_2d<f32>;
@group(0) @binding(6) var light_map: texture_depth_2d;
@group(0) @binding(7) var light_sampler: sampler_comparison;
@group(1) @binding(0) var surface_image: texture_2d<f32>;
@group(1) @binding(1) var surface_sampler: sampler;
// One solid's feature edges, six floats a segment (two ends), and its per-vertex colours and UVs.
@group(2) @binding(0) var<storage, read> segments: array<f32>;
@group(2) @binding(1) var<storage, read> vertex_aux: array<VertexAux>;

const PI: f32 = 3.141592653589793;

// Cut away by one of the first `planes` clip planes.
fn clipped_by(p: vec3<f32>, planes: u32) -> bool {
  for (var i = 0u; i < planes; i++) {
    let c = view.clip[i];
    if (dot(c.xyz, p) + c.w < 0.0) {
      return true;
    }
  }
  return false;
}

fn clipped(p: vec3<f32>) -> bool {
  return clipped_by(p, view.counts.x);
}

fn rrt_and_odt_fit(v: vec3<f32>) -> vec3<f32> {
  let a = v * (v + 0.0245786) - 0.000090537;
  let b = v * (0.983729 * v + 0.4329510) + 0.238081;
  return a / b;
}

// ACESFilmicToneMapping at toneMappingExposure 0.6, which the curve divides back out to 1.
fn tone_map(c: vec3<f32>) -> vec3<f32> {
  let aces_in = mat3x3<f32>(
    vec3<f32>(0.59719, 0.07600, 0.02840),
    vec3<f32>(0.35458, 0.90834, 0.13383),
    vec3<f32>(0.04823, 0.01566, 0.83777),
  );
  let aces_out = mat3x3<f32>(
    vec3<f32>(1.60475, -0.10208, -0.00327),
    vec3<f32>(-0.53108, 1.10813, -0.07276),
    vec3<f32>(-0.07367, -0.00605, 1.07602),
  );
  var color = aces_in * c;
  color = rrt_and_odt_fit(color);
  color = aces_out * color;
  return clamp(color, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn srgb(c: vec3<f32>) -> vec3<f32> {
  let lo = c * 12.92;
  let hi = pow(c, vec3<f32>(0.41666)) * 1.055 - vec3<f32>(0.055);
  return select(hi, lo, c <= vec3<f32>(0.0031308));
}

// three's Fog: smoothstep between near and far on view depth, mixed after encoding.
fn fogged(color: vec3<f32>, depth: f32) -> vec3<f32> {
  if (view.fog.z < 0.5) {
    return color;
  }
  let f = smoothstep(view.fog.x, view.fog.y, depth);
  return mix(color, view.fog_color.rgb, f * view.fog.w);
}

// An overhead softbox, seen obliquely so the light reaches into recesses.
const LIGHT_SLOPE = vec2<f32>(-0.09, 0.12);
fn light_position(world: vec3<f32>) -> vec3<f32> {
  let p = (world - view.light.xyz) * view.light.w;
  return vec3<f32>((p.xy - LIGHT_SLOPE * p.z) * vec2<f32>(1.0, -1.0), -p.z) + 0.5;
}

// Follow the receiving plane across a soft edge to keep a sloping face from shadowing itself.
fn shade_at(world: vec3<f32>, n: vec3<f32>) -> f32 {
  let p = light_position(world);
  let facing = dot(n, vec3<f32>(LIGHT_SLOPE, 1.0));
  let tilt = n.xy * vec2<f32>(1.0, -1.0) / max(0.18, facing);
  let texel = 1.0 / f32(textureDimensions(light_map).x);
  let bias = (0.15 + length(tilt) * 0.9) * texel;
  var sum = 0.0;
  for (var i = 0; i < 9; i++) {
    let offset = vec2<f32>(f32(i % 3) - 1.0, f32(i / 3) - 1.0);
    let d = offset * 1.65 * texel;
    let weight = (2.0 - abs(offset.x)) * (2.0 - abs(offset.y));
    sum += weight * textureSampleCompareLevel(light_map, light_sampler, p.xy + d, p.z - bias + dot(d, tilt));
  }
  return (1.0 - sum / 16.0) * smoothstep(0.0, 0.5, facing);
}
