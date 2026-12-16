import { measureWith, type Move } from "./clearance";
import { recordModel, type LayoutRecord } from "./layoutRecord";

let model: Awaited<ReturnType<typeof recordModel>>;
interface Request {
  id: number;
  scene?: ArrayBuffer;
  fileId?: string;
  pair?: boolean;
  move?: Move;
  saved?: LayoutRecord;
}

self.onmessage = async ({ data }: MessageEvent<Request>) => {
  const { id, scene, move, saved } = data;
  try {
    if (scene) {
      const response = await fetch(new URL("./bomcad.wasm", import.meta.url));
      if (!response.ok) throw Error("Couldn’t load the measurement engine.");
      model = await recordModel(scene, await measureWith(await response.arrayBuffer()), data.fileId ?? "", !!data.pair);
      if (!saved) {
        self.postMessage({ id, layout: model.layout });
        return;
      }
    }
    if (saved || move) {
      const reading = saved ? await model.reproduce(saved) : await model.read(move!);
      self.postMessage({ id, reading }, { transfer: [reading.preview] });
    }
  } catch (error) {
    self.postMessage({ id, error: error instanceof Error ? error.message : "Couldn’t measure this model." });
  }
};
