import type { ModelLayer } from "../../components/BomcadViewer3D";
import type { Review } from "./revisionAnalysis";

export type LayerMode = "Earlier" | "Overlay" | "Later";
export const layerBody = (name: string) => name.substring(name.lastIndexOf(":") + 1);
const orange = 0xfb7c45, blue = 0x38bdf8, steel = 0x93a5b4;

export function revisionLayers(review: Review, mode: LayerMode, focus: string[]): ModelLayer[] {
  const visible: ModelLayer[] = [];
  const layers = new Set(review.layers);
  for (const body of review.bodies) {
    const { change, label, name } = body;
    if (focus.length && !focus.includes(name)) continue;
    const old = "was:" + name;
    const add = (name: string, side: string, color?: number, opacity?: number) => {
      if (layers.has(name)) visible.push({ name, label: side + " · " + label, color, opacity });
    };
    if (mode === "Earlier") {
      if (body.a != null) add(change === "same" ? name : old, mode, change === "same" ? steel : orange);
    } else if (mode === "Later") {
      if (body.b != null) add(name, mode, change === "same" ? steel : blue);
    } else if (change === "moved") {
      add(name, "Later", blue);
      add(old, "Earlier", orange, .48);
    } else if (change === "removed") add(old, "Earlier only", orange);
    else if (change === "added") add(name, "Later only", blue);
    else if (change === "changed") {
      add("tinted:" + name, "Later surface");
      add("removed:" + name, "Earlier surface", orange, .46);
    } else add(name, "Both", steel);
  }
  return visible;
}
