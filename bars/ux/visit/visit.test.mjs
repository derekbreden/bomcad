import test from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { EventEmitter } from "node:events";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { study, reportUrl } from "../visit.mjs";
import { digest, prepare } from "./build.mjs";
import { results, origin, search, searchPage, download, captureSearch, readSearchCapture, readSponsoredOffer, recordedSearchCaptures } from "./search.mjs";
import { finding, readVisit, report } from "./report.mjs";
import { brief, handoff, repeat, sameQuestion, stopAt } from "./handoff.mjs";
import { Preview } from "./desktop.mjs";
import { bring, situation } from "./files.mjs";
import { pdfViewer } from "./pdf.mjs";
import { accepts } from "./picker.mjs";
import { Room } from "./room.mjs";
import { prepareRunner, resolveRunner } from "./run.mjs";

function folder(t) {
  const dir = mkdtempSync(join(tmpdir(), "visit-test-"));
  t.after(() => rmSync(dir, { force: true, recursive: true }));
  return dir;
}

function studyRoom(t, extra = {}) {
  return Object.assign(Object.create(Room.prototype),
    { dir: folder(t), state: { brought: { files: [] }, saved: [], problems: [] } }, extra);
}

function newRoom(t, options, mode = "Browser") {
  const home = folder(t);
  writeFileSync(join(home, "build.json"), JSON.stringify({ mode }));
  return new Room(folder(t), home, options);
}

const customers = join(import.meta.dirname, "../files/customers.xlsx");

function downloaded(name, url, bytes) {
  return { url: () => url, cancel: async () => {}, suggestedFilename: () => name,
    saveAs: async target => writeFileSync(target, bytes) };
}

function chooserOn(room, page = "quoting-software/") {
  const frame = {};
  const source = Object.assign(new EventEmitter(), { url: () => origin + page, isClosed: () => false, mainFrame: () => frame });
  const supplied = [];
  let respond;
  let destination;
  room.context = { newPage: () => {
    room.page = { route: (_, handler) => { respond = handler; }, goto: url => { destination = url; },
      close: async () => {}, mainFrame: () => frame };
    return room.page;
  } };
  room.watch(source);
  const input = (accept, element, owner) => ({
    element: () => ({ ownerFrame: async () => owner, evaluate: async read =>
      read({ isConnected: true, type: "file", accept, webkitdirectory: false, hasAttribute: () => false, ...element }) }),
    setFiles: async file => { supplied.push(file); },
  });
  return {
    source, supplied,
    async open(accept, element = {}, owner = frame) {
      source.emit("filechooser", input(accept, element, owner));
      await room.showFilePicker();
    },
    browse: (url = destination) => respond({ request: () => ({ method: () => "GET", url: () => url,
      isNavigationRequest: () => true, frame: () => frame }), fulfill: response => response }),
  };
}

test("A staged site keeps the exact browser files in a private copy", async t => {
  const source = folder(t);
  const room = folder(t);
  mkdirSync(join(source, "try"));
  writeFileSync(join(source, "index.html"), "Published home");
  writeFileSync(join(source, "try", "index.html"), "Published trial");
  const originalDigest = digest(source);
  const build = await prepare(room, true, undefined, true, source);
  writeFileSync(join(source, "try", "index.html"), "Updated trial");

  assert.equal(build.mode, "Browser");
  assert.equal(build.site, originalDigest);
  assert.equal(build.app, digest(join(room, "site", "try")));
  assert.equal(readFileSync(join(room, "site", "try", "index.html"), "utf8"), "Published trial");
  assert.deepEqual(JSON.parse(readFileSync(join(room, "build.json"))), build);
});

test("Typing continues only across the first autosave in the same form", { skip: process.platform !== "darwin" }, async t => {
  const room = newRoom(t, { searchCaptures: [{ query: "estimate", list: [] }] });
  mkdirSync(room.site);
  writeFileSync(join(room.site, "index.html"), '<form><input autofocus><input></form>');
  try {
    await room.start({ query: "estimate" });
    const saved = "#open=EST-20261219-A0BCDE12";
    const run = async (change, hash = "") => {
      await room.page.goto(origin + "?visit=" + room.state.frames.length + hash);
      await room.page.locator("input").first().focus();
      await room.page.evaluate(({ change, saved }) => {
        document.addEventListener("input", event => {
          const form = event.target.form;
          if (change === "push") return history.pushState(null, "", saved);
          if (change === "replace form") {
            form.replaceWith(form.cloneNode(true));
            document.querySelector("input").focus();
          }
          history.replaceState(null, "", change === "query" ? "?other" + saved : change.startsWith("#") ? change : saved);
        }, { once: true });
      }, { change, saved });
      return (await room.turn(["type Pat", "key Tab", "type Garage"], "")).frame;
    };
    const continued = await run("save");
    assert.deepEqual(continued.actions, ["type", "key Tab", "type"]);
    assert(continued.url.endsWith(saved));
    assert.equal(await room.page.locator("input").last().inputValue(), "Garage");
    for (const change of ["#details", "#open=bad", "push", "query", "replace form"]) {
      assert.deepEqual((await run(change)).actions, ["type"], change);
    }
    assert.deepEqual((await run("save", "#open=EST-20261219-A0BCDE11")).actions, ["type"]);
    const act = room.act.bind(room);
    room.act = async action => {
      await act(action);
      await room.page.reload();
    };
    const reloaded = await room.turn(["type Pat", "key Tab", "type Garage"], "");
    assert.deepEqual(reloaded.frame.actions, ["type"]);
  } finally {
    await room.close();
  }
});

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

test("An unsupported installer records the choice without downloading or reporting a broken link", async () => {
  const route = async (phone, url) => {
    const room = Object.assign(Object.create(Room.prototype), {
      phone, state: { problems: [] }, build: { filename: "test.dmg", readyMs: 1 },
      server: { address: () => ({ port: 31211 }) },
    });
    let response;
    await room.route({
      request: () => ({ method: () => "GET", url: () => url, isNavigationRequest: () => true }),
      fulfill: fulfilled => { response = fulfilled; },
    });
    return { room, response };
  };
  for (const [phone, url] of [[false, new URL("Bomcad-windows-setup.exe", download).href],
    [false, new URL("Bomcad-windows.msi", download).href], [true, download]]) {
    const { room, response } = await route(phone, url);
    assert.equal(response.status, 204);
    assert.equal(room.installer, url);
    assert.equal(room.downloaded, undefined);
    assert.deepEqual(room.state.problems, []);
    const visit = reader(["Search", "Site"], "study limit");
    Object.assign(visit.frames.at(-1), { installer: room.installer, documentLimit: room.documentLimit });
    assert.equal(stopAt(visit), "Download");
    assert.equal(finding(visit), "Installer selected");
    assert.deepEqual(handoff(visit, "visit"), { next: "Verify transfer and installation", first: undefined,
      conditional: true, gaps: [room.documentLimit] });
  }
  const local = await route(false, download);
  assert.equal(local.response.status, 302);
  assert.equal(local.response.headers.location, local.room.localDownload);
  assert.equal(local.room.installer, undefined);
});

test("Trial and preview downloads open the actual HTML in the isolated document viewer", async t => {
  let destination;
  const room = studyRoom(t, {
    build: { filename: "test.dmg" },
    server: { address: () => ({ port: 31211 }) },
    context: { newPage: () => ({ goto: url => { destination = url; } }) },
  });
  const estimate = url => downloaded("Garage estimate.html", url, "<h1>Customer estimate</h1>");
  const page = new EventEmitter();
  const preview = new EventEmitter();
  const previewOrigin = "http://127.0.0.1:41121";
  room.watch(page);
  room.watchDownloads(preview, previewOrigin);
  preview.emit("download", estimate("blob:http://127.0.0.1:41122/estimate"));
  await room.pending;
  await assert.rejects(room.act("open Garage estimate.html"), /No such file/);
  page.emit("download", estimate("blob:https://bomcad.com/estimate"));
  await room.pending;
  assert.equal(room.notice, "Downloaded Garage estimate.html");
  room.state.saved.length = 0;
  preview.emit("download", estimate("blob:" + previewOrigin + "/estimate"));
  await room.pending;
  assert.equal(room.notice, "Downloaded Garage estimate.html");
  assert.equal(room.downloaded, undefined);
  await room.act("open Garage estimate.html");
  assert.equal(destination, "https://files.test/Garage%20estimate.html");

  let response;
  await room.route({
    request: () => ({ method: () => "GET", url: () => destination }),
    fulfill: fulfilled => { response = fulfilled; },
  });
  assert.equal(response.path, join(room.dir, room.state.saved[0].path));
  assert.equal(readFileSync(response.path, "utf8"), "<h1>Customer estimate</h1>");
  assert.match(response.headers["Content-Security-Policy"], /^sandbox; default-src 'none'/);
});

