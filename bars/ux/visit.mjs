import { mkdirSync, mkdtempSync, readFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { root, prepare } from "./visit/build.mjs";
import { check } from "./visit/check.mjs";
import { bring } from "./visit/files.mjs";
import { brief, repeat } from "./visit/handoff.mjs";
import { readVisit, report } from "./visit/report.mjs";
import { names, visit } from "./visit/run.mjs";
import { hasProposedAd, readSearchCapture, readSponsoredOffer, recordedSearchCaptures } from "./visit/search.mjs";

const { values, positionals } = parseArgs({ allowPositionals: true, options: {
  again: { type: "string" }, return: { type: "string" }, scenario: { type: "string" }, out: { type: "string" }, home: { type: "boolean" },
  preview: { type: "boolean" }, phone: { type: "boolean" }, site: { type: "string" },
  check: { type: "boolean" }, build: { type: "boolean" },
  file: { type: "string", multiple: true }, link: { type: "string" },
  "search-results": { type: "string", multiple: true },
  "live-search": { type: "string" },
  "sponsored-offer": { type: "string", multiple: true },
  help: { type: "boolean", short: "h" },
} });
const usage = `node bars/ux/visit.mjs PERSON [--scenario KEY] [--file PATH]... [--link URL] [--home] [--preview | --phone | --site DIRECTORY] [--out DIRECTORY]
node bars/ux/visit.mjs --again VISIT_DIRECTORY [--return REASON [--file PATH]... [--link URL]] [--preview | --phone | --site DIRECTORY] [--search-results FILE]
node bars/ux/visit.mjs --check | --build [--preview | --phone | --site DIRECTORY]

Choose ${names.join(", ")}. Omit --home to use the closest matching page.
--scenario KEY starts a fresh reader with the search and expectation in bars/ux/scenarios.json.
Repeat --file PATH for each file the reader already has, kept in Documents on a Mac or Files on a phone.
A scenario's files come from bars/ux/files. A file chooser on the site offers each one its input accepts.
--link URL gives the reader a bomcad.com link someone sent them, to open or leave.
--again uses the earlier situation, files, link, query and captured results unless new search inputs are supplied.
--return REASON brings that person back later in a fresh browser, holding every file from that visit.
Repeat --search-results for queries the reader might try. Each capture appears when its query matches.
--live-search BROWSER captures a new query in the selected Chrome browser.
Repeat --sponsored-offer FILE to place the first matching offer above captured results.
--preview opens the downloaded interface in Chrome against a fresh local server.
--phone runs the search, site and trial in a phone-sized Chrome browser.
--site DIRECTORY uses an already staged site in a phone visit. The study keeps a private copy.
--check drives a scripted route. --build keeps a fresh build without a reader.`;

async function main() {
  if (values.help) return console.log(usage);
  if ([values.build, values.check, values.again, ...positionals].filter(Boolean).length !== 1 ||
      values.home && !positionals.length) throw Error(usage);
  if (values.scenario !== undefined && !positionals.length) throw Error("Choose a person to start a scenario.");
  const scenario = values.scenario === undefined ? undefined
    : JSON.parse(readFileSync(join(import.meta.dirname, "scenarios.json"), "utf8"))
      .find(item => item.key === values.scenario);
  if (values.scenario !== undefined && !scenario) throw Error("Choose a scenario key from bars/ux/scenarios.json.");
  const returning = values.return !== undefined;
  if (returning && !values.again) throw Error("Choose the visit the person returns from with --again.");
  if (returning && !values.return.trim()) throw Error("Say why the person comes back.");
  const paths = (values.file ?? []).map(path => resolve(path));
  const bringing = paths.length > 0 || values.link !== undefined;
  if (bringing && (values.check || values.build)) throw Error("Use a reader visit to start with files or a link.");
  if (bringing && values.again && !returning) {
    throw Error("A repeat starts with the earlier reader's files and link. Add --return to bring something new.");
  }
  const searchBrowser = values["live-search"];
  const offerFiles = values["sponsored-offer"] ?? [];
  if ((values["search-results"] || searchBrowser !== undefined || offerFiles.length) && (values.check || values.build))
    throw Error("Use a reader visit to study search results.");
  if (searchBrowser !== undefined && !searchBrowser.trim()) throw Error("Select a connected Chrome browser.");
  if (values.site !== undefined && !values.site.trim()) throw Error("Select a staged site directory.");
  if (values.site && values.preview) throw Error("A staged site runs in the phone room. Omit --site to build a desktop preview.");
  const out = resolve(values.out || join(root, ".local/visits"));
  const previous = values.again && readVisit(values.again);
  const pinnedSite = values.site && resolve(values.site);
  const phone = Boolean(pinnedSite) || values.phone || (!values.preview && previous?.build.mode === "Browser");
  const mac = !values.preview;
  if (values.build) {
    mkdirSync(out, { recursive: true });
    const dir = mkdtempSync(join(out, "build-"));
    console.log(dir);
    console.table(await prepare(dir, mac, undefined, phone, pinnedSite));
    return;
  }
  const person = previous?.person ?? positionals[0];
  const entry = previous?.entry ?? (values.home ? "home" : "match");
  const keepSearch = previous && !values["search-results"] && !searchBrowser && !offerFiles.length;
  const searchCaptures = keepSearch ? recordedSearchCaptures(previous.searches)
    : (values["search-results"] ?? []).map(path => readSearchCapture(resolve(path)));
  if (scenario && !searchBrowser && !searchCaptures.length) throw Error("Supply a saved or live search capture for the scenario.");
  const sponsoredOffers = keepSearch ? previous.sponsoredOffers
    : offerFiles.map(path => readSponsoredOffer(resolve(path)));
  if (sponsoredOffers.length && !searchBrowser && !searchCaptures.length) throw Error("Supply a saved or live search capture for sponsored offers.");
  const paid = sponsoredOffers.length > 0 || searchCaptures.some(hasProposedAd);
  const { series, priority, intent: earlierIntent } = previous ? repeat(previous, values.again, out, paid) : {};
  const intent = scenario ? {
    today: "This is the job you set aside time to look for today.",
    query: scenario.query,
    enough: scenario.expectation,
    fallback: "Keep using the way you handle this job today if you find nothing worth trying.",
  } : returning ? { today: values.return.trim(), query: earlierIntent.query } : earlierIntent;
  const capturedQueries = new Set(searchCaptures.map(capture => capture.query));
  if (capturedQueries.size !== searchCaptures.length) throw Error("Supply one capture for each query.");
  if (intent && !keepSearch && capturedQueries.size && !searchBrowser && !capturedQueries.has(intent.query.trim())) {
    throw Error("Supply a capture for the visit’s original search.");
  }
  const brought = bring({ scenario, paths, link: values.link, earlier: previous && { visit: previous, dir: resolve(values.again) },
    returning, place: phone ? "Files" : "Documents" });
  const continues = returning ? basename(resolve(values.again)) : previous?.continues;
  if (priority) console.log(brief(priority));
  const dir = await visit(person, { out, mac, phone, pinnedSite, entry, intent, series, searchCaptures, searchBrowser, sponsoredOffers,
    scenario: scenario?.key ?? previous?.scenario, earlier: priority?.first, fixture: values.check && check, brought, continues });
  const sources = [{ dir, label: returning ? "Return" : previous ? "Repeated start" : values.check ? "Script" : person }];
  if (previous && !returning) sources.unshift({ dir: resolve(values.again), label: "Earlier visit" });
  console.log(report(dir, sources));
}

main().catch(error => {
  console.error(error.message);
  process.exitCode = 1;
});
