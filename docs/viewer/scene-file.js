// Decodes a bomcad scene file into solids in world millimetres, +Z up.
//
// Three containers are read:
//   - the flat scene file: a little-endian u32 header length, a JSON header, then little-endian
//     f32/u32 arrays. Each solid names its arrays as [byte offset after the header, element count].
//   - a GLB. Primitives may carry `extras.bomcad = {faces, face_sources, features}` and the asset
//     `extras.bomcad = {version, units, up, digest}`. glTF is metres with +Y up; every node
//     transform is applied and the result is carried back to millimetres with +Z up.
//   - an STL, binary or ASCII: one solid named by the file stem, in millimetres with +Z up,
//     identical corners welded.
//
// Anything the decoder does not understand is a SceneFileError naming the construct. No solid is
// ever skipped, so a decoded scene is always the whole file.

export const FLAT_VERSIONS = [2, 3];

export class SceneFileError extends Error {
  constructor(message) {
    super(message);
    this.name = "SceneFileError";
  }
}

const fail = (message) => { throw new SceneFileError(message); };

const GLB_MAGIC = 0x46546c67;

export function decodeSceneFile(input, options = {}) {
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);
  const name = typeof options === "string" ? options : options?.name;
  if (name && /\.stl$/i.test(String(name).split(/[?#]/)[0])) {
    return inModelUnits(decodeStl(bytes, fileStem(name, "stl")), options?.inputUnit);
  }
  if (bytes.length >= 4 && new DataView(bytes.buffer, bytes.byteOffset, 4).getUint32(0, true) === GLB_MAGIC) {
    return inModelUnits(decodeGlb(bytes), options?.inputUnit);
  }
  if (looksLikeStl(bytes)) {
    return inModelUnits(decodeStl(bytes, fileStem(name, "stl")), options?.inputUnit);
  }
  return decodeFlat(bytes);
}

// STL leaves units out. Some CAD exporters write millimetre coordinates in a glTF.
function inModelUnits(scene, unit) {
  if (!unit) return scene;
  const mm = { m: 1000, mm: 1, in: 25.4 }[unit];
  if (!Number.isFinite(mm)) fail("Choose m, mm or in for the file units");
  const scale = mm / (scene.format === "glb" ? 1000 : 1);
  if (scale !== 1) {
    for (const solid of scene.solids) solid.positions = solid.positions.map(value => value * scale);
  }
  return scene;
}

function fileStem(path, fallback) {
  if (!path) return fallback;
  const base = String(path).split(/[?#]/)[0].split(/[/\\]/).pop() || "";
  const stem = base.replace(/\.[^.]+$/, "");
  return stem || fallback;
}

function looksLikeStl(bytes) {
  if (bytes.length >= 4) {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const headLen = view.getUint32(0, true);
    if (headLen >= 2 && 4 + headLen <= bytes.length && bytes[4] === 0x7b) return false;
  }
  if (bytes.length >= 84) {
    const count = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength).getUint32(80, true);
    if (count > 0 && 84 + count * 50 === bytes.length) return true;
  }
  let i = 0;
  while (i < bytes.length && (bytes[i] === 0x20 || bytes[i] === 0x09 || bytes[i] === 0x0a || bytes[i] === 0x0d)) i++;
  if (i + 5 <= bytes.length
      && bytes[i] === 0x73 && bytes[i + 1] === 0x6f && bytes[i + 2] === 0x6c && bytes[i + 3] === 0x69 && bytes[i + 4] === 0x64
      && (i + 5 === bytes.length || bytes[i + 5] === 0x20 || bytes[i + 5] === 0x09 || bytes[i + 5] === 0x0a || bytes[i + 5] === 0x0d)) {
    return true;
  }
  return false;
}

// --- flat scene file ---

export function decodeFlat(bytes) {
  if (bytes.length < 4) fail(`truncated header: the file is ${bytes.length} bytes, too short for the 4-byte header length`);
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const headLen = view.getUint32(0, true);
  if (4 + headLen > bytes.length) {
    fail(`truncated header: the header length says ${headLen} bytes but only ${bytes.length - 4} follow it`);
  }
  let head;
  try {
    head = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes.subarray(4, 4 + headLen)));
  } catch (error) {
    fail(`the header is not JSON: ${error.message}`);
  }
  if (!head || typeof head !== "object" || Array.isArray(head)) fail("the header is not a JSON object");
  if (!FLAT_VERSIONS.includes(head.v)) {
    fail(`unsupported scene file version ${JSON.stringify(head.v)}; this viewer reads versions ${FLAT_VERSIONS.join(" and ")}`);
  }
  if (!Array.isArray(head.meshes)) fail("the header has no `meshes` list");
  if (!head.meshes.length) fail("the file holds no solids");

  // Arrays are views onto one 4-byte-aligned copy of the data section when the file's own
  // alignment does not allow views in place.
  const start = bytes.byteOffset + 4 + headLen;
  const blobLength = bytes.length - 4 - headLen;
  let buffer = bytes.buffer, base = start;
  if (start % 4) {
    buffer = bytes.slice(4 + headLen).buffer;
    base = 0;
  }

  const solids = head.meshes.map((m, i) => {
    if (!m || typeof m !== "object") fail(`solid ${i}: entry is not an object`);
    const name = typeof m.name === "string" && m.name ? m.name : fail(`solid ${i}: has no name`);
    const array = (key, Type, required) => {
      const ref = m[key];
      if (ref === undefined || ref === null) {
        if (required) fail(`solid '${name}': has no \`${key}\` array`);
        return null;
      }
      if (!Array.isArray(ref) || ref.length !== 2 || !ref.every(Number.isSafeInteger) || ref[0] < 0 || ref[1] < 0) {
        fail(`solid '${name}': \`${key}\` is not [byte offset, count]`);
      }
      const [offset, count] = ref;
      if (offset % 4) fail(`solid '${name}': \`${key}\` starts at byte ${offset}, which is not a multiple of 4`);
      if (offset + count * 4 > blobLength) {
        fail(`solid '${name}': \`${key}\` array runs past the end of the file (needs bytes ${offset}..${offset + count * 4} of ${blobLength})`);
      }
      return new Type(buffer, base + offset, count);
    };
    const positions = array("pos", Float32Array, true);
    const normals = array("nrm", Float32Array, false);
    const indices = array("idx", Uint32Array, true);
    const fac = array("fac", Uint32Array, false);
    return checkSolid({
      name,
      ...vertexColors(readColor(m.color, name), array("col", Float32Array, false), 3, name),
      positions, normals, indices,
      faces: fac || new Uint32Array(0),
      faceSources: m.face_sources ?? null,
      features: m.features ?? [],
    });
  });
  const meta = {};
  for (const [key, value] of Object.entries(head)) if (key !== "meshes") meta[key] = value;
  return { format: "flat", version: head.v, units: "mm", up: "z", solids, meta };
}

function readColor(color, name) {
  if (color === undefined || color === null) return null;
  if (!Array.isArray(color) || color.length < 3 || !color.slice(0, 3).every(Number.isFinite)) {
    fail(`solid '${name}': \`color\` is not three numbers`);
  }
  return [color[0], color[1], color[2]];
}

// A solid's colour and its vertices' colours (linear RGB, `width` numbers a vertex): colours all
// alike become the solid's own, multiplied into the colour it states, as the engine reads them.
function vertexColors(color, flat, width, name) {
  if (!flat) return { color, colors: null };
  if (flat.length % width) fail(`solid '${name}': vertex colours are not ${width} numbers a vertex`);
  const colors = new Float32Array(flat.length / width * 3);
  for (let v = 0; v < colors.length / 3; v++) for (let k = 0; k < 3; k++) colors[v * 3 + k] = flat[v * width + k];
  const alike = colors.every((c, i) => c === colors[i % 3]);
  if (!alike || colors.length === 0) return { color, colors };
  const own = color || [1, 1, 1];
  return { color: [0, 1, 2].map((k) => own[k] * colors[k]), colors: null };
}

// Every solid passes the same checks whichever container it came from.
export function checkSolid(solid) {
  const { name, positions, normals, indices, faces } = solid;
  if (positions.length % 3) fail(`solid '${name}': position count ${positions.length} is not a multiple of 3`);
  const vertices = positions.length / 3;
  if (normals && normals.length !== positions.length) {
    fail(`solid '${name}': ${normals.length / 3} normals for ${vertices} positions`);
  }
  if (solid.colors && solid.colors.length !== positions.length) {
    fail(`solid '${name}': ${solid.colors.length / 3} vertex colours for ${vertices} positions`);
  }
  if (indices.length % 3) fail(`solid '${name}': index count ${indices.length} is not a multiple of 3`);
  for (let i = 0; i < indices.length; i++) {
    if (indices[i] >= vertices) fail(`solid '${name}': index ${indices[i]} at ${i} points past its ${vertices} vertices`);
  }
  for (let i = 0; i < positions.length; i++) {
    if (!Number.isFinite(positions[i])) fail(`solid '${name}': position ${Math.floor(i / 3)} is not a finite number`);
  }
  const triangles = indices.length / 3;
  if (faces.length % 2) fail(`solid '${name}': face ranges hold an odd count ${faces.length}`);
  for (let f = 0; f < faces.length; f += 2) {
    const first = faces[f], last = faces[f + 1];
    if (first > last) fail(`solid '${name}': face ${f / 2} runs backwards (${first}..${last})`);
    if (last >= triangles) fail(`solid '${name}': face ${f / 2} ends at triangle ${last} of ${triangles}`);
    if (f && faces[f - 1] >= first) fail(`solid '${name}': face ${f / 2} overlaps or precedes the face before it`);
  }
  if (solid.faceSources !== null) {
    if (!Array.isArray(solid.faceSources)) fail(`solid '${name}': \`face_sources\` is not a list`);
    if (solid.faceSources.length !== faces.length / 2) {
      fail(`solid '${name}': \`face_sources\` has ${solid.faceSources.length} entries for ${faces.length / 2} faces`);
    }
    solid.faceSources.forEach((records, i) => {
      if (!Array.isArray(records)) fail(`solid '${name}': \`face_sources\` entry ${i} is not a list`);
    });
  }
  if (!Array.isArray(solid.features)) fail(`solid '${name}': \`features\` is not a list`);
  solid.features.forEach((feature, i) => checkFeature(feature, i, name, triangles));
  return solid;
}

function checkFeature(feature, i, name, triangles) {
  const where = `solid '${name}': feature ${i}`;
  if (!feature || typeof feature !== "object") fail(`${where} is not an object`);
  if (typeof feature.id !== "string" || !feature.id) fail(`${where} has no \`id\``);
  if (!Array.isArray(feature.triangles) || !feature.triangles.length) fail(`${where} ('${feature.id}') has no triangle ranges`);
  feature.triangles.forEach((range, k) => {
    if (!Array.isArray(range) || range.length !== 2 || !range.every(Number.isSafeInteger)
        || range[0] < 0 || range[0] > range[1] || range[1] >= triangles
        || (k && feature.triangles[k - 1][1] >= range[0])) {
      fail(`${where} ('${feature.id}') has a bad triangle range at ${k}`);
    }
  });
}

// --- GLB ---

const COMPONENTS = { 5120: Int8Array, 5121: Uint8Array, 5122: Int16Array, 5123: Uint16Array, 5125: Uint32Array, 5126: Float32Array };
const WIDTH = { SCALAR: 1, VEC2: 2, VEC3: 3, VEC4: 4, MAT4: 16 };

export function decodeGlb(bytes) {
  if (bytes.length < 20) fail(`truncated GLB: ${bytes.length} bytes, shorter than its 12-byte header and first chunk header`);
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const version = view.getUint32(4, true);
  if (version !== 2) fail(`unsupported GLB version ${version}; this viewer reads glTF 2`);
  const total = view.getUint32(8, true);
  if (total > bytes.length) fail(`truncated GLB: the header says ${total} bytes but the file is ${bytes.length}`);
  let json = null, bin = null;
  for (let at = 12; at < total;) {
    if (at + 8 > total) fail("truncated GLB: a chunk header runs past the end of the file");
    const length = view.getUint32(at, true), type = view.getUint32(at + 4, true);
    if (at + 8 + length > total) fail("truncated GLB: a chunk runs past the end of the file");
    const chunk = bytes.subarray(at + 8, at + 8 + length);
    if (type === 0x4e4f534a && !json) json = chunk;
    else if (type === 0x004e4942 && !bin) bin = chunk;
    at += 8 + length;
  }
  if (!json) fail("the GLB has no JSON chunk");
  let gltf;
  try {
    gltf = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(json));
  } catch (error) {
    fail(`the GLB's JSON chunk is not JSON: ${error.message}`);
  }
  if (gltf.extensionsRequired?.length) fail(`the GLB requires extensions this viewer does not read: ${gltf.extensionsRequired.join(", ")}`);
  const bomcad = gltf.asset?.extras?.bomcad ?? null;

  (gltf.buffers || []).forEach((buffer, i) => {
    if (buffer.uri !== undefined) fail(`GLB buffer ${i} points to an outside file (${String(buffer.uri).slice(0, 40)}); only the embedded buffer is read`);
    if (i > 0) fail(`GLB buffer ${i}: only one embedded buffer is read`);
    if (!bin || bin.length < buffer.byteLength) fail("truncated GLB: the binary chunk is shorter than its buffer");
  });

  const accessor = (index, what) => {
    const acc = gltf.accessors?.[index];
    if (!acc) fail(`${what}: accessor ${index} does not exist`);
    if (acc.sparse) fail(`${what}: sparse accessors are not read`);
    const Type = COMPONENTS[acc.componentType];
    const width = WIDTH[acc.type];
    if (!Type || !width) fail(`${what}: accessor ${index} has an unknown component type or shape`);
    const out = new Type(acc.count * width);
    if (acc.bufferView === undefined) return { array: out, acc };
    const bv = gltf.bufferViews?.[acc.bufferView];
    if (!bv || bv.buffer !== 0) fail(`${what}: buffer view ${acc.bufferView} does not exist`);
    const size = Type.BYTES_PER_ELEMENT;
    const stride = bv.byteStride || size * width;
    const start = (bv.byteOffset || 0) + (acc.byteOffset || 0);
    const end = start + (acc.count ? stride * (acc.count - 1) + size * width : 0);
    if (end > (bv.byteOffset || 0) + bv.byteLength || end > bin.length) fail(`${what}: accessor ${index} runs past its buffer`);
    const data = new DataView(bin.buffer, bin.byteOffset, bin.byteLength);
    const get = { 1: (o) => Type === Int8Array ? data.getInt8(o) : data.getUint8(o),
      2: (o) => Type === Int16Array ? data.getInt16(o, true) : data.getUint16(o, true),
      4: (o) => Type === Float32Array ? data.getFloat32(o, true) : data.getUint32(o, true) }[size];
    for (let i = 0; i < acc.count; i++) {
      for (let k = 0; k < width; k++) out[i * width + k] = get(start + i * stride + k * size);
    }
    if (acc.normalized) fail(`${what}: normalized accessors are not read`);
    return { array: out, acc };
  };

  const sceneIndex = gltf.scene ?? 0;
  const scene = gltf.scenes?.[sceneIndex];
  if (!scene) fail("the GLB has no scene");
  const solids = [];
  const visit = (nodeIndex, parent, depth) => {
    if (depth > 64) fail("the GLB's node tree is deeper than 64 levels");
    const node = gltf.nodes?.[nodeIndex];
    if (!node) fail(`GLB node ${nodeIndex} does not exist`);
    const world = multiply(parent, nodeMatrix(node));
    if (node.mesh !== undefined) {
      const mesh = gltf.meshes?.[node.mesh];
      if (!mesh) fail(`GLB node ${nodeIndex}: mesh ${node.mesh} does not exist`);
      const base = node.name || mesh.name || `mesh-${node.mesh}`;
      mesh.primitives.forEach((prim, p) => {
        const name = mesh.primitives.length > 1 ? `${base}/${p}` : base;
        solids.push(primitiveSolid(prim, name, world, accessor, gltf));
      });
    }
    for (const child of node.children || []) visit(child, world, depth + 1);
  };
  for (const root of scene.nodes || []) visit(root, IDENTITY, 0);
  if (!solids.length) fail("the GLB holds no meshes");
  return { format: "glb", version: bomcad?.version ?? null, units: "mm", up: "z", solids,
    meta: bomcad ? { bomcad } : {} };
}

