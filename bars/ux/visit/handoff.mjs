import { existsSync, readdirSync, readFileSync } from "node:fs";
import { basename, join } from "node:path";

const steps = ["Search", "Site", "Trial", "Download", "First launch", "App"];

export function decisionFrame({ frames, report }) {
  if (frames.at(-1)?.left) return frames.at(-2) ?? frames.at(-1);
  return report && frames[report.evidence - 1];
}

export function lost({ frames, report }) {
  return frames.at(-1)?.left || ["left", "stuck"].includes(report?.outcome);
}

function earliest(...stops) {
  return stops.filter(Boolean).sort((a, b) => steps.indexOf(a.step) - steps.indexOf(b.step))[0];
}

const circumstances = ["today", "query", "enough", "fallback"];

export function sameQuestion(a, b) {
  return a.person === b.person && a.entry === b.entry && a.kind === "reader" && b.kind === "reader" &&
    circumstances.every(key => a.intent[key] === b.intent[key]);
}

export function repeat(previous, dir, out) {
  if (previous.kind !== "reader" || !previous.report) throw Error("Choose a completed reader visit.");
  const intent = Object.fromEntries(circumstances.map(key => [key, previous.intent[key]]));
  const series = previous.series ?? basename(dir);
  let priority = handoff(previous, dir);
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
    if (other?.series !== series || !other.priority?.first || !sameQuestion(previous, other)) continue;
    if (earliest(priority.first, other.priority.first) === other.priority.first) priority = other.priority;
  }
  return { intent, series, priority };
}

export function stopAt(visit) {
  const { frames } = visit;
  if (frames.at(-1)?.left) return "Search";
  const frame = decisionFrame(visit);
  if (frame.surface === "Mac" || frame.surface === "Preview")
    return frames.find(f => f.surface === frame.surface) === frame ? "First launch" : "App";
  if (frame.surface === "Document") return "Trial";
  return frame.surface === "Site" && frame === frames.find(f => f.downloaded) ? "Download" : frame.surface;
}

function stopped(visit, dir) {
  if (!lost(visit)) return;
  const { frames, report } = visit;
  const choseOther = frames.at(-1)?.left;
  const frame = decisionFrame(visit);
  const decision = choseOther ? "Chose another result" : report.outcome === "left" ? "Left" : "Stuck";
  const reason = (choseOther && frame.note) || report?.doubt || report?.result || frame.notice;
  return { step: stopAt(visit), visit: basename(dir), screen: frame.id, decision, reason };
}

function limits({ frames, entry, supplied, build, report, problems }) {
  const list = [];
  if (supplied) list.push("The reason and first search were supplied.");
  if (entry === "home") list.push("The home page was placed in the results.");
  const launch = frames.find(f => f.surface === "Mac" || f.surface === "Preview");
  if (launch?.surface === "Mac")
    list.push("The computer mounted and copied the app. First launch uses the test Mac’s account name. Finder and public signing are untested.");
  if (launch?.surface === "Preview")
    list.push(build.launch === "browser"
      ? "The ZIP opened in Chrome. Mac installation and desktop launch are untested."
      : "The preview signed in automatically. Mac installation and sign-in are untested.");
  if (report?.outcome === "sample only") list.push("Only the sample was tried. Personal records are untested.");
  if (problems.length || (report?.outcome === "study limit" && !frames.at(-1)?.left))
    list.push("Check the test computer before attributing a problem to the product.");
  return list;
}

export function handoff(visit, dir, earlier) {
  if (visit.kind === "script") return { next: "Scripted check", gaps: [] };
  const current = stopped(visit, dir);
  const searchUrl = current?.step === "Search" && decisionFrame(visit)?.url;
  const captured = searchUrl && visit.searches?.some(search =>
    search.capturedAt && !search.proposedPosition && search.query === new URL(searchUrl).searchParams.get("q"));
  const first = earliest(captured && current, earlier, visit.priority?.first, current);
  const gaps = limits(visit);
  if (first && first.visit !== basename(dir)) gaps.push("The earlier stop still needs an unaided check.");
  const next = first ? "Resolve first · " + first.step
    : !visit.report ? "Incomplete visit"
    : visit.problems.length || visit.report.outcome === "study limit" ? "Check the test computer"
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
