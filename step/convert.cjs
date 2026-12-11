// The conversion both hosts share: STEP, IGES or BREP bytes in, bomcad flat scene file
// (version 3) bytes out, through an occt-import-js instance the host has started.
//
// Plain JavaScript with no host APIs, so it runs as a CommonJS module under Node (import.mjs)
// and as a classic script under JavaScriptCore (jsc.js), where it defines `bomcadStep`.

(function (root, define) {
  const api = define();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.bomcadStep = api;
})(typeof globalThis === 'object' ? globalThis : this, function () {
  'use strict';

  const SCENE_VERSION = 3;
  const DEFAULT_LINEAR_MM = 0.01;
  const DEFAULT_ANGULAR_DEG = 5;
  const FORMATS = { '.step': 'step', '.stp': 'step', '.iges': 'iges', '.igs': 'iges', '.brep': 'brep' };

  class ImportError extends Error {}

  function fail(message) {
    throw new ImportError(message);
  }

  /** The format a file name's extension names, or null. */
  function formatOf(name) {
    const dot = name.lastIndexOf('.');
    return dot < 0 ? null : FORMATS[name.slice(dot).toLowerCase()] ?? null;
  }

  /** Mesh index → the name of the assembly node that holds it. */
  function meshNames(result) {
    const names = new Map();
    const walk = (node) => {
      for (const index of node.meshes ?? []) {
        if (!names.has(index)) names.set(index, node.name ?? '');
      }
      for (const child of node.children ?? []) walk(child);
    };
    if (result.root) walk(result.root);
    return names;
  }

  function uniqueNames(raw) {
    const taken = new Set();
    return raw.map((name) => {
      let candidate = name;
      for (let n = 2; taken.has(candidate); n++) candidate = `${name}/${n}`;
      taken.add(candidate);
      return candidate;
    });
  }

  function checkMesh(file, label, mesh) {
    const pos = mesh.attributes?.position?.array;
    const nrm = mesh.attributes?.normal?.array;
    const idx = mesh.index?.array;
    const faces = mesh.brep_faces;
    const where = `${file}: ${label}`;
    if (!pos || !idx || pos.length === 0 || idx.length === 0) fail(`${where}: shape has no triangles`);
    if (pos.length % 3 !== 0 || idx.length % 3 !== 0) fail(`${where}: vertex or index array is not whole triples`);
    if (!nrm || nrm.length !== pos.length) fail(`${where}: the importer gave no normal for every vertex`);
    for (let i = 0; i < pos.length; i++) {
      if (!Number.isFinite(pos[i]) || !Number.isFinite(Math.fround(pos[i]))) {
        fail(`${where}: non-finite coordinate at vertex ${Math.floor(i / 3)}`);
      }
      if (!Number.isFinite(nrm[i])) fail(`${where}: non-finite normal at vertex ${Math.floor(i / 3)}`);
    }
    const vertexCount = pos.length / 3;
    for (let i = 0; i < idx.length; i++) {
      const v = idx[i];
      if (!Number.isInteger(v) || v < 0 || v >= vertexCount) {
        fail(`${where}: triangle ${Math.floor(i / 3)} names vertex ${v}, outside 0..${vertexCount - 1}`);
      }
    }
    const triangles = idx.length / 3;
    if (!Array.isArray(faces) || faces.length === 0) fail(`${where}: the importer gave no B-rep face list`);
    let next = 0;
    faces.forEach((face, k) => {
      const { first, last } = face;
      if (!Number.isInteger(first) || !Number.isInteger(last)) fail(`${where}: B-rep face ${k} has no triangle range`);
      if (last < first) fail(`${where}: B-rep face ${k} has no triangles (the mesher could not triangulate it)`);
      if (first !== next) {
        fail(`${where}: B-rep face ${k} starts at triangle ${first}, expected ${next}; the face list does not cover the triangles`);
      }
      next = last + 1;
    });
    if (next !== triangles) {
      fail(`${where}: the face list covers triangles 0..${next - 1} of 0..${triangles - 1}`);
    }
    return { pos, nrm, idx, faces };
  }

  function meshColor(mesh) {
    // OpenCascade reads STEP/IGES colours as sRGB and hands back linear RGB, which is what the
    // scene file stores, so the values pass through unchanged.
    const valid = (c) => Array.isArray(c) && c.length === 3 && c.every(Number.isFinite);
    if (valid(mesh.color)) return mesh.color;
    const faceColors = (mesh.brep_faces ?? []).map((f) => f.color);
    if (faceColors.length > 0 && faceColors.every(valid)
        && faceColors.every((c) => c.every((x, i) => x === faceColors[0][i]))) {
      return faceColors[0];
    }
    return null;
  }

  /** UTF-8 bytes of a string, without TextEncoder, which JavaScriptCore does not have. */
  function utf8(text) {
    const out = [];
    for (const char of text) {
      let c = char.codePointAt(0);
      if (c >= 0xd800 && c <= 0xdfff) c = 0xfffd;
      if (c < 0x80) out.push(c);
      else if (c < 0x800) out.push(0xc0 | (c >> 6), 0x80 | (c & 63));
      else if (c < 0x10000) out.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
      else out.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 63), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
    }
    return Uint8Array.from(out);
  }

  /** Encodes checked meshes as a version 3 scene file. */
  function encodeScene(meshes, src) {
    // Typed arrays are in host byte order; refuse to run where that is not little-endian rather
    // than write a scene the decoders would misread.
    if (new Uint8Array(new Uint32Array([1]).buffer)[0] !== 1) fail('this host is big-endian');
    const arrays = [];
    let offset = 0;
    const push = (typed) => {
      const range = [offset, typed.length];
      arrays.push(typed);
      offset += typed.byteLength;
      return range;
    };
    const entries = meshes.map((m) => {
      const pos = push(Float32Array.from(m.pos));
      const nrm = push(Float32Array.from(m.nrm));
      const idx = push(Uint32Array.from(m.idx));
      const fac = push(Uint32Array.from(m.faces.flatMap((f) => [f.first, f.last])));
      return { name: m.name, color: m.color, pos, nrm, idx, fac };
    });
    let header = utf8(JSON.stringify({ v: SCENE_VERSION, meshes: entries, src }));
    const pad = (4 - ((4 + header.length) % 4)) % 4;
    const out = new Uint8Array(4 + header.length + pad + offset);
    new DataView(out.buffer).setUint32(0, header.length + pad, true);
    out.set(header, 4);
    out.fill(0x20, 4 + header.length, 4 + header.length + pad);
    let at = 4 + header.length + pad;
    for (const typed of arrays) {
      out.set(new Uint8Array(typed.buffer, typed.byteOffset, typed.byteLength), at);
      at += typed.byteLength;
    }
    return out;
  }

  /**
   * Reads a CAD file's bytes with `occt` and returns the scene file bytes. `name` is the file's
   * name or path (it picks the format and starts every message); `src` is the SHA-256 of
   * `bytes` in hex.
   */
  function convert(occt, bytes, { name, src, linear = DEFAULT_LINEAR_MM, angular = DEFAULT_ANGULAR_DEG }) {
    const format = formatOf(name);
    if (!format) fail(`${name}: unknown file type; expected .step, .stp, .iges, .igs or .brep`);
    if (bytes.length === 0) fail(`${name}: the file is empty`);
    const params = {
      linearUnit: 'millimeter',
      linearDeflectionType: 'absolute_value',
      linearDeflection: linear,
      angularDeflection: (angular * Math.PI) / 180,
    };
    const read = { step: occt.ReadStepFile, iges: occt.ReadIgesFile, brep: occt.ReadBrepFile }[format];
    let result;
    try {
      result = read(bytes, params);
    } catch (error) {
      fail(`${name}: OpenCascade stopped while reading it (${error?.message ?? error})`);
    }
    if (!result?.success) fail(`${name}: OpenCascade could not read it as ${format.toUpperCase()}`);
    if (!Array.isArray(result.meshes) || result.meshes.length === 0) fail(`${name}: no shapes with triangles in the file`);

    const nodeNames = meshNames(result);
    const raw = result.meshes.map((mesh, i) => mesh.name || nodeNames.get(i) || `solid-${i + 1}`);
    const names = uniqueNames(raw);
    const meshes = result.meshes.map((mesh, i) => {
      const checked = checkMesh(name, `solid ${i + 1} (${names[i]})`, mesh);
      return { name: names[i], color: meshColor(mesh), ...checked };
    });
    return encodeScene(meshes, src);
  }

  return {
    SCENE_VERSION,
    DEFAULT_LINEAR_MM,
    DEFAULT_ANGULAR_DEG,
    ImportError,
    formatOf,
    uniqueNames,
    checkMesh,
    encodeScene,
    convert,
  };
});
