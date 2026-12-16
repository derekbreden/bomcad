import { isLocalDirectCadFormat } from "../../components/BomcadViewer3D";
import { workbenchAsset } from "../../lib/workbenchAsset";

export const previewFormats = ".step,.stp,.iges,.igs,.brep,.mesh,.stl,.glb";

export interface OpenedModel {
  bytes: Uint8Array<ArrayBuffer>;
  name: string;
}

export async function readModel(file: File, signal: AbortSignal): Promise<OpenedModel> {
  if (!file.size) throw Error("This file is empty. Choose a model with geometry.");
  if (isLocalDirectCadFormat(file.name)) {
    return { bytes: new Uint8Array(await file.arrayBuffer()), name: file.name };
  }
  if (!/\.(step|stp|iges|igs|brep)$/i.test(file.name)) {
    throw Error("Choose a STEP, IGES, BREP, STL, GLB or Bomcad mesh file.");
  }
  const unavailable = "The model reader couldn’t start. Check your connection and reopen the file.";
  signal.throwIfAborted();
  const worker = new Worker(workbenchAsset("step/browser.js"));
  try {
    return await new Promise<OpenedModel>((resolve, reject) => {
      signal.addEventListener("abort", () => reject(signal.reason), { once: true });
      worker.onmessage = ({ data }) => {
        if (data.scene) resolve({ bytes: data.scene, name: file.name + ".mesh" });
        else reject(Error(data.failed === "model"
          ? "We couldn’t read a solid from this file. Check that the model opens in your CAD app and export it again."
          : unavailable));
      };
      worker.onerror = () => reject(Error(unavailable));
      worker.postMessage(file);
    });
  } finally {
    worker.terminate();
  }
}
