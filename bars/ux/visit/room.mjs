import { chromium } from "../../../web/app/node_modules/playwright/index.mjs";
import { copyFileSync, createReadStream, existsSync, mkdirSync, readFileSync, realpathSync, statSync, writeFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { createServer } from "node:http";
import { basename, join, resolve, sep } from "node:path";
import { setTimeout as wait } from "node:timers/promises";
import { once } from "node:events";
import { Desktop, Preview } from "./desktop.mjs";
import { saveStaticDownload, watchStaticLinks } from "./downloads.mjs";
import { isPdfViewer, openPdf, pdfReady } from "./pdf.mjs";
import { fileChoices, fileInput, mimeType, showFiles } from "./picker.mjs";
import { search, searchPage, origin, results, download, hasProposedAd, matchesSponsoredOffer } from "./search.mjs";

const chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const siteOrigin = new URL(origin).origin;
const fileHost = "https://files.test/";
const readOnlyDocument = /\.(?:html?|pdf|txt|csv|tsv)$/i;
const phoneViewport = { width: 375, height: 812 };
const installerComputers = new Map([
  [download, "a Mac"],
  [new URL("Bomcad-windows-setup.exe", download).href, "a Windows PC"],
  [new URL("Bomcad-windows.msi", download).href, "a Windows PC"],
]);

function asset(base, url) {
  const path = resolve(base, "." + decodeURIComponent(url.pathname));
  if (!existsSync(path)) return;
  const file = statSync(path).isDirectory() ? join(path, "index.html") : path;
  if (existsSync(file) && realpathSync(file).startsWith(realpathSync(base) + sep)) return file;
}

// A handle in the current document expires on reload. First save replaces the address of the
// same history entry while the reader is still filling out the same form.
function watchForm() {
  const key = navigation.currentEntry.key;
  let url = location.href;
  let form;
  const edit = event => { if (event.isTrusted) form = event.target.form; };
  document.addEventListener("input", edit, true);
  return {
    active() {
      if (navigation.currentEntry.key !== key) return false;
      if (location.href === url) return true;
      if (!form || form !== document.activeElement?.form || url.includes("#") ||
        location.href !== url + location.hash || !/^#open=[A-Z]{2,5}-\d{8}-[A-F0-9]{8}$/.test(location.hash)) return false;
      url = location.href;
      return true;
    },
    close() { document.removeEventListener("input", edit, true); },
  };
}

export class Room {
  constructor(dir, home, { entry = "match", searchCaptures = [], liveSearch, sponsoredOffers = [], brought = { files: [] } } = {}) {
    this.dir = dir;
    this.home = home;
    this.entry = entry;
    this.site = join(home, "site");
    this.searchCaptures = searchCaptures;
    this.liveSearch = liveSearch;
    this.build = JSON.parse(readFileSync(join(home, "build.json")));
    this.phone = this.build.mode === "Browser";
    if (!this.phone) this.desktop = this.build.mode === "Mac" ? new Desktop(home) : new Preview(home);
    const paidSearch = sponsoredOffers.length > 0 || searchCaptures.some(hasProposedAd);
    const files = brought.files.map(({ path, ...file }) => {
      const kept = this.fileSlot(file.name);
      copyFileSync(path, join(dir, kept));
      return { ...file, path: kept };
    });
    this.state = { frames: [], entry, build: this.build, problems: [], sponsoredOffers, brought: { ...brought, files }, saved: [],
      ...(paidSearch ? { paidSearch } : {}) };
    this.started = performance.now();
  }

  save() {
    writeFileSync(join(this.dir, "visit.json"), JSON.stringify(this.state, null, 2));
  }

  get files() {
    return [...this.state.brought.files, ...this.state.saved];
  }

  // Each file the reader holds gets its own numbered folder in the visit's evidence, under its own name.
  fileSlot(name) {
    let number = 1;
    while (existsSync(join(this.dir, "files", String(number)))) number++;
    mkdirSync(join(this.dir, "files", String(number)), { recursive: true });
    return join("files", String(number), basename(name));
  }

  async start(intent) {
    if (this.state.intent) throw Error("Your original search is already recorded.");
    this.state.intent = intent;
    this.save();
    if (!this.phone) {
      const mac = this.build.filename;
      const image = join(this.home, mac);
      this.server = createServer((req, res) => {
        if (req.url !== "/" + mac) return res.writeHead(404).end();
        res.writeHead(200, { "Content-Disposition": "attachment; filename=" + mac,
          "Content-Type": "application/octet-stream", "Content-Length": statSync(image).size });
        createReadStream(image).pipe(res);
      });
      this.server.listen(0, "127.0.0.1");
      await once(this.server, "listening");
    }
    this.context = await chromium.launchPersistentContext(join(this.home, "profile"), {
      executablePath: chrome, headless: true, viewport: this.phone ? phoneViewport : { width: 1366, height: 820 },
      isMobile: this.phone, hasTouch: this.phone,
      acceptDownloads: true, serviceWorkers: "block",
    });
    this.context.setDefaultTimeout(8000);
    await this.context.exposeBinding("recordVisitSearchChoice", ({ page, frame }, sourceUrl, pageNumber, position) => {
      if (page !== this.page || frame !== page.mainFrame() || typeof sourceUrl !== "string" || !sourceUrl.startsWith(search)) return;
      const shown = this.state.searches?.[pageNumber - 1];
      const query = new URL(sourceUrl).searchParams.get("q")?.trim() ?? "";
      if (shown?.query !== query || !shown.list[position - 1]) return;
      this.state.searchChoices ??= [];
      this.state.searchChoices.push({ search: pageNumber, position });
      this.save();
    });
    await this.context.addInitScript(searchOrigin => {
      if (location.origin + "/" !== searchOrigin) return;
      document.addEventListener("click", event => {
        if (!event.isTrusted || event.defaultPrevented || event.button !== 0) return;
        const link = event.target.closest?.("a[data-search-position]");
        if (link) window.recordVisitSearchChoice(location.href, Number(link.closest("main").dataset.searchPage),
          Number(link.dataset.searchPosition));
      });
    }, search);
    await this.context.exposeBinding("saveVisitLink", ({ page, frame }, href, filename) => {
      if (page !== this.page || frame !== page.mainFrame() || new URL(page.url()).origin !== siteOrigin) return;
      const url = typeof href === "string" && URL.parse(href);
      if (!url || url.origin !== siteOrigin || url.protocol !== "https:") {
        this.notice = this.documentLimit = "This download is outside the study.";
        return;
      }
      this.pendingStatic = saveStaticDownload(page, url, typeof filename === "string" ? filename : "").catch(() => {
        this.notice = this.documentLimit = "The staged site could not supply this download.";
      });
    });
    await this.context.addInitScript(watchStaticLinks, siteOrigin);
    await this.context.route("**/*", route => this.route(route).catch(error => {
      this.state.problems.push(error.message);
      return route.abort().catch(() => {});
    }));
    this.context.on("page", page => this.watch(page));
    this.watch(this.context.pages()[0] ?? await this.context.newPage());
    return this.turn(["search " + intent.query], "");
  }

  watch(page) {
    this.page = page;
    this.watchDownloads(page, siteOrigin);
    this.watchFileChooser(page, siteOrigin, false);
    page.on("dialog", async dialog => {
      this.notice = "Dialog dismissed · " + dialog.message();
      await dialog.dismiss();
    });
  }

  watchFileChooser(page, sourceOrigin, inApp = false) {
    page.on("filechooser", chooser => {
      const url = page.url();
      const active = inApp ? this.inApp && this.desktop?.page === page : !this.inApp && page === this.page;
      if (active && new URL(url).origin === sourceOrigin) {
        this.fileRequest = { chooser, source: page, url, inApp };
      }
    });
  }

  get inPicker() {
    return Boolean(this.filePicker && (this.filePicker.inApp ? this.inApp : this.filePicker.view === this.page));
  }

  watchDownloads(page, sourceOrigin) {
    page.on("download", downloaded => {
      this.pending = this.keepDownload(downloaded, sourceOrigin).catch(() => this.fault("Download transfer failed."));
    });
  }

  async keepDownload(downloaded, sourceOrigin) {
    if (sourceOrigin === siteOrigin && downloaded.url() === this.localDownload) {
      const file = join(this.home, "download");
      await downloaded.saveAs(file);
      this.downloaded = file;
      this.notice = "Downloaded " + this.build.filename;
      return;
    }
    const url = new URL(downloaded.url());
    if (url.origin !== sourceOrigin || (sourceOrigin === siteOrigin && url.protocol !== "blob:")) {
      await downloaded.cancel();
      this.notice = this.documentLimit = "This download did not use the staged site.";
      return;
    }
    const name = downloaded.suggestedFilename();
    const path = this.fileSlot(name);
    await downloaded.saveAs(join(this.dir, path));
    this.state.saved.push({ name, place: "Downloads", path, savedAt: Date.now() });
    this.notice = "Downloaded " + name;
  }

  async showFilePicker() {
    const request = this.fileRequest;
    this.fileRequest = undefined;
    const input = await fileInput(request);
    const active = request.inApp ? this.inApp && request.source === this.desktop?.page : !this.inApp && request.source === this.page;
    if (!input || !active) {
      this.notice = this.documentLimit = "This file chooser is outside the study.";
      return;
    }
    if (input.capture && this.phone) {
      this.notice = this.documentLimit = "Taking a photo is outside the study.";
      return;
    }
    const choices = fileChoices(this.files, input.accept);
    const view = await (request.inApp ? this.desktop.context : this.context).newPage();
    this.filePicker = { ...request, view, choices };
    await showFiles(this.filePicker);
    if (![...choices.values()].some(file => file.accepted)) {
      this.notice = "None of your files can be chosen here.";
      if (!this.state.brought.files.length) this.documentLimit = "The reader brought no files of their own.";
    }
  }

  async finishFilePicker() {
    const picker = this.filePicker;
    const choice = picker.choice;
    picker.choice = undefined;
    if (choice === null) this.notice = "File selection canceled.";
    else if (!await fileInput(picker)) {
      this.notice = this.documentLimit = "The original file chooser is no longer available.";
    } else {
      try {
        const { name, path } = picker.choices.get(choice);
        const buffer = await readFile(join(this.dir, path));
        await picker.chooser.setFiles({ name, mimeType: mimeType(name) || undefined, buffer });
        this.notice = "Selected " + choice;
      } catch {
        this.notice = this.documentLimit = "The selected file could not be supplied to the file chooser.";
        return;
      }
    }
    this.filePicker = undefined;
    await picker.view.close();
    if (!picker.inApp) {
      this.page = picker.source.isClosed() ? this.context.pages().at(-1) ?? await this.context.newPage() : picker.source;
    }
  }

  get localDownload() {
    if (this.server) return "http://127.0.0.1:" + this.server.address().port + "/" + this.build.filename;
  }

  async route(route) {
    const req = route.request();
    const url = new URL(req.url());
    if (!["GET", "HEAD"].includes(req.method())) return route.abort();
    if (url.origin + "/" === search) {
      if (url.pathname !== "/") return route.abort();
      const q = url.searchParams.get("q")?.trim() ?? "";
      let capture = this.searchCaptures.find(item => item.query === q);
      if (!capture && q && this.liveSearch && req.isNavigationRequest()) {
        if (!this.captureUnavailable) {
          try {
            capture = await this.liveSearch(q);
            this.searchCaptures.push(capture);
          } catch {
            this.captureUnavailable = true;
          }
        }
        if (!capture) this.fault("Live search results were unavailable.");
      }
      const offer = this.state.sponsoredOffers?.find(candidate => matchesSponsoredOffer(candidate, q));
      if (offer && capture && capture.proposedPosition === undefined) {
        capture = { ...capture, list: [offer.result, ...capture.list], proposedPosition: 1 };
      }
      const unavailable = !capture && Boolean(this.captureUnavailable || offer);
      if (unavailable && !this.captureUnavailable) this.fault("Captured results for this sponsored placement were unavailable.");
      const list = unavailable ? [] : capture?.list ?? results(this.site, q, this.entry);
      this.state.searches ??= [];
      this.state.searches.push({ query: q, list, unavailable, capturedAt: capture?.capturedAt, proposedPosition: capture?.proposedPosition });
      return route.fulfill({ contentType: "text/html", body: searchPage(q, list, this.state.searches.length) });
    }
    if (url.origin + "/" === origin) {
      const path = asset(this.site, url);
      return path ? route.fulfill({ path }) : route.fulfill({ status: 404, body: "Page not found" });
    }
    if (url.origin + "/" === fileHost) {
      const name = decodeURIComponent(url.pathname.slice(1));
      const file = /\.(?:html?|txt|csv|tsv)$/i.test(name) && this.files.findLast(held => held.name === name);
      const contentType = /\.(?:txt|csv|tsv)$/i.test(name) ? "text/plain; charset=utf-8" : "text/html; charset=utf-8";
      return file ? route.fulfill({ path: join(this.dir, file.path), contentType, headers: {
        "Content-Security-Policy": "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:",
        "X-Content-Type-Options": "nosniff",
      } }) : route.fulfill({ status: 404, body: "File not found" });
    }
    const installerComputer = installerComputers.get(url.href);
    if (installerComputer && req.isNavigationRequest() && (this.phone || url.href !== download)) {
      this.installer = url.href;
      this.notice = this.documentLimit = `Selected ${basename(url.pathname)}. Transfer and installation require ${installerComputer}.`;
      return route.fulfill({ status: 204 });
    }
    if (url.href === download) {
      while (!this.build.readyMs) {
        this.notice = "Downloading " + this.build.filename;
        await wait(100);
        if (this.closed) return;
        Object.assign(this.build, JSON.parse(readFileSync(join(this.home, "build.json"))));
      }
      return route.fulfill({ status: 302, headers: { location: this.localDownload } });
    }
    if (url.href === this.localDownload) return route.continue();
    if (req.isNavigationRequest()) {
      if (this.state.searches?.some(page => page.list.some(result => result.url === url.href))) {
        this.left = true;
        this.notice = "You chose a different result. Your visit ends here.";
      } else this.fault("Outside this computer · " + url.hostname);
      return route.fulfill({ status: 204 });
    }
    return route.abort();
  }

  fault(message) {
    this.state.problems.push(message);
    this.notice = message;
  }

  async act(action) {
    const [op, ...rest] = action.split(" ");
    const value = rest.join(" ");
    const picker = this.filePicker;
    if (this.inPicker) {
      if (op === "choose") {
        const file = picker.choices.get(value);
        if (file?.accepted) picker.choice = value;
        else this.notice = file ? value + " can’t be chosen here."
          : "Select a file shown in Study Files. If the name repeats, tap the copy you want.";
        return;
      }
      if (op === "back" || action === "key Escape") {
        picker.choice = null;
        return;
      }
      if (["open", "search", "switch", "relaunch"].includes(op)) {
        this.notice = picker.inApp ? "Cancel the file chooser to return to the app."
          : "Cancel the file chooser to return to the browser.";
        return;
      }
    }
    const { link } = this.state.brought;
    if (op === "open" && link && (value === "link" || value === link)) {
      this.inApp = false;
      this.page = await this.context.newPage();
      await this.page.goto(link, { waitUntil: "domcontentloaded" });
      this.notice = "Opened the link.";
      return;
    }
    const held = op === "open" && this.files.findLast(file => file.name === value);
    if (held) {
      if (!readOnlyDocument.test(value)) {
        this.notice = this.documentLimit = "Opening " + value + " is outside the study.";
        return;
      }
      this.inApp = false;
      this.page = await this.context.newPage();
      if (/\.pdf$/i.test(value)) {
        await openPdf(this.page, value, join(this.dir, held.path));
        this.notice = "Study PDF viewer · " + value;
      } else {
        await this.page.goto(fileHost + encodeURIComponent(value), { waitUntil: "domcontentloaded" });
        this.notice = "Opened " + value;
      }
      return;
    }
    if (op === "open" || op === "relaunch") {
      if (!this.downloaded || (op === "open" && value !== this.build.filename)) throw Error("No such file.");
      if (!this.installed) {
        if (op !== "open") throw Error("No application is open.");
        this.desktop.install(this.downloaded, this.build.image);
        this.installed = true;
      }
      if (op === "relaunch") await this.desktop.close();
      if (!this.desktop.child) {
        try {
          await this.desktop.launch(this.context.browser(), (page, source) => {
            this.watchDownloads(page, source);
            this.watchFileChooser(page, source, true);
          });
        } catch (error) {
          await this.desktop.close();
          this.inApp = false;
          throw error;
        }
      }
      this.inApp = true;
      return;
    }
    if (action === "switch") {
      if (!this.desktop?.child) throw Error("Only the browser is open.");
      this.inApp = !this.inApp;
      return;
    }
    if (action === "wait") return wait(900);
    if (op === "search") {
      this.inApp = false;
      while (isPdfViewer(this.page)) {
        await this.page.close();
        this.page = this.context.pages().at(-1) ?? await this.context.newPage();
      }
      return this.page.goto(search + "?q=" + encodeURIComponent(value), {
        waitUntil: "domcontentloaded", timeout: this.liveSearch ? 30000 : undefined,
      });
    }
    if (!this.inApp && op === "back") {
      const tabs = this.context.pages();
      if (tabs.length > 1) {
        await this.page.close();
        this.page = this.context.pages().at(-1);
      } else await this.page.goBack({ waitUntil: "domcontentloaded" });
      return;
    }
    const [a, b, c] = rest.map(Number);
    let step;
    if (op === "click" && Number.isFinite(a + b)) step = { click: [a, b] };
    else if (op === "type") step = { text: value };
    else if (op === "scroll" && Number.isFinite(a)) step = { scroll: a, at: [b ?? (this.phone ? phoneViewport.width / 2 : 650), c ?? 450] };
    else if (op === "choose") step = { choice: value };
    else if (op === "key" && /^([a-zA-Z0-9]|Enter|Tab|Escape|SelectAll|Backspace|Space|Arrow(Up|Down|Left|Right))$/.test(value))
      step = { key: value };
    else throw Error("Unknown input. Use coordinates on this screen.");
    if (!this.inPicker && this.inApp && !this.desktop.page) {
      const message = await this.desktop.send(step);
      if (message !== "ok") this.notice = message;
      return;
    }
    const p = this.inPicker ? this.filePicker.view : this.inApp ? this.desktop.page : this.page;
    if (step.click) {
      if (this.phone) await p.touchscreen.tap(a, b);
      else await p.mouse.click(a, b);
      const choices = await p.evaluate(() => document.activeElement?.tagName === "SELECT"
        ? [...document.activeElement.options].filter(o => !o.hidden).map(o => o.label) : null).catch(() => null);
      if (choices) this.notice = JSON.stringify(choices);
    } else if (step.choice) await p.locator("select:focus").selectOption({ label: value }, { timeout: 900 });
    else if (step.key) await p.keyboard.press(step.key === "SelectAll" ? "Meta+a" : step.key);
    else if (step.scroll) {
      await p.mouse.move(...step.at);
      await p.mouse.wheel(0, a);
    } else if (/^\d{4}-\d\d-\d\d$/.test(value) && await p.locator("input[type=date]:focus").count()) {
      await p.locator("input[type=date]:focus").fill(value);
    } else if (/^\d+$/.test(value)) await p.keyboard.type(value);
    else await p.keyboard.insertText(value);
  }

  async inputs(actions) {
    const used = [];
    const active = () => this.inPicker ? this.filePicker.view : this.inApp ? this.desktop?.page : this.page;
    const page = active();
    const initial = page?.url();
    const turn = !this.inApp && !this.inPicker && actions.length > 1 && initial?.startsWith(origin)
      ? await page.evaluateHandle(watchForm) : undefined;
    try {
      for (const action of actions) {
        if (turn && !await turn.evaluate(input => input.active()).catch(() => false)) break;
        await this.act(action);
        used.push(action.startsWith("type ") ? "type" : action);
        const current = active();
        if (this.left || this.pending || this.pendingStatic || this.documentLimit || this.fileRequest || this.filePicker?.choice !== undefined ||
          current !== page || (!turn && current?.url() !== initial) || /^(open |switch|relaunch|back|search )/.test(action)) break;
      }
    } finally {
      if (turn) {
        await turn.evaluate(input => input.close()).catch(() => {});
        await turn.dispose();
      }
    }
    return used;
  }

  async turn(actions, note) {
    if (!this.state.intent || this.left || this.state.report) throw Error("No active visit.");
    const start = performance.now();
    const previous = this.state.frames.at(-1);
    if (previous) {
      previous.note = note;
      this.save();
    }
    this.notice = "";
    this.documentLimit = undefined;
    this.installer = undefined;
    const used = await this.inputs(actions);
    const changedPage = this.page.url() !== previous?.url;
    await wait(this.inApp ? 300 : changedPage && this.page.url().startsWith(origin + "try/") ? 540 : 170);
    if (this.pendingStatic) {
      await this.pendingStatic;
      this.pendingStatic = null;
    }
    if (this.pending) {
      await this.pending;
      this.pending = null;
    }
    if (this.filePicker?.choice !== undefined && this.inPicker) {
      await this.finishFilePicker();
      await wait(this.inApp ? 300 : 170);
    }
    if (this.fileRequest) await this.showFilePicker();
    const inPicker = this.inPicker;
    const url = this.inApp ? "" : this.page.url();
    const source = inPicker ? this.filePicker.url : url;
    const pdf = !this.inApp && isPdfViewer(this.page);
    if (pdf && !await pdfReady(this.page)) {
      this.notice = this.documentLimit = "The saved PDF could not be displayed in the study viewer.";
    }
    const surface = this.inApp ? this.build.mode : url.startsWith(search) ? "Search" :
      source.startsWith(origin + "try/") ? "Trial" : pdf || source.startsWith(fileHost) ? "Document" : "Site";
    const screen = inPicker ? this.filePicker.view : this.inApp ? this.desktop.page : this.page;
    const data = !inPicker && this.inApp && !this.desktop.page ? Buffer.from(await this.desktop.send({ look: true }), "base64")
      : await screen.screenshot({ type: "png", timeout: 5000 });
    if (data.toString("ascii", 1, 4) !== "PNG") throw Error("No screenshot returned.");
    const id = this.state.frames.length + 1;
    const frame = { id, surface, url, file: id + ".png", notice: this.notice, documentLimit: this.documentLimit,
      filePicker: inPicker || undefined, installer: this.installer, left: !!this.left,
      downloaded: !!this.downloaded, actions: used,
      elapsedMs: Math.round(performance.now() - this.started), ms: Math.round(performance.now() - start) };
    writeFileSync(join(this.dir, frame.file), data);
    this.state.frames.push(frame);
    this.save();
    return { frame, data };
  }

  async close() {
    this.closed = true;
    await this.desktop?.close();
    await this.desktop?.context?.close();
    await this.context?.close();
    this.server?.close();
    this.server?.closeAllConnections();
  }
}
