import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

import {
  buildFetchResponse,
  createE2eeFetch,
  createPortE2eeFetch,
  decodeBase64,
  encodeBase64,
  installE2eeFetch,
  isBinaryContentType,
  normalizeApiPath,
  sanitizeRequestHeaders,
  serializeRequestBody,
} from "../src/e2ee-fetch.js";
import { buildUnifiedWebAppFrame, stageUnifiedWebAppDist } from "../build-frame.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const remoteRoot = path.resolve(here, "..");

// Real binary PDF prefix with deliberate non-UTF-8 bytes (0xE2 0xE3 0xCF 0xD3, 0xFF, 0xFE, 0x00, 0x80)
// that would be corrupted to U+FFFD if ever decoded via UTF-8 `.text()`.
const SAMPLE_PDF_BYTES = new Uint8Array([
  0x25, 0x50, 0x44, 0x46, 0x2d, 0x31, 0x2e, 0x37, 0x0a, // "%PDF-1.7\n"
  0x25, 0xe2, 0xe3, 0xcf, 0xd3, 0x0a, // binary PDF comment marker
  0x00, 0xff, 0xfe, 0x80, 0xc3, 0x28, 0xf0, 0x28, 0x8c, 0xbc, // invalid UTF-8 sequences
  0x25, 0x25, 0x45, 0x4f, 0x46, 0x0a, // "%%EOF\n"
]);

// Real ZIP local file header magic ("PK\x03\x04") + non-UTF-8 binary payload.
const SAMPLE_ZIP_BYTES = new Uint8Array([
  0x50, 0x4b, 0x03, 0x04, 0x14, 0x00, 0x00, 0x00, 0x08, 0x00,
  0xde, 0xad, 0xbe, 0xef, 0x00, 0xff, 0x81, 0x99, 0xfe, 0xca,
]);

// Minimal JPEG binary header ("\xFF\xD8\xFF\xE0" + non-UTF-8 bytes) representing a receipt scan.
const SAMPLE_RECEIPT_JPEG = new Uint8Array([
  0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46,
  0x00, 0x01, 0x01, 0x80, 0xfe, 0xc0, 0xff, 0xd9,
]);

describe("Binary-safe Base64 & content-type detection", () => {
  it("identifies binary content types including PDFs, CPA zips, receipts, and CAD meshes", () => {
    assert.equal(isBinaryContentType("application/pdf"), true);
    assert.equal(isBinaryContentType("application/pdf; charset=binary"), true);
    assert.equal(isBinaryContentType("application/zip"), true);
    assert.equal(isBinaryContentType("application/x-zip-compressed"), true);
    assert.equal(isBinaryContentType("application/octet-stream"), true);
    assert.equal(isBinaryContentType("image/jpeg"), true);
    assert.equal(isBinaryContentType("image/png"), true);
    assert.equal(isBinaryContentType("model/gltf-binary"), true);
    assert.equal(isBinaryContentType("application/json; charset=utf-8"), false);
    assert.equal(isBinaryContentType("text/csv"), false);
  });

  it("round-trips binary PDF, CPA ZIP, and receipt bytes without UTF-8 corruption", () => {
    for (const sample of [SAMPLE_PDF_BYTES, SAMPLE_ZIP_BYTES, SAMPLE_RECEIPT_JPEG]) {
      const encoded = encodeBase64(sample);
      const decoded = decodeBase64(encoded);
      assert.deepEqual(decoded, sample);
    }

    // Large binary buffer (> 64 KiB) exercises chunking safely
    const large = new Uint8Array(96 * 1024);
    for (let i = 0; i < large.length; i++) large[i] = (i * 131 + 17) & 0xff;
    assert.deepEqual(decodeBase64(encodeBase64(large)), large);
  });

  it("rejects malformed base64 strings", () => {
    assert.throws(() => decodeBase64("not-valid-base64!"));
    assert.throws(() => decodeBase64("abc"));
  });
});

