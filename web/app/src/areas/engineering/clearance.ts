import { board, clampCenters, firstCore, housing, moveCore, pairOnClamp, secondCore } from "./monitorLayout";

// scripts/build-clearance-engine.sh builds bomcad.wasm from crates/wasm.

interface Engine extends WebAssembly.Exports {
  memory: WebAssembly.Memory;
  bomcad_alloc(length: number): number;
  bomcad_free(address: number, length: number): void;
  bomcad_open(address: number, length: number): number;
  bomcad_close(handle: number): void;
  bomcad_ask(handle: number, address: number, length: number): bigint;
  bomcad_last_error(): bigint;
}

interface Mesh {
  name: string;
  pos: [number, number];
}

export interface Move {
  moving: number;
  fixed: number;
  axis: number;
  distance: number;
}

export interface Gap {
  clearance_mm: number | null;
  intersection_volume_mm3: number | null;
  surface_distance_mm: number;
}

export interface Reading {
  move: Move;
  before: Gap;
  after: Gap;
  preview: ArrayBuffer;
}

export interface Layout {
  names: string[];
  move: Move;
}

export async function measureWith(wasm: ArrayBuffer) {
  const engine = (await WebAssembly.instantiate(wasm)).instance.exports as Engine;
  function read(reply: bigint) {
    if (!reply) throw Error("Insufficient memory for this measurement.");
    const ptr = Number(reply >> 32n);
    const size = Number(reply & 0xffffffffn);
    try {
      return new TextDecoder().decode(new Uint8Array(engine.memory.buffer, ptr, size));
    } finally {
      engine.bomcad_free(ptr, size);
    }
  }
  function send<T>(data: Uint8Array, call: (ptr: number, size: number) => T) {
    const ptr = engine.bomcad_alloc(data.byteLength);
    if (!ptr) throw Error("Insufficient memory for this model.");
    try {
      new Uint8Array(engine.memory.buffer, ptr, data.byteLength).set(data);
      return call(ptr, data.byteLength);
    } finally {
      engine.bomcad_free(ptr, data.byteLength);
    }
  }
  return (scene: ArrayBuffer, { moving, fixed }: Move): Gap => {
    const handle = send(new Uint8Array(scene), engine.bomcad_open);
    if (!handle) throw Error(read(engine.bomcad_last_error()));
    try {
      const query = new TextEncoder().encode(JSON.stringify({ op: "gap", a: "#" + moving, b: "#" + fixed }));
      const answer = JSON.parse(read(send(query, (ptr, size) => engine.bomcad_ask(handle, ptr, size))));
      if (!answer.ok) throw Error(answer.error);
      return answer.result.data.gap;
    } finally {
      engine.bomcad_close(handle);
    }
  };
}

// Start with neighboring solids whose boxes face each other. All reported dimensions
// come from mesh measurements, including when bounding boxes overlap.
function closestPair(bounds: { min: number[]; max: number[] }[]): Move {
  const move = { moving: 0, fixed: 1, axis: 0, distance: 0 };
  let closest = Infinity;
  for (let i = 0; i < Math.min(bounds.length, 200); i++) {
    for (let j = 0; j < i; j++) {
      const a = bounds[i], b = bounds[j];
      const spans = a.min.map((min, k) => Math.max(min - b.max[k], b.min[k] - a.max[k]));
      const axis = spans.findIndex(n => n > 0);
      if (axis < 0 || spans[axis] >= closest || spans.some((span, k) => k !== axis && span >= 0)) continue;
      closest = spans[axis];
      const aFirst = a.min[axis] < b.min[axis];
      Object.assign(move, { moving: aFirst ? i : j, fixed: aFirst ? j : i, axis });
    }
  }
  return move;
}

export function openModel(source: ArrayBuffer, measure: Awaited<ReturnType<typeof measureWith>>, pair = false) {
  const scene = pair ? pairOnClamp(source) : source;
  const start = 4 + new DataView(scene).getUint32(0, true);
  const header = JSON.parse(new TextDecoder().decode(new Uint8Array(scene, 4, start - 4)));
  const solids: Mesh[] = header.meshes;
  if (![2, 3].includes(header.v) || !Array.isArray(solids) || solids.length < 2) {
    throw Error("Choose an assembly with at least two solids to measure a gap.");
  }
  function positions(bytes: ArrayBuffer, { pos: [offset, count] }: Mesh) {
    if (!Number.isSafeInteger(offset) || offset < 0 || !Number.isSafeInteger(count) || count <= 0 || count % 3) {
      throw Error("This model has invalid coordinates.");
    }
    return new Float32Array(bytes, start + offset, count);
  }
  const bounds = solids.map(solid => {
    const min = [Infinity, Infinity, Infinity], max = [-Infinity, -Infinity, -Infinity];
    const xyz = positions(scene, solid);
    for (let i = 0; i < xyz.length; i++) {
      min[i % 3] = Math.min(min[i % 3], xyz[i]);
      max[i % 3] = Math.max(max[i % 3], xyz[i]);
    }
    return { min, max };
  });
  const names = solids.map(solid => solid.name);
  const fixed = names.indexOf(pair ? firstCore + housing : housing);
  const moving = names.indexOf(pair ? secondCore + housing : board);
  const layout: Layout = {
    names, move: moving >= 0 && fixed >= 0 ? { moving, fixed, axis: 1, distance: 0 } : closestPair(bounds),
  };
  let original: { moving: number; fixed: number; gap: Gap } | undefined;
  function compare(move: Move): Reading {
    const { moving, fixed, axis, distance } = move;
    if (!solids[moving] || !solids[fixed] || moving === fixed || ![0, 1, 2].includes(axis) || !Number.isFinite(distance)) {
      throw Error("Choose two different solids and a distance in millimeters.");
    }
    if (pair && (moving !== layout.move.moving || fixed !== layout.move.fixed || axis !== 1 ||
      distance + clampCenters < 0.001 || !Number.isFinite(Math.fround(distance)))) {
      throw Error("Enter center spacing of at least 0.001 mm.");
    }
    if (!original || original.moving !== moving || original.fixed !== fixed) {
      original = { moving, fixed, gap: measure(scene, move) };
    }
    const preview = scene.slice(0);
    if (pair) {
      for (const solid of solids.slice(1)) moveCore(positions(preview, solid), solid.name, distance);
    } else {
      const xyz = positions(preview, solids[moving]);
      for (let i = axis; i < xyz.length; i += 3) xyz[i] += distance;
    }
    const before = original.gap;
    return { move, before, after: distance ? measure(preview, move) : before, preview };
  }
  return { layout, compare };
}
