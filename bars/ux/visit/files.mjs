import { existsSync, statSync } from "node:fs";
import { basename, join } from "node:path";

const folder = join(import.meta.dirname, "../files");

// What a reader holds when a visit starts: files named for this visit, from the command line or the
// scenario, after the files an earlier visit's reader started with.
export function bring({ scenario, paths = [], earlier, place }) {
  const named = (scenario?.files ?? []).map(name => {
    if (basename(name) !== name) throw Error("Name a file in bars/ux/files for the scenario: " + name);
    return join(folder, name);
  });
  const own = [...named, ...paths].map(path => {
    if (!existsSync(path) || !statSync(path).isFile()) throw Error("No file to bring at " + path);
    return { name: basename(path), place, path };
  });
  const carried = (earlier?.visit.brought.files ?? []).map(file => {
    const path = join(earlier.dir, file.path);
    if (!existsSync(path)) throw Error("The earlier visit no longer has " + file.name + ".");
    return { ...file, path };
  });
  return { files: [...carried, ...own] };
}

export function situation({ files }) {
  return files.length ? "Your files: " + files.map(({ name, place }) => name + " in " + place).join("; ") + "." : "";
}
