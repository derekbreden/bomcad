#!/usr/bin/env node
// Reads a STEP, IGES or BREP file with occt-import-js (OpenCascade in WebAssembly) and
// writes the bomcad flat scene file (version 3) to stdout or to --out.
// Diagnostics go to stderr. Any problem ends with exit code 1 and no output written.

import { createHash } from 'node:crypto';
import { readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { basename, dirname, extname, join } from 'node:path';
import { pathToFileURL } from 'node:url';

const require = createRequire(import.meta.url);

export const SCENE_VERSION = 3;
export const DEFAULT_LINEAR_MM = 0.01;
export const DEFAULT_ANGULAR_DEG = 5;

const USAGE = `usage: node step/import.mjs <file.step|.stp|.iges|.igs|.brep> [--out FILE.mesh] [--linear MM] [--angular DEG]

Reads the file with OpenCascade and writes a bomcad scene file (one mesh per solid).
  --out FILE     write here instead of stdout
  --linear MM    largest distance between the true surface and its triangles (default ${DEFAULT_LINEAR_MM})
  --angular DEG  largest angle between neighbouring triangles on a curve (default ${DEFAULT_ANGULAR_DEG})`;

const FORMATS = { '.step': 'step', '.stp': 'step', '.iges': 'iges', '.igs': 'iges', '.brep': 'brep' };

export class ImportError extends Error {}

function fail(message) {
  throw new ImportError(message);
}

export function parseArgs(argv) {
  const opts = { input: null, out: null, linear: DEFAULT_LINEAR_MM, angular: DEFAULT_ANGULAR_DEG };
  const number = (flag, text) => {
    const value = Number(text);
    if (text === undefined || text === '' || !Number.isFinite(value) || value <= 0) {
      fail(`${flag} needs a positive number, got ${text === undefined ? 'nothing' : JSON.stringify(text)}`);
    }
    return value;
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--out') {
      if (!argv[i + 1]) fail('--out needs a file name');
      opts.out = argv[++i];
    } else if (arg === '--linear') {
      opts.linear = number('--linear', argv[++i]);
    } else if (arg === '--angular') {
      opts.angular = number('--angular', argv[++i]);
      if (opts.angular >= 90) fail(`--angular must be below 90 degrees, got ${opts.angular}`);
    } else if (arg.startsWith('-')) {
      fail(`unknown option ${arg}`);
    } else if (opts.input === null) {
      opts.input = arg;
    } else {
      fail(`more than one input file: ${opts.input} and ${arg}`);
    }
  }
  if (opts.input === null) fail('no input file given');
  return opts;
}

let occtPromise = null;

function loadOcct() {
  // The WebAssembly module prints through these hooks; keep stdout for the scene file.
  occtPromise ??= require('occt-import-js')({
    print: (line) => process.stderr.write(`occt: ${line}\n`),
    printErr: (line) => process.stderr.write(`occt: ${line}\n`),
  });
  return occtPromise;
}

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

export function uniqueNames(raw) {
  const taken = new Set();
  return raw.map((name) => {
    let candidate = name;
    for (let n = 2; taken.has(candidate); n++) candidate = `${name}/${n}`;
    taken.add(candidate);
    return candidate;
  });
}

