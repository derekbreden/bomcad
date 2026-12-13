#!/usr/bin/env node
import assert from "node:assert/strict";
import test from "node:test";
import { renderMaterials } from "./views/materials.js";

const part = { id: "PM-0001", name: "Pump mount", kind: "assembly", bom: [{ part: "PM-0002" }] };
function plan(quantity) {
  const row = {
    kind: "bought", assembly: false, unit: "ea", need: quantity, net_need: quantity,
    available: null, on_order: null, shortage: null, estimated: false,
    unit_cost: null, cost: null, supplier: null, lead_days: null,
  };
  return {
    part: part.id, quantity, currency: "USD", cost: null, known_cost: 2.168 * quantity, unpriced: 1, buildable: 1,
    rows: [
      { ...row, part: "PM-0002", name: "Mount", kind: "made", assembly: true, available: 1, on_order: 0,
        shortage: Math.max(0, quantity - 1), unit_cost: 2, cost: 2 * quantity },
      { ...row, part: "PM-0005", name: "Screw <M4>", supplier: "Bolt & Co.", lead_days: 3, need: quantity * 2,
        net_need: quantity * 2, available: 3, on_order: 4, shortage: Math.max(0, 2 * quantity - 3), estimated: true,
        unit_cost: 0.084, cost: 0.168 * quantity },
      { ...row, part: "PM-0008", name: "Filament", unit: "g", need: 9 * quantity, net_need: 9 * (quantity - 1) },
    ],
  };
}

async function page(load = plan, selected = part) {
  const elements = new Map();
  const calls = [];
  const opened = [];
  let stale = false;
  const host = {
    innerHTML: "",
    querySelector(selector) {
      if (!elements.has(selector)) {
        const id = selector.slice(1);
        const markup = this.innerHTML + (elements.get("#materials-status")?.innerHTML || "");
        assert.ok(markup.includes('id="' + id + '"'), "Missing " + selector);
        const attrs = {};
        const listeners = {};
        elements.set(selector, {
          attrs, checked: false, value: id === "materials-quantity" ? "1" : "", innerHTML: "",
          setAttribute(name, value) { attrs[name] = value; },
          addEventListener(event, handler) { listeners[event] = handler; },
          fire(event, data = {}) { return listeners[event](data); },
        });
      }
      return elements.get(selector);
    },
  };
  const element = (id) => host.querySelector("#materials-" + id);
  const api = {
    get(path, query, { signal }) {
      calls.push({ path, query, signal });
      return load(query.quantity);
    },
  };
  const dispose = await renderMaterials(host, { api }, () => stale, selected, (id) => opened.push(id));
  return {
    host, element, calls, opened, dispose, leave() { stale = true; },
    get rows() { return element("results").innerHTML; },
    get facts() { return element("facts").innerHTML; },
    click(id) { return element(id).fire("click"); },
    type(id, value) { element(id).value = value; return element(id).fire("input"); },
    activate(materialPart) {
      element("results").fire("click", { target: { closest: () => ({ dataset: { materialPart } }) } });
    },
  };
}

test("build starts at one and shows direct costs, supplier details and pack prices", async () => {
  const view = await page();
  assert.equal(view.calls[0].path, "/api/engineering/materials");
  assert.deepEqual(view.calls[0].query, { part: part.id, quantity: 1 });
  assert.equal(view.element("less").disabled, true);
  assert.match(view.host.innerHTML, /for="materials-quantity">Build quantity/);
  assert.match(view.rows, />Make .*?>Buy /s);
  assert.match(view.rows, /Screw &lt;M4&gt;/);
  assert.match(view.rows, /Bolt &amp; Co\. · 3 days/);
  assert.match(view.rows, /\$0\.084/);
  assert.match(view.rows, /data-label="Cost">\s*\$2\.00/);
  assert.match(view.rows, /Unpriced/);
  assert.match(view.facts, /Priced materials.*\$2\.17.*1 unpriced.*Excludes labor/s);
  assert.match(view.facts, /1 build</);
  assert.match(view.facts, /Includes estimates/);
  view.activate("PM-0002");
  view.activate("unknown");
  assert.deepEqual(view.opened, ["PM-0002"]);
});