test("A direct network download cannot stand in for a staged site file", async t => {
  const room = studyRoom(t);
  const site = new URL(origin).origin;
  const canceled = [];
  for (const url of [origin + "engineering-change-orders/review-columns.csv", "http://127.0.0.1:9187/other.csv"]) {
    await room.keepDownload({ url: () => url, cancel: async () => canceled.push(url),
      saveAs: () => assert.fail("Unstaged bytes must not be kept") }, site);
  }
  assert.equal(canceled.length, 2);
  assert.equal(room.state.saved.length, 0);
  assert.match(room.documentLimit, /did not use the staged site/);
});

for (const ext of ["txt", "csv", "tsv"]) test("Open the original ." + ext + " as plain text", async t => {
  const text = "Build <20 units>\nY +1 mm · Touching\nMaterials $1,125\n";
  const name = "Change-SP-UNIT-01." + ext;
  let destination;
  const room = studyRoom(t, { context: { newPage: () => ({ goto: url => { destination = url; } }) } });
  await room.keepDownload(downloaded(name, "blob:https://bomcad.com/brief", text), new URL(origin).origin);
  assert.equal(room.notice, "Downloaded " + name);
  assert.equal(readFileSync(join(room.dir, "files", "1", name), "utf8"), text);
  await room.act("open " + name);
  assert.equal(destination, "https://files.test/" + name);
  const response = await room.route({
    request: () => ({ method: () => "GET", url: () => destination }),
    fulfill: result => result,
  });
  assert.equal(readFileSync(response.path, "utf8"), text);
  assert.equal(response.contentType, "text/plain; charset=utf-8");
  assert.equal(response.headers["X-Content-Type-Options"], "nosniff");
});

test("Only an explicitly opened study download supplies PDF bytes to the viewer", async t => {
  let intercept;
  let destination;
  const room = studyRoom(t, {
    context: { newPage: () => ({
      route: (_, handle) => { intercept = handle; },
      goto: url => { destination = url; },
    }) },
  });
  const name = "Garage & workshop.pdf";
  const download = url => downloaded(name, url, "%PDF-1.7 Garage estimate");
  await room.keepDownload(download("blob:https://another.example/estimate"), new URL(origin).origin);
  await assert.rejects(room.act("open " + name), /No such file/);
  await room.keepDownload(download("blob:https://bomcad.com/estimate"), new URL(origin).origin);
  const path = join(room.dir, room.state.saved[0].path);

  function request(url, type = "document") {
    return {
      request: () => ({ url: () => url, method: () => "GET", resourceType: () => type,
        isNavigationRequest: () => type === "document" }),
      fulfill: response => response,
      abort: () => "blocked",
    };
  }
  assert.equal((await room.route(request(new URL("/" + encodeURIComponent(name), pdfViewer).href))).status, 404);
  await room.act("open " + name);
  assert.equal(destination, pdfViewer);
  assert.match((await intercept(request(pdfViewer))).body, /Garage &amp; workshop\.pdf/);
  assert.equal((await intercept(request(pdfViewer + "data", "fetch"))).path, path);
  assert.equal(await intercept(request(pdfViewer + "data")), "blocked");
  assert.equal(await intercept(request(pdfViewer + "other", "fetch")), "blocked");
  assert.equal(await intercept(request("https://elsewhere.example/", "fetch")), "blocked");
});

test("A file chooser offers each held file its input accepts and keeps same-name saves apart", async t => {
  const room = studyRoom(t);
  const site = new URL(origin).origin;
  const preview = "http://127.0.0.1:41121";
  const name = "Garage & workshop.pdf";
  await room.keepDownload(downloaded(name, "blob:" + site + "/estimate", "%PDF original"), site);
  await room.keepDownload(downloaded("Other origin.pdf", "blob:https://elsewhere.example/estimate", "%PDF"), site);
  await room.keepDownload(downloaded("Desktop invoice.pdf", "blob:" + preview + "/invoice", "%PDF desktop"), preview);
  await room.keepDownload(downloaded("Customer list.csv", "blob:" + site + "/list", "Name\nNell Testwood\n"), site);
  const chooser = chooserOn(room);

  await chooser.open(".pdf", {}, {});
  assert.equal(room.documentLimit, "This file chooser is outside the study.");
  await chooser.open(".pdf", { webkitdirectory: true });
  assert.equal(room.documentLimit, "This file chooser is outside the study.");
  room.phone = true;
  await chooser.open("image/*", { hasAttribute: attribute => attribute === "capture" });
  assert.equal(room.documentLimit, "Taking a photo is outside the study.");
  room.phone = false;
  room.documentLimit = undefined;

  await chooser.open("application/pdf,.pdf");
  assert.equal(room.documentLimit, undefined);
  const page = (await chooser.browse()).body;
  assert.match(page, /<h2>Downloads<\/h2>/);
  assert.match(page, /<a href="[^"]+">Garage &amp; workshop\.pdf<\/a>/);
  assert.match(page, /<a href="[^"]+">Desktop invoice\.pdf<\/a>/);
  assert.match(page, /<span aria-disabled="true">Customer list\.csv<\/span>/);
  assert.doesNotMatch(page, /Other origin|Saved 1 of 1/);
  await room.act("choose Customer list.csv");
  assert.equal(room.filePicker.choice, undefined);
  assert.equal(room.notice, "Customer list.csv can’t be chosen here.");
  await room.act("choose Outside.pdf");
  assert.equal(room.filePicker.choice, undefined);
  await room.act("key Escape");
  await room.finishFilePicker();
  assert.equal(room.page, chooser.source);
  assert.deepEqual(chooser.supplied, []);

  await chooser.open(".csv,text/csv");
  await room.act("choose Customer list.csv");
  await room.finishFilePicker();
  assert.deepEqual(chooser.supplied, [{ name: "Customer list.csv", mimeType: "text/csv", buffer: Buffer.from("Name\nNell Testwood\n") }]);

  await room.keepDownload(downloaded(name, "blob:" + site + "/estimate", "%PDF revised"), site);
  await chooser.open(".pdf");
  const choices = (await chooser.browse()).body;
  const links = [...choices.matchAll(/<a href="([^"]+)">Garage &amp; workshop\.pdf<small>Saved (\d) of 2 · \d[^<]*<\/small><\/a>/g)];
  assert.deepEqual(links.map(link => link[2]), ["1", "2"]);
  await room.act("choose " + name);
  assert.equal(room.filePicker.choice, undefined);
  await chooser.browse(links[1][1]);
  await room.finishFilePicker();
  assert.match(room.notice, /Saved 2 of 2/);
  assert.deepEqual(chooser.supplied.at(-1), { name, mimeType: "application/pdf", buffer: Buffer.from("%PDF revised") });
  assert.equal(room.page, chooser.source);

  await chooser.open("image/*");
  assert.equal(room.notice, "None of your files can be chosen here.");
  assert.match((await chooser.browse()).body, /<span aria-disabled="true">Garage &amp; workshop\.pdf<small>Saved 1 of 2/);
});

