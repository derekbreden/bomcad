const prefix = "bomcad.held-machining-copy:";
const actions = document.querySelector(".tour-intro .actions");
const start = actions?.querySelector(".button");
const shown = new Map();

function refreshSavedQuotes() {
  if (!start) return;
  const ids = new Set();
  try {
    for (let i = 0; i < localStorage.length; i++) {
      const key = localStorage.key(i);
      if (!key?.startsWith(prefix)) continue;
      const id = key.slice(prefix.length);
      if (!/^QT-\d+(?:-R\d+)?$/.test(id)) continue;
      try {
        const record = JSON.parse(localStorage.getItem(key));
        if (record?.format === "bomcad-held-machining-copy" && record.quote?.id === id &&
            record.detail?.issue?.status === "returned") ids.add(id);
      } catch {}
    }
  } catch {}
  for (const [id, link] of shown) {
    if (!ids.has(id)) {
      link.remove();
      shown.delete(id);
    }
  }
  for (const id of ids) {
    if (shown.has(id)) continue;
    const link = document.createElement("a");
    link.className = "button";
    link.href = "../try/?studio=sales&sample=sunpulse-telemetry&machining-copy=" + id + "#operations/quotes/" + id;
    link.textContent = "Open saved " + id;
    shown.set(id, link);
    start.before(link);
  }
  start.className = ids.size ? "text-link" : "button";
}

refreshSavedQuotes();
addEventListener("storage", refreshSavedQuotes);
addEventListener("pageshow", refreshSavedQuotes);
