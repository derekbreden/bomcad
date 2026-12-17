import { existsSync, statSync } from "node:fs";
import { basename, join } from "node:path";
import { origin } from "./search.mjs";

const folder = join(import.meta.dirname, "../files");
const site = new URL(origin);

// A link opens in the study only when it leads to the staged site. Anything after # stays as sent.
export function receivedLink(address) {
  const url = URL.parse(address);
  if (!url || !["http:", "https:"].includes(url.protocol) || url.username || url.password || url.port ||
      ![site.hostname, "www." + site.hostname].includes(url.hostname)) {
    throw Error("Send the reader a link to a page on " + site.hostname + ".");
  }
  url.protocol = site.protocol;
  url.hostname = site.hostname;
  return url.href;
}

// What a reader holds when a visit starts. A repeat starts with the files and link the earlier reader
// started with; a return also holds every file that reader saved. Files named for this visit, from the
// command line or the scenario, come last, and a link named for it replaces the earlier one.
export function bring({ scenario, paths = [], link, earlier, returning = false, place }) {
  const named = (scenario?.files ?? []).map(name => {
    if (basename(name) !== name) throw Error("Name a file in bars/ux/files for the scenario: " + name);
    return join(folder, name);
  });
  const own = [...named, ...paths].map(path => {
    if (!existsSync(path) || !statSync(path).isFile()) throw Error("No file to bring at " + path);
    return { name: basename(path), place, path };
  });
  const held = earlier ? [...earlier.visit.brought.files, ...(returning ? earlier.visit.saved : [])] : [];
  const carried = held.map(file => {
    const path = join(earlier.dir, file.path);
    if (!existsSync(path)) throw Error("The earlier visit no longer has " + file.name + ".");
    return { ...file, path };
  });
  const message = link === undefined ? earlier?.visit.brought.link : receivedLink(link);
  return { files: [...carried, ...own], ...(message ? { link: message } : {}) };
}

export function situation({ files, link }) {
  const lines = [];
  if (files.length) lines.push("Your files: " + files.map(({ name, place }) => name + " in " + place).join("; ") + ".");
  if (link) lines.push("Someone sent you this link: " + link);
  return lines.join("\n");
}
