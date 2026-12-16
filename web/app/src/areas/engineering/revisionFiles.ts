import type { TenantFileMeta } from "../../types/domain";
import { loadModel } from "./ModelSpacing";
import { type ModelUnit, type Geometry } from "./geometryEngine";
import { readModel } from "./modelFile";

export interface RevisionFile {
  source: File | TenantFileMeta;
  unit?: ModelUnit;
  unitsRequired?: boolean;
}

export function localRevision(file: File, unit?: ModelUnit): RevisionFile {
  if (/\.stl$/i.test(file.name)) return { source: file, unit, unitsRequired: true };
  if (/\.glb$/i.test(file.name)) return { source: file, unit: unit ?? "m" };
  return { source: file };
}

export function fileLabel(file: RevisionFile) {
  const source = file.source;
  if (source instanceof File) return source.name;
  return [source.filename, source.revision && "Rev " + source.revision].filter(Boolean).join(" · ");
}

export async function revisionBytes(tenant: string, file: RevisionFile, signal: AbortSignal): Promise<Geometry> {
  const { source, unit } = file;
  if (!(source instanceof File)) {
    return { bytes: await loadModel(tenant, source.file_id), format: "mesh" };
  }
  const model = await readModel(source, signal);
  const format = /\.stl$/i.test(model.name) ? "stl" : /\.glb$/i.test(model.name) ? "glb" : "mesh";
  return { bytes: model.bytes.buffer, format, unit };
}
