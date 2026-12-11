// A fit's clearance map and its tightest point, drawn over the stage's model. Follows
// shaders/common.wgsl, which gives group 0 (the frame) and the output transform.

struct Fit {
  // xyz: how far side a is drawn moved, mm. Instance 1 is side a's patch.
  moved: vec4<f32>,
  // The clearances where one colour gives way to the next, and the half-width of each step, mm.
  stops: vec4<f32>,
  // Cutting in, tighter than meant, as meant, looser than meant: linear RGB.
  colors: array<vec4<f32>, 4>,
  // xyz: the tightest point; w: the ring's radius in pixels.
  mark: vec4<f32>,
  // The tag's width and height in pixels, and the ring's line width; w: 1 when there is a tag.
  tag: vec4<f32>,
  // x: the clearance past which the map stops, mm, inside the band its triangles were kept in,
  // so its edge follows the clearance and not the triangles.
  limit: vec4<f32>,
}

@group(3) @binding(0) var<uniform> fit: Fit;
@group(3) @binding(1) var tag_image: texture_2d<f32>;
@group(3) @binding(2) var tag_sampler: sampler;

struct PatchIn {
  @location(0) position: vec3<f32>,
  @location(1) clearance: f32,
}

struct PatchOut {
  @builtin(position) clip: vec4<f32>,
  @location(0) world: vec3<f32>,
  @location(1) clearance: f32,
}

@vertex
fn vs_patch(v: PatchIn, @builtin(instance_index) side: u32) -> PatchOut {
  var o: PatchOut;
  let p = v.position + select(vec3<f32>(0.0), fit.moved.xyz, side == 1u);
  o.clip = view.view_proj * vec4<f32>(p, 1.0);
  o.world = p;
  o.clearance = v.clearance;
  return o;
}

// The colour of a clearance: each band's colour, stepping smoothly into the next at its stop.
fn clearance_color(c: f32) -> vec3<f32> {
  let w = max(fit.stops.w, 1e-4);
  var color = fit.colors[0].rgb;
  color = mix(color, fit.colors[1].rgb, smoothstep(fit.stops.x - w, fit.stops.x + w, c));
  color = mix(color, fit.colors[2].rgb, smoothstep(fit.stops.y - w, fit.stops.y + w, c));
  color = mix(color, fit.colors[3].rgb, smoothstep(fit.stops.z - w, fit.stops.z + w, c));
  return color;
}

const FIT_KEY: vec3<f32> = vec3<f32>(0.40160966, -0.48193159, 0.80321932);

@fragment
fn fs_patch(in: PatchOut) -> @location(0) vec4<f32> {
  let dx = dpdx(in.world);
  let dy = dpdy(in.world);
  if (clipped(in.world) || in.clearance > fit.limit.x) {
    discard;
  }
  var n = normalize(cross(dx, dy));
  var toward = view.back.xyz;
  if (view.eye.w > 0.5) {
    toward = normalize(view.eye.xyz - in.world);
  }
  if (dot(n, toward) < 0.0) {
    n = -n;
  }
  let light = 0.72 + 0.18 * max(dot(n, FIT_KEY), 0.0) + 0.1 * max(dot(n, toward), 0.0);
  return vec4<f32>(srgb(clearance_color(in.clearance) * light), 1.0);
}

struct MarkOut {
  @builtin(position) clip: vec4<f32>,
  // Pixels from the ring's centre, or the tag's UV.
  @location(0) at: vec2<f32>,
  @location(1) @interpolate(flat) part: u32,
}

const CORNERS = array<vec2<f32>, 6>(vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0), vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0));

// Six vertices of the ring around the tightest point, then six of its tag, up and to the right.
@vertex
fn vs_mark(@builtin(vertex_index) vi: u32) -> MarkOut {
  var corners = CORNERS;
  var o: MarkOut;
  let corner = corners[vi % 6u];
  let centre = view.view_proj * vec4<f32>(fit.mark.xyz, 1.0);
  let px_to_ndc = vec2<f32>(2.0 / view.screen.x, 2.0 / view.screen.y);
  let r = fit.mark.w;
  var offset: vec2<f32>;
  if (vi < 6u) {
    let span = r + fit.tag.z * 2.0;
    offset = (corner * 2.0 - 1.0) * span;
    o.at = offset;
    o.part = 0u;
  } else {
    let lift = r * 0.75;
    offset = vec2<f32>(lift + corner.x * fit.tag.x, lift + corner.y * fit.tag.y);
    o.at = vec2<f32>(corner.x, 1.0 - corner.y);
    o.part = 1u;
  }
  o.clip = vec4<f32>(centre.xy + offset * px_to_ndc * centre.w, 0.0, centre.w);
  if (vi >= 6u && fit.tag.w < 0.5) {
    o.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
  }
  return o;
}

@fragment
fn fs_mark(in: MarkOut) -> @location(0) vec4<f32> {
  if (in.part == 1u) {
    return textureSampleLevel(tag_image, tag_sampler, in.at, 0.0);
  }
  let d = length(in.at);
  let r = fit.mark.w;
  let line = fit.tag.z;
  let ring = 1.0 - smoothstep(line * 0.5 - 0.75, line * 0.5 + 0.75, abs(d - r));
  let rim = 1.0 - smoothstep(line * 1.5 - 0.75, line * 1.5 + 0.75, abs(d - r));
  let color = mix(vec3<f32>(0.08, 0.09, 0.1), vec3<f32>(1.0), ring);
  let alpha = max(ring, rim * 0.6);
  if (alpha <= 0.0) {
    discard;
  }
  return vec4<f32>(color, alpha);
}
