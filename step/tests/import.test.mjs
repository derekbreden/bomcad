import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, describe, test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { checkMesh, detectStepUnits, importFile, importFileWithMetadata, parseArgs, uniqueNames } from '../import.mjs';

/** The shared cases, as `cases.json` describes them. */
const CASES = JSON.parse(readFileSync(new URL('./cases.json', import.meta.url), 'utf8')).cases;

/** A case's file text, built from the sample's text. */
function caseText(c, sample) {
  if (c.text !== undefined) return c.text;
  if (c.header !== undefined) return sample.slice(0, sample.indexOf('DATA;')) + c.header;
  let text = sample;
  for (const [from, to] of c.replace ?? []) {
    assert.ok(text.includes(from), `${c.case}: the sample has no ${from}`);
    text = text.replace(from, () => to);
  }
  for (const [pattern, to] of c.regex ?? []) text = text.replace(new RegExp(pattern, 'g'), () => to);
  if (c.append) {
    const at = text.lastIndexOf('ENDSEC;');
    text = text.slice(0, at) + c.append + text.slice(at);
  }
  return text;
}

const ROOT = fileURLToPath(new URL('../..', import.meta.url));
const SCRIPT = join(ROOT, 'step', 'import.mjs');
const SAMPLE = join(ROOT, 'examples', 'bracket', 'bracket.step');
const SAMPLE_MESH = join(ROOT, 'examples', 'bracket', 'bracket.mesh');
const PARTS = ['base_plate', 'bracket', 'motor', 'cover', 'carriage', 'limit_switch',
  'screw_1', 'screw_2', 'screw_3', 'screw_4'];

/** Decodes a version 3 scene file, checking every rule the Rust decoders check. */
function decode(bytes) {
  assert.ok(bytes.length >= 4, 'truncated header');
  const size = bytes.readUInt32LE(0);
  const end = 4 + size;
  assert.equal(end % 4, 0, 'header must end on a 4-byte boundary');
  const text = bytes.subarray(4, end).toString('utf8');
  assert.match(text, /^\{.*\} *$/s, 'header is JSON padded with spaces');
  const header = JSON.parse(text);
  assert.equal(header.v, 3);
  assert.match(header.src, /^[0-9a-f]{64}$/);
  const blob = bytes.subarray(end);
  const words = ([offset, count], kind) => {
    assert.equal(offset % 4, 0, `${kind} offset is not a multiple of 4`);
    assert.ok(offset + 4 * count <= blob.length, `${kind} runs past the end of the file`);
    const copy = blob.buffer.slice(blob.byteOffset + offset, blob.byteOffset + offset + 4 * count);
    return kind === 'f32' ? new Float32Array(copy) : new Uint32Array(copy);
  };
  const meshes = header.meshes.map((e) => {
    assert.deepEqual(Object.keys(e).sort(), ['color', 'fac', 'idx', 'name', 'nrm', 'pos']);
    assert.equal(typeof e.name, 'string');
    assert.ok(e.color === null || (e.color.length === 3 && e.color.every((c) => c >= 0 && c <= 1)));
    assert.equal(e.pos[1] % 3, 0);
    assert.equal(e.idx[1] % 3, 0);
    assert.equal(e.fac[1] % 2, 0);
    assert.equal(e.nrm[1], e.pos[1]);
    const pos = words(e.pos, 'f32');
    const nrm = words(e.nrm, 'f32');
    const idx = words(e.idx, 'u32');
    const fac = words(e.fac, 'u32');
    assert.ok(pos.every(Number.isFinite) && nrm.every(Number.isFinite));
    assert.ok(pos.length > 0 && idx.length > 0, `${e.name} is empty`);
    assert.ok(idx.every((i) => i < pos.length / 3), `${e.name}: index outside the vertices`);
    const triangles = idx.length / 3;
    let next = 0;
    for (let k = 0; k < fac.length; k += 2) {
      assert.equal(fac[k], next, `${e.name}: face ${k / 2} does not follow the previous one`);
      assert.ok(fac[k + 1] >= fac[k]);
      next = fac[k + 1] + 1;
    }
    assert.equal(next, triangles, `${e.name}: face ranges do not cover every triangle`);
    return { ...e, pos, nrm, idx, fac };
  });
  return { header, meshes };
}