// glTF metres, +Y up to millimetres, +Z up: (x, y, z) -> 1000 (x, -z, y).
const GLTF_TO_WORLD = [1000, 0, 0, 0, 0, 0, 1000, 0, 0, -1000, 0, 0, 0, 0, 0, 1];
const IDENTITY = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];

function primitiveSolid(prim, name, world, accessor, gltf) {
  if (prim.mode !== undefined && prim.mode !== 4) fail(`GLB solid '${name}': primitive mode ${prim.mode} is not triangles`);
  if (prim.extensions && Object.keys(prim.extensions).length) {
    fail(`GLB solid '${name}': primitive extension ${Object.keys(prim.extensions).join(", ")} is not read`);
  }
  if (prim.attributes?.POSITION === undefined) fail(`GLB solid '${name}': no POSITION attribute`);
  const pos = accessor(prim.attributes.POSITION, `GLB solid '${name}' positions`);
  if (pos.acc.type !== "VEC3" || pos.acc.componentType !== 5126) fail(`GLB solid '${name}': positions are not float triples`);
  let normals = null;
  if (prim.attributes.NORMAL !== undefined) {
    const nrm = accessor(prim.attributes.NORMAL, `GLB solid '${name}' normals`);
    if (nrm.acc.type !== "VEC3" || nrm.acc.componentType !== 5126) fail(`GLB solid '${name}': normals are not float triples`);
    normals = nrm.array;
  }
  let indices;
  if (prim.indices !== undefined) {
    const idx = accessor(prim.indices, `GLB solid '${name}' indices`);
    if (idx.acc.type !== "SCALAR" || ![5121, 5123, 5125].includes(idx.acc.componentType)) fail(`GLB solid '${name}': indices are not unsigned integers`);
    indices = Uint32Array.from(idx.array);
  } else {
    indices = new Uint32Array(pos.array.length / 3).map((_, i) => i);
  }

  // The placement into millimetres, +Z up. A bomcad GLB undoes its own root exactly; that
  // case keeps the stored floats untouched.
  const m = multiply(GLTF_TO_WORLD, world);
  let positions = pos.array;
  if (!m.every((v, i) => Math.abs(v - IDENTITY[i]) < 1e-9)) {
    positions = transformPoints(positions, m);
    if (normals) normals = transformNormals(normals, m);
    if (determinant3(m) < 0) {
      for (let t = 0; t < indices.length; t += 3) [indices[t + 1], indices[t + 2]] = [indices[t + 2], indices[t + 1]];
    }
  }

  const extras = prim.extras?.bomcad ?? null;
  let faces = new Uint32Array(0);
  if (extras?.faces !== undefined) {
    const raw = extras.faces;
    if (!Array.isArray(raw)) fail(`GLB solid '${name}': \`faces\` is not a list`);
    const flat = raw.length && Array.isArray(raw[0]) ? raw.flat() : raw;
    if (!flat.every((v) => Number.isSafeInteger(v) && v >= 0)) fail(`GLB solid '${name}': \`faces\` holds something other than triangle numbers`);
    faces = Uint32Array.from(flat);
  }
  let color = null;
  if (prim.material !== undefined) {
    const material = gltf.materials?.[prim.material];
    if (!material) fail(`GLB solid '${name}': material ${prim.material} does not exist`);
    const factor = material.pbrMetallicRoughness?.baseColorFactor;
    if (factor) color = readColor(factor, name);
  }
  // Float vertex colours are read; normalized integer ones leave the solid its material's colour.
  const colorAccessor = gltf.accessors?.[prim.attributes.COLOR_0];
  const flatColors = colorAccessor && colorAccessor.componentType === 5126 && !colorAccessor.normalized
    ? accessor(prim.attributes.COLOR_0, `GLB solid '${name}' colours`).array : null;
  return checkSolid({
    name, ...vertexColors(color, flatColors, colorAccessor?.type === "VEC4" ? 4 : 3, name), positions, normals, indices, faces,
    faceSources: extras?.face_sources ?? null,
    features: extras?.features ?? [],
  });
}

