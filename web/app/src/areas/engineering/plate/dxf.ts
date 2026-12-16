import { cuttingProblem, readPlate, roundMm, type Plate, type Bore } from "./drawing";

type Pair = [number, string];
export function plateDxf(plate: Plate) {
  const issue = cuttingProblem(plate);
  if (issue) throw Error(issue);
  const { width, height, holes } = plate;
  const lines: (string | number)[] = [0, "SECTION", 2, "HEADER", 9, "$ACADVER", 1, "AC1015",
    9, "$INSUNITS", 70, 4, 0, "ENDSEC", 0, "SECTION", 2, "ENTITIES"];
  const outline = [[0, 0], [width, 0], [width, height], [0, height]];
  function entity(kind: string, cls: string) {
    lines.push(0, kind, 100, "AcDbEntity", 8, "0", 100, cls);
  }
  outline.forEach(([x, y], i) => {
    const [u, v] = outline[(i + 1) % 4];
    entity("LINE", "AcDbLine");
    lines.push(10, x, 20, y, 30, 0, 11, u, 21, v, 31, 0);
  });
  for (const h of holes) {
    entity("CIRCLE", "AcDbCircle");
    lines.push(10, h.x, 20, h.y, 30, 0, 40, h.diameter / 2);
  }
  return [...lines, 0, "ENDSEC", 0, "EOF", ""].join("\r\n");
}

const outlineMessage = "Use one axis-aligned rectangle drawn with four lines or one closed lightweight polyline.";
const planeMessage = "Use the XY plane at Z = 0 for the outline and circular holes.";
export const missingUnits = "The DXF has no drawing units. Choose its units.";

/** Through holes only. No projection or flattening of unfamiliar features. */
export function readDxf(text: string, name: string, units?: "mm" | "in") {
  const lines = text.trim().split(/\r?\n/);
  if (!text.trim() || lines.length % 2 || lines.length > 250000) throw Error("Choose a complete ASCII DXF drawing.");
  const pairs: Pair[] = [];
  for (let i = 0; i < lines.length; i += 2) {
    if (!/^\s*\d+\s*$/.test(lines[i])) throw Error("Expected a DXF group code at line " + (i + 1) + ".");
    pairs.push([Number(lines[i]), lines[i + 1].trim()]);
  }
  const start = pairs.findIndex(([k, s]) => k === 2 && s === "ENTITIES");
  const end = pairs.findIndex(([k, s], i) => i > start && k === 0 && s === "ENDSEC");
  if (start < 0 || end < 0 || pairs.at(-1)?.[1] !== "EOF") throw Error("Choose a complete DXF with an ENTITIES section.");
  const header = pairs.findIndex(([k, s]) => k === 9 && s === "$INSUNITS");
  const declared = header < 0 ? "0" : pairs[header + 1][1];
  if (!["0", "1", "4"].includes(declared)) throw Error("Save the DXF in millimetres or inches.");
  if (declared === "0" && !units) throw Error(missingUnits);
  const scale = declared === "1" || (declared === "0" && units === "in") ? 25.4 : 1;
  const outline: number[][] = [];
  const holes: Bore[] = [];
  const number = (raw: string | undefined) => {
    if (!raw || !/^[+\-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(raw) || !Number.isFinite(Number(raw)))
      throw Error("Check the DXF for missing or invalid dimensions.");
    return Number(raw);
  };
  for (let i = start + 1; i < end;) {
    const [k, kind] = pairs[i++];
    if (k === 999) continue;
    if (k !== 0) throw Error("Unexpected data in the DXF drawing.");
    const first = i;
    while (i < end && pairs[i][0] !== 0) i++;
    const data = pairs.slice(first, i);
    const codes = (key: number) => data.filter(([code]) => code === key).map(([, value]) => number(value));
    const read = (key: number) => {
      const values = codes(key);
      if (values.length !== 1) throw Error("Check the dimensions of the DXF " + kind + ".");
      return values[0];
    };
    if ([30, 31, 38, 39, 67, 210, 220].some(key => codes(key).some(n => n !== 0))
      || codes(230).some(n => n !== 1)) throw Error(planeMessage);
    if (kind === "LINE") outline.push([read(10), read(20), read(11), read(21)]);
    else if (kind === "LWPOLYLINE") {
      const x = codes(10), y = codes(20);
      if (x.length !== 4 || y.length !== 4 || read(90) !== 4 || !(read(70) & 1)
        || [40, 41, 42, 43].some(key => codes(key).some(n => n !== 0))) throw Error(outlineMessage);
      x.forEach((u, j) => outline.push([u, y[j], x[(j + 1) % 4], y[(j + 1) % 4]]));
    } else if (kind === "CIRCLE") {
      holes.push({ id: "H" + (holes.length + 1), x: read(10), y: read(20), diameter: read(40) * 2 });
    } else throw Error("This drawing includes " + kind.slice(0, 24) + ". Export just the rectangle and circles.");
  }
  if (outline.length !== 4) throw Error(outlineMessage);
  const xs = outline.flatMap(([x, , u]) => [x, u]), ys = outline.flatMap(([, y, , v]) => [y, v]);
  const left = Math.min(...xs), bottom = Math.min(...ys), right = Math.max(...xs), top = Math.max(...ys);
  const seen = new Set<string>();
  for (const [x, y, u, v] of outline) {
    if (y === v && [top, bottom].includes(y) && Math.min(x, u) === left && Math.max(x, u) === right) seen.add("y" + y);
    if (x === u && [left, right].includes(x) && Math.min(y, v) === bottom && Math.max(y, v) === top) seen.add("x" + x);
  }
  if (seen.size !== 4) throw Error(outlineMessage);
  const distance = (n: number) => {
    const value = n * scale;
    if (Math.abs(value - roundMm(value)) > 1e-8) throw Error("Use dimensions with at most six decimal places in mm.");
    return roundMm(value);
  };
  const plate = readPlate({
    units: "mm", width: distance(right - left), height: distance(top - bottom), thickness: 8,
    name: name.replace(/\.dxf$/i, "").trim().slice(0, 60) || "Mounting plate",
    revision: "A", material: "", minWall: 5,
    holes: holes.map(h => ({ ...h, x: distance(h.x - left), y: distance(h.y - bottom), diameter: distance(h.diameter) })),
  });
  return { plate, unit: scale === 1 ? "mm" : "in", left, bottom };
}

export function openDrawing(name: string, text: string, unit?: "mm" | "in") {
  if (!/\.dxf$/i.test(name)) return { plate: readPlate(JSON.parse(text)), dxf: undefined };
  const source = readDxf(text, name, unit);
  return { plate: source.plate,
    dxf: "DXF · " + source.unit + " · Lower left (" + source.left + ", " + source.bottom + ") becomes (0, 0) mm." };
}
