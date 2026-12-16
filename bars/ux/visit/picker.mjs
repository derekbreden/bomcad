import { escape } from "./search.mjs";

const downloads = "https://downloads.test/choose/";
const clock = new Intl.DateTimeFormat("en-US", { timeStyle: "medium" });
export const editableCopy = /\.bomcad\.json$/i;

export async function canChooseCopy({ chooser, source, url }) {
  if (source.isClosed() || source.url() !== url) return false;
  try {
    const input = chooser.element();
    return await input.ownerFrame() === source.mainFrame() &&
      await input.evaluate(element => element.isConnected && element.type === "file" &&
        element.accept.toLowerCase().split(",").some(type => type.trim() === ".bomcad.json"));
  } catch {
    return false;
  }
}

export function downloadChoices(files) {
  const groups = new Map();
  for (const { name } of files) {
    if (!groups.has(name)) groups.set(name, { total: 0, shown: 0 });
    groups.get(name).total++;
  }
  return new Map(files.map(file => {
    const group = groups.get(file.name);
    group.shown++;
    const detail = group.total > 1 ? `Saved ${group.shown} of ${group.total} · ${clock.format(file.savedAt)}` : "";
    const label = detail ? file.name + " · " + detail : file.name;
    return [label, { ...file, detail }];
  }));
}

function downloadsPage(links, files) {
  const rows = [...links].map(([url, label]) => {
    const { name, detail } = files.get(label);
    return `<li><a href="${url}">${escape(name)}${detail ? `<small>${escape(detail)}</small>` : ""}</a></li>`;
  }).join("");
  return `<!doctype html>
<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Study Downloads</title>
<style>
  body { margin: 0; background: #f3f5f7; color: #18212c; font: 16px system-ui; }
  main { max-width: 38rem; margin: auto; padding: 20px 16px; }
  header { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
  h1 { font-size: 23px; margin: 0; }
  p { color: #475467; }
  ul { list-style: none; margin: 0; padding: 0; }
  li + li { margin-top: 8px; }
  a { color: #153b70; }
  li a, header a { display: block; border: 1px solid #cdd5df; border-radius: 8px; background: white; padding: 12px; }
  li a { overflow-wrap: anywhere; }
  li small { display: block; margin-top: 4px; }
</style>
<main>
  <header><h1>Study Downloads</h1><a href="${downloads}cancel">Cancel</a></header>
  ${rows ? `<p>Files from this visit</p><ul>${rows}</ul>` : "<p>No matching downloads from this visit.</p>"}
</main></html>`;
}

export async function showDownloads(picker) {
  const { view, files } = picker;
  const links = new Map([...files.keys()].map((name, index) => [downloads + index, name]));
  await view.route("**/*", route => {
    const request = route.request();
    if (request.method() !== "GET" || !request.isNavigationRequest() || request.frame() !== view.mainFrame()) return route.abort();
    const url = request.url();
    if (url === downloads) return route.fulfill({ contentType: "text/html; charset=utf-8", body: downloadsPage(links, files), headers: {
      "Content-Security-Policy": "sandbox; default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'",
    } });
    if (url !== downloads + "cancel" && !links.has(url)) return route.abort();
    picker.choice = links.get(url) ?? null;
    return route.fulfill({ status: 204 });
  });
  await view.goto(downloads, { waitUntil: "domcontentloaded" });
}
