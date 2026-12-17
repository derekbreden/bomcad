import { escape } from "./search.mjs";

const chooser = "https://files.test/choose/";
const clock = new Intl.DateTimeFormat("en-US", { timeStyle: "medium" });
const types = new Map(Object.entries({
  csv: "text/csv", tsv: "text/tab-separated-values", txt: "text/plain", html: "text/html", htm: "text/html",
  json: "application/json", xml: "text/xml", pdf: "application/pdf", zip: "application/zip",
  gz: "application/gzip", tgz: "application/gzip", xls: "application/vnd.ms-excel",
  xlsx: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
  docx: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
  png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif", webp: "image/webp",
  heic: "image/heic", svg: "image/svg+xml",
}));

export function mimeType(name) {
  return types.get(name.toLowerCase().match(/\.([a-z0-9]+)$/)?.[1]) ?? "";
}

// The browser's rule for an accept list: extensions and MIME types, with image/*, audio/* and video/*
// as the only wildcards. Tokens outside that grammar are ignored, and a list with none left accepts any file.
export function accepts(accept, name) {
  const tokens = accept.toLowerCase().split(",").map(token => token.trim()).filter(token =>
    /^\.[^./]/.test(token) || /^(audio|video|image)\/\*$/.test(token) || /^[a-z]+\/[a-z0-9.+-]+$/.test(token));
  if (!tokens.length) return true;
  const file = name.toLowerCase();
  const type = mimeType(name);
  return tokens.some(token => token.startsWith(".") ? file.endsWith(token)
    : token.endsWith("/*") ? type.startsWith(token.slice(0, -1)) : type === token);
}

export async function fileInput({ chooser: request, source, url }) {
  if (source.isClosed() || source.url() !== url) return null;
  try {
    const input = request.element();
    if (await input.ownerFrame() !== source.mainFrame()) return null;
    return await input.evaluate(element => element.isConnected && element.type === "file" && !element.webkitdirectory
      ? { accept: element.accept, capture: element.hasAttribute("capture") } : null);
  } catch {
    return null;
  }
}

export function fileChoices(files, accept) {
  const totals = new Map();
  for (const { name } of files) totals.set(name, (totals.get(name) ?? 0) + 1);
  const shown = new Map();
  return new Map(files.map(file => {
    const total = totals.get(file.name);
    const position = (shown.get(file.name) ?? 0) + 1;
    shown.set(file.name, position);
    const order = `${position} of ${total}`;
    const detail = total === 1 ? "" : file.savedAt ? `Saved ${order} · ${clock.format(file.savedAt)}` : order;
    return [detail ? file.name + " · " + detail : file.name, { ...file, detail, accepted: accepts(accept, file.name) }];
  }));
}

function choicePage(links, choices) {
  const addresses = new Map([...links].map(([url, label]) => [label, url]));
  const places = new Map();
  for (const [label, { name, detail, place }] of choices) {
    const text = escape(name) + (detail ? `<small>${escape(detail)}</small>` : "");
    const url = addresses.get(label);
    if (!places.has(place)) places.set(place, []);
    places.get(place).push(url ? `<li><a href="${url}">${text}</a></li>` : `<li><span aria-disabled="true">${text}</span></li>`);
  }
  const sections = [...places].map(([place, items]) => `<h2>${escape(place)}</h2><ul>${items.join("")}</ul>`).join("");
  return `<!doctype html>
<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Study Files</title>
<style>
  body { margin: 0; background: #f3f5f7; color: #18212c; font: 16px system-ui; }
  main { max-width: 38rem; margin: auto; padding: 20px 16px; }
  header { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
  h1 { font-size: 23px; margin: 0; }
  h2 { font-size: 15px; font-weight: 600; color: #475467; margin: 22px 0 8px; }
  p { color: #475467; }
  ul { list-style: none; margin: 0; padding: 0; }
  li + li { margin-top: 8px; }
  a { color: #153b70; }
  li a, li span, header a { display: block; border: 1px solid #cdd5df; border-radius: 8px; background: white; padding: 12px; }
  li a, li span { overflow-wrap: anywhere; }
  li span { color: #98a2b3; border-color: #e4e7ec; background: #f9fafb; }
  li small { display: block; margin-top: 4px; }
</style>
<main>
  <header><h1>Study Files</h1><a href="${chooser}cancel">Cancel</a></header>
  ${sections || "<p>No files yet.</p>"}
</main></html>`;
}

export async function showFiles(picker) {
  const { view, choices } = picker;
  const links = new Map([...choices].flatMap(([label, file], index) => file.accepted ? [[chooser + index, label]] : []));
  await view.route("**/*", route => {
    const request = route.request();
    if (request.method() !== "GET" || !request.isNavigationRequest() || request.frame() !== view.mainFrame()) return route.abort();
    const url = request.url();
    if (url === chooser) return route.fulfill({ contentType: "text/html; charset=utf-8", body: choicePage(links, choices), headers: {
      "Content-Security-Policy": "sandbox; default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'",
    } });
    if (url !== chooser + "cancel" && !links.has(url)) return route.abort();
    picker.choice = links.get(url) ?? null;
    return route.fulfill({ status: 204 });
  });
  await view.goto(chooser, { waitUntil: "domcontentloaded" });
}