describe("URL path normalization & header sanitization", () => {
  it("intercepts /api/v2/* paths and blocks traversal or external origins", () => {
    assert.equal(normalizeApiPath("/api/v2/tenants"), "/api/v2/tenants");
    assert.equal(
      normalizeApiPath("/api/v2/tenants/acme/exports/accountant/download?year=2026"),
      "/api/v2/tenants/acme/exports/accountant/download?year=2026",
    );
    assert.equal(normalizeApiPath("/api/overview"), null);
    assert.equal(normalizeApiPath("/api/overview", { allowLegacyApi: true }), "/api/overview");
    assert.equal(normalizeApiPath("https://evil.example/api/v2/tenants"), null);

    assert.throws(() => normalizeApiPath("/api/v2/tenants/../secret"));
    assert.throws(() => normalizeApiPath("/api/v2/tenants/%2e%2e/secret"));
    assert.throws(() => normalizeApiPath("/api/v2/tenants\\secret"));
    assert.throws(() => normalizeApiPath("/api/v2/tenants#fragment"));
    assert.throws(() => normalizeApiPath("/api/v2/tenants\nX-Injected: 1"));
  });

  it("strips client-forged privilege headers and preserves safe transport headers", () => {
    const clean = sanitizeRequestHeaders({
      "Content-Type": "application/json",
      "If-Match": '"v3"',
      "Idempotency-Key": "idem-0001-abcd",
      "X-Bomcad-Role": "admin",
      "X-Bomcad-Actor": "forged",
      "X-Bomcad-Companies": "US01",
      Authorization: "Bearer evil",
      Cookie: "bomcad_session=evil",
    });
    assert.deepEqual(clean, {
      "content-type": "application/json",
      "if-match": '"v3"',
      "idempotency-key": "idem-0001-abcd",
    });
  });
});