function bounds(mesh) {
  const min = [Infinity, Infinity, Infinity];
  const max = [-Infinity, -Infinity, -Infinity];
  mesh.pos.forEach((x, i) => {
    min[i % 3] = Math.min(min[i % 3], x);
    max[i % 3] = Math.max(max[i % 3], x);
  });
  return { min, max };
}

const srgbToLinear = (c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);

let dir;
let sampleText;
let scene;

before(async () => {
  dir = mkdtempSync(join(tmpdir(), 'bomcad-step-'));
  sampleText = readFileSync(SAMPLE, 'utf8');
  scene = decode(await importFile(SAMPLE));
});

after(() => rmSync(dir, { recursive: true, force: true }));

function fixture(name, text) {
  const path = join(dir, name);
  writeFileSync(path, text);
  return path;
}

function run(...args) {
  return spawnSync(process.execPath, [SCRIPT, ...args], { encoding: 'buffer' });
}

describe('sample bracket', () => {
  test('header and arrays decode', () => {
    assert.equal(scene.header.src, createHash('sha256').update(readFileSync(SAMPLE)).digest('hex'));
    assert.ok(scene.meshes.every((m) => m.fac.length >= 2));
  });

  test('one mesh per part, named after the STEP products', () => {
    const products = [...sampleText.matchAll(/PRODUCT\('([^']*)'/g)].map((m) => m[1]);
    assert.equal(products.length - 1, PARTS.length, 'the sample has one product per part plus the assembly');
    assert.deepEqual(scene.meshes.map((m) => m.name), PARTS);
  });

  test('face ranges match the B-rep faces of simple parts', () => {
    const byName = Object.fromEntries(scene.meshes.map((m) => [m.name, m]));
    for (const box of ['cover', 'carriage', 'limit_switch']) {
      assert.equal(byName[box].fac.length / 2, 6, `${box} is a box with six faces`);
      assert.equal(byName[box].idx.length / 3, 12, `${box} has two triangles per face`);
    }
    // Screw: head top, head side, head underside ring, shank side, shank end.
    assert.equal(byName.screw_1.fac.length / 2, 5);
  });

  test('lengths are millimetres with +Z up', () => {
    const byName = Object.fromEntries(scene.meshes.map((m) => [m.name, m]));
    const plate = bounds(byName.base_plate);
    assert.deepEqual(plate.min, [0, 0, 0]);
    assert.deepEqual(plate.max, [120, 80, 6]);
    const sw = bounds(byName.limit_switch);
    assert.ok(Math.abs(sw.min[2] - 5.6) < 1e-5, `limit switch bottom at ${sw.min[2]}`);
    const motor = bounds(byName.motor);
    const cover = bounds(byName.cover);
    assert.ok(Math.abs(cover.min[2] - motor.max[2] - 2.0) < 1e-5, 'motor to cover clearance is 2.00 mm');
  });

  test('colours are linear RGB', () => {
    const plate = scene.meshes.find((m) => m.name === 'base_plate');
    const expected = [0.62, 0.64, 0.68].map(srgbToLinear);
    plate.color.forEach((c, i) => assert.ok(Math.abs(c - expected[i]) < 1e-4, `channel ${i}: ${c}`));
  });

  test('the checked-in bracket.mesh is the importer output for bracket.step', async () => {
    assert.ok(Buffer.from(await importFile(SAMPLE)).equals(readFileSync(SAMPLE_MESH)),
      'regenerate examples/bracket/bracket.mesh with step/import.mjs');
  });
});

describe('command line', () => {
  test('stdout and --out carry the same scene; diagnostics go to stderr', () => {
    const out = join(dir, 'cli.mesh');
    const toFile = run(SAMPLE, '--out', out);
    assert.equal(toFile.status, 0, toFile.stderr.toString());
    assert.equal(toFile.stdout.length, 0);
    const toStdout = run(SAMPLE);
    assert.equal(toStdout.status, 0);
    assert.ok(toStdout.stdout.equals(readFileSync(out)));
    assert.match(toStdout.stderr.toString(), /bytes in \d+ ms/);
    decode(toStdout.stdout);
  });

  test('a coarser tolerance gives fewer triangles', () => {
    const coarse = decode(run(SAMPLE, '--linear', '0.5', '--angular', '30').stdout);
    const count = (s) => s.meshes.reduce((n, m) => n + m.idx.length / 3, 0);
    assert.ok(count(coarse) < count(scene));
  });

  test('bad arguments exit 2 with usage', () => {
    for (const args of [[], ['--linear', '0', SAMPLE], ['--angular', 'x', SAMPLE], ['--bogus', SAMPLE],
      [SAMPLE, SAMPLE], ['--out']]) {
      const r = run(...args);
      assert.equal(r.status, 2, `args ${JSON.stringify(args)}`);
      assert.match(r.stderr.toString(), /usage:/);
      assert.equal(r.stdout.length, 0);
    }
    assert.throws(() => parseArgs(['--angular', '90', 'a.step']), /below 90/);
  });
});

describe('shared cases', () => {
  for (const c of CASES) {
    test(c.case, async () => {
      const path = fixture(c.file, caseText(c, sampleText));
      if (c.error) {
        await assert.rejects(importFile(path), (error) => new RegExp(c.error).test(error.message));
        return;
      }
      const { meshes } = decode(await importFile(path));
      if (c.names) assert.deepEqual(meshes.map((m) => m.name), c.names);
      if (c.bounds) {
        const { min, max } = bounds(meshes.find((m) => m.name === c.bounds.solid));
        [...min, ...max].forEach((v, i) => {
          assert.ok(Math.abs(v - [...c.bounds.min, ...c.bounds.max][i]) < 1e-4, `${c.bounds.solid}: ${min} to ${max}`);
        });
      }
    });
  }

  test('uniqueNames skips names already taken', () => {
    assert.deepEqual(uniqueNames(['a', 'a/2', 'a', 'a']), ['a', 'a/2', 'a/3', 'a/4']);
  });
});

describe('refusals', () => {
  const refused = (args, pattern) => {
    const out = join(dir, `refused-${Math.random().toString(36).slice(2)}.mesh`);
    const r = run(...args, '--out', out);
    assert.equal(r.status, 1, r.stderr.toString());
    assert.match(r.stderr.toString(), pattern);
    assert.equal(r.stdout.length, 0);
    assert.ok(!existsSync(out), 'no scene is written on failure');
  };

  test('missing file', () => refused([join(dir, 'missing.step')], /missing\.step: cannot read the file/));
  test('a refused file writes nothing', () => refused([fixture('junk.step', 'not a step file\n')], /junk\.step: OpenCascade could not read it as STEP/));
  test('unwritable --out', () => {
    const r = run(SAMPLE, '--out', join(dir, 'no-such-dir', 'x.mesh'));
    assert.equal(r.status, 1);
    assert.match(r.stderr.toString(), /x\.mesh: cannot write the scene/);
  });

  const good = () => ({
    attributes: {
      position: { array: [0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1] },
      normal: { array: [0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1] },
    },
    index: { array: [0, 1, 2, 0, 1, 3] },
    brep_faces: [{ first: 0, last: 0 }, { first: 1, last: 1 }],
  });
  const gate = (mutate, pattern) => {
    const mesh = good();
    mutate(mesh);
    assert.throws(() => checkMesh('f.step', 'solid 1 (p)', mesh), pattern);
  };

  test('a well-formed mesh passes the gates', () => {
    assert.doesNotThrow(() => checkMesh('f.step', 'solid 1 (p)', good()));
  });
  test('no triangles', () => gate((m) => { m.index.array = []; }, /f\.step: solid 1 \(p\): shape has no triangles/));
  test('non-finite coordinate', () => gate((m) => { m.attributes.position.array[4] = NaN; }, /non-finite coordinate at vertex 1/));
  test('coordinate too large for f32', () => gate((m) => { m.attributes.position.array[0] = 1e39; }, /non-finite coordinate at vertex 0/));
  test('missing normals', () => gate((m) => { delete m.attributes.normal; }, /no normal for every vertex/));
  test('index out of range', () => gate((m) => { m.index.array[5] = 9; }, /names vertex 9/));
  test('face list short of the triangles', () => gate((m) => { m.brep_faces.pop(); }, /face list covers triangles 0\.\.0 of 0\.\.1/));
  test('face list with a hole', () => gate((m) => { m.brep_faces[1].first = 2; m.brep_faces[1].last = 2; }, /does not cover the triangles/));
  test('overlapping faces', () => gate((m) => { m.brep_faces[1].first = 0; }, /does not cover the triangles/));
  test('face with no triangles', () => gate((m) => { m.brep_faces.splice(1, 0, { first: 1, last: 0 }); }, /face 1 has no triangles/));
  test('no face list', () => gate((m) => { m.brep_faces = []; }, /no B-rep face list/));
});

test('the script runs as a program from another directory', () => {
  const out = execFileSync(process.execPath, [SCRIPT, SAMPLE], { cwd: dir, stdio: ['ignore', 'pipe', 'ignore'] });
  decode(out);
});

describe('brep_summary metadata extraction', () => {
  test('extracts source units, exact solid volumes, surface areas, and planar/cylindrical face counts', async () => {
    const { scene: sceneBytes, brep_summary } = await importFileWithMetadata(SAMPLE, { includeBrepSummary: true });
    const decoded = decode(sceneBytes);
    assert.ok(decoded.header.brep_summary, 'brep_summary embedded in header when requested');
    assert.equal(brep_summary.source_format, 'step');
    assert.equal(brep_summary.source_units, 'mm');
    assert.equal(brep_summary.units_scale_to_mm, 1.0);
    assert.equal(brep_summary.solid_count, PARTS.length);
    assert.ok(brep_summary.step_entity_counts.planes > 0);
    assert.ok(brep_summary.step_entity_counts.cylinders > 0);

    const byName = Object.fromEntries(brep_summary.solids.map((s) => [s.name, s]));
    // cover is a simple box -> 6 planar faces, 0 cylindrical
    assert.equal(byName.cover.planar_faces, 6);
    assert.equal(byName.cover.cylindrical_faces, 0);
    const [cx, cy, cz] = byName.cover.size_mm;
    assert.ok(Math.abs(byName.cover.volume_mm3 - cx * cy * cz) < 1e-2, `cover volume ${byName.cover.volume_mm3}`);
    assert.ok(Math.abs(byName.cover.surface_area_mm2 - 2 * (cx * cy + cy * cz + cz * cx)) < 1e-2);
    // screw_1 has 2 cylindrical faces (head side + shank side) and 3 planar faces
    assert.equal(byName.screw_1.cylindrical_faces, 2, `screw_1 cylinders: ${JSON.stringify(byName.screw_1)}`);
    assert.equal(byName.screw_1.planar_faces, 3);
    // base_plate has through-holes -> concave cylindrical features detected
    assert.ok(byName.base_plate.cylindrical_faces >= 4, `base_plate cylinders: ${byName.base_plate.cylindrical_faces}`);
    assert.ok(byName.base_plate.cylindrical_features.some((c) => c.is_concave));
  });

  test('detectStepUnits distinguishes inch STEP files even when SI mm is referenced', () => {
    const inchStep = new TextEncoder().encode(
      "ISO-10303-21;\nDATA;\n#1=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));\n"
      + "#2=CONVERSION_BASED_UNIT('INCH',#3);\nENDSEC;\n",
    );
    const detected = detectStepUnits(inchStep, 'step');
    assert.equal(detected.source_units, 'in');
    assert.equal(detected.units_scale_to_mm, 25.4);
  });

  test('--meta-out writes sidecar JSON while keeping .mesh output byte-identical to default', () => {
    const outMesh = join(dir, 'with-meta.mesh');
    const outMeta = join(dir, 'with-meta.brep.json');
    const r = run(SAMPLE, '--out', outMesh, '--meta-out', outMeta);
    assert.equal(r.status, 0, r.stderr.toString());
    assert.ok(readFileSync(outMesh).equals(readFileSync(SAMPLE_MESH)), 'default mesh bytes remain 100% identical');
    const meta = JSON.parse(readFileSync(outMeta, 'utf8'));
    assert.equal(meta.source_units, 'mm');
    assert.equal(meta.solid_count, PARTS.length);
  });

  test('--brep-summary embeds brep_summary in scene header', () => {
    const outMesh = join(dir, 'embedded-meta.mesh');
    const r = run(SAMPLE, '--out', outMesh, '--brep-summary');
    assert.equal(r.status, 0, r.stderr.toString());
    const decoded = decode(readFileSync(outMesh));
    assert.equal(decoded.header.brep_summary.solid_count, PARTS.length);
  });
});
