import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { allowsRevisions, applicationAccess, pairedRequest } from "../src/application.js";

const active = () => true;
const get = { method: "GET", path: "/api/overview?company=US01" };
const post = {
  method: "POST", path: "/api/books/op/books.bills.pay",
  request_id: "c1b8c81b-840c-4fa9-bc41-701d2c3ba153",
  body: { vault: "works", bill_id: "B-5", confirmed: true },
};
const grant = { operations: "buyer", books: "auditor", vault: "works", companies: ["US01"], plants: [] };

function transport(reply) {
  const calls = [];
  return {
    calls,
    call(name, params) {
      calls.push({ name, params });
      return reply(name, params);
    },
  };
}

describe("Paired application requests", () => {
  it("binds requests to the parent project and forwards only the transport fields", async () => {
    const envelope = { status: 200, body: { ok: true, data: { amount: 4 } } };
    const tunnel = transport(() => envelope);
    const extra = { project: "different", actor: "different", role: "admin", headers: { role: "admin" } };
    const read = await pairedRequest(tunnel, "p1", { ...post, ...get, ...extra }, active);
    assert.deepEqual(read, envelope);
    await pairedRequest(tunnel, "p1", { ...post, ...extra }, active);
    assert.deepEqual(tunnel.calls, [
      { name: "app.request", params: { project: "p1", ...get } },
      { name: "app.request", params: { project: "p1", ...post } },
    ]);
  });

  it("rejects unsupported methods, non-API paths, missing project and malformed writes before sending", async () => {
    const tunnel = transport(() => null);
    for (const request of [
      { ...get, method: "PUT" }, { ...get, method: "DELETE" }, { ...get, method: "get" },
      { ...get, path: "https://example.test/api/overview" }, { ...get, path: "/other" }, { ...get, path: "/api/" },
      { ...get, path: [get.path] },
      ...[undefined, null, 1, "bill", [], new Date()].map(body => ({ ...post, body })),
      ...[undefined, "", 42, "bad", "x".repeat(129), "abc defgh", " abcdefgh", "abcd..efgh"].map(request_id => ({ ...post, request_id })),
    ]) {
      await assert.rejects(pairedRequest(tunnel, "p1", request, active), JSON.stringify(request));
    }
    for (const badProject of ["", "   ", null, undefined, 123]) {
      await assert.rejects(pairedRequest(tunnel, badProject, get, active));
    }
    assert.deepEqual(tunnel.calls, []);
  });

  it("never sends after disconnect and discards an outstanding reply", async () => {
    const pending = Promise.withResolvers();
    const tunnel = transport(() => pending.promise);
    let connected = true;
    const send = () => pairedRequest(tunnel, "p1", post, () => connected);
    const operation = send();
    connected = false;
    pending.resolve({ status: 200, body: { ok: true } });
    await assert.rejects(operation);
    await assert.rejects(send());
    assert.equal(tunnel.calls.length, 1);
  });

  it("preserves a denied response and never retries an unapproved write", async () => {
    const forbidden = { status: 403, body: { ok: false, error: "Access denied" } };
    const tunnel = transport(() => forbidden);
    assert.deepEqual(await pairedRequest(tunnel, "p1", post, active), forbidden);
    assert.deepEqual(tunnel.calls, [{ name: "app.request", params: { project: "p1", ...post } }]);
  });
});

describe("Live grants", () => {
  it("ignores late grants even if a project is selected again", async () => {
    const pending = [];
    const changes = [];
    let project = "p1";
    const tunnel = transport(() => {
      const reply = Promise.withResolvers();
      pending.push(reply);
      return reply.promise;
    });
    const access = applicationAccess(tunnel, () => project, value => changes.push(value));
    const first = access.refresh();
    project = "p2";
    const second = access.refresh();
    project = "p1";
    const last = access.refresh();
    assert.deepEqual(tunnel.calls, ["p1", "p2", "p1"].map(project => ({ name: "app.access", params: { project } })));
    pending[2].resolve({ operations: "auditor" });
    await last;
    pending[1].resolve(grant);
    pending[0].resolve(grant);
    await Promise.all([first, second]);
    assert.equal(access.scope.operations, "auditor");
    assert.ok(!access.scope.books);
    assert.deepEqual(changes.filter(Boolean), [access.scope]);
  });

  it("reset, project changes and older hosts cannot restore access", async () => {
    let project = "p1";
    let response = grant;
    const tunnel = transport(() => response);
    const access = applicationAccess(tunnel, () => project, () => {});
    await access.refresh();
    assert.equal(access.scope.vault, "works");
    const switching = access.refresh();
    assert.equal(access.scope, null);
    project = "p2";
    await switching;
    assert.equal(access.scope, null);
    const loading = access.refresh();
    access.reset();
    await loading;
    assert.equal(access.scope, null);
    for (response of [null, {}, { books: "accountant" }, Promise.reject(new Error("Unsupported"))]) {
      await access.refresh();
      assert.equal(access.scope, null);
    }
    project = null;
    const count = tunnel.calls.length;
    await access.refresh();
    assert.equal(tunnel.calls.length, count);
  });
});