test("stock uses net demand and keeps estimated, unknown, incoming and zero balances distinct", async () => {
  const view = await page();
  await view.click("more");
  assert.deepEqual(view.calls[1].query, { part: part.id, quantity: 2 });
  assert.match(view.rows, /18 g/);
  view.click("stock");
  assert.equal(view.element("stock").attrs["aria-pressed"], "true");
  assert.equal(view.element("short-filter").hidden, false);
  assert.match(view.rows, /9 g<small>18 g before stock/);
  assert.match(view.rows, /data-label="Available">\s*3<small>Estimated/);
  assert.match(view.rows, /data-label="On order">\s*4\s*<\/td>\s*<td class="text-warn" data-label="Short">\s*1/);
  assert.match(view.rows, /data-label="On order">\s*0/);
  assert.match(view.rows, /data-label="Available">\s*—/);
  view.element("short").checked = true;
  view.element("short").fire("change");
  assert.doesNotMatch(view.rows, /Filament/);
  view.type("search", " BOLT ");
  assert.match(view.rows, /Screw/);
  assert.doesNotMatch(view.rows, /Mount/);
  view.type("search", "");
  assert.equal(view.calls.length, 2);
  await view.click("less");
  assert.match(view.rows, /No recorded shortages/);
  view.click("parts");
  assert.equal(view.element("short-filter").hidden, true);
  assert.match(view.rows, /Filament/);
});

test("missing balances and prices do not imply zero or a default currency", async () => {
  const view = await page((n) => {
    const data = plan(n);
    data.rows = [{ ...data.rows[2], unit_cost: 0, cost: 0 }];
    return { ...data, currency: null, cost: 0, known_cost: 0, unpriced: 0, buildable: null };
  });
  assert.equal(view.element("picker").hidden, true);
  assert.match(view.facts, /Material cost.*0\.00.*Currency not set/s);
  assert.match(view.facts, /Recorded stock covers.*Unknown/s);
  assert.doesNotMatch(view.facts + view.rows, /\$|USD|Unpriced/);
  const missing = await page((n) => ({ ...plan(n), known_cost: null }));
  assert.match(missing.facts, /Material cost.*Unknown/s);
});

test("invalid counts hide stale plans and are never sent", async () => {
  const view = await page();
  for (const value of ["", "-1", "0", "1.25", "1000001"]) {
    await view.type("quantity", value);
    assert.equal(view.element("report").hidden, true);
    assert.match(view.element("status").textContent, /whole number/);
    assert.equal(view.facts, "");
  }
  assert.equal(view.calls.length, 1);
  await view.type("quantity", "1000000");
  assert.equal(view.calls[1].query.quantity, 1_000_000);
  assert.equal(view.element("more").disabled, true);
  assert.equal(view.element("report").hidden, false);
});

test("repeated quantity changes cannot paint an earlier reply over the current plan", async () => {
  const first = Promise.withResolvers();
  let attempts = 0;
  const view = await page(n => n === 2 && !attempts++ ? first.promise : plan(n));
  const slow = view.click("more");
  assert.equal(view.element("report").hidden, true);
  await view.click("less");
  await view.click("more");
  assert.equal(view.calls[1].signal.aborted, true);
  first.resolve({ ...plan(2), cost: 999 });
  await slow;
  assert.match(view.facts, /\$4\.34/);
  assert.doesNotMatch(view.facts, /999/);
});

test("leaving the part or disposing blocks pending results and subsequent navigation", async () => {
  for (const leave of ["leave", "dispose"]) {
    const pending = Promise.withResolvers();
    const view = await page(n => n === 2 ? pending.promise : plan(n));
    const request = view.click("more");
    view[leave]();
    pending.resolve(plan(2));
    await request;
    assert.equal(view.element("report").hidden, true);
    assert.equal(view.facts, "");
    await view.click("less");
    assert.equal(view.calls.length, 2);
    view.activate("PM-0005");
    assert.deepEqual(view.opened, []);
  }
});

test("mismatched responses are recoverable without showing another part", async () => {
  let attempts = 0;
  const view = await page(n => attempts++ ? plan(n) : { ...plan(n), part: "other" });
  assert.equal(view.element("report").hidden, true);
  assert.match(view.element("status").innerHTML, /does not match/);
  await view.click("retry");
  assert.equal(view.element("report").hidden, false);
  assert.match(view.rows, /PM-0005/);
});

test("leaf parts have an explicit empty state and no request", async () => {
  const view = await page(plan, { id: "filament", bom: [] });
  assert.match(view.host.innerHTML, /Choose a part with a bill of materials/);
  assert.equal(view.calls.length, 0);
});

