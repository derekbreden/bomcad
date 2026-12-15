#!/usr/bin/env node
// The Node host for convert.cjs: reads a STEP, IGES or BREP file with occt-import-js
// (OpenCascade in WebAssembly) and writes the bomcad flat scene file (version 3) to stdout or
// to --out. Diagnostics go to stderr. Any problem ends with exit code 1 and no output written.

import { createHash } from 'node:crypto';
import { existsSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { basename, dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import shared from './convert.cjs';

const require = createRequire(import.meta.url);

const {
  DEFAULT_ANGULAR_DEG,
  DEFAULT_LINEAR_MM,
  ImportError,
  convert,
  convertWithMetadata,
  formatOf,
} = shared;
export { DEFAULT_ANGULAR_DEG, DEFAULT_LINEAR_MM, ImportError };
export const {
  SCENE_VERSION,
  checkMesh,
  detectStepUnits,
  encodeScene,
  extractBrepSummary,
  uniqueNames,
} = shared;

const USAGE = `usage: node step/import.mjs <file.step|.stp|.iges|.igs|.brep> [--out FILE.mesh] [--linear MM] [--angular DEG] [--brep-summary] [--meta-out FILE.json]

Reads the file with OpenCascade and writes a bomcad scene file (one mesh per solid).
  --out FILE       write here instead of stdout
  --linear MM      largest distance between the true surface and its triangles (default ${DEFAULT_LINEAR_MM})
  --angular DEG    largest angle between neighbouring triangles on a curve (default ${DEFAULT_ANGULAR_DEG})
  --brep-summary   embed optional brep_summary metadata block in the scene JSON header
  --meta-out FILE  write optional brep_summary JSON sidecar metadata to FILE`;

function fail(message) {
  throw new ImportError(message);
}

export function parseArgs(argv) {
  const opts = {
    input: null,
    out: null,
    metaOut: null,
    brepSummary: false,
    linear: DEFAULT_LINEAR_MM,
    angular: DEFAULT_ANGULAR_DEG,
  };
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
    } else if (arg === '--meta-out') {
      if (!argv[i + 1]) fail('--meta-out needs a file name');
      opts.metaOut = argv[++i];
    } else if (arg === '--brep-summary') {
      opts.brepSummary = true;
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
  if (!occtPromise) {
    const localOcct = join(dirname(fileURLToPath(import.meta.url)), 'occt-import-js.js');
    const factory = existsSync(localOcct) ? require(localOcct) : require('occt-import-js');
    occtPromise = factory({
      print: (line) => process.stderr.write(`occt: ${line}\n`),
      printErr: (line) => process.stderr.write(`occt: ${line}\n`),
    });
  }
  return occtPromise;
}

/** Reads a CAD file and returns the scene file bytes. */
export async function importFile(
  file,
  { linear = DEFAULT_LINEAR_MM, angular = DEFAULT_ANGULAR_DEG, includeBrepSummary = false } = {},
) {
  if (!formatOf(file)) fail(`${file}: unknown file type; expected .step, .stp, .iges, .igs or .brep`);
  let bytes;
  try {
    bytes = readFileSync(file);
  } catch (error) {
    fail(`${file}: cannot read the file (${error.code ?? error.message})`);
  }
  if (bytes.length === 0) fail(`${file}: the file is empty`);
  const src = createHash('sha256').update(bytes).digest('hex');
  const occt = await loadOcct();
  const plain = new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.length);
  const scene = convert(occt, plain, { name: file, src, linear, angular, includeBrepSummary });
  return Buffer.from(scene.buffer, scene.byteOffset, scene.byteLength);
}

/** Reads a CAD file and returns both scene bytes and extracted `brep_summary` metadata. */
export async function importFileWithMetadata(
  file,
  { linear = DEFAULT_LINEAR_MM, angular = DEFAULT_ANGULAR_DEG, includeBrepSummary = false } = {},
) {
  if (!formatOf(file)) fail(`${file}: unknown file type; expected .step, .stp, .iges, .igs or .brep`);
  let bytes;
  try {
    bytes = readFileSync(file);
  } catch (error) {
    fail(`${file}: cannot read the file (${error.code ?? error.message})`);
  }
  if (bytes.length === 0) fail(`${file}: the file is empty`);
  const src = createHash('sha256').update(bytes).digest('hex');
  const occt = await loadOcct();
  const plain = new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.length);
  const { scene, brep_summary } = convertWithMetadata(occt, plain, {
    name: file,
    src,
    linear,
    angular,
    includeBrepSummary,
  });
  return {
    scene: Buffer.from(scene.buffer, scene.byteOffset, scene.byteLength),
    brep_summary,
  };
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
  let brepSummary = null;
  try {
    if (opts.metaOut) {
      const out = await importFileWithMetadata(opts.input, {
        linear: opts.linear,
        angular: opts.angular,
        includeBrepSummary: opts.brepSummary,
      });
      scene = out.scene;
      brepSummary = out.brep_summary;
    } else {
      scene = await importFile(opts.input, {
        linear: opts.linear,
        angular: opts.angular,
        includeBrepSummary: opts.brepSummary,
      });
    }
  } catch (error) {
    const message = error instanceof ImportError ? error.message : `${opts.input}: ${error.stack ?? error}`;
    process.stderr.write(`bomcad-step: ${message}\n`);
    return exit(1);
  }
  if (opts.metaOut && brepSummary) {
    const metaTemp = join(dirname(opts.metaOut), `.${basename(opts.metaOut)}.${process.pid}.tmp`);
    try {
      writeFileSync(metaTemp, JSON.stringify(brepSummary, null, 2));
      renameSync(metaTemp, opts.metaOut);
    } catch (error) {
      rmSync(metaTemp, { force: true });
      process.stderr.write(`bomcad-step: ${opts.metaOut}: cannot write metadata (${error.code ?? error.message})\n`);
      return exit(1);
    }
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
