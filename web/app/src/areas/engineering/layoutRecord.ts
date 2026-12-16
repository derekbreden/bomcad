import { sha256Hex } from "../../../../viewer/digest.js";
import { measureWith, openModel, type Gap, type Layout, type Move, type Reading } from "./clearance";

export interface LayoutRecord {
  fileId: string;
  sourceDigest: string;
  resultDigest: string;
  pair: boolean;
  moving: string;
  fixed: string;
  move: Move;
  gap: Gap;
}

export function layoutIdentity(record?: LayoutRecord) {
  if (!record) return;
  const { move, gap } = record;
  return [record.fileId, record.sourceDigest, record.resultDigest, record.pair, record.moving, record.fixed,
    move?.moving, move?.fixed, move?.axis, move?.distance,
    gap?.clearance_mm, gap?.intersection_volume_mm3, gap?.surface_distance_mm];
}

export function sameSolids(layout: Layout, saved: LayoutRecord) {
  return layout.names[saved.move.moving] === saved.moving && layout.names[saved.move.fixed] === saved.fixed;
}

export async function recordModel(
  scene: ArrayBuffer, measure: Awaited<ReturnType<typeof measureWith>>, fileId: string, pair: boolean,
) {
  const sourceDigest = await sha256Hex(scene);
  const { layout, compare } = openModel(scene, measure, pair);
  async function read(move: Move): Promise<Reading & { record: LayoutRecord }> {
    const reading = compare(move);
    const resultDigest = await sha256Hex(reading.preview);
    return { ...reading, record: {
      fileId, sourceDigest, resultDigest, pair, move, gap: reading.after,
      moving: layout.names[move.moving], fixed: layout.names[move.fixed],
    } };
  }
  async function reproduce(saved: LayoutRecord) {
    if (sourceDigest !== saved.sourceDigest || !sameSolids(layout, saved)) {
      throw Error("The source model has changed. Retrieve the reviewed file before using this layout.");
    }
    const result = await read(saved.move);
    if (JSON.stringify(layoutIdentity(result.record)) !== JSON.stringify(layoutIdentity(saved))) {
      throw Error("This model does not reproduce the reviewed geometry and measurement.");
    }
    return result;
  }
  return { layout, read, reproduce };
}
