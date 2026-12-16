export const clampCenters = 80;
export const housing = "SP-ENC-01 Housing";
export const board = "SP-PCBA-01 Board";
const clamp = "SP-CLAMP-01 Mount";
export const firstCore = "Core A · ";
export const secondCore = "Core B · ";

interface Solid {
  name: string;
  pos: [number, number];
  nrm: [number, number];
  idx: [number, number];
  fac: [number, number];
  col?: [number, number];
}

// Both cores share the rail. Keep the positions, normals, faces, indices and optional
// vertex colours of each solid together so the preview is also a reusable .mesh.
export function pairOnClamp(source: ArrayBuffer) {
  const headerLength = new DataView(source).getUint32(0, true);
  const header: { v: number; meshes: Solid[] } = JSON.parse(
    new TextDecoder().decode(new Uint8Array(source, 4, headerLength)),
  );
  const payload = new Uint8Array(source, 4 + headerLength);
  const solids = header.meshes;
  if (header.v !== 3 || solids[0]?.name !== clamp || !solids.some(s => s.name === housing)
    || !solids.some(s => s.name === board) || solids.slice(1).some(s => !/^SP-(ENC|PCBA)-01 /.test(s.name))) {
    throw Error("This assembly needs the Sunpulse monitor model.");
  }
  const cores = solids.slice(1);
  const copy = (part: Solid, prefix: string, delta: number) => {
    const solid = { ...part, name: prefix + part.name };
    for (const key of ["pos", "nrm", "idx", "fac", "col"] as const) {
      const field = part[key];
      if (field) solid[key] = [field[0] + delta, field[1]];
    }
    return solid;
  };
  // Skip the rail in the second copy of the binary payload.
  const start = cores[0].pos[0];
  const meshes = [
    solids[0],
    ...cores.map(s => copy(s, firstCore, 0)),
    ...cores.map(s => copy(s, secondCore, payload.length - start)),
  ];
  const encoded = new TextEncoder().encode(JSON.stringify({ v: 3, meshes }));
  const padded = 4 * Math.ceil(encoded.length / 4);
  const scene = new Uint8Array(4 + padded + 2 * payload.length - start);
  new DataView(scene.buffer).setUint32(0, padded, true);
  scene.set(encoded, 4);
  scene.fill(32, 4 + encoded.length, 4 + padded);
  scene.set(payload, 4 + padded);
  scene.set(payload.subarray(start), 4 + padded + payload.length);
  for (const part of meshes.slice(1)) {
    const xyz = new Float32Array(scene.buffer, 4 + padded + part.pos[0], part.pos[1]);
    moveCore(xyz, part.name, clampCenters);
  }
  return scene.buffer;
}

export function moveCore(xyz: Float32Array, name: string, spacingDelta: number) {
  const dy = name.startsWith(firstCore) ? -spacingDelta / 2 : spacingDelta / 2;
  for (let i = 1; i < xyz.length; i += 3) xyz[i] += dy;
}

export function recordedSpacing(reading?: string) {
  const pitch = Number(reading?.match(/SP-CORE-01 × 2 · (\d+(?:\.\d+)?) mm centers ·/)?.[1]);
  return Number.isFinite(pitch) && pitch > 0 ? pitch : clampCenters;
}
