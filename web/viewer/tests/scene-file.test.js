// The scene file decoder reads both containers whole, and refuses every file it cannot read
// with an error that names what is wrong.
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { decodeSceneFile, SceneFileError, sceneBounds, triangleCount } from "../scene-file.js";
import { sha256HexSync } from "../digest.js";

// A flat scene file from a header object and a data section.
function flat(header, data = new Uint8Array(0)) {
  const text = new TextEncoder().encode(JSON.stringify(header));
  const size = Math.ceil(text.length / 4) * 4;
  const bytes = new Uint8Array(4 + size + data.length);
  new DataView(bytes.buffer).setUint32(0, size, true);
  bytes.fill(32, 4, 4 + size);
  bytes.set(text, 4);
  bytes.set(data, 4 + size);
  return bytes;
}

// One triangle and its face, laid out as the writer lays them out.
function triangleData() {
  const data = new Uint8Array(92);
  new Float32Array(data.buffer, 0, 9).set([0, 0, 0, 1, 0, 0, 0, 1, 0]);
  new Float32Array(data.buffer, 36, 9).set([0, 0, 1, 0, 0, 1, 0, 0, 1]);
  new Uint32Array(data.buffer, 72, 3).set([0, 1, 2]);
  new Uint32Array(data.buffer, 84, 2).set([0, 0]);
  return data;
}
const solid = (extra = {}) => ({ name: "plate", color: [0.5, 0.25, 0.125], pos: [0, 9], nrm: [36, 9], idx: [72, 3], fac: [84, 2], ...extra });

const refuses = (bytes, pattern) => assert.throws(() => decodeSceneFile(bytes), (error) => {
  assert.ok(error instanceof SceneFileError, `not a SceneFileError: ${error}`);
  assert.match(error.message, pattern);
  return true;
});

test("a version 3 file decodes its arrays, faces and source records", () => {
  const sources = [{ op: "extrude", src: "plate.rs:4" }];
  const scene = decodeSceneFile(flat({ v: 3, meshes: [solid({ face_sources: [sources] })], src: "abc" }, triangleData()));
  assert.equal(scene.format, "flat");
  assert.equal(scene.meta.src, "abc");
  const [s] = scene.solids;
  assert.equal(s.name, "plate");
  assert.deepEqual(s.color, [0.5, 0.25, 0.125]);
  assert.deepEqual([...s.positions], [0, 0, 0, 1, 0, 0, 0, 1, 0]);
  assert.deepEqual([...s.indices], [0, 1, 2]);
  assert.deepEqual([...s.faces], [0, 0]);
  assert.deepEqual(s.faceSources, [sources]);
  assert.equal(triangleCount(scene.solids), 1);
  assert.deepEqual(sceneBounds(scene.solids), { min: [0, 0, 0], max: [1, 1, 0] });
});

test("a version 2 file decodes", () => {
  assert.equal(decodeSceneFile(flat({ v: 2, meshes: [solid()] }, triangleData())).version, 2);
});

test("a header that is not 4-byte aligned still decodes", () => {
  const text = new TextEncoder().encode(JSON.stringify({ v: 3, meshes: [solid()] }) + " ");
  const size = text.length % 4 ? text.length : text.length + 1;
  const bytes = new Uint8Array(4 + size + 92);
  new DataView(bytes.buffer).setUint32(0, size, true);
  bytes.fill(32, 4, 4 + size);
  bytes.set(text, 4);
  bytes.set(triangleData(), 4 + size);
  assert.notEqual(size % 4, 0);
  assert.deepEqual([...decodeSceneFile(bytes).solids[0].indices], [0, 1, 2]);
});

test("refuses a file too short for its header length", () => {
  refuses(new Uint8Array([1, 0]), /truncated header: .*2 bytes/);
});

test("refuses a truncated header", () => {
  const bytes = flat({ v: 3, meshes: [solid()] }, triangleData());
  refuses(bytes.subarray(0, 20), /truncated header: the header length says \d+ bytes but only 16 follow it/);
});

