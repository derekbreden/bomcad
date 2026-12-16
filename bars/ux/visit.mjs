import { mkdirSync, mkdtempSync } from "node:fs";
import { join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { root, prepare } from "./visit/build.mjs";
import { check } from "./visit/check.mjs";
import { readVisit, report } from "./visit/report.mjs";
import { names, visit } from "./visit/run.mjs";

const { values, positionals } = parseArgs({ allowPositionals: true, options: {
  again: { type: "string" }, out: { type: "string" }, home: { type: "boolean" },
  preview: { type: "boolean" }, check: { type: "boolean" }, build: { type: "boolean" },
  help: { type: "boolean", short: "h" },
} });
const usage = `node bars/ux/visit.mjs PERSON [--home] [--preview] [--out DIRECTORY]
node bars/ux/visit.mjs --again VISIT_DIRECTORY [--preview]
node bars/ux/visit.mjs --check | --build [--preview]

Choose ${names.join(", ")}. Omit --home to use the closest matching page.
--again repeats only the starting circumstances in a new session.
--preview opens the downloaded interface in Chrome against a fresh local server.
--check drives a scripted route. --build keeps a fresh build without a reader.`;

async function main() {
  if (values.help) return console.log(usage);
  if ([values.build, values.check, values.again, ...positionals].filter(Boolean).length !== 1 ||
      values.home && !positionals.length) throw Error(usage);
  const out = resolve(values.out || join(root, ".local/visits"));
  const mac = !values.preview;
  if (values.build) {
    mkdirSync(out, { recursive: true });
    const dir = mkdtempSync(join(out, "build-"));
    console.log(dir);
    console.table(await prepare(dir, mac));
    return;
  }
  const previous = values.again && readVisit(values.again);
  if (previous && (previous.kind !== "reader" || !previous.report))
    throw Error("Choose a completed reader visit.");
  const person = previous?.person ?? positionals[0];
  const entry = previous?.entry ?? (values.home ? "home" : "match");
  const situation = previous?.intent;
  const intent = situation && { today: situation.today, query: situation.query,
    enough: situation.enough, fallback: situation.fallback };
  const dir = await visit(person, { out, mac, entry, intent, fixture: values.check && check });
  const sources = [{ dir, label: previous ? "Fresh visit" : values.check ? "Script" : person }];
  if (previous) sources.unshift({ dir: resolve(values.again), label: "Earlier visit" });
  console.log(report(dir, sources));
}

main().catch(error => {
  console.error(error.message);
  process.exitCode = 1;
});