function nodeMatrix(node) {
  if (node.matrix) {
    if (node.matrix.length !== 16 || !node.matrix.every(Number.isFinite)) fail(`GLB node '${node.name ?? ""}': matrix is not 16 numbers`);
    return node.matrix.slice();
  }
  const [tx, ty, tz] = node.translation || [0, 0, 0];
  const [x, y, z, w] = node.rotation || [0, 0, 0, 1];
  const [sx, sy, sz] = node.scale || [1, 1, 1];
  // Column-major, as glTF stores matrices.
  return [
    (1 - 2 * (y * y + z * z)) * sx, (2 * (x * y + z * w)) * sx, (2 * (x * z - y * w)) * sx, 0,
    (2 * (x * y - z * w)) * sy, (1 - 2 * (x * x + z * z)) * sy, (2 * (y * z + x * w)) * sy, 0,
    (2 * (x * z + y * w)) * sz, (2 * (y * z - x * w)) * sz, (1 - 2 * (x * x + y * y)) * sz, 0,
    tx, ty, tz, 1,
  ];
}

function multiply(a, b) {
  const out = new Array(16);
  for (let c = 0; c < 4; c++) {
    for (let r = 0; r < 4; r++) {
      let s = 0;
      for (let k = 0; k < 4; k++) s += a[k * 4 + r] * b[c * 4 + k];
      out[c * 4 + r] = s;
    }
  }
  return out;
}

