import { loadGeometryEngine } from "./geometryEngine";
import { openRevisions, type ReviewRequest, type ReviewReply } from "./revisionAnalysis";

let models: ReturnType<typeof openRevisions>;
self.onmessage = async ({ data }: MessageEvent<ReviewRequest>) => {
  try {
    if ("part" in data) {
      self.postMessage({ fit: models.measure(data.part, data.neighbor) } satisfies ReviewReply);
      return;
    }
    if ("open" in data) models = openRevisions(await loadGeometryEngine(), ...data.open);
    const review = models.compare("pairs" in data ? data.pairs : undefined);
    self.postMessage({ review } satisfies ReviewReply, { transfer: [review.preview] });
  } catch (error) {
    const fallback = "This model couldn’t be measured on this device. Try a smaller assembly.";
    self.postMessage({ error: error instanceof Error && !(error instanceof WebAssembly.RuntimeError)
      ? error.message : fallback, measuring: "part" in data } satisfies ReviewReply);
  }
};