// A synchronous pair of message ports keeps request races deterministic without a browser.
function workspace(t) {
  const frames = [];
  const host = {
    inert: false,
    parentNode: {
      appendChild(frame) {
        frames.push(frame);
        frame.isConnected = true;
        frame.load();
      },
    },
  };
  const globals = {
    PAIRED_WORKSPACE_HTML: "<!doctype html>",
    document: {
      createElement(name) {
        assert.equal(name, "iframe");
        const frame = {
          setAttribute(key, value) { this[key] = value; },
          addEventListener(key, callback) { this[key] = callback; },
          remove() { this.isConnected = false; },
          contentWindow: {
            postMessage(payload, _origin, [port]) {
              frame.payload = payload;
              frame.port = port;
            },
          },
        };
        return frame;
      },
    },
    MessageChannel: class {
      constructor() {
        this.port2 = {
          replies: [],
          postMessage: data => this.port1.onmessage({ data }),
        };
        this.port1 = {
          close: () => { this.port2.closed = true; },
          postMessage: data => this.port2.replies.push(data),
        };
      }
    },
  };
  for (const [name, value] of Object.entries(globals)) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { value, configurable: true });
    t.after(() => previous ? Object.defineProperty(globalThis, name, previous) : delete globalThis[name]);
  }
  return { host, frames };
}