function transformPoints(src, m) {
  const out = new Float32Array(src.length);
  for (let i = 0; i < src.length; i += 3) {
    const x = src[i], y = src[i + 1], z = src[i + 2];
    out[i] = m[0] * x + m[4] * y + m[8] * z + m[12];
    out[i + 1] = m[1] * x + m[5] * y + m[9] * z + m[13];
    out[i + 2] = m[2] * x + m[6] * y + m[10] * z + m[14];
  }
  return out;
}

function transformNormals(src, m) {
  // The inverse transpose of the upper 3x3, by cofactors.
  const a = m[0], b = m[4], c = m[8], d = m[1], e = m[5], f = m[9], g = m[2], h = m[6], k = m[10];
  const n = [e * k - f * h, f * g - d * k, d * h - e * g, c * h - b * k, a * k - c * g, b * g - a * h, b * f - c * e, c * d - a * f, a * e - b * d];
  const out = new Float32Array(src.length);
  for (let i = 0; i < src.length; i += 3) {
    const x = src[i], y = src[i + 1], z = src[i + 2];
    const nx = n[0] * x + n[3] * y + n[6] * z, ny = n[1] * x + n[4] * y + n[7] * z, nz = n[2] * x + n[5] * y + n[8] * z;
    const l = Math.hypot(nx, ny, nz) || 1;
    out[i] = nx / l; out[i + 1] = ny / l; out[i + 2] = nz / l;
  }
  return out;
}

