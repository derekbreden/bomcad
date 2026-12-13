import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { applicationAccess, pairedRequest } from "../src/application.js";
import { encodeBase64 } from "../src/e2ee-fetch.js";

const active = () => true;
const get = { method: "GET", path: "/api/overview?company=US01" };
const post = {
  method: "POST",
  path: "/api/books/op/books.bills.pay",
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
  it("binds legacy requests to the parent project and forwards only safe transport fields", async () => {
    const envelope = { status: 200, body: { ok: true, data: { amount: 4 } } };
    const tunnel = transport(() => envelope);
    const extra = { project: "different", actor: "different", role: "admin", headers: { "x-bomcad-role": "admin" } };
    const read = await pairedRequest(tunnel, "p1", { ...post, ...get, ...extra }, active);
    assert.deepEqual(read, envelope);
    await pairedRequest(tunnel, "p1", { ...post, ...extra }, active);
    assert.deepEqual(tunnel.calls, [
      { name: "app.request", params: { project: "p1", ...get } },
      { name: "app.request", params: { project: "p1", ...post } },
    ]);
  });

  it("tunnels /api/v2/* requests cleanly without requiring a CAD project handle", async () => {
    const pdfBytes = new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d, 0x31, 0x2e, 0x37, 0xff, 0x00]);
    const tunnel = transport((name, params) => {
      if (params.path.includes("/docs/quote")) {
        return { status: 200, content_type: "application/pdf", body_base64: encodeBase64(pdfBytes) };
      }
      return { status: 200, body: { ok: true, data: { method: params.method, path: params.path } } };
    });

    const listRes = await pairedRequest(
      tunnel,
      null,
      { method: "GET", path: "/api/v2/tenants/acme/finance/trial-balance?basis=accrual" },
      active,
      { standalone: true, tenant: "acme" },
    );
    assert.equal(listRes.status, 200);

    const putRes = await pairedRequest(
      tunnel,
      null,
      {
        method: "PUT",
        path: "/api/v2/tenants/acme/master/vendors/V-1",
        request_id: "req-v2-update-001",
        body: { display_name: "McMaster-Carr", expected_version: 2 },
        headers: { "If-Match": '"2"', "X-Bomcad-Role": "admin" },
      },
      active,
      { standalone: true, tenant: "acme" },
    );
    assert.equal(putRes.status, 200);

    const pdfRes = await pairedRequest(
      tunnel,
      null,
      {
        method: "POST",
        path: "/api/v2/tenants/acme/docs/quote",
        request_id: "req-v2-pdf-001",
        body: { quote_id: "Q-42" },
      },
      active,
      { standalone: true, tenant: "acme" },
    );
    assert.equal(pdfRes.content_type, "application/pdf");
    assert.equal(pdfRes.body_base64, encodeBase64(pdfBytes));

    assert.equal(tunnel.calls[0].name, "api.v2.request");
    assert.equal(tunnel.calls[0].params.project, undefined);
    assert.equal(tunnel.calls[0].params.tenant, "acme");
    assert.deepEqual(tunnel.calls[1].params.headers, { "if-match": '"2"' });
  });

  it("rejects unsupported methods, non-API paths, missing project on legacy project-bound calls, and malformed writes", async () => {
    const tunnel = transport(() => null);
    for (const request of [
      { ...get, method: "PUT" },
      { ...get, method: "DELETE" },
      { ...get, method: "get" },
      { ...get, path: "https://example.test/api/overview" },
      { ...get, path: "/other" },
      { ...get, path: "/api/" },
      { ...get, path: "/api/v2/tenants/../secret" },
      { ...get, path: [get.path] },
      ...[undefined, null, 1, "bill", [], new Date()].map((body) => ({ ...post, body })),
      ...[undefined, "", 42, "bad", "x".repeat(129), "abc defgh", " abcdefgh", "abcd..efgh"].map(
        (request_id) => ({ ...post, request_id }),
      ),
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

describe("Live grants & standalone host/tenant access", () => {
  it("ignores late grants even if a project is selected again", async () => {
    const pending = [];
    const changes = [];
    let project = "p1";
    const tunnel = transport(() => {
      const reply = Promise.withResolvers();
      pending.push(reply);
      return reply.promise;
    });
    const access = applicationAccess(tunnel, () => project, (value) => changes.push(value));
    const first = access.refresh();
    project = "p2";
    const second = access.refresh();
    project = "p1";
    const last = access.refresh();
    assert.deepEqual(
      tunnel.calls,
      ["p1", "p2", "p1"].map((p) => ({ name: "app.access", params: { project: p } })),
    );
    pending[2].resolve({ operations: "auditor" });
    await last;
    pending[1].resolve(grant);
    pending[0].resolve(grant);
    await Promise.all([first, second]);
    assert.equal(access.scope.operations, "auditor");
    assert.ok(!access.scope.books);
    assert.deepEqual(changes.filter(Boolean), [access.scope]);
  });

  it("reset, project changes and older hosts cannot restore revoked access", async () => {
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
  });

  it("discovers standalone Operations, Books, and /api/v2 tenants even when NO CAD project is open", async () => {
    const changes = [];
    const tunnel = transport((name) => {
      if (name === "app.access") throw new Error("No open CAD project");
      if (name === "api.v2.request") {
        return {
          status: 200,
          body: {
            ok: true,
            data: {
              tenants: [
                { slug: "acme-mfg", name: "Acme Mfg", areas: ["engineering", "operations", "books"] },
                { slug: "studio-books", name: "Studio Books", areas: ["books"] },
              ],
            },
          },
        };
      }
      return null;
    });
    const access = applicationAccess(tunnel, () => null, (value) => changes.push(value));
    await access.refresh();

    assert.ok(access.scope, "standalone v2 scope resolved with zero open CAD projects");
    assert.equal(access.scope.v2, true);
    assert.equal(access.scope.operations, "tenant");
    assert.equal(access.scope.books, "tenant");
    assert.deepEqual(
      access.scope.tenants.map((t) => t.slug),
      ["acme-mfg", "studio-books"],
    );
    assert.equal(access.scope.activeTenant, "acme-mfg");
  });
});

// A synchronous pair of message ports keeps request races deterministic without a browser.
function workspace(t, { unifiedHtml = "" } = {}) {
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
    PAIRED_WORKSPACE_HTML: "<!doctype html><title>Legacy</title>",
    PAIRED_WEB_APP_HTML: unifiedHtml,
    document: {
      createElement(name) {
        assert.equal(name, "iframe");
        const frame = {
          setAttribute(key, value) {
            this[key] = value;
          },
          addEventListener(key, callback) {
            this[key] = callback;
          },
          remove() {
            this.isConnected = false;
          },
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
          postMessage: (data) => this.port1.onmessage({ data }),
        };
        this.port1 = {
          close: () => {
            this.port2.closed = true;
          },
          postMessage: (data) => this.port2.replies.push(data),
        };
      }
    },
  };
  for (const [name, value] of Object.entries(globals)) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { value, configurable: true });
    t.after(() =>
      previous ? Object.defineProperty(globalThis, name, previous) : delete globalThis[name],
    );
  }
  return { host, frames };
}

describe("Paired workspace", () => {
  it("never opens an ungranted area, rejects legacy revisions area, and never reuses a grant for another project", async (t) => {
    const { host, frames } = workspace(t);
    let project = "p1";
    const tunnel = transport(() => ({ operations: "engineer", books: "accountant" }));
    const access = applicationAccess(tunnel, () => project, () => {});
    await access.refresh();
    assert.ok(!access.scope.books);
    await access.open(host, "books", "One", "dark");
    await access.open(host, "revisions", "One", "dark");
    await access.open(host, "other", "One", "dark");
    project = "p2";
    await access.open(host, "operations", "Two", "light");
    assert.equal(frames.length, 0);
    assert.equal(host.inert, false);
  });

  it("isolates the frame and sends host denials back to the matching request", async (t) => {
    const { host, frames } = workspace(t);
    const tunnel = transport((name) => {
      if (name === "app.access") return grant;
      throw new Error("The host did not allow this change.");
    });
    const access = applicationAccess(tunnel, () => "p1", () => {});
    await access.refresh();
    await access.open(host, "books", { projectName: "Workshop", theme: "dark" });
    const [frame] = frames;
    assert.equal(host.inert, true);
    assert.match(frame.sandbox, /allow-scripts/);
    assert.doesNotMatch(frame.sandbox, /allow-same-origin|allow-top-navigation|allow-popups/);
    assert.equal(frame.payload.area, "books");
    assert.equal(frame.payload.scope.vault, "works");
    await frame.port.postMessage({ ...post, id: "msg1", project: "p2" });
    assert.deepEqual(frame.port.replies, [{ id: "msg1", error: "The host did not allow this change." }]);
    assert.deepEqual(
      tunnel.calls.filter((call) => call.name === "app.request"),
      [{ name: "app.request", params: { project: "p1", ...post } }],
    );
    await frame.port.postMessage({ back: true });
    assert.equal(frame.isConnected, false);
    assert.equal(frame.port.closed, true);
    assert.equal(host.inert, false);
  });

  it("opens unified web/app frame for standalone Books and Operations with zero open CAD projects", async (t) => {
    const unifiedDoc = "<!doctype html><title>Unified Bomcad v2</title>";
    const { host, frames } = workspace(t, { unifiedHtml: unifiedDoc });
    const tunnel = transport((name, params) => {
      if (name === "app.access") {
        return {
          v2: true,
          operations: "tenant",
          books: "tenant",
          tenants: [
            { slug: "acme", name: "Acme Corp", areas: ["engineering", "operations", "books"] },
            { slug: "beta", name: "Beta LLC", areas: ["books"] },
          ],
        };
      }
      return { status: 200, body: { ok: true, data: { path: params.path, tenant: params.tenant } } };
    });

    const access = applicationAccess(tunnel, () => null, () => {});
    await access.refresh();
    access.open(host, "books", { hostName: "Studio Server", theme: "dark", tenant: "beta" });

    assert.equal(frames.length, 1);
    const [frame] = frames;
    assert.equal(frame.srcdoc, unifiedDoc);
    assert.equal(frame.payload.area, "books");
    assert.equal(frame.payload.tenant, "beta");
    assert.equal(frame.payload.hostName, "Studio Server");

    await frame.port.postMessage({
      id: "v2-1",
      method: "GET",
      path: "/api/v2/tenants/beta/finance/statements?basis=cash",
    });
    assert.equal(frame.port.replies[0].reply.status, 200);
    assert.equal(frame.port.replies[0].reply.body.data.tenant, "beta");
    assert.equal(tunnel.calls[1].name, "api.v2.request");
    assert.equal(tunnel.calls[1].params.project, undefined);
  });

  it("revocation unmounts the frame, suppresses late results and blocks further operations", async (t) => {
    const { host, frames } = workspace(t);
    const pending = Promise.withResolvers();
    let scope = grant;
    const tunnel = transport((name) => (name === "app.access" ? scope : pending.promise));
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
    assert.deepEqual(
      tunnel.calls.filter((call) => call.name === "app.request"),
      [{ name: "app.request", params: { project: "p1", ...get } }],
    );
  });
});
