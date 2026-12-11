// The formatter writes every case of the shared pick fixture byte for byte, and reads it back.
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { formatPicks, formatPick, parsePicks, sourceText, fangle, fnum } from "../pick-text.js";

const fixture = JSON.parse(fs.readFileSync(new URL("../../../crates/pick/fixtures/picks.json", import.meta.url), "utf8"));

test("the fixture has cases", () => {
  assert.ok(fixture.length >= 10, `only ${fixture.length} cases`);
});

for (const { name, request, text } of fixture) {
  test(`fixture: ${name}`, () => {
    assert.equal(formatPicks(request), text);
  });

  test(`fixture read back: ${name}`, () => {
    const read = parsePicks(text);
    assert.deepEqual(read.unread, []);
    assert.equal(read.file, request.file ?? null);
    assert.equal(read.picks.length, request.picks.length);
    read.picks.forEach((pick, i) => {
      const want = request.picks[i];
      assert.equal(pick.kind, want.kind, `line ${i + 1}`);
      if (pick.kind !== "sources") assert.equal(formatPick(pick), formatPick(want), `line ${i + 1}`);
    });
  });
}

test("numbers round to three decimals and never print minus zero", () => {
  assert.equal(fnum(-0.0004), "0.000");
  assert.equal(fnum(2.0005), "2.001");
  assert.equal(fangle(-0), "0");
  assert.equal(fangle(30), "30");
  assert.equal(fangle(12.5), "12.5");
});

test("a source record without a source names the gap", () => {
  assert.equal(sourceText([{ op: "cut" }]), "unknown source · cut");
  assert.equal(sourceText([null]), "unknown provenance");
});

test("an unknown pick kind is refused", () => {
  assert.throws(() => formatPick({ kind: "spline" }), /unknown pick kind 'spline'/);
});

test("a line that holds no pick is returned unread", () => {
  const read = parsePicks("edge: this is prose, not a pick\nclick: x=1 y=2 z=3");
  assert.deepEqual(read.unread, ["edge: this is prose, not a pick"]);
  assert.deepEqual(read.picks, [{ kind: "click", point: [1, 2, 3] }]);
});