function determinant3(m) {
  return m[0] * (m[5] * m[10] - m[9] * m[6]) - m[4] * (m[1] * m[10] - m[9] * m[2]) + m[8] * (m[1] * m[6] - m[5] * m[2]);
}

// --- STL ---

export function decodeStl(input, name = "stl") {
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const binarySize = bytes.length >= 84 ? 84 + 50 * view.getUint32(80, true) : null;
  let corners;
  if (binarySize === bytes.length) {
    corners = decodeBinaryStl(view, (binarySize - 84) / 50);
  } else if (startsWithAsciiSolid(bytes)) {
    corners = decodeAsciiStl(bytes);
  } else if (binarySize !== null) {
    fail(`binary STL states ${(binarySize - 84) / 50} triangles (${binarySize} bytes) but the file holds ${bytes.length} bytes`);
  } else {
    fail("not an STL: shorter than a binary header and not ASCII `solid`");
  }
  if (!corners.length) fail("the STL holds no triangles");
  const { positions, indices } = weldCorners(corners);
  const solid = checkSolid({
    name: name || "stl",
    color: null,
    colors: null,
    positions,
    normals: null,
    indices,
    faces: new Uint32Array(0),
    faceSources: null,
    features: [],
  });
  return { format: "stl", version: null, units: "mm", up: "z", solids: [solid], meta: {} };
}