describe("createE2eeFetch (/api/v2/* over E2EE tunnel)", () => {
  it("tunnels binary PDFs, CPA .zip exports, and receipts with zero UTF-8 corruption", async () => {
    const calls = [];
    const tunnel = {
      async call(method, params) {
        calls.push({ method, params });
        if (params.path.endsWith("/exports/accountant/download?year=2026")) {
          return {
            status: 200,
            content_type: "application/zip",
            content_disposition: 'attachment; filename="acme-cpa-2026.zip"',
            body_base64: encodeBase64(SAMPLE_ZIP_BYTES),
          };
        }
        if (params.path.endsWith("/docs/quote")) {
          return {
            status: 200,
            content_type: "application/pdf",
            content_disposition: 'inline; filename="quote-Q-100.pdf"',
            body_base64: encodeBase64(SAMPLE_PDF_BYTES),
          };
        }
        if (params.path.endsWith("/receipts/upload")) {
          return {
            status: 201,
            body: { ok: true, data: { received_bytes: decodeBase64(params.body_base64).length } },
          };
        }
        return { status: 200, body: { ok: true, data: {} } };
      },
    };

    const e2eeFetch = createE2eeFetch({
      tunnel,
      getTenant: () => "acme",
    });

    // 1. CPA .zip binary download
    const zipRes = await e2eeFetch("/api/v2/tenants/acme/exports/accountant/download?year=2026");
    assert.equal(zipRes.status, 200);
    assert.equal(zipRes.headers.get("content-type"), "application/zip");
    assert.equal(zipRes.headers.get("content-disposition"), 'attachment; filename="acme-cpa-2026.zip"');
    const zipBytes = new Uint8Array(await zipRes.arrayBuffer());
    assert.deepEqual(zipBytes, SAMPLE_ZIP_BYTES);

    // 2. PDF binary generation/download
    const pdfRes = await e2eeFetch("/api/v2/tenants/acme/docs/quote", {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Bomcad-Role": "admin" },
      body: JSON.stringify({ quote_id: "Q-100" }),
    });
    assert.equal(pdfRes.status, 200);
    assert.equal(pdfRes.headers.get("content-type"), "application/pdf");
    const pdfBytes = new Uint8Array(await pdfRes.arrayBuffer());
    assert.deepEqual(pdfBytes, SAMPLE_PDF_BYTES);
    assert.equal(calls[1].params.headers?.["x-bomcad-role"], undefined);
    assert.ok(typeof calls[1].params.request_id === "string" && calls[1].params.request_id.length >= 8);

    // 3. Binary receipt upload (Blob -> body_base64)
    const receiptBlob = new Blob([SAMPLE_RECEIPT_JPEG], { type: "image/jpeg" });
    const uploadRes = await e2eeFetch("/api/v2/tenants/acme/books/receipts/upload", {
      method: "POST",
      body: receiptBlob,
    });
    assert.equal(uploadRes.status, 201);
    const uploadJson = await uploadRes.json();
    assert.equal(uploadJson.data.received_bytes, SAMPLE_RECEIPT_JPEG.length);
    assert.equal(calls[2].params.content_type, "image/jpeg");
    assert.deepEqual(decodeBase64(calls[2].params.body_base64), SAMPLE_RECEIPT_JPEG);
  });

  it("serializes FormData receipt uploads as base64 multipart entries without UTF-8 corruption", async () => {
    const fd = new FormData();
    fd.append("vendor", "McMaster-Carr");
    fd.append("receipt", new Blob([SAMPLE_RECEIPT_JPEG], { type: "image/jpeg" }), "receipt-01.jpg");

    const serialized = await serializeRequestBody(fd);
    assert.equal(serialized.content_type, "multipart/form-data");
    assert.equal(serialized.multipart.length, 2);
    assert.deepEqual(serialized.multipart[0], { name: "vendor", value: "McMaster-Carr" });
    assert.equal(serialized.multipart[1].name, "receipt");
    assert.equal(serialized.multipart[1].filename, "receipt-01.jpg");
    assert.equal(serialized.multipart[1].content_type, "image/jpeg");
    assert.deepEqual(decodeBase64(serialized.multipart[1].body_base64), SAMPLE_RECEIPT_JPEG);
  });

  it("handles 204 No Content, AbortSignal, disconnect fail-closed, and install/uninstall", async () => {
    let active = true;
    const tunnel = {
      async call(_method, params) {
        if (params.path.includes("slow")) {
          await new Promise((r) => setTimeout(r, 200));
        }
        return { status: 204 };
      },
    };

    const e2eeFetch = createE2eeFetch({ tunnel, isActive: () => active });

    // 204 No Content must not throw on Response construction
    const delRes = await e2eeFetch("/api/v2/tenants/acme/auth/tokens/tok-1", { method: "DELETE" });
    assert.equal(delRes.status, 204);

    // AbortSignal cancels cleanly
    const ac = new AbortController();
    const slowPromise = e2eeFetch("/api/v2/tenants/acme/slow", { signal: ac.signal });
    ac.abort();
    await assert.rejects(slowPromise, (err) => err?.name === "AbortError");

    // Disconnected tunnel fails closed with 503
    active = false;
    const closedRes = await e2eeFetch("/api/v2/tenants");
    assert.equal(closedRes.status, 503);

    // installE2eeFetch intercepts /api/v2/* and restores previous fetch cleanly
    const fallbackCalls = [];
    const fakeGlobal = {
      fetch: async (url) => {
        fallbackCalls.push(url);
        return Response.json({ fallback: true });
      },
    };
    active = true;
    const uninstall = installE2eeFetch(fakeGlobal, { tunnel, isActive: () => active });
    const v2Res = await fakeGlobal.fetch("/api/v2/tenants/acme/master/parts");
    assert.equal(v2Res.status, 204);
    const otherRes = await fakeGlobal.fetch("/static/logo.svg");
    assert.deepEqual(await otherRes.json(), { fallback: true });
    assert.deepEqual(fallbackCalls, ["/static/logo.svg"]);
    uninstall();
    await fakeGlobal.fetch("/api/v2/tenants");
    assert.equal(fallbackCalls.length, 2);
  });

  it("tunnels binary PDFs cleanly over MessagePort via createPortE2eeFetch", async () => {
    const channel = {
      port1: {
        onmessage: null,
        postMessage(msg) {
          this.peer.onmessage?.({ data: msg });
        },
      },
      port2: {
        onmessage: null,
        postMessage(msg) {
          this.peer.onmessage?.({ data: msg });
        },
      },
    };
    channel.port1.peer = channel.port2;
    channel.port2.peer = channel.port1;

    channel.port1.onmessage = ({ data }) => {
      channel.port1.postMessage({
        id: data.id,
        reply: {
          status: 200,
          content_type: "application/pdf",
          body_base64: encodeBase64(SAMPLE_PDF_BYTES),
        },
      });
    };

    const portFetch = createPortE2eeFetch(channel.port2);
    const res = await portFetch("/api/v2/tenants/acme/docs/fai", {
      method: "POST",
      body: JSON.stringify({ part_id: "PM-0001" }),
    });
    assert.equal(res.status, 200);
    assert.equal(res.headers.get("content-type"), "application/pdf");
    assert.deepEqual(new Uint8Array(await res.arrayBuffer()), SAMPLE_PDF_BYTES);

    // buildFetchResponse handles empty/malformed reply gracefully
    const badRes = buildFetchResponse(null);
    assert.equal(badRes.status, 502);
  });
});