test("A desktop preview file chooser offers saved and brought files and returns to the app", async t => {
  const room = studyRoom(t, { inApp: true, build: { mode: "Preview" } });
  const site = new URL(origin).origin;
  const previewOrigin = "http://127.0.0.1:41121";
  const frame = {};
  const previewPage = Object.assign(new EventEmitter(), {
    url: () => previewOrigin + "/#books/money-in", isClosed: () => false, mainFrame: () => frame,
  });
  const supplied = [];
  let respond;
  let destination;
  let closed = false;
  const browserPage = { url: () => origin + "quoting-software/" };
  room.page = browserPage;
  room.desktop = {
    page: previewPage,
    context: {
      newPage: async () => ({
        route: (_, handler) => { respond = handler; },
        goto: url => { destination = url; },
        close: async () => { closed = true; },
        mainFrame: () => frame,
      }),
    },
  };
  await room.keepDownload(downloaded("Nell estimate.pdf", "blob:" + site + "/estimate", "%PDF-1.7 Nell"), site);
  room.watchFileChooser(previewPage, previewOrigin, true);

  previewPage.emit("filechooser", {
    element: () => ({ ownerFrame: async () => frame, evaluate: async read =>
      read({ isConnected: true, type: "file", accept: "application/pdf,.pdf,.bomcad.json", webkitdirectory: false, hasAttribute: () => false }) }),
    setFiles: async file => { supplied.push(file); },
  });
  await room.showFilePicker();
  assert.equal(room.documentLimit, undefined);
  assert.equal(room.inPicker, true);
  assert.equal(room.page, browserPage);

  const page = (await respond({ request: () => ({ method: () => "GET", url: () => destination,
    isNavigationRequest: () => true, frame: () => frame }), fulfill: response => response })).body;
  assert.match(page, /<a href="[^"]+">Nell estimate\.pdf<\/a>/);

  await room.act("switch");
  assert.equal(room.notice, "Cancel the file chooser to return to the app.");
  assert.equal(room.inApp, true);

  await room.act("choose Nell estimate.pdf");
  await room.finishFilePicker();
  assert.equal(closed, true);
  assert.equal(room.inPicker, false);
  assert.equal(room.inApp, true);
  assert.equal(room.page, browserPage);
  assert.equal(room.desktop.page, previewPage);
  assert.equal(room.notice, "Selected Nell estimate.pdf");
  assert.deepEqual(supplied, [{ name: "Nell estimate.pdf", mimeType: "application/pdf", buffer: Buffer.from("%PDF-1.7 Nell") }]);
});

