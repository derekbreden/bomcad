import { existsSync, readdirSync, readFileSync } from "node:fs";
import { basename, join } from "node:path";
import { hasProposedAd, matchesSponsoredOffer } from "./search.mjs";

const steps = ["Search", "Site", "Trial", "Download", "First launch", "App"];

export function decisionFrame({ frames, report }) {
  if (frames.at(-1)?.left) return frames.at(-2) ?? frames.at(-1);
  return report && frames[report.evidence - 1];
}

export function lost(visit) {
  const { frames, report, searches } = visit;
  if (visit.paidSearch && !usedAd(visit)) return false;
  if (frames.at(-1)?.left) return true;
  if (!["left", "stuck"].includes(report?.outcome)) return false;
  const frame = decisionFrame(visit);
  if (frame?.documentLimit) return false;
  if (frame?.surface !== "Search" || !frame.url) return true;
  const query = new URL(frame.url).searchParams.get("q")?.trim();
  return !searches?.some(item => item.query === query && item.unavailable);
}

function earliest(...stops) {
  return stops.filter(Boolean).sort((a, b) => steps.indexOf(a.step) - steps.indexOf(b.step))[0];
}

const usedAd = visit => visit.searches?.some(hasProposedAd) ?? false;
const fromChannel = (stop, paid) => Boolean(stop?.paid) === paid ? stop : undefined;
export const outsidePaidPlacement = visit => Boolean(visit.paidSearch) && !usedAd(visit) &&
  !visit.searches?.some(search => search.unavailable &&
    visit.sponsoredOffers?.some(offer => matchesSponsoredOffer(offer, search.query)));

const circumstances = ["today", "query", "enough", "fallback"];
const holding = ({ brought }) => JSON.stringify([(brought?.files ?? []).map(({ name, place }) => [name, place]), brought?.link]);

export function sameQuestion(a, b) {
  return a.person === b.person && a.entry === b.entry && a.kind === "reader" && b.kind === "reader" &&
    a.continues === b.continues && circumstances.every(key => a.intent[key] === b.intent[key]) && holding(a) === holding(b);
}

export function repeat(previous, dir, out, paid = usedAd(previous)) {
  if (previous.kind !== "reader" || !previous.report) throw Error("Choose a completed reader visit.");
  const intent = Object.fromEntries(circumstances.map(key => [key, previous.intent[key]]));
  const series = previous.series ?? basename(dir);
  const prior = handoff(previous, dir);
  if (prior.first?.beforeReturn) return { intent, series, priority: prior };
  let priority = usedAd(previous) === paid ? prior : undefined;
  for (const entry of existsSync(out) ? readdirSync(out, { withFileTypes: true }) : []) {
    if (!entry.isDirectory() || !entry.name.startsWith(previous.person + "-")) continue;
    const path = join(out, entry.name, "visit.json");
    if (!existsSync(path)) continue;
    let other;
    try {
      other = JSON.parse(readFileSync(path));
    } catch (error) {
      if (error instanceof SyntaxError || error.code === "ENOENT") continue;
      throw error;
    }
    const stop = fromChannel(other?.priority?.first, paid);
    if (other?.series !== series || !stop || !sameQuestion(previous, other)) continue;
    if (earliest(priority?.first, stop) === stop) priority = other.priority;
  }
  return { intent, series, priority };
}

export function stopAt(visit) {
  const { frames } = visit;
  if (frames.at(-1)?.left) return "Search";
  const frame = decisionFrame(visit);
  if (frame.installer) return "Download";
  if (frame.surface === "Mac" || frame.surface === "Preview")
    return frames.find(f => f.surface === frame.surface) === frame ? "First launch" : "App";
  if (frame.surface === "Document") return "Trial";
  return frame.surface === "Site" && frame === frames.find(f => f.downloaded) ? "Download" : frame.surface;
}

function stopped(visit, dir, paid) {
  if (!lost(visit)) return;
  const { frames, report } = visit;
  const choseOther = frames.at(-1)?.left;
  const frame = decisionFrame(visit);
  const decision = choseOther ? "Chose another result" : report.outcome === "left" ? "Left" : "Stuck";
  const reason = (choseOther && frame.note) || report?.doubt || report?.result || frame.notice;
  return { step: stopAt(visit), visit: basename(dir), screen: frame.id, decision, reason, ...(paid ? { paid } : {}) };
}

function limits({ frames, entry, supplied, choseSearch, build, report, problems, continues }) {
  const list = [];
  if (supplied) list.push(choseSearch ? "The reason was supplied. The reader chose the search and what would be enough."
    : "The reason and first search were supplied.");
  if (continues) list.push("The return opened in a fresh browser. Coming back to the same browser is untested.");
  if (entry === "home") list.push("The home page was placed in the results.");
  const launch = frames.find(f => f.surface === "Mac" || f.surface === "Preview");
  if (launch?.surface === "Mac")
    list.push("The computer mounted and copied the app. First launch uses the test Mac’s account name. Finder and public signing are untested.");
  if (launch?.surface === "Preview")
    list.push(build.launch === "browser"
      ? "The ZIP opened in Chrome. Mac installation and desktop launch are untested."
      : "The preview signed in automatically. Mac installation and sign-in are untested.");
  const documentLimit = frames.findLast(frame => frame.documentLimit)?.documentLimit;
  if (documentLimit) list.push(documentLimit);
  if (report?.outcome === "sample only") list.push("Only the sample was tried. Personal records are untested.");
  const installerSelected = decisionFrame({ frames, report })?.installer;
  if (problems.length || (report?.outcome === "study limit" && !frames.at(-1)?.left && !installerSelected))
    list.push("Check the test computer before attributing a problem to the product.");
  return list;
}

export function handoff(visit, dir, earlier) {
  if (visit.kind === "script") return { next: "Scripted check", gaps: [] };
  const gaps = limits(visit);
  const prior = [earlier, visit.priority?.first].find(stop => stop?.beforeReturn);
  if (!prior && outsidePaidPlacement(visit)) return { next: "Query outside the tested placement", conditional: true, gaps };
  const paid = usedAd(visit);
  const current = stopped(visit, dir, paid);
  const searchUrl = current?.step === "Search" && decisionFrame(visit)?.url;
  const captured = searchUrl && visit.searches?.some(search =>
    search.capturedAt && !search.proposedPosition && search.query === new URL(searchUrl).searchParams.get("q")?.trim());
  const first = prior ?? earliest(captured && current, fromChannel(earlier, paid), fromChannel(visit.priority?.first, paid), current);
  if (first && first.visit !== basename(dir)) gaps.push("The earlier stop still needs an unaided check.");
  const next = first ? "Resolve first · " + first.step
    : !visit.report ? "Incomplete visit"
    : decisionFrame(visit)?.installer ? "Verify transfer and installation"
    : visit.problems.length || visit.report.outcome === "study limit" || decisionFrame(visit)?.documentLimit ? "Check the test computer"
    : visit.report.outcome === "sample only" ? "Check whether the sample answered the need"
    : gaps.length ? "Verify without help" : "Check with a fresh reader";
  return { next, first, conditional: gaps.length > 0, gaps };
}

export const keepFirst = "Keep this first until fresh readers clear it unaided.";

export function brief({ next, first, gaps }) {
  const evidence = first && [first.decision, first.visit, "screen " + first.screen, first.reason].join(" · ");
  return [next, evidence, first && keepFirst,
    gaps.length && "Conditional · " + gaps.join(" ")].filter(Boolean).join("\n");
}