export function checkMesh(file, label, mesh) {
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

/** Encodes checked meshes as a version 3 scene file. */
export function encodeScene(meshes, src) {
  const parts = [];
  let offset = 0;
  const push = (typed) => {
    const range = [offset, typed.length];
    parts.push(Buffer.from(typed.buffer, typed.byteOffset, typed.byteLength));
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
  let json = JSON.stringify({ v: SCENE_VERSION, meshes: entries, src });
  json += ' '.repeat((4 - ((4 + Buffer.byteLength(json)) % 4)) % 4);
  const header = Buffer.from(json, 'utf8');
  const length = Buffer.alloc(4);
  length.writeUInt32LE(header.length, 0);
  // Buffers from Float32Array/Uint32Array are in host byte order; refuse to run where that
  // is not little-endian rather than write a scene the decoders would misread.
  if (new Uint8Array(new Uint32Array([1]).buffer)[0] !== 1) fail('this host is big-endian');
  return Buffer.concat([length, header, ...parts]);
}

/** Reads a CAD file and returns the scene file bytes. */
export async function importFile(file, { linear = DEFAULT_LINEAR_MM, angular = DEFAULT_ANGULAR_DEG } = {}) {
  const format = FORMATS[extname(file).toLowerCase()];
  if (!format) fail(`${file}: unknown file type; expected .step, .stp, .iges, .igs or .brep`);
  let bytes;
  try {
    bytes = readFileSync(file);
  } catch (error) {
    fail(`${file}: cannot read the file (${error.code ?? error.message})`);
  }
  if (bytes.length === 0) fail(`${file}: the file is empty`);
  const src = createHash('sha256').update(bytes).digest('hex');
  const occt = await loadOcct();
  const params = {
    linearUnit: 'millimeter',
    linearDeflectionType: 'absolute_value',
    linearDeflection: linear,
    angularDeflection: (angular * Math.PI) / 180,
  };
  const read = { step: occt.ReadStepFile, iges: occt.ReadIgesFile, brep: occt.ReadBrepFile }[format];
  let result;
  try {
    result = read(new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.length), params);
  } catch (error) {
    fail(`${file}: OpenCascade stopped while reading it (${error.message ?? error})`);
  }
  if (!result?.success) fail(`${file}: OpenCascade could not read it as ${format.toUpperCase()}`);
  if (!Array.isArray(result.meshes) || result.meshes.length === 0) fail(`${file}: no shapes with triangles in the file`);

  const nodeNames = meshNames(result);
  const raw = result.meshes.map((mesh, i) => mesh.name || nodeNames.get(i) || `solid-${i + 1}`);
  const names = uniqueNames(raw);
  const meshes = result.meshes.map((mesh, i) => {
    const checked = checkMesh(file, `solid ${i + 1} (${names[i]})`, mesh);
    return { name: names[i], color: meshColor(mesh), ...checked };
  });
  return encodeScene(meshes, src);
}

// Exits once earlier writes to stdout and stderr have left the process. Exiting at once
// rather than letting Node wind down skips the WebAssembly teardown, which takes longer
// than the import itself.
function exit(code) {
  process.stderr.write('', () => process.stdout.write('', () => process.exit(code)));
}

async function main() {
  let opts;
  try {
    opts = parseArgs(process.argv.slice(2));
  } catch (error) {
    if (!(error instanceof ImportError)) throw error;
    process.stderr.write(`bomcad-step: ${error.message}\n${USAGE}\n`);
    return exit(2);
  }
  const started = performance.now();
  let scene;
  try {
    scene = await importFile(opts.input, opts);
  } catch (error) {
    const message = error instanceof ImportError ? error.message : `${opts.input}: ${error.stack ?? error}`;
    process.stderr.write(`bomcad-step: ${message}\n`);
    return exit(1);
  }
  if (opts.out) {
    const temp = join(dirname(opts.out), `.${basename(opts.out)}.${process.pid}.tmp`);
    try {
      writeFileSync(temp, scene);
      renameSync(temp, opts.out);
    } catch (error) {
      rmSync(temp, { force: true });
      process.stderr.write(`bomcad-step: ${opts.out}: cannot write the scene (${error.code ?? error.message})\n`);
      return exit(1);
    }
  } else {
    process.stdout.write(scene);
  }
  const ms = (performance.now() - started).toFixed(0);
  process.stderr.write(`bomcad-step: ${opts.input}: ${scene.length} bytes in ${ms} ms\n`);
  return exit(0);
}

if (process.argv[1] && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
  await main();
}
