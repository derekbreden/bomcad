// Computes edge chains away from the page's thread, one solid per message.
import { solidEdges } from "./edges.js";

self.onmessage = ({ data: { id, positions, indices, faces } }) => {
  try {
    const out = solidEdges(positions, indices, faces);
    self.postMessage({ id, ...out }, [out.points.buffer, out.lines.buffer, out.starts.buffer, out.pairs.buffer, out.boxes.buffer]);
  } catch (error) {
    self.postMessage({ id, error: String(error?.message || error) });
  }
};
