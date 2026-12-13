// Bomcad Remote Access — Laptop-Served Mobile/Tablet PWA Entrypoint
// Registers <bomcad-viewer> and re-exports mount(root, tunnel, session) from ./app.js.

import "../../viewer/bomcad-viewer.js";

export { mount } from "./app.js";
