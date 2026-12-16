import type { Gap } from "./clearance";

// scripts/build-clearance-engine.sh builds bomcad.wasm from crates/wasm.
interface GeometryExports extends WebAssembly.Exports {
  memory: WebAssembly.Memory;
  bomcad_alloc(length: number): number;
  bomcad_free(address: number, length: number): void;
  bomcad_open_revision(address: number, length: number, format: number, unit: number): number;
  bomcad_info(handle: number): bigint;
  bomcad_compare(a: number, b: number, address: number, length: number): bigint;
  bomcad_close(handle: number): void;
  bomcad_ask(handle: number, address: number, length: number): bigint;
  bomcad_last_error(): bigint;
}

export type Vector = [number, number, number];
export type Bounds = [Vector, Vector];
export type ModelUnit = "mm" | "in" | "m";
export interface Geometry {
  bytes: ArrayBuffer;
  format: "mesh" | "stl" | "glb";
  unit?: ModelUnit;
  label?: string;
}
export interface ModelInfo {
  digest: string;
  bounds: Bounds;
  solids: { name: string; bounds: Bounds }[];
}
export type Pair = [number, number];

export async function geometryEngine(wasm: ArrayBuffer) {
  const engine = (await WebAssembly.instantiate(wasm)).instance.exports as GeometryExports;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();
  function bytes(reply: bigint) {
    if (!reply) throw Error("Insufficient memory for this measurement.");
    const ptr = Number(reply >> 32n);
    const size = Number(reply & 0xffffffffn);
    try {
      return new Uint8Array(engine.memory.buffer, ptr, size).slice().buffer;
    } finally {
      engine.bomcad_free(ptr, size);
    }
  }
  function result<T>(reply: bigint): T {
    const answer = JSON.parse(decoder.decode(bytes(reply)));
    if (!answer.ok) throw Error(answer.error);
    return answer.result;
  }
  function send<T>(data: Uint8Array, call: (ptr: number, size: number) => T) {
    const ptr = engine.bomcad_alloc(data.byteLength);
    if (!ptr) throw Error("Insufficient memory for this model.");
    try {
      new Uint8Array(engine.memory.buffer, ptr, data.byteLength).set(data);
      const value = call(ptr, data.byteLength);
      if (!value) throw Error(decoder.decode(bytes(engine.bomcad_last_error())) || "Couldn’t open the geometry.");
      return value;
    } finally {
      engine.bomcad_free(ptr, data.byteLength);
    }
  }
  return {
    open({ bytes, format, unit }: Geometry) {
      const kind = { mesh: 0, stl: 1, glb: 2 }[format];
      const scale = unit ? { mm: 1, in: 2, m: 3 }[unit] : 0;
      return send(new Uint8Array(bytes), (p, n) => engine.bomcad_open_revision(p, n, kind, scale));
    },
    close: engine.bomcad_close,
    info: (h: number) => result<ModelInfo>(engine.bomcad_info(h)),
    gap(h: number, moving: number, fixed: number) {
      const query = encoder.encode(JSON.stringify({ op: "gap", a: "#" + moving, b: "#" + fixed }));
      const reply = send(query, (p, n) => engine.bomcad_ask(h, p, n));
      return result<{ data: { gap: Gap } }>(reply).data.gap;
    },
    compare(a: number, b: number, pairs: Pair[]) {
      const data = encoder.encode(JSON.stringify(pairs));
      return bytes(send(data, (p, n) => engine.bomcad_compare(a, b, p, n)));
    },
  };
}

export async function loadGeometryEngine() {
  const response = await fetch(new URL("./bomcad.wasm", import.meta.url));
  if (!response.ok) throw Error("Couldn’t load the measurement engine.");
  return geometryEngine(await response.arrayBuffer());
}

export type GeometryEngine = Awaited<ReturnType<typeof geometryEngine>>;
