import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync } from "node:fs";
import { basename, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { root, prepare } from "./visit/build.mjs";
import { check } from "./visit/check.mjs";
import { bring } from "./visit/files.mjs";
import { brief, repeat } from "./visit/handoff.mjs";
import { readVisit, report } from "./visit/report.mjs";
import { names, runners, visit } from "./visit/run.mjs";
import { hasProposedAd, readSearchCapture, readSponsoredOffer, recordedSearchCaptures } from "./visit/search.mjs";

const options = {
  again: { type: "string" }, return: { type: "string" }, today: { type: "string" }, scenario: { type: "string" },
  ad: { type: "string" }, out: { type: "string" }, home: { type: "boolean" },
  preview: { type: "boolean" }, phone: { type: "boolean" }, site: { type: "string" },
  runner: { type: "string" }, model: { type: "string" },
  check: { type: "boolean" }, build: { type: "boolean" },
  file: { type: "string", multiple: true }, link: { type: "string" },
  "search-results": { type: "string", multiple: true },
  "live-search": { type: "string" },
  "sponsored-offer": { type: "string", multiple: true },
  help: { type: "boolean", short: "h" },
};
const usage = `node bars/ux/visit.mjs PERSON [--today REASON | --scenario KEY] [--file PATH]... [--link URL] [--home] [--preview | --phone | --site DIRECTORY] [--runner auto|antigravity|codex|claude] [--model MODEL] [--out DIRECTORY]
node bars/ux/visit.mjs --again VISIT_DIRECTORY [--return REASON [--file PATH]... [--link URL]] [--preview | --phone | --site DIRECTORY] [--runner auto|antigravity|codex|claude] [--search-results FILE]
node bars/ux/visit.mjs --check | --build [--preview | --phone | --site DIRECTORY]

Choose ${names.join(", ")}. Omit --home to use the closest matching page.
--today REASON gives a first reader the circumstances. They choose their search and what would be enough.
--scenario KEY starts a fresh reader with the search and expectation in bars/ux/scenarios.json.
Repeat --file PATH for each file the reader already has, kept in Documents on a Mac or Files on a phone.
A scenario's files come from bars/ux/files. A file chooser on the site offers each one its input accepts.
--link URL gives the reader a bomcad.com link someone sent them, to open or leave.
--again repeats the same start, including the search and any captured results, unless you supply new results.
--return REASON brings the person back in a fresh browser with every file from that visit.
They choose their search. Supply new captures or offers to include them on the return.
Use --ad A or --ad B with a scenario and saved results to rehearse an offer from First customers.
Repeat --search-results for queries the reader might try. Each capture appears when its query matches.
--live-search BROWSER captures a new query in the selected Chrome browser (or "playwright" for local Chrome).
Repeat --sponsored-offer FILE to place the first matching offer above captured results.
--runner selects the reader CLI: auto (default), ${runners.join(", ")}.
--model overrides the runner's default model for this visit.
--preview opens the downloaded interface in Chrome against a fresh local server.
--phone runs the search, site and trial in a phone-sized Chrome browser.
--site DIRECTORY uses an already staged site in a phone visit. The study keeps a private copy.
--check drives a scripted route. --build keeps a fresh build without a reader.`;

function placeAd(captures, key, variant) {
  if (!key || !["A", "B"].includes(variant)) throw Error("Choose --ad A or --ad B for a scenario.");
  const { query, hosting } = scenarioFor(key);
  const capture = captures.find(page => page.query === query);
  if (!capture?.list.length) throw Error("Supply saved results for the scenario’s exact query.");
  const result = { title: hosting.ads[variant === "A" ? 0 : 1], description: hosting.description,
    url: `https://bomcad.com/${hosting.page}/`, sponsored: true };
  if (capture.proposedPosition !== undefined) {
    if (!hasProposedAd(capture)) throw Error("The recorded placement has no sponsored result.");
    capture.list[capture.proposedPosition - 1] = result;
  } else {
    capture.list.unshift(result);
    capture.proposedPosition = 1;
  }
}

function scenarioFor(key) {
  const scenario = JSON.parse(readFileSync(join(import.meta.dirname, "scenarios.json"), "utf8"))
    .find(item => item.key === key);
  if (!scenario) throw Error("Choose a scenario key from bars/ux/scenarios.json.");
  return scenario;
}

export function study(args) {
  const { values, positionals } = parseArgs({ args, allowPositionals: true, options });
  if (values.help) return { help: true };
  if (values.again !== undefined && !values.again.trim()) throw Error("Give --again the directory of a completed visit.");
  if ([values.build, values.check, values.again, ...positionals].filter(Boolean).length !== 1 ||
      values.home && !positionals.length) throw Error(usage);
  if (values.today !== undefined) {
    if (!positionals.length || values.scenario !== undefined) throw Error("Give --today to a first reader without --scenario or --again.");
    if (!values.today.trim()) throw Error("Say what brought the person here today.");
  }
  if (values.scenario !== undefined && !positionals.length) throw Error("Choose a person to start a scenario.");
  const scenario = values.scenario === undefined ? undefined : scenarioFor(values.scenario);
  if (values.ad !== undefined && (!values.scenario && !values.again || values.return !== undefined || values["live-search"] || values["sponsored-offer"])) {
    throw Error("Use --ad with a scenario and saved results or repeat a scenario with --again.");
  }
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
  if (values.preview && (values.site || values.phone)) throw Error("Choose a desktop preview or a phone visit.");
  const runner = (values.runner ?? "auto").trim().toLowerCase();
  if (runner !== "auto" && !runners.includes(runner)) throw Error("Choose --runner auto, antigravity, codex or claude.");
  const model = values.model?.trim() || undefined;
  const out = resolve(values.out || join(root, ".local/visits"));
  const previous = values.again && readVisit(values.again);
  const pinnedSite = values.site && resolve(values.site);
  const phone = Boolean(pinnedSite) || values.phone || (!values.preview && previous?.build.mode === "Browser");
  const mac = !values.preview;
  if (values.build) return { build: true, out, mac, phone, pinnedSite };
  const person = previous?.person ?? positionals[0];
  const matched = returning ? undefined : previous;
  const entry = matched?.entry ?? (values.home ? "home" : "match");
  const keepSearch = matched && !values["search-results"] && !searchBrowser && !offerFiles.length;
  const searchCaptures = keepSearch ? recordedSearchCaptures(matched.searches)
    : (values["search-results"] ?? []).map(path => readSearchCapture(resolve(path)));
  if (values.ad !== undefined) placeAd(searchCaptures, scenario?.key ?? matched?.scenario, values.ad);
  if (scenario && !searchBrowser && !searchCaptures.length) throw Error("Supply a saved or live search capture for the scenario.");
  const sponsoredOffers = keepSearch ? matched.sponsoredOffers
    : offerFiles.map(path => readSponsoredOffer(resolve(path)));
  if (sponsoredOffers.length && !searchBrowser && !searchCaptures.length) throw Error("Supply a saved or live search capture for sponsored offers.");
  const paid = sponsoredOffers.length > 0 || searchCaptures.some(hasProposedAd);
  const { series, priority, intent: earlierIntent } = previous ? repeat(previous, values.again, out, returning ? undefined : paid) : {};
  const today = (values.today ?? values.return)?.trim();
  const intent = scenario ? {
    today: "This is the job you set aside time to look for today.",
    query: scenario.query,
    enough: scenario.expectation,
    fallback: "Keep using the way you handle this job today if you find nothing worth trying.",
  } : today ? { today } : earlierIntent;
  const capturedQueries = new Set(searchCaptures.map(capture => capture.query));
  if (capturedQueries.size !== searchCaptures.length) throw Error("Supply one capture for each query.");
  if (intent?.query && !keepSearch && capturedQueries.size && !searchBrowser && !capturedQueries.has(intent.query.trim())) {
    throw Error("Supply a capture for the visit’s original search.");
  }
  const brought = bring({ scenario, paths, link: values.link, earlier: previous && { visit: previous, dir: resolve(values.again) },
    returning, place: phone ? "Files" : "Documents" });
  const continues = returning ? basename(resolve(values.again)) : previous?.continues;
  const earlier = returning && priority?.first ? { ...priority.first, beforeReturn: true } : priority?.first;
  return { out, mac, phone, pinnedSite, person, entry, intent, series, searchCaptures, searchBrowser, sponsoredOffers,
    scenario: scenario?.key ?? matched?.scenario, earlier, fixture: values.check && check, brought, continues,
    priority, returning, compare: matched && resolve(values.again), runner, model };
}

export function reportUrl(file, resolveUrl) {
  if (resolveUrl) return resolveUrl(file);
  try {
    const url = execFileSync("local-url", [file], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"], timeout: 3000 }).trim();
    if (/^https?:\/\//.test(url)) return url;
  } catch {}
  return file;
}

async function main() {
  const plan = study(process.argv.slice(2));
  if (plan.help) return console.log(usage);
  const { out, mac, phone, pinnedSite, person, priority, returning, compare, fixture } = plan;
  if (plan.build) {
    mkdirSync(out, { recursive: true });
    const dir = mkdtempSync(join(out, "build-"));
    console.log(dir);
    console.table(await prepare(dir, mac, undefined, phone, pinnedSite));
    return;
  }
  if (priority) console.log(brief(priority));
  const dir = await visit(person, plan);
  const sources = [{ dir, label: returning ? "Return" : compare ? "Repeated start" : fixture ? "Script" : person }];
  if (compare) sources.unshift({ dir: compare, label: "Earlier visit" });
  console.log(reportUrl(report(dir, sources)));
}

if (process.argv[1] === import.meta.filename) main().catch(error => {
  console.error(error.message);
  process.exitCode = 1;
});