function startsWithAsciiSolid(bytes) {
  let i = 0;
  while (i < bytes.length && (bytes[i] === 0x20 || bytes[i] === 0x09 || bytes[i] === 0x0a || bytes[i] === 0x0d)) i++;
  return i + 5 <= bytes.length
    && bytes[i] === 0x73 && bytes[i + 1] === 0x6f && bytes[i + 2] === 0x6c && bytes[i + 3] === 0x69 && bytes[i + 4] === 0x64;
}

function decodeBinaryStl(view, count) {
  const corners = new Float32Array(count * 9);
  let out = 0;
  for (let t = 0; t < count; t++) {
    const base = 84 + t * 50 + 12;
    for (let k = 0; k < 9; k++) corners[out++] = view.getFloat32(base + k * 4, true);
  }
  return corners;
}

function decodeAsciiStl(bytes) {
  let text;
  try {
    text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    fail("ASCII STL is not UTF-8 text");
  }
  const coords = [];
  let inLoop = 0;
  const lines = text.split(/\r?\n/);
  for (let n = 0; n < lines.length; n++) {
    const lineNo = n + 1;
    const trimmed = lines[n].trim();
    if (!trimmed) continue;
    const words = trimmed.split(/\s+/);
    const kw = words[0];
    if (kw === "solid" || kw === "endsolid" || kw === "facet" || kw === "endfacet") continue;
    if (kw === "outer") { inLoop = 0; continue; }
    if (kw === "vertex") {
      if (words.length !== 4) fail(`line ${lineNo}: vertex has ${words.length - 1} numbers`);
      const x = Number(words[1]), y = Number(words[2]), z = Number(words[3]);
      if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(z)) {
        fail(`line ${lineNo}: vertex is not three numbers`);
      }
      coords.push(x, y, z);
      inLoop++;
      continue;
    }
    if (kw === "endloop") {
      if (inLoop !== 3) fail(`line ${lineNo}: a facet has ${inLoop} vertices (STL facets have 3)`);
      continue;
    }
    fail(`line ${lineNo}: unknown ASCII STL keyword \`${kw}\``);
  }
  if (coords.length % 9 !== 0) fail("ASCII STL ends inside a facet");
  return Float32Array.from(coords);
}

