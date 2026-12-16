import { bomcadApi } from "../../api/client";
import type { TenantFileMeta } from "../../types/domain";
import { loadModel } from "./ModelSpacing";
import { type ModelUnit, type Geometry } from "./geometryEngine";
import { readModel } from "./modelFile";

export interface RevisionFile {
  source: File | TenantFileMeta;
  unit?: ModelUnit;
  unitsRequired?: boolean;
}

export function localRevision(source: File | TenantFileMeta, unit?: ModelUnit): RevisionFile {
  const name = source instanceof File ? source.name : source.filename;
  if (/\.stl$/i.test(name)) return { source, unit, unitsRequired: true };
  if (/\.glb$/i.test(name)) return { source, unit: unit ?? "m" };
  return { source };
}

export const examples = [
  { revision: "A", name: "Motor bracket A.step", href: "./step/bracket.step" },
  { revision: "B", name: "Motor bracket B.step", href: "./step/bracket-b.step" },
  { revision: "C", name: "Motor bracket C.step", href: "./step/bracket-c.step" },
];

export async function openExample({ name, href }: typeof examples[number]) {
  const response = await fetch(href);
  if (!response.ok) throw Error("Couldn’t load the bracket. Try reopening Bomcad.");
  return localRevision(new File([await response.arrayBuffer()], name, { type: "model/step" }));
}

export function fileLabel(file: RevisionFile) {
  const source = file.source;
  if (source instanceof File) return source.name;
  return [source.filename, source.revision && "Rev " + source.revision].filter(Boolean).join(" · ");
}

export async function revisionBytes(tenant: string, file: RevisionFile, signal: AbortSignal): Promise<Geometry> {
  const { source, unit } = file;
  const name = source instanceof File ? source.name : source.filename;
  const format = /\.stl$/i.test(name) ? "stl" : /\.glb$/i.test(name) ? "glb" : "mesh";
  const bytes = source instanceof File ? (await readModel(source, signal)).bytes.buffer :
    format === "mesh" ? await loadModel(tenant, source.file_id) :
      await bomcadApi.fetchBinary(bomcadApi.getTenantFileUrl(tenant, source.file_id));
  if (format === "glb" && unit !== "m" && bytes.byteLength >= 20) {
    const size = new DataView(bytes).getUint32(12, true);
    if (size <= bytes.byteLength - 20) {
      const extras = JSON.parse(new TextDecoder().decode(new Uint8Array(bytes, 20, size))).asset?.extras;
      if (extras?.bomcad || extras?.calipers) throw Error("This GLB encodes its scale. Keep the file units in metres.");
    }
  }
  return { bytes, format, unit, label: name.replace(/\.stl$/i, "") };
}
