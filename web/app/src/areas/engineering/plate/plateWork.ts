import { readWorkInput, workFileTypes } from "../../../kept/open";
import { declareKind, newWork, workFile, type KeptWork } from "../../../kept/work";
import { cuttingProblem, drawingName, readPlate, title, type Plate } from "./drawing";
import { readDxf } from "./dxf";

function plateFields(value: unknown) {
  try {
    return readPlate(value);
  } catch {
    return undefined;
  }
}

export const plates = declareKind<Plate>({
  name: "plate", noun: "plate", prefix: "PLT", page: "mounting-plate/", arena: "plate",
  title, fields: plateFields, problem: plate => cuttingProblem(plate) ?? "", revised: readPlate,
});

/** What the drawing chooser offers: a DXF cut profile, or a plate's design file, PDF or link. */
export const drawingFileTypes = ".dxf," + workFileTypes;

/**
 * The editable design as a file: the plate's kept record, so the same plate comes back wherever
 * it is opened. Without a record, as in a workspace, the file starts a record of its own.
 */
export function designFile(plate: Plate, record?: KeptWork<Plate>) {
  const drawing = readPlate(plate);
  const work = record ? { ...record, draft: drawing, updatedAt: new Date().toISOString() } : newWork(plates, drawing);
  return new File([workFile(work)], drawingName(drawing) + ".bomcad.json", { type: "application/json" });
}

/** A drawing from a DXF cut profile, or from a plate's design file, shop drawing PDF or link. */
export async function readDrawing(input: File, unit?: "mm" | "in") {
  if (/\.dxf$/i.test(input.name)) {
    const source = readDxf(new TextDecoder().decode(await input.arrayBuffer()), input.name, unit);
    return { plate: source.plate, dxf: "DXF · " + source.unit + " · Lower left (" + source.left + ", " + source.bottom + ") becomes (0, 0) mm." };
  }
  const work = await readWorkInput(input, [plates]).catch(() => undefined);
  if (!work) throw Error("Choose a DXF drawing or a Bomcad plate design.");
  return { plate: work.draft, dxf: undefined };
}