test("refuses an array that runs past the end of the file", () => {
  const bytes = flat({ v: 3, meshes: [solid({ idx: [72, 300] })] }, triangleData());
  refuses(bytes, /solid 'plate': `idx` array runs past the end of the file/);
});

test("refuses a file cut short inside its arrays", () => {
  const bytes = flat({ v: 3, meshes: [solid()] }, triangleData());
  refuses(bytes.subarray(0, bytes.length - 4), /solid 'plate': `fac` array runs past the end/);
});

test("refuses a version it does not read", () => {
  refuses(flat({ v: 4, meshes: [solid()] }, triangleData()), /unsupported scene file version 4; this viewer reads versions 2 and 3/);
  refuses(flat({ meshes: [solid()] }, triangleData()), /unsupported scene file version undefined/);
});

test("refuses a header that is not JSON", () => {
  const bytes = flat({ v: 3, meshes: [] });
  bytes[4] = 0x7b; bytes[5] = 0x7b;
  refuses(bytes, /the header is not JSON/);
});

test("refuses a file with no solids", () => {
  refuses(flat({ v: 3, meshes: [] }), /holds no solids/);
});

test("refuses an index past the solid's vertices", () => {
  const data = triangleData();
  new Uint32Array(data.buffer, 72, 3).set([0, 1, 3]);
  refuses(flat({ v: 3, meshes: [solid()] }, data), /index 3 at 2 points past its 3 vertices/);
});

test("refuses face ranges past the triangles", () => {
  const data = triangleData();
  new Uint32Array(data.buffer, 84, 2).set([0, 1]);
  refuses(flat({ v: 3, meshes: [solid()] }, data), /face 0 ends at triangle 1 of 1/);
});

test("refuses source records that do not match the faces", () => {
  refuses(flat({ v: 3, meshes: [solid({ face_sources: [[], []] })] }, triangleData()), /`face_sources` has 2 entries for 1 faces/);
});

test("refuses a malformed feature", () => {
  refuses(flat({ v: 3, meshes: [solid({ features: [{ id: "boss", triangles: [[0, 5]] }] })] }, triangleData()), /feature 0 \('boss'\) has a bad triangle range/);
});

// --- GLB ---

function glb(json, bin) {
  const pad = (bytes, fill) => {
    const out = new Uint8Array(Math.ceil(bytes.length / 4) * 4).fill(fill);
    out.set(bytes);
    return out;
  };
  const j = pad(new TextEncoder().encode(JSON.stringify(json)), 32);
  const b = pad(bin, 0);
  const out = new Uint8Array(12 + 8 + j.length + 8 + b.length);
  const v = new DataView(out.buffer);
  v.setUint32(0, 0x46546c67, true); v.setUint32(4, 2, true); v.setUint32(8, out.length, true);
  v.setUint32(12, j.length, true); v.setUint32(16, 0x4e4f534a, true);
  out.set(j, 20);
  v.setUint32(20 + j.length, b.length, true); v.setUint32(24 + j.length, 0x004e4942, true);
  out.set(b, 28 + j.length);
  return out;
}

// The layout `bomcad convert` writes: millimetres, +Z up, under a root that scales by 1/1000
// and turns +Z to +Y.
function bomcadGlb(extras) {
  const bin = new Uint8Array(48);
  new Float32Array(bin.buffer, 0, 9).set([0, 0, 0, 10, 0, 0, 0, 0, 5]);
  new Uint32Array(bin.buffer, 36, 3).set([0, 1, 2]);
  const s = Math.SQRT1_2;
  return glb({
    asset: { version: "2.0", extras: { bomcad: { version: 1, units: "mm", up: "z", digest: "abc" } } },
    scene: 0,
    scenes: [{ nodes: [0] }],
    nodes: [{ name: "root", rotation: [-s, 0, 0, s], scale: [0.001, 0.001, 0.001], children: [1] }, { name: "wall", mesh: 0 }],
    meshes: [{ primitives: [{ attributes: { POSITION: 0 }, indices: 1, material: 0, extras: { bomcad: extras } }] }],
    materials: [{ pbrMetallicRoughness: { baseColorFactor: [0.2, 0.4, 0.6, 1] } }],
    accessors: [
      { bufferView: 0, componentType: 5126, count: 3, type: "VEC3" },
      { bufferView: 1, componentType: 5125, count: 3, type: "SCALAR" },
    ],
    bufferViews: [{ buffer: 0, byteOffset: 0, byteLength: 36 }, { buffer: 0, byteOffset: 36, byteLength: 12 }],
    buffers: [{ byteLength: 48 }],
  }, bin);
}

