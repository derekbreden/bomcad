import { getDocument, GlobalWorkerOptions } from "./pdf.min.mjs";

GlobalWorkerOptions.workerSrc = new URL("./pdf.worker.min.mjs", import.meta.url).href;
const surface = document.querySelector("main");
const canvas = document.querySelector("canvas");
const status = document.querySelector("#status");
const controls = document.querySelector("#controls");
const previous = document.querySelector("#previous");
const next = document.querySelector("#next");
const zoom = document.querySelector("#zoom");
let pdf;
let page = 1;
let magnified = false;

function unavailable(message) {
  canvas.hidden = true;
  status.textContent = message;
  document.body.dataset.pdfState = "unavailable";
}

async function draw() {
  document.body.dataset.pdfState = "loading";
  previous.disabled = next.disabled = zoom.disabled = true;
  try {
    const sheet = await pdf.getPage(page);
    const size = sheet.getViewport({ scale: 1 });
    const width = surface.clientWidth * (magnified ? 1.8 : 1);
    const scale = Math.min(width * window.devicePixelRatio / size.width, Math.sqrt(16_000_000 / (size.width * size.height)));
    const viewport = sheet.getViewport({ scale });
    canvas.width = Math.ceil(viewport.width);
    canvas.height = Math.ceil(viewport.height);
    canvas.style.width = `${width}px`;
    await sheet.render({ canvas, viewport }).promise;
    canvas.hidden = false;
    canvas.setAttribute("aria-label", `Page ${page} of ${pdf.numPages}`);
    status.textContent = canvas.getAttribute("aria-label");
    document.body.dataset.pdfState = "ready";
  } catch {
    unavailable(`Page ${page} could not be drawn.`);
  } finally {
    previous.disabled = page === 1;
    next.disabled = page === pdf.numPages;
    zoom.disabled = false;
    zoom.textContent = magnified ? "Fit to width" : "Zoom in";
  }
}

previous.onclick = () => { page -= 1; surface.scrollTo(0, 0); void draw(); };
next.onclick = () => { page += 1; surface.scrollTo(0, 0); void draw(); };
zoom.onclick = () => { magnified = !magnified; void draw(); };

try {
  const response = await fetch("data");
  if (!response.ok) throw Error("Saved PDF unavailable");
  const data = new Uint8Array(await response.arrayBuffer());
  pdf = await getDocument({ data, enableXfa: false, useWorkerFetch: false, useWasm: false }).promise;
  previous.hidden = next.hidden = pdf.numPages === 1;
  controls.hidden = false;
  await draw();
} catch {
  unavailable("This PDF could not be opened.");
}
