import test from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { digest } from "./build.mjs";
import { results, origin, searchPage } from "./search.mjs";
import { finding, sameQuestion } from "./report.mjs";
import { Preview } from "./desktop.mjs";

function folder(t) {
  const dir = mkdtempSync(join(tmpdir(), "visit-test-"));
  t.after(() => rmSync(dir, { force: true, recursive: true }));
  return dir;
}

test("Search uses the current site, lets a reader miss it and keeps alternatives on a repeat", t => {
  const dir = folder(t);
  const write = (path, title) => {
    mkdirSync(join(dir, path), { recursive: true });
    writeFileSync(join(dir, path, "index.html"),
      `<title>${title}</title><meta name="description" content="Check an item">\n`);
  };
  write("", "Home");
  write("parts", "Parts");
  const urls = (q, entry) => results(dir, q, entry).map(r => r.url);
  assert.equal(urls("parts")[1], origin + "parts/");
  assert(!urls("cat").some(url => url.startsWith(origin)));
  const before = results(dir, "parts", "home");
  write("", "Updated");
  const after = results(dir, "parts", "home");
  assert.equal(after[1].title, "Updated");
  assert.deepEqual(before.filter(r => r.url !== origin), after.filter(r => r.url !== origin));
  assert(!searchPage('"><script>', after).includes("<script>"));
});

test("An old or changed download cannot start an app", t => {
  const dir = folder(t);
  const file = join(dir, "archive");
  writeFileSync(file, "original");
  const expected = digest(file);
  writeFileSync(file, "modified");
  assert.throws(() => new Preview(dir).install(file, expected), /differs/);
});

const visit = {
  kind: "reader", person: "Jo", entry: "home", problems: [],
  intent: { today: "Today", query: "Parts", enough: "Answer", fallback: "Call" },
  frames: [{ surface: "Search" }], report: { outcome: "done", evidence: 1 },
  build: { launch: "browser" },
};

test("Only the same unaided question compares", () => {
  assert(sameQuestion(visit, structuredClone(visit)));
  for (const key of Object.keys(visit.intent)) {
    assert(!sameQuestion(visit, { ...visit, intent: { ...visit.intent, [key]: "changed" } }));
  }
  for (const different of [{ person: "Jerry" }, { entry: "match" }, { kind: "script" }])
    assert(!sameQuestion(visit, { ...visit, ...different }));
});

test("Exits, samples, assisted work, broken controls and scripts stay distinct", () => {
  assert.equal(finding({ ...visit, frames: [{ left: true }] }), "Chose another result");
  assert.equal(finding({ ...visit, frames: [{ surface: "Trial" }] }), "Result in the sample");
  assert.equal(finding({ ...visit, frames: [{ surface: "Preview" }] }), "Result in the preview");
  assert.equal(finding({ ...visit, problems: ["Control failed"] }), "Study limitation");
  assert.equal(finding({ ...visit, kind: "script" }), "Scripted check");
  assert.equal(finding({ ...visit, report: null }), "Incomplete visit");
});