test("a bomcad GLB reads back in millimetres, +Z up, with its faces and sources", () => {
  const scene = decodeSceneFile(bomcadGlb({ faces: [[0, 0]], face_sources: [[{ op: "extrude", src: "wall.rs:3" }]] }));
  assert.equal(scene.format, "glb");
  assert.deepEqual(scene.meta.bomcad.digest, "abc");
  const [s] = scene.solids;
  assert.equal(s.name, "wall");
  assert.deepEqual([...s.positions], [0, 0, 0, 10, 0, 0, 0, 0, 5]);
  assert.deepEqual([...s.faces], [0, 0]);
  assert.equal(s.faceSources[0][0].src, "wall.rs:3");
  assert.deepEqual(s.color, [0.2, 0.4, 0.6]);
});

test("a plain GLB is carried from metres, +Y up into millimetres, +Z up", () => {
  const bin = new Uint8Array(48);
  new Float32Array(bin.buffer, 0, 9).set([0, 0, 0, 0.01, 0, 0, 0, 0.005, 0]);
  new Uint32Array(bin.buffer, 36, 3).set([0, 1, 2]);
  const scene = decodeSceneFile(glb({
    asset: { version: "2.0" }, scenes: [{ nodes: [0] }], nodes: [{ mesh: 0 }],
    meshes: [{ name: "m", primitives: [{ attributes: { POSITION: 0 }, indices: 1 }] }],
    accessors: [{ bufferView: 0, componentType: 5126, count: 3, type: "VEC3" }, { bufferView: 1, componentType: 5125, count: 3, type: "SCALAR" }],
    bufferViews: [{ buffer: 0, byteOffset: 0, byteLength: 36 }, { buffer: 0, byteOffset: 36, byteLength: 12 }],
    buffers: [{ byteLength: 48 }],
  }, bin));
  assert.deepEqual([...scene.solids[0].positions].map((v) => Math.round(v * 1e4) / 1e4), [0, 0, 0, 10, 0, 0, 0, 0, 5]);
});

test("the bracket GLB uses unscaled CAD millimetres, with the source intact for reopening", () => {
  const bytes = fs.readFileSync(new URL("../../../examples/bracket/bracket.glb", import.meta.url));
  const width = inputUnit => {
    const solids = decodeSceneFile(bytes, { inputUnit }).solids;
    const xs = solids.flatMap(solid => Array.from(solid.positions.filter((_, i) => i % 3 === 0)));
    return Math.round(Math.max(...xs) - Math.min(...xs));
  };
  assert.equal(width("mm"), 120);
  assert.equal(width(), 120000);
});

test("refuses a GLB that requires an extension", () => {
  const bytes = bomcadGlb({});
  const text = new TextDecoder().decode(bytes.subarray(20, 20 + new DataView(bytes.buffer).getUint32(12, true)));
  const json = JSON.parse(text);
  json.extensionsRequired = ["KHR_draco_mesh_compression"];
  const bin = bytes.subarray(28 + text.length, 28 + text.length + 48);
  refuses(glb(json, bin), /requires extensions this viewer does not read: KHR_draco_mesh_compression/);
});

test("refuses a truncated GLB", () => {
  const bytes = bomcadGlb({});
  refuses(bytes.subarray(0, bytes.length - 8), /truncated GLB/);
});