test("Desktop preview carries a saved file through Study Files in Chrome", { skip: process.platform !== "darwin" }, async t => {
  const { createServer } = await import("node:http");
  const { once } = await import("node:events");
  const server = createServer((req, res) => {
    res.writeHead(200, { "Content-Type": "text/html; charset=utf-8" });
    res.end(`<!doctype html><input id="f" type="file" accept=".pdf,.bomcad.json" style="width:240px;height:60px"><p id="out"></p>
      <script>f.onchange = async () => { const file = f.files[0]; out.textContent = file.name + ":" + await file.text(); };</script>`);
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  t.after(() => { server.close(); server.closeAllConnections(); });
  const previewOrigin = "http://127.0.0.1:" + server.address().port;

  const room = newRoom(t, { searchCaptures: [{ query: "estimate", list: [] }] });
  mkdirSync(room.site);
  writeFileSync(join(room.site, "index.html"), "<p>Site</p>");
  try {
    await room.start({ query: "estimate" });
    room.phone = false;
    room.build = { mode: "Preview" };
    await room.keepDownload(downloaded("Saved estimate.bomcad.json", "blob:" + new URL(origin).origin + "/est", '{"ok":true}'), new URL(origin).origin);
    const context = await room.context.browser().newContext({ viewport: { width: 1440, height: 920 } });
    await context.route("**/*", route => new URL(route.request().url()).origin === previewOrigin ? route.continue() : route.abort());
    const page = await context.newPage();
    room.desktop = { context, page, close: async () => { await page.close(); } };
    room.watchFileChooser(page, previewOrigin, true);
    await page.goto(previewOrigin + "/", { waitUntil: "domcontentloaded" });
    room.inApp = true;

    const opened = await room.turn(["click 40 30"], "Pick file");
    assert.equal(opened.frame.filePicker, true);
    assert.equal(opened.frame.documentLimit, undefined);
    const picked = await room.turn(["choose Saved estimate.bomcad.json"], "Select saved file");
    assert.equal(picked.frame.filePicker, undefined);
    assert.equal(picked.frame.surface, "Preview");
    assert.equal(picked.frame.notice, "Selected Saved estimate.bomcad.json");
    assert.equal(await page.locator("#out").textContent(), 'Saved estimate.bomcad.json:{"ok":true}');
  } finally {
    await room.close();
  }
});

test("An accept list admits a file by its extension or type, as the browser reads it", () => {
  for (const [accept, name, admitted] of [
    ["", "Garage estimate.pdf", true],
    ["no type at all", "customers.xlsx", true],
    [".pdf", "Garage estimate.PDF", true],
    [".pdf", "Garage estimate.pdf.txt", false],
    ["application/pdf", "Garage estimate.pdf", true],
    ["image/*", "Panel photo.HEIC", true],
    ["image/*,application/pdf", "customers.xlsx", false],
    [".csv, .xlsx", "customers.xlsx", true],
    [".csv,text/csv", "customers.xlsx", false],
    ["application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", "customers.xlsx", true],
    [".tar.gz,.tgz,application/gzip", "workspace backup.tar.gz", true],
    [".step,.stp", "bracket.STP", true],
  ]) assert.equal(accepts(accept, name), admitted, accept + " · " + name);
});

test("A fresh visit can start with customers.xlsx in the reader's files", async t => {
  const spreadsheet = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
  assert.deepEqual(bring({ scenario: { files: ["customers.xlsx"] }, place: "Files" }),
    { files: [{ name: "customers.xlsx", place: "Files", path: customers }] });
  assert.throws(() => bring({ scenario: { files: ["../visit.mjs"] }, place: "Files" }), /bars\/ux\/files/);
  assert.throws(() => bring({ paths: [join(folder(t), "customers.xlsx")], place: "Documents" }), /No file to bring/);
  const brought = bring({ paths: [customers], place: "Documents" });
  assert.equal(situation(brought), "Your files: customers.xlsx in Documents.");

  const room = newRoom(t, { brought });
  assert.deepEqual(room.state.brought, { files: [{ name: "customers.xlsx", place: "Documents", path: "files/1/customers.xlsx" }] });
  assert.deepEqual(readFileSync(join(room.dir, "files/1/customers.xlsx")), readFileSync(customers));
  const chooser = chooserOn(room, "opening-stock/");
  await chooser.open(".csv,.tsv,text/csv,text/tab-separated-values");
  assert.equal(room.notice, "None of your files can be chosen here.");
  assert.equal(room.documentLimit, undefined);
  assert.match((await chooser.browse()).body, /<h2>Documents<\/h2><ul><li><span aria-disabled="true">customers\.xlsx<\/span>/);
  await room.act("key Escape");
  await room.finishFilePicker();

  await chooser.open(".csv,.xlsx," + spreadsheet);
  assert.match((await chooser.browse()).body, /<h2>Documents<\/h2><ul><li><a href="[^"]+">customers\.xlsx<\/a>/);
  await room.act("choose customers.xlsx");
  await room.finishFilePicker();
  assert.deepEqual(chooser.supplied, [{ name: "customers.xlsx", mimeType: spreadsheet, buffer: readFileSync(customers) }]);
  assert.equal(room.notice, "Selected customers.xlsx");
});

test("A repeat starts with the files the earlier reader brought, not the ones they saved", async t => {
  const first = newRoom(t, { brought: bring({ paths: [customers], place: "Files" }) });
  const site = new URL(origin).origin;
  await first.keepDownload(downloaded("Russo labels.pdf", "blob:" + site + "/labels", "%PDF labels"), site);
  first.save();
  const earlier = { visit: readVisit(first.dir), dir: first.dir };
  assert.deepEqual(earlier.visit.saved.map(({ name, place }) => [name, place]), [["Russo labels.pdf", "Downloads"]]);

  const repeated = bring({ earlier, place: "Documents" });
  assert.deepEqual(repeated, { files: [{ name: "customers.xlsx", place: "Files", path: join(first.dir, "files/1/customers.xlsx") }] });
  const next = newRoom(t, { brought: repeated });
  assert(sameQuestion({ ...visit, ...earlier.visit }, { ...visit, ...next.state }));
  assert.deepEqual(next.files.map(file => file.name), ["customers.xlsx"]);
  rmSync(join(first.dir, "files/1"), { recursive: true });
  assert.throws(() => bring({ earlier, place: "Files" }), /no longer has customers\.xlsx/);
});

test("A visit can start with a link someone sent, to open or leave", async t => {
  const brought = bring({ link: "https://www.bomcad.com/quoting-software/#estimate=EST-1216", place: "Files" });
  assert.deepEqual(brought, { files: [], link: origin + "quoting-software/#estimate=EST-1216" });
  assert.equal(situation(brought), "Someone sent you this link: https://bomcad.com/quoting-software/#estimate=EST-1216");
  for (const elsewhere of ["https://bomcad.com.example/", "http://127.0.0.1:8787/", "https://bomcad.com:8443/", "file:///tmp/estimate.html", "EST-1216"])
    assert.throws(() => bring({ link: elsewhere, place: "Files" }), /link to a page on bomcad\.com/, elsewhere);

  const room = newRoom(t, { brought });
  mkdirSync(join(room.site, "quoting-software"), { recursive: true });
  writeFileSync(join(room.site, "quoting-software", "index.html"), "<h1>Estimate</h1>");
  const opened = [];
  room.context = { newPage: async () => ({ goto: async url => { opened.push(url); } }) };
  room.inApp = true;
  await room.act("open link");
  assert.deepEqual(opened, [brought.link]);
  assert.equal(room.inApp, false);
  assert.equal(room.notice, "Opened the link.");
  const page = await room.route({ request: () => ({ method: () => "GET", url: () => brought.link, isNavigationRequest: () => true }),
    fulfill: response => response });
  assert.equal(readFileSync(page.path, "utf8"), "<h1>Estimate</h1>");

  const unsent = newRoom(t, {});
  unsent.context = room.context;
  await assert.rejects(unsent.act("open link"), /No such file/);
  assert.deepEqual(opened, [brought.link]);
});

test("A return holds every file from the earlier visit and can choose the PDF saved there", async t => {
  const first = newRoom(t, { brought: bring({ paths: [customers], place: "Files" }) });
  const site = new URL(origin).origin;
  const pdf = "%PDF-1.7 EST-1216 revision 1";
  await first.keepDownload(downloaded("Nell Testwood estimate.pdf", "blob:" + site + "/estimate", pdf), site);
  first.save();
  const earlier = { visit: readVisit(first.dir), dir: first.dir };

  const returned = bring({ earlier, returning: true, place: "Files" });
  assert.deepEqual(returned.files.map(({ name, place }) => [name, place]),
    [["customers.xlsx", "Files"], ["Nell Testwood estimate.pdf", "Downloads"]]);
  assert.equal(situation(returned), "Your files: customers.xlsx in Files; Nell Testwood estimate.pdf in Downloads.");
  const room = newRoom(t, { brought: returned });
  const chooser = chooserOn(room);
  await chooser.open(".pdf,application/pdf");
  assert.match((await chooser.browse()).body,
    /<h2>Files<\/h2><ul><li><span aria-disabled="true">customers\.xlsx<\/span><\/li><\/ul><h2>Downloads<\/h2><ul><li><a href="[^"]+">Nell Testwood estimate\.pdf<\/a>/);
  await room.act("choose Nell Testwood estimate.pdf");
  await room.finishFilePicker();
  assert.deepEqual(chooser.supplied, [{ name: "Nell Testwood estimate.pdf", mimeType: "application/pdf", buffer: Buffer.from(pdf) }]);

  const out = folder(t);
  const back = { ...reader(["Search", "Site", "Site"], "done"), brought: room.state.brought, saved: [], continues: basename(first.dir),
    intent: { today: "A week later Nell calls to add a fifth outlet.", query: "Parts", enough: "The revised PDF", fallback: "Carbon copy" } };
  assert(!sameQuestion({ ...back, brought: { files: [] } }, back));
  assert(handoff(back, "back").gaps.includes("The return opened in a fresh browser. Coming back to the same browser is untested."));
  const html = readFileSync(report(out, [{ dir: record(out, back) }]), "utf8");
  assert.match(html, /<h1>Jo’s return<\/h1>/);
  assert.match(html, /Brought · <a href="Jo-[^/"]+\/files\/1\/customers\.xlsx">customers\.xlsx<\/a> in Files · <a href="Jo-[^/"]+\/files\/2\/Nell%20Testwood%20estimate\.pdf">Nell Testwood estimate\.pdf<\/a> in Downloads/);
});

async function choices(t, { person, entry, intent, brought }) {
  const home = folder(t);
  writeFileSync(join(home, "build.json"), JSON.stringify({ mode: "Browser" }));
  writeFileSync(join(home, "study.json"), JSON.stringify({ person, entry, intent, brought, started: Date.now() }));
  const computer = spawn(process.execPath, [join(import.meta.dirname, "reader.mjs"), folder(t), home], { stdio: ["pipe", "pipe", "inherit"] });
  computer.stdin.end(JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list" }) + "\n");
  let output = "";
  for await (const chunk of computer.stdout) output += chunk;
  const start = JSON.parse(output).result.tools.find(tool => tool.name === "search");
  return start.inputSchema.required;
}

test("A first reader can choose an ordinary day or start with a problem and their own files", async t => {
  assert.deepEqual(await choices(t, study(["Ray"])), ["today", "query", "enough", "fallback"]);
  const today = "Three jobs moved to Friday and two customers have the same name.";
  const capture = join(folder(t), "search.json");
  writeFileSync(capture, JSON.stringify({ query: "possible search", capturedAt: "2026-12-17T09:27:18Z", list: [] }));
  const first = study(["Ray", "--today", today, "--file", customers, "--phone", "--search-results", capture]);
  assert.deepEqual(first.intent, { today });
  assert.equal(situation(first.brought), "Your files: customers.xlsx in Files.");
  assert.deepEqual(await choices(t, first), ["query", "enough", "fallback"]);
  assert.throws(() => study(["Ray", "--scenario", "estimate-billing", "--search-results", capture]), /original search/);
});

test("A reason belongs to one kind of visit", () => {
  for (const args of [["Ray", "--today", "  "], ["--build", "--today", "Today"], ["--check", "--today", "Today"],
    ["Ray", "--scenario", "inventory", "--today", "Today"], ["--again", "dir", "--today", "Today"],
    ["--again", "dir", "--return", "Tomorrow", "--today", "Today"], ["Ray", "--return", "Tomorrow"],
    ["--again", "dir", "--return", " "], ["Ray", "--again", "", "--today", "Today"]]) {
    assert.throws(() => study(args), /--today|--again|today|comes back/, args.join(" "));
  }
});

test("First customers ads share the same search and preserve competitors and position", t => {
  const out = folder(t);
  const capture = join(out, "search.json");
  const query = "free electrician estimate template printable";
  const other = { title: "Another choice", url: "https://example.org/", description: "A form." };
  writeFileSync(capture, JSON.stringify({ query, list: [other], capturedAt: "2026-12-17T09:27:18Z" }));
  const args = ["Ray", "--scenario", "estimate-billing", "--search-results", capture, "--ad"];
  const { searchCaptures: [a], scenario, intent } = study([...args, "A"]);
  assert.equal(a.proposedPosition, 1);
  assert.equal(a.list[0].sponsored, true);
  assert.match(a.list[0].description, /customer PDF/);
  assert.equal(a.list[0].url, origin + "quoting-software/");
  assert.deepEqual(a.list[1], other);
  const searches = [{ ...a, list: [other, a.list[0]], proposedPosition: 2 }];
  const dir = record(out, { ...reader(["Search", "Site"], "stuck"), person: "Ray", intent, scenario,
    searches, entry: "match", paidSearch: true, supplied: true });
  const [b] = study(["--again", dir, "--out", out, "--ad", "B"]).searchCaptures;
  assert.equal(b.proposedPosition, 2);
  assert.notEqual(b.list[1].title, a.list[0].title);
  assert.deepEqual(b.list, [other, { ...a.list[0], title: b.list[1].title }]);
  assert.throws(() => study([...args, "C"]), /--ad/);
});

test("High-demand scenarios load with desktop defaults for STEP and BOM work", () => {
  const step = study(["Max", "--scenario", "step-viewer-online", "--live-search", "Chrome"]);
  assert.equal(step.phone, false);
  assert.equal(step.intent.query, "step viewer online");
  assert.deepEqual(step.brought.files.map(f => f.name), ["MC-17.step"]);
  for (const [person, key, query] of [
    ["Max", "step-to-stl", "step to stl"],
    ["Shari", "oee-calculator", "oee calculator"],
    ["Ray", "electrician-estimate", "electrician estimate template"],
    ["Austin", "bom-calculator", "bill of materials calculator"],
    ["Austin", "batch-traveler", "manufacturing job card template"],
  ]) {
    const plan = study([person, "--scenario", key, "--live-search", "Chrome"]);
    assert.equal(plan.intent.query, query);
    assert(plan.intent.enough.length > 20);
  }
});

test("Returning from a paid visit carries the work and the stop while a repeat keeps the search", async t => {
  const out = folder(t);
  const first = study(["Ray", "--scenario", "estimate-billing", "--live-search", "Chrome"]);
  assert.deepEqual(await choices(t, first), []);
  const { person, scenario, intent } = first;
  const ad = { title: "Electrical estimate", description: "", url: origin, sponsored: true };
  const searches = [{ query: intent.query, list: [ad], proposedPosition: 1, capturedAt: "2026-12-17T09:27:18.000Z" }];
  const sponsoredOffers = [{ queryTerms: [["estimate"]], result: ad }];
  const original = { ...reader(["Search", "Site"], "stuck"), person, intent, scenario, supplied: true, entry: "home",
    searches, sponsoredOffers, paidSearch: true, saved: [{ name: "Nell.pdf", path: "Nell.pdf", place: "Downloads" }] };
  const dir = record(out, original);
  writeFileSync(join(dir, "Nell.pdf"), "%PDF");
  const again = ["--again", dir, "--out", out];
  const match = study(again);
  assert.deepEqual(match.intent, intent);
  assert.deepEqual(match.searchCaptures, searches);
  assert.deepEqual(match.sponsoredOffers, sponsoredOffers);
  assert.equal(match.scenario, scenario);
  assert.equal(match.entry, "home");
  assert.equal(match.compare, dir);
  assert.deepEqual(match.brought.files, []);

  const today = "A week later Nell calls to add a fifth outlet.";
  const back = study([...again, "--return", today]);
  assert.deepEqual(back.intent, { today });
  assert.deepEqual(await choices(t, back), ["query", "enough", "fallback"]);
  assert.deepEqual(back.searchCaptures, []);
  assert.deepEqual(back.sponsoredOffers, []);
  assert.equal(back.entry, "match");
  assert.equal(back.scenario, undefined);
  assert.equal(back.compare, undefined);
  assert.equal(back.continues, basename(dir));
  assert.equal(situation(back.brought), "Your files: Nell.pdf in Downloads.");

  const later = { ...reader(["Search"], "done"), person, supplied: true, choseSearch: true, continues: back.continues,
    intent: { today, query: "edit a PDF", enough: "A revised price", fallback: "Call" } };
  later.priority = handoff(later, "return", back.earlier);
  assert.equal(later.priority.first.visit, basename(dir));
  assert.equal(later.priority.first.paid, true);
  const returned = record(out, later);
  const page = readFileSync(report(out, [{ dir: returned }]), "utf8");
  assert.match(page, /Resolve first · Site/);
  assert.match(page, /The reader chose the search/);
  assert.doesNotMatch(page, /first search were supplied|Sponsored replay/);
  const replay = study(["--again", returned, "--out", out]);
  assert.deepEqual(replay.intent, later.intent);
  assert.equal(replay.earlier.visit, basename(dir));
  assert.equal(replay.continues, back.continues);
  assert.deepEqual(await choices(t, replay), []);
});

test("Captured searches preserve a refinement and the choice to leave", async t => {
  const path = join(folder(t), "capture.json");
  const original = {
    query: "HO curve clearance calculator",
    capturedAt: "2026-12-16T09:27:18Z",
    list: [
      { title: "Curve calculator", description: "Find the overhang on the curve.", url: "https://railroad-guide.example/curve" },
      { title: "Bomcad model viewer", url: "https://www.bomcad.com/step-viewer/" },
    ],
  };
  writeFileSync(path, JSON.stringify(original));
  const searchCapture = readSearchCapture(path);
  const refinement = { query: "HO car ends on a curve", capturedAt: "2026-12-16T09:30:20Z",
    list: [{ title: "Mark both edges", description: "", url: "https://railroad-guide.example/edges" }] };
  const room = Object.assign(Object.create(Room.prototype), {
    searchCaptures: [searchCapture, refinement], state: {}, build: { filename: "test.dmg" }, server: { address: () => ({ port: 31211 }) },
  });
  const route = async url => {
    let response;
    await room.route({
      request: () => ({ method: () => "GET", url: () => url, isNavigationRequest: () => true }),
      fulfill: fulfilled => { response = fulfilled; },
    });
    return response;
  };
  const page = await route(search + "?q=" + encodeURIComponent(original.query));
  assert(page.body.indexOf("Curve calculator") < page.body.indexOf("Bomcad model viewer"));
  assert(!page.body.includes("Inventory count sheet"));
  assert.equal(room.state.searches[0].capturedAt, "2026-12-16T09:27:18.000Z");
  assert.equal(room.state.searches[0].list[1].url, origin + "step-viewer/");

  const refinedPage = await route(search + "?q=" + encodeURIComponent(refinement.query));
  assert.match(refinedPage.body, /Mark both edges/);
  assert.doesNotMatch(refinedPage.body, /Curve calculator/);
  assert.equal(room.state.searches.at(-1).capturedAt, refinement.capturedAt);
  const alternative = await route(refinement.list[0].url);
  assert.equal(alternative.status, 204);
  assert(room.left);
  writeFileSync(path, JSON.stringify({ ...original, proposedPosition: 2 }));
  room.searchCaptures = [readSearchCapture(path), refinement];
  const proposed = await route(search + "?q=" + encodeURIComponent(original.query));
  const withoutPageNumber = body => body.replace(/ data-search-page="\d+"/, "");
  assert.equal(withoutPageNumber(proposed.body), withoutPageNumber(page.body));
  assert.equal(room.state.searches.at(-1).proposedPosition, 2);
  const sponsored = { ...original, proposedPosition: 2, list: [original.list[0], { ...original.list[1], sponsored: true }] };
  writeFileSync(path, JSON.stringify(sponsored));
  room.searchCaptures = [readSearchCapture(path)];
  const paid = await route(search + "?q=" + encodeURIComponent(original.query));
  assert.match(paid.body, /Curve calculator[^]*>Sponsored<[^]*Bomcad model viewer/);
  assert.equal(room.state.searches.at(-1).list[1].sponsored, true);
  writeFileSync(path, JSON.stringify({ ...original, proposedPosition: 3 }));
  assert.throws(() => readSearchCapture(path), /position in the result list/);
  writeFileSync(path, JSON.stringify({ ...original, list: [{ title: "Local file", url: "file:///tmp/example" }] }));
  assert.throws(() => readSearchCapture(path), /public web URLs/);
});

test("Repeats recover the actual alternatives and sponsored position from the previous visit", () => {
  const query = "free Mac invoice tracker";
  const capturedAt = "2026-12-16T09:27:18.000Z";
  const list = [
    { title: "A spreadsheet", url: "https://example.com/worksheet", description: "Make your own list." },
    { title: "See who still owes you", url: origin + "unpaid-invoices-for-mac/", description: "Open balances.", sponsored: true },
  ];
  const firstSearch = { query, capturedAt, list, proposedPosition: 2 };
  const refinement = { query: "Mac invoice tracker offline", capturedAt, list: list.slice(0, 1), proposedPosition: undefined };
  const captures = recordedSearchCaptures([
    { query, list: [{ title: "Study results", url: "https://resources.example/0" }] },
    firstSearch,
    { ...firstSearch, list: [...list].reverse(), proposedPosition: 1 },
    { query: "Mac PDF invoices", unavailable: true, list: [] },
    refinement,
  ]);
  assert.deepEqual(captures, [firstSearch, refinement]);
});

test("Live search keeps a captured query and records an unavailable refinement as a study limitation", async () => {
  const asked = [];
  const first = "Find the right check";
  const room = Object.assign(Object.create(Room.prototype), {
    searchCaptures: [], state: { problems: [] },
    liveSearch: async query => {
      asked.push(query);
      if (query !== first) throw Error("Browser unavailable.");
      return { query, capturedAt: "2026-12-16T09:27:18.000Z",
        list: [{ title: "Check register worksheet", description: "", url: "https://bank.example/register" }] };
    },
  });
  const searchUrl = query => search + "?q=" + encodeURIComponent(query);
  const route = async query => {
    let response;
    await room.route({
      request: () => ({ method: () => "GET", url: () => searchUrl(query), isNavigationRequest: () => true }),
      fulfill: fulfilled => { response = fulfilled; },
    });
    return response.body;
  };
  assert.match(await route(first), /Check register worksheet/);
  assert.match(await route(first), /Check register worksheet/);
  assert.match(await route("More detail"), /No results on this page/);
  assert.match(await route("Try one more"), /No results on this page/);
  assert.deepEqual(asked, [first, "More detail"]);
  const visit = reader(["Search", "Search"], "left");
  visit.frames.at(-1).url = searchUrl("Try one more");
  Object.assign(visit, room.state);
  assert.equal(finding(visit), "Study limitation");
  assert.equal(handoff(visit, "missing").first, undefined);
});

test("A reader’s exact capture gets the first eligible sponsored offer", async t => {
  const path = join(folder(t), "offer.json");
  const offer = {
    title: "Fill in a free electrical estimate",
    url: "https://www.bomcad.com/quoting-software/",
    queryTerms: ["free", "mac", "estimate", "template", ["electrical", "electrician"]],
  };
  writeFileSync(path, JSON.stringify(offer));
  const sponsoredOffer = readSponsoredOffer(path);
  const maker = { ...offer, title: "Keep estimates by customer",
    queryTerms: ["mac", "estimate", ["electrician", "electricians"], "maker"] };
  writeFileSync(path, JSON.stringify(maker));
  const makerOffer = readSponsoredOffer(path);
  const alternatives = [{ title: "An editable worksheet", url: "https://estimate-guide.example/worksheet" },
    { title: "Print a different estimate", url: "https://another.example/print" }];
  const capturedAt = "2026-12-16T17:29:00.000Z";
  const originalQuery = "free printable electrical estimate template Mac";
  const saved = { query: originalQuery, capturedAt, list: alternatives };
  const unchanged = structuredClone(saved);
  const asked = [];
  const room = Object.assign(Object.create(Room.prototype), {
    state: { problems: [], paidSearch: true, sponsoredOffers: [sponsoredOffer, makerOffer] }, searchCaptures: [saved],
    liveSearch: async query => {
      asked.push(query);
      return { query, capturedAt, list: alternatives };
    },
    build: { filename: "test.dmg" }, server: { address: () => ({ port: 31211 }) },
  });
  const searchUrl = query => search + "?q=" + encodeURIComponent(query);
  const route = async url => {
    let response;
    await room.route({
      request: () => ({ method: () => "GET", url: () => url, isNavigationRequest: () => true }),
      fulfill: fulfilled => { response = fulfilled; },
    });
    return response;
  };
  for (const query of [originalQuery, "Simple electrician estimate template MAC, free!"]) {
    const { body } = await route(searchUrl(query));
    assert.match(body, />Sponsored<[^]*Fill in a free electrical estimate[^]*An editable worksheet[^]*Print a different estimate/);
    assert(body.includes(`value="${query}"`));
    const observed = room.state.searches.at(-1);
    assert.deepEqual(observed, { query, capturedAt, unavailable: false, proposedPosition: 1,
      list: [{ title: offer.title, description: "", url: origin + "quoting-software/", sponsored: true }, ...alternatives] });
  }
  assert.deepEqual(asked, ["Simple electrician estimate template MAC, free!"]);
  assert.deepEqual(room.searchCaptures[0], unchanged);

  const makerQuery = "free estimate maker for electricians Mac no signup";
  const makerResult = await route(searchUrl(makerQuery));
  assert.match(makerResult.body, />Sponsored<[^]*Keep estimates by customer[^]*An editable worksheet/);
  assert.doesNotMatch(makerResult.body, /Fill in a free electrical estimate/);
  const overlap = await route(searchUrl("free Mac template estimate maker electrician"));
  assert.match(overlap.body, />Sponsored<[^]*Fill in a free electrical estimate[^]*An editable worksheet/);
  assert.doesNotMatch(overlap.body, /Keep estimates by customer/);

  const unrelated = "free electrical estimate template machine";
  const other = await route(searchUrl(unrelated));
  assert.doesNotMatch(other.body, />Sponsored</);
  assert.deepEqual(room.state.searches.at(-1).list, alternatives);
  assert.equal((await route(alternatives[0].url)).status, 204);
  assert(room.left);

  room.liveSearch = undefined;
  const uncaptured = "free Mac electrician estimate maker";
  const unavailable = await route(searchUrl(uncaptured));
  assert.match(unavailable.body, /No results on this page/);
  const missed = reader(["Search"], "left");
  missed.frames[0].url = searchUrl(uncaptured);
  Object.assign(missed, room.state, { searches: [room.state.searches.at(-1)] });
  assert.equal(finding(missed), "Study limitation");
  assert.equal(handoff(missed, "missing").first, undefined);

  room.searchCaptures[0] = { ...saved, proposedPosition: 2 };
  await route(searchUrl(originalQuery));
  assert.equal(room.state.searches.at(-1).proposedPosition, 2);
  assert.deepEqual(room.state.searches.at(-1).list, alternatives);

  writeFileSync(path, JSON.stringify({ ...offer, queryTerms: ["Mac", []] }));
  assert.throws(() => readSponsoredOffer(path), /group of alternative words/);
});

test("Whole-word exclusions keep a stock-count offer out of explicit Square searches", async t => {
  const dir = folder(t);
  const file = join(dir, "offer.json");
  const offer = {
    title: "Count stock in Bomcad", url: origin + "opening-stock/",
    queryTerms: ["inventory", ["count", "stock"]], excludeTerms: ["Square"],
  };
  writeFileSync(file, JSON.stringify(offer));
  const configured = readSponsoredOffer(file);
  assert.deepEqual(configured.excludeTerms, ["square"]);

  const general = "inventory count for a small shop";
  const square = "inventory count in SQUARE?";
  const longerWord = "inventory stock in Squarespace";
  const alternatives = [{ title: "Inventory counting guide", url: "https://inventory.example/count" }];
  const capturedAt = "2026-12-16T17:29:00.000Z";
  const room = Object.assign(Object.create(Room.prototype), {
    state: { problems: [], paidSearch: true, sponsoredOffers: [configured] },
    searchCaptures: [general, square, longerWord].map(query => ({ query, capturedAt, list: alternatives })),
  });
  async function searchFor(query) {
    let response;
    const url = search + "?q=" + encodeURIComponent(query);
    await room.route({
      request: () => ({ method: () => "GET", url: () => url, isNavigationRequest: () => true }),
      fulfill: fulfilled => { response = fulfilled; },
    });
    assert.doesNotMatch(response.body, /Excluded terms|excludeTerms/);
    return response.body;
  }
  for (const query of [general, longerWord]) {
    assert.match(await searchFor(query), />Sponsored<[^]*Count stock in Bomcad[^]*Inventory counting guide/);
  }
  assert.doesNotMatch(await searchFor(square), />Sponsored<|Count stock in Bomcad/);
  assert.equal(room.state.searches.at(-1).proposedPosition, undefined);
  assert.deepEqual(room.state.searches.at(-1).list, alternatives);

  const review = { ...reader(["Search"], "done"), ...room.state };
  const html = readFileSync(report(dir, [{ dir: record(dir, review) }]), "utf8");
  assert.match(html, /Count stock in Bomcad<\/strong><br>Required terms · inventory · count or stock<br>Excluded terms · square/);

  const controlled = [...alternatives, configured.result];
  room.searchCaptures = [{ query: square, capturedAt, list: controlled, proposedPosition: 2 }];
  assert.match(await searchFor(square), /Inventory counting guide[^]*>Sponsored<[^]*Count stock in Bomcad/);
  assert.deepEqual(room.state.searches.at(-1).list, controlled);

  room.searchCaptures = [{ query: square, capturedAt, list: alternatives }];
  room.state.sponsoredOffers = [{ queryTerms: configured.queryTerms, result: configured.result }];
  assert.match(await searchFor(square), />Sponsored<[^]*Count stock in Bomcad/);

  for (const excludeTerms of ["square", null, [["square"]], ["Square POS"], [""]]) {
    writeFileSync(file, JSON.stringify({ ...offer, excludeTerms }));
    assert.throws(() => readSponsoredOffer(file), /array of whole words for excludeTerms/);
  }
});

const visit = {
  kind: "reader", person: "Jo", entry: "home", problems: [],
  intent: { today: "Today", query: "Parts", enough: "Answer", fallback: "Call" },
  frames: [{ surface: "Search" }], report: { outcome: "done", evidence: 1 },
  build: { launch: "browser" },
};

test("Only the same starting circumstances compare", () => {
  assert(sameQuestion(visit, structuredClone(visit)));
  for (const key of Object.keys(visit.intent)) {
    assert(!sameQuestion(visit, { ...visit, intent: { ...visit.intent, [key]: "changed" } }));
  }
  for (const different of [{ person: "Jerry" }, { entry: "match" }, { kind: "script" }, { continues: "Jo-earlier" }])
    assert(!sameQuestion(visit, { ...visit, ...different }));
  const holding = { ...visit, brought: { files: [{ name: "customers.xlsx", place: "Documents", path: "files/1/customers.xlsx" }] } };
  assert(sameQuestion(visit, { ...visit, brought: { files: [] } }));
  assert(sameQuestion(holding, { ...holding, brought: { files: [{ ...holding.brought.files[0], path: "files/3/customers.xlsx" }] } }));
  assert(!sameQuestion(visit, holding));
  assert(!sameQuestion(holding, { ...holding, brought: { files: [{ ...holding.brought.files[0], place: "Files" }] } }));
  assert(!sameQuestion(holding, { ...holding, brought: { ...holding.brought, link: origin + "quoting-software/#estimate" } }));
});

test("Exits, samples, assisted work, broken controls and scripts stay distinct", () => {
  assert.equal(finding({ ...visit, frames: [{ left: true }] }), "Chose another result");
  assert.equal(finding({ ...visit, frames: [{ surface: "Trial" }] }), "Result in the sample");
  assert.equal(finding({ ...visit, frames: [{ surface: "Document" }] }), "Result in the downloaded document");
  assert.equal(finding({ ...visit, frames: [{ surface: "Preview" }] }), "Result in the preview");
  assert.equal(finding({ ...visit, problems: ["Control failed"] }), "Study limitation");
  assert.equal(finding({ ...visit, kind: "script" }), "Scripted check");
  assert.equal(finding({ ...visit, report: null }), "Incomplete visit");
});

test("An unsupported saved file can be observed but opening it is a study limitation", async t => {
  const room = studyRoom(t, { inApp: true });
  const source = "http://127.0.0.1:41121";
  await room.keepDownload(downloaded("Garage estimate.xlsx", "blob:" + source + "/estimate", "PK"), source);
  assert.equal(room.notice, "Downloaded Garage estimate.xlsx");
  assert.equal(room.documentLimit, undefined);
  await room.act("open Garage estimate.xlsx");
  assert.match(room.notice, /^Opening Garage estimate\.xlsx is outside the study\.$/);
  assert.equal(room.inApp, true);
  const preview = reader(["Search", "Site", "Preview", "Preview"], "stuck");
  preview.frames.at(-1).documentLimit = room.documentLimit;
  assert.equal(finding(preview), "Study limitation");
  assert.equal(handoff(preview, "preview").first, undefined);
  assert.equal(handoff(preview, "preview").next, "Check the test computer");
  assert(handoff(preview, "preview").gaps.includes(room.notice));
});

function reader(surfaces, outcome) {
  const frames = surfaces.map((surface, i) => ({ surface, id: i + 1, file: i + 1 + ".png", actions: [], notice: "" }));
  const mode = surfaces.includes("Preview") ? "Preview" : "Mac";
  return { ...structuredClone(visit), entry: "match", frames, build: { mode, commit: "", engine: "", site: "", app: "" },
    report: { outcome, evidence: frames.length, result: "What happened", verdict: "solid" } };
}

function record(out, v) {
  const dir = mkdtempSync(join(out, v.person + "-"));
  for (const f of v.frames) writeFileSync(join(dir, f.file), "");
  writeFileSync(join(dir, "visit.json"), JSON.stringify(v));
  return dir;
}

test("The first launch refusal leads the comparison even after a successful assisted visit", t => {
  const out = folder(t);
  const mac = reader(["Search", "Site", "Mac"], "left");
  mac.report.doubt = "Why must I create an account?";
  mac.problems.push("Reflection failed");
  assert.equal(finding(mac), "Left at first launch");
  const dir = record(out, mac);
  const preview = reader(["Search", "Site", "Preview", "Preview"], "done");
  preview.supplied = true;
  const next = handoff(preview, "preview", handoff(mac, dir).first);
  assert.match(brief(next), /^Resolve first · First launch\nLeft .*screen 3 · Why must I create an account/);
  assert.match(brief(next), /Conditional .*signed in automatically/);
  assert.deepEqual(handoff({ ...preview, priority: next }, "third").first, next.first);
  const page = readFileSync(report(out, [{ dir }, { dir: record(out, preview) }]), "utf8");
  assert(page.indexOf("Resolve first · First launch") > 0);
  assert.match(page, /Why must I create an account\?[^]*Result after sign-in/);
  assert.match(page, /<article class="conditional">/);
  assert.match(page, /<summary>Reader’s own words<\/summary>[^]*solid/);
});

test("An earlier exit takes priority even when the next comparison starts from the original visit", t => {
  const out = folder(t);
  const original = reader(["Search", "Site", "Mac"], "stuck");
  original.intent = { ...visit.intent, hint: "Previous choice" };
  const dir = record(out, original);
  const { intent, series, priority } = repeat(original, dir, out);
  assert.deepEqual(intent, visit.intent);
  const exit = reader(["Search", "Search"], "study limit");
  exit.supplied = true;
  exit.frames[0].note = "I'll take the spreadsheet.";
  exit.frames[1].left = true;
  const earlier = handoff(exit, "exit", priority.first);
  assert.equal(earlier.first.step, "Search");
  assert.equal(earlier.first.reason, exit.frames[0].note);
  assert.equal(earlier.first.screen, 1);
  record(out, { ...exit, series, priority: earlier });
  assert.deepEqual(repeat(original, dir, out).priority, earlier);
  assert.equal(repeat(original, dir + "-independent", out).priority.first.step, "First launch");
  assert.throws(() => repeat({ ...original, kind: "script" }, dir, out), /completed reader/);
});

test("An observed search choice supplies the reason when search is still first", t => {
  const previous = { step: "Search", visit: "controlled", screen: 2, reason: "Unrelated examples" };
  const replay = reader(["Search", "Search"], "study limit");
  replay.frames[0].url = search + "?q=Parts";
  replay.frames[0].note = "The actual result offers a printable estimate.";
  replay.frames[1].left = true;
  replay.searches = [{ query: "Parts", capturedAt: "2026-12-16T09:27:18Z" }];
  const next = handoff(replay, "captured", previous);
  assert.equal(next.first.step, "Search");
  assert.equal(next.first.visit, "captured");
  assert.equal(next.first.reason, replay.frames[0].note);
  const out = folder(t);
  const captured = record(out, replay);
  replay.searches[0].proposedPosition = 2;
  replay.searches.push({ query: "Part names", capturedAt: "2026-12-16T09:28:18Z" }, { query: "Fasteners" },
    { query: "Replacement part", capturedAt: "2026-12-16T09:29:18Z", proposedPosition: 1, list: [{ sponsored: true }] });
  assert.equal(handoff(replay, "proposed", next.first).first.visit, "proposed");
  const html = readFileSync(report(out, [{ dir: captured }, { dir: record(out, replay) }]), "utf8");
  assert.match(html, /Captured search · 2026/);
  assert.match(html, /Search replay · Proposed result at position 2 · Parts/);
  assert.match(html, /Captured search · Part names/);
  assert.match(html, /Study results · Fasteners/);
  assert.match(html, /Sponsored replay · Proposed result at position 1 · Replacement part/);
});

test("A replay distinguishes seeing a sponsored result from selecting either copy of its link", t => {
  const out = folder(t);
  const url = origin + "checkbook/";
  const list = [
    { title: "Proposed checkbook", description: "", url, sponsored: true },
    { title: "Checkbook guide", description: "", url },
  ];
  const page = searchPage("checkbook", list, 1);
  assert.match(page, /href="https:\/\/bomcad\.com\/checkbook\/" data-search-position="1">Proposed checkbook/);
  assert.match(page, /href="https:\/\/bomcad\.com\/checkbook\/" data-search-position="2">Checkbook guide/);

  const seen = reader(["Search"], "done");
  seen.searches = [{ query: "Parts", capturedAt: "2026-12-16T09:27:18Z", list, proposedPosition: 1 }];
  const ordinary = structuredClone(seen);
  ordinary.searchChoices = [{ search: 1, position: 2 }];
  const paid = structuredClone(seen);
  paid.searchChoices = [{ search: 1, position: 1 }];

  const read = value => readFileSync(report(out, [{ dir: record(out, value) }]), "utf8");
  const older = read(seen);
  assert.match(older, /Sponsored replay · Proposed result at position 1/);
  assert.doesNotMatch(older, /Selected (?:proposed sponsored )?result/);
  const selectedOrdinary = read(ordinary);
  assert.match(selectedOrdinary, /Selected result 2 · Checkbook guide/);
  assert.doesNotMatch(selectedOrdinary, /Selected proposed sponsored result/);
  assert.match(read(paid), /Selected proposed sponsored result 1 · Proposed checkbook/);
});

test("A captured choice without an ad does not block a paid acquisition visit", t => {
  const out = folder(t);
  const unpaid = reader(["Search", "Search"], "study limit");
  unpaid.frames[0].url = search + "?q=Parts";
  unpaid.frames[1].left = true;
  unpaid.searches = [{ query: "Parts", capturedAt: "2026-12-16T09:27:18Z" }];
  const original = record(out, unpaid);
  assert.equal(repeat(unpaid, original, out, true).priority, undefined);
  const differentQuery = { ...unpaid, paidSearch: true };
  assert.equal(finding(differentQuery), "Query outside the tested placement");
  assert.equal(handoff(differentQuery, "outside", handoff(unpaid, original).first).first, undefined);
  const ad = reader(["Search", "Site"], "done");
  ad.searches = [{ ...unpaid.searches[0], proposedPosition: 1, list: [{ sponsored: true }] }];
  assert.equal(handoff(ad, "paid", handoff(unpaid, original).first).first, undefined);
  const leftAfterAd = { ...ad, report: { outcome: "left", evidence: 2 } };
  const paidStop = handoff(leftAfterAd, "left", handoff(unpaid, original).first).first;
  assert.equal(paidStop.step, "Site");
  assert.equal(handoff(ad, "next", paidStop).first, paidStop);
});

test("Recovering alone, a skipped step and broken controls do not establish a product failure", () => {
  const recovered = reader(["Search", "Site", "Site"], "done");
  recovered.report.hesitation = 2;
  assert.equal(handoff(recovered, "reader").first, undefined);
  assert.equal(handoff(recovered, "reader").conditional, false);
  const preview = reader(["Search", "Site", "Preview"], "done");
  preview.build.launch = "browser";
  const gap = handoff(preview, "browser");
  assert.equal(gap.first, undefined);
  assert(gap.conditional);
  assert.match(brief(gap), /Mac installation and desktop launch are untested/);
  assert.doesNotMatch(brief(gap), /signed in automatically/);
  const incomplete = handoff(reader(["Search", "Site"], "study limit"), "control");
  assert.equal(incomplete.first, undefined);
  assert.equal(incomplete.next, "Check the test computer");
  assert(handoff(reader(["Search", "Trial"], "sample only"), "sample").conditional);
});

test("The decision screen distinguishes getting the file, opening it and using the app", () => {
  const v = reader(["Search", "Site", "Site", "Mac", "Mac", "Site"], "stuck");
  for (const frame of v.frames.slice(2)) frame.downloaded = true;
  for (const [screen, step] of [[3, "Download"], [4, "First launch"], [5, "App"], [6, "Site"]]) {
    v.report.evidence = screen;
    assert.equal(handoff(v, "stuck").first.step, step);
  }
});

test("Runner selection detects an authenticated CLI and validates explicit choices", () => {
  assert.equal(study(["Jo"]).runner, "auto");
  assert.equal(study(["Jo", "--runner", "antigravity", "--model", "gemini-4-neon-medium"]).runner, "antigravity");
  assert.equal(study(["Jo", "--runner", "claude"]).runner, "claude");
  assert.equal(study(["Jo", "--runner", "codex"]).runner, "codex");
  assert.throws(() => study(["Jo", "--runner", "unknown"]), /--runner/);

  assert.equal(resolveRunner("auto", name => name === "antigravity"), "antigravity");
  assert.equal(resolveRunner("auto", name => name === "claude"), "claude");
  assert.equal(resolveRunner("auto", name => name === "codex"), "codex");
  assert.equal(resolveRunner("claude", () => false), "claude");
  assert.throws(() => resolveRunner("auto", () => false), /No authenticated reader CLI/);
  assert.throws(() => resolveRunner("other", () => true), /--runner/);
});

test("Antigravity, Claude and Codex runners isolate reader state from user config", t => {
  const work = folder(t);
  const home = join(work, "mac");
  const dir = join(work, "out");
  const fakeRealHome = join(work, "real-home");
  const fakeRepo = join(work, "repo");
  mkdirSync(home);
  mkdirSync(dir);
  mkdirSync(join(fakeRealHome, "Library", "Keychains"), { recursive: true });
  mkdirSync(join(fakeRealHome, ".codex"), { recursive: true });
  writeFileSync(join(fakeRealHome, ".codex", "auth.json"), "{}");

  const agy = prepareRunner("antigravity", { work, home, dir, prompt: "Visit prompt", realHome: fakeRealHome, repoRoot: fakeRepo });
  assert.equal(agy.command, "agy");
  assert.notEqual(agy.env.HOME, fakeRealHome);
  assert(agy.env.HOME.startsWith(work));
  assert(agy.args.includes("--disable-slash-commands"));
  assert(agy.args.includes("stream-json"));
  const agyMcp = JSON.parse(readFileSync(join(agy.env.HOME, ".gemini", "config", "mcp_config.json"), "utf8"));
  assert.deepEqual(Object.keys(agyMcp.mcpServers), ["computer"]);
  assert.equal(agyMcp.mcpServers.computer.args[1], dir);
  const agySettings = JSON.parse(readFileSync(join(agy.env.HOME, ".gemini", "antigravity-cli", "settings.json"), "utf8"));
  assert.equal(agySettings.allowNonWorkspaceAccess, false);
  assert(agySettings.permissions.allow.includes("mcp(computer/search)"));
  assert(agySettings.permissions.deny.includes("command(*)"));
  assert(agySettings.permissions.deny.includes(`read_file(${fakeRepo})`));

  const claude = prepareRunner("claude", { work, home, dir, prompt: "Visit prompt", realHome: fakeRealHome, repoRoot: fakeRepo });
  assert.equal(claude.command, "claude");
  assert(claude.args.includes("--strict-mcp-config"));
  assert(claude.args.includes("--no-session-persistence"));
  assert(claude.args.includes("--setting-sources"));
  assert.equal(claude.args[claude.args.indexOf("--tools") + 1], "");
  assert.equal(claude.stdin, "Visit prompt");

  const codex = prepareRunner("codex", { work, home, dir, prompt: "Visit prompt", realHome: fakeRealHome, repoRoot: fakeRepo });
  assert.equal(codex.command, "codex");
  assert(codex.env.CODEX_HOME.startsWith(work));
  assert.match(readFileSync(join(codex.env.CODEX_HOME, "config.toml"), "utf8"), /web_search = "disabled"/);
});

test("Live search falls back to Playwright when browse CLI is absent or playwright is requested", async () => {
  const sample = { query: "oee calculator", capturedAt: "2026-12-20T00:00:00.000Z",
    list: [{ title: "OEE Calculator", description: "Compute OEE", url: "https://example.com/oee" }] };
  const calls = [];
  const missingBrowse = async () => {
    const err = Error("spawn browse ENOENT");
    err.code = "ENOENT";
    throw err;
  };
  const fallback = async (query, target) => {
    calls.push([query, target.href]);
    return sample;
  };
  assert.deepEqual(await captureSearch("oee calculator", "Chrome", { runCmd: missingBrowse, fallback }), sample);
  assert.deepEqual(await captureSearch("oee calculator", "playwright", { runCmd: missingBrowse, fallback }), sample);
  assert.equal(calls.length, 2);
  assert.equal(calls[0][1], "https://www.google.com/search?q=oee+calculator");
});

test("Replay output uses local-url HTTP links instead of file:// URLs", () => {
  const http = reportUrl("/Users/derekbredensteiner/Developer/bomcad/.local/visits/x/index.html",
    p => "http://localhost:4777/dev/bomcad/.local/visits/x/index.html");
  assert.match(http, /^http:\/\/localhost:4777\//);
  assert.doesNotMatch(http, /^file:\/\//);
});
