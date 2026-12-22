const stage = document.getElementById("model");
const turn = document.getElementById("model-turn");
const hint = document.getElementById("model-hint");
const error = document.getElementById("model-error");
let viewer = null;

function pickUp() {
  viewer.inert = false;
  stage.classList.add("live");
  turn.textContent = "Done";
  hint.hidden = false;
}

function putDown() {
  viewer.inert = true;
  stage.classList.remove("live");
  turn.textContent = "Turn it in 3D";
  hint.hidden = true;
}

function unavailable() {
  viewer?.remove();
  viewer = null;
  stage.classList.remove("live", "loaded");
  turn.disabled = false;
  turn.textContent = "Turn it in 3D";
  error.textContent = "The 3D model couldn't load here. It needs a browser with WebGL 2 turned on.";
}

turn.addEventListener("click", async () => {
  if (viewer) return stage.classList.contains("live") ? putDown() : pickUp();
  turn.disabled = true;
  turn.textContent = "Loading…";
  error.textContent = "";
  try {
    await import("./viewer/bomcad-viewer.js");
    viewer = document.createElement("bomcad-viewer");
    viewer.setAttribute("src", new URL("viewer/ranch-monitor.mesh", import.meta.url).href);
    viewer.setAttribute("theme", "light");
    viewer.setAttribute("transparent", "");
    viewer.inert = true;
    viewer.addEventListener("load", () => {
      stage.classList.add("loaded");
      turn.disabled = false;
      pickUp();
    }, { once: true });
    viewer.addEventListener("error", unavailable, { once: true });
    stage.insertBefore(viewer, turn);
    if (!viewer.shadowRoot?.querySelector("canvas")) unavailable();
  } catch {
    unavailable();
  }
});