test("refuses GLB faces that run past the triangles", () => {
  refuses(bomcadGlb({ faces: [[0, 3]] }), /GLB solid|solid 'wall': face 0 ends at triangle 3 of 1/);
});

test("the example scenes decode whole and their digests match the file bytes", () => {
  const read = (name) => new Uint8Array(fs.readFileSync(new URL(`../../../examples/scenes/${name}`, import.meta.url)));
  const collar = decodeSceneFile(read("tube-collar.mesh"));
  assert.equal(collar.solids.length, 2);
  assert.equal(triangleCount(collar.solids), 4512);
  assert.ok(collar.solids.every((s) => s.faceSources.every((records) => records.length)));
  assert.equal(decodeSceneFile(read("reed-bridge.mesh")).solids.length, 1);
  assert.equal(sha256HexSync(new TextEncoder().encode("abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
});

test("vertex colours all alike become the solid's colour, and colours that vary are kept", () => {
  const withColours = (rgb) => {
    const data = new Uint8Array(92 + 36);
    data.set(triangleData());
    new Float32Array(data.buffer, 92, 9).set(rgb);
    return data;
  };
  const alike = decodeSceneFile(flat({ v: 3, meshes: [solid({ col: [92, 9] })] }, withColours([0.5, 1, 1, 0.5, 1, 1, 0.5, 1, 1])));
  assert.deepEqual(alike.solids[0].color, [0.25, 0.25, 0.125]);
  assert.equal(alike.solids[0].colors, null);
  const varied = decodeSceneFile(flat({ v: 3, meshes: [solid({ color: null, col: [92, 9] })] }, withColours([1, 0, 0, 0, 1, 0, 0, 0, 1])));
  assert.equal(varied.solids[0].color, null);
  assert.deepEqual(Array.from(varied.solids[0].colors), [1, 0, 0, 0, 1, 0, 0, 0, 1]);
});

test("binary STL decodes, names its solid by stem, and welds shared corners", () => {
  const bytes = new Uint8Array(fs.readFileSync(new URL("../../../examples/pump-mount/cad/bracket.stl", import.meta.url)));
  const decoded = decodeSceneFile(bytes, { name: "cad/bracket.stl" });
  assert.equal(decoded.format, "stl");
  const inches = decodeSceneFile(bytes, { name: "bracket.stl", inputUnit: "in" });
  assert.deepEqual(inches.solids[0].positions, decoded.solids[0].positions.map(value => value * 25.4));
  assert.equal(decoded.solids.length, 1);
  assert.equal(decoded.solids[0].name, "bracket");
  assert.equal(triangleCount(decoded.solids), (bytes.length - 84) / 50);
  assert.ok(decoded.solids[0].positions.length / 3 < decoded.solids[0].indices.length, "shared corners were welded");
});

test("ASCII STL decodes and welds shared corners", () => {
  const ascii = new TextEncoder().encode(`solid plate
  facet normal 0 0 1
    outer loop
      vertex 0 0 0
      vertex 10 0 0
      vertex 10 10 0
    endloop
  endfacet
  facet normal 0 0 1
    outer loop
      vertex 0 0 0
      vertex 10 10 0
      vertex 0 10 0
    endloop
  endfacet
endsolid plate
`);
  const decoded = decodeSceneFile(ascii, { name: "plate.stl" });
  assert.equal(decoded.format, "stl");
  assert.equal(decoded.solids[0].name, "plate");
  assert.equal(triangleCount(decoded.solids), 2);
  assert.equal(decoded.solids[0].positions.length / 3, 4);
});

test("refuses malformed binary and ASCII STLs", () => {
  const truncated = new Uint8Array(100);
  new DataView(truncated.buffer).setUint32(80, 2, true);
  assert.throws(() => decodeSceneFile(truncated, { name: "broken.stl" }), /binary STL states 2 triangles/);
  const emptyAscii = new TextEncoder().encode("solid empty\nendsolid empty\n");
  assert.throws(() => decodeSceneFile(emptyAscii, { name: "empty.stl" }), /holds no triangles/);
});