describe("Paired workspace", () => {
  it("never opens an area the Mac did not grant or reuses a grant for another project", async t => {
    const { host, frames } = workspace(t);
    let project = "p1";
    const tunnel = transport(() => ({ operations: "auditor", books: "accountant" }));
    const access = applicationAccess(tunnel, () => project, () => {});
    await access.refresh();
    assert.ok(!access.scope.books);
    await access.open(host, "books", "One", "dark");
    await access.open(host, "other", "One", "dark");
    project = "p2";
    await access.open(host, "operations", "Two", "light");
    assert.equal(frames.length, 0);
    assert.equal(host.inert, false);
  });

  it("isolates the frame and sends host denials back to the matching request", async t => {
    const { host, frames } = workspace(t);
    const tunnel = transport(name => {
      if (name === "app.access") return grant;
      throw new Error("The Mac did not allow this change.");
    });
    const access = applicationAccess(tunnel, () => "p1", () => {});
    await access.refresh();
    await access.open(host, "books", "Workshop", "dark", "PM-0001");
    const [frame] = frames;
    assert.equal(host.inert, true);
    assert.match(frame.sandbox, /allow-scripts/);
    assert.doesNotMatch(frame.sandbox, /allow-same-origin|allow-top-navigation|allow-popups/);
    assert.equal(frame.payload.area, "books");
    assert.equal(frame.payload.scope.vault, "works");
    assert.equal(frame.payload.partId, "PM-0001");
    await frame.port.postMessage({ ...post, id: "msg1", project: "p2" });
    assert.deepEqual(frame.port.replies, [{ id: "msg1", error: "The Mac did not allow this change." }]);
    assert.deepEqual(tunnel.calls.filter(call => call.name === "app.request"), [
      { name: "app.request", params: { project: "p1", ...post } },
    ]);
    await frame.port.postMessage({ back: true });
    assert.equal(frame.isConnected, false);
    assert.equal(frame.port.closed, true);
    assert.equal(host.inert, false);
  });

  it("revocation unmounts the frame, suppresses late results and blocks further operations", async t => {
    const { host, frames } = workspace(t);
    const pending = Promise.withResolvers();
    let scope = grant;
    const tunnel = transport(name => name === "app.access" ? scope : pending.promise);
    const access = applicationAccess(tunnel, () => "p1", () => {});
    await access.refresh();
    await access.open(host, "operations", "Workshop", "light");
    const [frame] = frames;
    const read = frame.port.postMessage({ ...get, id: "read" });
    scope = {};
    await access.refresh();
    assert.equal(access.scope, null);
    assert.equal(host.inert, false);
    assert.equal(frame.isConnected, false);
    assert.equal(frame.port.closed, true);
    pending.resolve({ status: 200, body: { ok: true } });
    await read;
    await frame.port.postMessage({ ...post, id: "late-write" });
    assert.equal(frame.port.replies.length, 0);
    assert.deepEqual(tunnel.calls.filter(call => call.name === "app.request"), [
      { name: "app.request", params: { project: "p1", ...get } },
    ]);
  });

  it("authorizes engineering revisions strictly for full-scope engineers, forwards partId, and confines frame requests", async t => {
    assert.equal(allowsRevisions({ operations: "engineer", companies: [], plants: [], revisions: true }), true);
    assert.equal(allowsRevisions({ operations: "engineer", companies: ["US01"], plants: [], revisions: true }), true);
    assert.equal(allowsRevisions({ operations: "engineer", companies: [], plants: [] }), true);
    assert.equal(allowsRevisions({ operations: "engineer", companies: ["US01"], plants: [], revisions: false }), false);
    assert.equal(allowsRevisions({ operations: "engineer", companies: ["US01"], plants: [] }), false);
    assert.equal(allowsRevisions({ operations: "engineer", companies: [], plants: ["P1"], revisions: true }), false);
    assert.equal(allowsRevisions({ operations: "buyer", companies: [], plants: [], revisions: true }), false);
    assert.equal(allowsRevisions({ books: "accountant", vault: "works", companies: [], plants: [] }), false);

    const { host, frames } = workspace(t);
    let project = "p1";
    let currentGrant = { operations: "buyer", companies: [], plants: [], revisions: false };
    const tunnel = transport((name, params) => {
      if (name === "app.access") return currentGrant;
      return { status: 200, body: { ok: true, data: { path: params.path } } };
    });
    const access = applicationAccess(tunnel, () => project, () => {});

    // Non-engineer grant cannot open revisions
    await access.refresh();
    assert.equal(access.scope.revisions, false);
    access.open(host, "revisions", "Pump Mount", "light", "PM-0003");
    assert.equal(frames.length, 0);

    // Partial-company engineer grant cannot open revisions
    currentGrant = { operations: "engineer", companies: ["US01"], plants: [], revisions: false };
    await access.refresh();
    assert.equal(access.scope.revisions, false);
    access.open(host, "revisions", "Pump Mount", "light", "PM-0003");
    assert.equal(frames.length, 0);

    // Full-scope engineer grant opens revisions with partId and confines API calls to /api/engineering/revisions
    currentGrant = { operations: "engineer", companies: [], plants: [], revisions: true };
    await access.refresh();
    assert.equal(access.scope.revisions, true);
    access.open(host, "revisions", "Pump Mount", "dark", "PM-0003");
    assert.equal(frames.length, 1);
    const [frame] = frames;
    assert.equal(frame.payload.area, "revisions");
    assert.equal(frame.payload.projectName, "Pump Mount");
    assert.equal(frame.payload.theme, "dark");
    assert.equal(frame.payload.partId, "PM-0003");
    assert.equal(frame.payload.scope.revisions, true);

    await frame.port.postMessage({ method: "GET", path: "/api/engineering/revisions?part=PM-0003", id: "r1" });
    await frame.port.postMessage({
      method: "POST",
      path: "/api/engineering/revisions",
      request_id: "rev-req-0001",
      body: { action: "request", part: "PM-0003", prompt: "Thicken bracket foot to 6 mm" },
      id: "r2",
    });
    await frame.port.postMessage({ method: "GET", path: "/api/overview", id: "r3" });
    assert.equal(frame.port.replies[0].reply.status, 200);
    assert.equal(frame.port.replies[1].reply.status, 200);
    assert.equal(frame.port.replies[2].error, "Unavailable on this connection.");
    assert.deepEqual(
      tunnel.calls.filter(c => c.name === "app.request").map(c => ({ method: c.params.method, path: c.params.path })),
      [
        { method: "GET", path: "/api/engineering/revisions?part=PM-0003" },
        { method: "POST", path: "/api/engineering/revisions" },
      ],
    );

    // Switching projects before refresh refuses opening revisions under stale grant
    await frame.port.postMessage({ back: true });
    project = "p2";
    access.open(host, "revisions", "Other Project", "dark", "PM-0003");
    assert.equal(frames.length, 1);
    assert.equal(host.inert, false);

    // Reset clears grantedProject so reopening p1 fails until refreshed
    project = "p1";
    access.reset();
    access.open(host, "revisions", "Pump Mount", "dark", "PM-0003");
    assert.equal(frames.length, 1);
  });
});