describe("Unified web/app dist bundling & staging (build-frame.mjs)", () => {
  it("bundles and stages a Vite web/app/dist fixture behind the E2EE frame bootstrap, and falls back cleanly when absent", async () => {
    const esbuildPath = [
      path.join(remoteRoot, "node_modules/esbuild/lib/main.js"),
      path.resolve(remoteRoot, "../mcp-app/node_modules/esbuild/lib/main.js"),
    ].find((p) => fs.existsSync(p));
    assert.ok(esbuildPath, "esbuild should be resolvable for build-frame tests");
    const esbuild = await import(pathToFileURL(esbuildPath).href);

    const tmpBase = fs.mkdtempSync(path.join(os.tmpdir(), "bomcad-remote-webapp-test-"));
    try {
      const mockDist = path.join(tmpBase, "app-dist");
      const assetsDir = path.join(mockDist, "assets");
      const stageDir = path.join(tmpBase, "staged");
      fs.mkdirSync(assetsDir, { recursive: true });

      fs.writeFileSync(path.join(assetsDir, "vendor-core.js"), 'export const APP_TITLE = "Bomcad Unified v2";\n');
      fs.writeFileSync(
        path.join(assetsDir, "index-main.js"),
        'import { APP_TITLE } from "./vendor-core.js";\ndocument.getElementById("root").textContent = APP_TITLE;\n',
      );
      fs.writeFileSync(path.join(assetsDir, "index-main.css"), ":root { --bomcad-accent: #007a76; }\n");
      fs.writeFileSync(
        path.join(mockDist, "index.html"),
        '<!doctype html><html><head><link rel="stylesheet" href="./assets/index-main.css"></head><body><div id="root"></div><script type="module" src="./assets/index-main.js"></script></body></html>',
      );

      // 1. Present web/app/dist builds self-contained E2EE frame + stages files
      const built = await buildUnifiedWebAppFrame(esbuild, remoteRoot, mockDist);
      assert.equal(built.available, true);
      assert.equal(built.cssCount, 1);
      assert.equal(built.entryCount, 1);
      assert.ok(built.html.includes("--bomcad-accent:#007a76") || built.html.includes("--bomcad-accent: #007a76"));
      assert.ok(built.html.includes("Bomcad Unified v2"), "bundles imported vendor chunks inline");
      assert.ok(built.html.includes("bomcadPaired"), "injects E2EE frame bootstrap before unified web/app");
      assert.ok(built.html.includes("Content-Security-Policy"), "enforces strict sandbox CSP");

      const staged = stageUnifiedWebAppDist(mockDist, stageDir);
      assert.deepEqual(staged, [
        "assets/index-main.css",
        "assets/index-main.js",
        "assets/vendor-core.js",
        "index.html",
      ]);
      assert.ok(fs.existsSync(path.join(stageDir, "assets/index-main.js")));

      // 2. Absent web/app/dist falls back cleanly and removes stale staged dir
      const missingDir = path.join(tmpBase, "does-not-exist");
      const fallback = await buildUnifiedWebAppFrame(esbuild, remoteRoot, missingDir);
      assert.equal(fallback.available, false);
      assert.equal(fallback.html, "");

      const cleared = stageUnifiedWebAppDist(missingDir, stageDir);
      assert.deepEqual(cleared, []);
      assert.equal(fs.existsSync(stageDir), false);
    } finally {
      fs.rmSync(tmpBase, { recursive: true, force: true });
    }
  });
});
