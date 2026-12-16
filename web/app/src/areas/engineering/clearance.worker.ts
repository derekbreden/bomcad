import { measureWith, openModel, type Move } from "./clearance";

let model: ReturnType<typeof openModel>;

self.onmessage = async ({ data }: MessageEvent<{ scene?: ArrayBuffer; pair?: boolean; move?: Move; id: number }>) => {
  const { id, scene, move } = data;
  try {
    if (scene) {
      const response = await fetch(new URL("./bomcad.wasm", import.meta.url));
      if (!response.ok) throw Error("Couldn’t load the measurement engine.");
      model = openModel(scene, await measureWith(await response.arrayBuffer()), data.pair);
      self.postMessage({ id, layout: model.layout });
    } else if (move) {
      const reading = model.compare(move);
      self.postMessage({ id, reading }, { transfer: [reading.preview] });
    }
  } catch (error) {
    self.postMessage({ id, error: error instanceof Error ? error.message : "Couldn’t measure this model." });
  }
};