function weldCorners(corners) {
  const vertexCount = corners.length / 3;
  const bits = new Uint32Array(corners.buffer, corners.byteOffset, corners.length);
  const indexByKey = new Map();
  const unique = [];
  const indices = new Uint32Array(vertexCount);
  const norm = (b) => (b === 0x80000000 ? 0 : b);
  for (let v = 0; v < vertexCount; v++) {
    const i = v * 3;
    const key = `${norm(bits[i])},${norm(bits[i + 1])},${norm(bits[i + 2])}`;
    let idx = indexByKey.get(key);
    if (idx === undefined) {
      idx = unique.length / 3;
      indexByKey.set(key, idx);
      unique.push(corners[i], corners[i + 1], corners[i + 2]);
    }
    indices[v] = idx;
  }
  return { positions: Float32Array.from(unique), indices };
}

// --- whole-scene facts ---

export function sceneBounds(solids) {
  const min = [Infinity, Infinity, Infinity], max = [-Infinity, -Infinity, -Infinity];
  for (const { positions } of solids) {
    for (let i = 0; i < positions.length; i += 3) {
      for (let k = 0; k < 3; k++) {
        const v = positions[i + k];
        if (v < min[k]) min[k] = v;
        if (v > max[k]) max[k] = v;
      }
    }
  }
  return { min, max };
}

export function triangleCount(solids) {
  return solids.reduce((n, s) => n + s.indices.length / 3, 0);
}
