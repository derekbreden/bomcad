// Feature edges: three.js r170's LineMaterial (examples/jsm/lines), lines a fixed number of
// pixels wide, unlit and tone-mapped. A segment is one quad of six vertices whose ends stand half
// a width past the segment's, where LineMaterial rounds them: at the widths drawn the difference
// is under a pixel, and a third of the vertices leaves the GPU room for millions of segments.

// The quad: its body runs y 0..1 along the segment, each end pushed out by half a width.
const LINE_POS = array<vec2<f32>, 4>(vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 2.0), vec2<f32>(1.0, 2.0));
const LINE_INDEX = array<u32, 6>(0u, 2u, 1u, 2u, 3u, 1u);

struct LineOut {
  @builtin(position) clip: vec4<f32>,
  @location(0) world: vec3<f32>,
  @location(1) @interpolate(flat) slot: u32,
  @location(2) depth: f32,
}

// An end behind the camera is pulled back to between the camera and the near plane, where
// three's conservative estimate of the near plane puts it.
fn trim_segment(start: vec4<f32>, end: vec4<f32>) -> vec4<f32> {
  let n = view.screen.z;
  let f = view.screen.w;
  let near_estimate = -(n * f) / (f + n);
  let alpha = (near_estimate - start.z) / (end.z - start.z);
  return vec4<f32>(mix(start.xyz, end.xyz, alpha), end.w);
}

// A solid's segments are drawn as one run of six vertices each; the instance is the material.
@vertex
fn vs_line(@builtin(vertex_index) vi: u32, @builtin(instance_index) slot: u32) -> LineOut {
  var index = LINE_INDEX;
  var positions = LINE_POS;
  let s = vi / 6u;
  let corner = index[vi - s * 6u];
  let position = positions[corner];
  let m = materials[slot];
  let a = placed(vec3<f32>(segments[6u * s], segments[6u * s + 1u], segments[6u * s + 2u]), m.flags.x);
  let b = placed(vec3<f32>(segments[6u * s + 3u], segments[6u * s + 4u], segments[6u * s + 5u]), m.flags.x);

  var start = view.view * vec4<f32>(a, 1.0);
  var end = view.view * vec4<f32>(b, 1.0);
  if (view.eye.w > 0.5) {
    if (start.z < 0.0 && end.z >= 0.0) {
      end = trim_segment(start, end);
    } else if (end.z < 0.0 && start.z >= 0.0) {
      start = trim_segment(end, start);
    }
  }
  let clip_start = view.proj * start;
  let clip_end = view.proj * end;
  let ndc_start = clip_start.xyz / clip_start.w;
  let ndc_end = clip_end.xyz / clip_end.w;

  // The offset is worked in a square space and handed back to the frame's aspect.
  let aspect = view.screen.x / view.screen.y;
  var dir = ndc_end.xy - ndc_start.xy;
  dir.x *= aspect;
  let len = length(dir);
  dir = select(vec2<f32>(1.0, 0.0), dir / len, len > 1e-12);
  var offset = vec2<f32>(dir.y, -dir.x);
  dir.x /= aspect;
  offset.x /= aspect;
  if (position.x < 0.0) {
    offset = -offset;
  }
  if (position.y < 0.0) {
    offset -= dir;
  } else if (position.y > 1.0) {
    offset += dir;
  }
  offset *= m.params.z;
  offset /= view.screen.y;
  let at_start = position.y < 0.5;
  var clip = select(clip_end, clip_start, at_start);
  offset *= clip.w;
  clip = vec4<f32>(clip.xy + offset, clip.zw);

  var o: LineOut;
  o.clip = clip;
  o.world = select(b, a, at_start);
  o.slot = slot;
  o.depth = -select(end.z, start.z, at_start);
  return o;
}

@fragment
fn fs_line(in: LineOut) -> @location(0) vec4<f32> {
  let m = materials[in.slot];
  if (clipped(in.world) || wiped(in.clip.x, m.flags.x)) {
    discard;
  }
  var color = srgb(tone_map(m.color.rgb));
  if ((m.flags.x & NO_FOG) == 0u) {
    color = fogged(color, in.depth);
  }
  return vec4<f32>(color, m.color.a);
}
