import { execFile } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { promisify } from "node:util";

export const search = "https://search.test/";
export const origin = "https://bomcad.com/";
export const download = "https://github.com/derekbreden/bomcad/releases/latest/download/Bomcad-mac.dmg";
const chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const run = promisify(execFile);

export function readSearchCapture(path) {
  return searchCapture(JSON.parse(readFileSync(path, "utf8")));
}

export function recordedSearchCaptures(searches = []) {
  const captures = new Map();
  for (const page of searches) {
    if (!page.capturedAt || page.unavailable) continue;
    const capture = searchCapture(page);
    if (!captures.has(capture.query)) captures.set(capture.query, capture);
  }
  return [...captures.values()];
}

export function hasProposedAd({ list, proposedPosition }) {
  return proposedPosition > 0 && list?.[proposedPosition - 1]?.sponsored === true;
}

const isQueryWord = word => typeof word === "string" && /^[\p{L}\p{N}]+$/u.test(word);

export function readSponsoredOffer(path) {
  const offer = JSON.parse(readFileSync(path, "utf8"));
  if (!Array.isArray(offer?.queryTerms) || !offer.queryTerms.length) {
    throw Error("A sponsored offer needs query terms.");
  }
  const queryTerms = offer.queryTerms.map(term => {
    const alternatives = Array.isArray(term) ? term : [term];
    if (!alternatives.length || !alternatives.every(isQueryWord)) {
      throw Error("Use a word or a group of alternative words for each query term.");
    }
    return alternatives.map(word => word.toLowerCase());
  });
  const { excludeTerms = [] } = offer;
  if (!Array.isArray(excludeTerms) || !excludeTerms.every(isQueryWord)) {
    throw Error("Use an array of whole words for excludeTerms.");
  }
  return {
    queryTerms,
    result: searchResult({ ...offer, sponsored: true }),
    ...(excludeTerms.length ? { excludeTerms: excludeTerms.map(word => word.toLowerCase()) } : {}),
  };
}

export function matchesSponsoredOffer(offer, query) {
  if (!offer) return false;
  const terms = new Set(query.toLowerCase().match(/[\p{L}\p{N}]+/gu) ?? []);
  if (offer.excludeTerms?.some(term => terms.has(term))) return false;
  return offer.queryTerms.every(alternatives => alternatives.some(term => terms.has(term)));
}

function searchCapture({ query, capturedAt, list, proposedPosition }) {
  if (typeof query !== "string" || !query.trim() ||
      typeof capturedAt !== "string" || !Number.isFinite(Date.parse(capturedAt)) || !Array.isArray(list)) {
    throw Error("A search capture needs the query, capture time and ordered results.");
  }
  if (proposedPosition !== undefined &&
      (!Number.isInteger(proposedPosition) || proposedPosition < 1 || proposedPosition > list.length)) {
    throw Error("The proposed result must have a position in the result list.");
  }
  return { query: query.trim(), capturedAt: new Date(capturedAt).toISOString(), list: list.map(searchResult), proposedPosition };
}

function searchResult(result) {
  const { title, description = "", url: address, sponsored = false } = result ?? {};
  if (typeof title !== "string" || !title.trim() || typeof description !== "string" || typeof address !== "string") {
    throw Error("Each search result needs a title, URL and optional description.");
  }
  if (typeof sponsored !== "boolean") throw Error("Use a boolean to mark a sponsored result.");
  const url = new URL(address);
  if (!["http:", "https:"].includes(url.protocol) || url.username || url.password) {
    throw Error("Search results need public web URLs.");
  }
  const site = new URL(origin);
  if (url.hostname === site.hostname || url.hostname === "www." + site.hostname) {
    url.protocol = site.protocol;
    url.hostname = site.hostname;
    url.port = "";
  }
  return { title, description, url: url.href, ...(sponsored ? { sponsored } : {}) };
}

function visibleResults() {
  const entries = new Map();
  for (const heading of document.querySelectorAll("#search h3")) {
    const link = heading.closest("a[href]");
    const title = heading.innerText.trim();
    if (!link || !title || !link.href.startsWith("http") || entries.has(link.href)) continue;
    const result = heading.closest(".tF2Cxc, .MjjYud");
    const description = result?.querySelector(".VwiC3b, [data-sncf]")?.innerText.trim() ?? "";
    entries.set(link.href, { title, description, url: link.href });
  }
  return { list: [...entries.values()].slice(0, 10) };
}

async function captureWithBrowse(query, target, browser, runCmd = run) {
  let tab;
  try {
    const parameters = { url: target.href, browser, readOnly: true, allowedOrigins: [target.origin], timeout: 8000 };
    const opened = JSON.parse((await runCmd("browse", ["navigate", "--json", JSON.stringify(parameters)], { timeout: 12000 })).stdout);
    tab = opened.tab;
    const destination = new URL(opened.url);
    if (!tab || opened.challenge || destination.origin !== target.origin || destination.searchParams.get("q") !== query) {
      throw Error("The browser did not show the requested search.");
    }
    const args = ["eval", String(tab), `(${visibleResults})()`, "--timeout", "4000"];
    const { list } = JSON.parse((await runCmd("browse", args, { timeout: 6000 })).stdout);
    if (!list?.length) throw Error("No web results were visible.");
    return searchCapture({ query, list, capturedAt: new Date().toISOString() });
  } finally {
    if (tab) await runCmd("browse", ["tabs", "close", "--tab", String(tab)], { timeout: 4000 }).catch(() => {});
  }
}

async function captureWithPlaywright(query, target) {
  const { chromium } = await import("../../../web/app/node_modules/playwright/index.mjs");
  const executablePath = existsSync(chrome) ? chrome : undefined;
  const instance = await chromium.launch({ executablePath, headless: true });
  try {
    const page = await instance.newPage({ viewport: { width: 1366, height: 820 } });
    await page.goto(target.href, { waitUntil: "domcontentloaded", timeout: 10000 });
    const destination = new URL(page.url());
    const challenge = await page.evaluate(() => Boolean(
      document.querySelector('form[action*="sorry"], iframe[src*="recaptcha"], #captcha-form')
    ));
    if (challenge || destination.origin !== target.origin || destination.pathname.startsWith("/sorry") ||
        destination.searchParams.get("q") !== query) {
      throw Error("The browser did not show the requested search.");
    }
    const { list } = await page.evaluate(visibleResults);
    if (!list?.length) throw Error("No web results were visible.");
    return searchCapture({ query, list, capturedAt: new Date().toISOString() });
  } finally {
    await instance.close().catch(() => {});
  }
}

export async function captureSearch(query, browser, { runCmd = run, fallback = captureWithPlaywright } = {}) {
  const target = new URL("https://www.google.com/search");
  target.searchParams.set("q", query);
  if (!browser || browser === "playwright") return fallback(query, target);
  try {
    return await captureWithBrowse(query, target, browser, runCmd);
  } catch (error) {
    if (error?.code === "ENOENT") return fallback(query, target);
    throw error;
  }
}

// Synthetic alternatives are exits. There is no second product under evaluation.
const alternatives = [
  ["Inventory count sheet for Excel", "Track stock on hand by item, size, bin and reorder point. Includes a printable sheet for a physical count."],
  ["Sales order and quote templates", "Enter customer, item, price, tax and delivery date in a spreadsheet. Print or save a copy for the customer."],
  ["How to reconcile a bank statement", "Compare deposits and checks against a running balance. Download the free checkbook register and reconciliation worksheet."],
  ["Farm bookkeeping spreadsheet", "A simple offline cash book with expense categories and printable yearly reports for your tax preparer."],
  ["Simple job scheduling for small crews", "Use a shared calendar to reschedule service calls, assign technicians and keep customer addresses with each job."],
  ["A free bug tracker in a spreadsheet", "Group duplicate issues, collect customer reports, assign an owner and plan a software release with your team."],
  ["Free desktop model viewer", "Open STEP and STL parts on a Mac. Measure the distance between surfaces and compare two 3D models."],
  ["How to make a bill of materials in Excel", "List components, calculate what a build needs and see which parts are short before production starts."],
  ["Engineering change request template", "Document affected parts, drawing revisions and approvals for each change to an assembly."],
  ["How to handle an exchange without a receipt", "Follow a retail return from the counter to a store credit with a simple log for the next shift."],
  ["Small business software comparison", "Compare free tools, desktop downloads and paid plans for a small shop. Includes spreadsheet alternatives."],
].map(([title, description], i) => ({ title, description, url: "https://resources.example/" + i }));

export const escape = text => String(text).replaceAll("&", "&amp;").replaceAll("<", "&lt;")
  .replaceAll(">", "&gt;").replaceAll('"', "&quot;");

function metadata(site, slug) {
  const path = join(site, slug, "index.html");
  if (!existsSync(path) || slug === "try") return;
  const source = readFileSync(path, "utf8");
  const head = source.split("</head>")[0];
  if (/<meta[^>]+noindex/i.test(head)) return;
  const title = head.match(/<title>([^<]+)<\/title>/i)?.[1];
  const description = head.match(/<meta name="description" content="([^"]+)"/i)?.[1];
  if (!title || !description) return;
  const decode = s => s.replaceAll("&amp;", "&").replaceAll("&quot;", '"').replaceAll("&#x27;", "'");
  return { title: decode(title), description: decode(description), url: new URL(slug ? slug + "/" : "", origin).href };
}

function words(text) {
  return (text.toLowerCase().match(/[a-z0-9]+/g) ?? [])
    .filter(t => t.length > 2 && !/^(the|for|and|how|with|that|are|mac|free|app|software|can|from|without|shop|small|simple|tools?|online|program|download|desktop|local|business)$/.test(t))
    .map(t => t.replace(/(ing|ed|s)$/, ""));
}

export function results(site, query, entry) {
  const terms = new Set(words(query));
  const score = text => [...new Set(words(text))].filter(w => terms.has(w)).length;
  const ranked = pages => pages.filter(Boolean).map(p => ({ ...p, score: 2 * score(p.title) + score(p.description) }))
    .sort((a, b) => b.score - a.score);
  const pages = ["", ...readdirSync(site).sort()].map(slug => metadata(site, slug));
  const best = entry === "home" ? pages[0] : ranked(pages)[0];
  const [first, second] = ranked(alternatives);
  const list = [first, second.score ? second : alternatives.at(-1)].filter((r, i) => !i || r.url !== first.url);
  if (entry === "home" || best?.score) list.splice(1, 0, best);
  return list;
}

export function searchPage(query, list, page = 0) {
  return `<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${escape(query)} · Search</title>
<style>
*{box-sizing:border-box}body{font:16px/1.45 system-ui;margin:0;color:#31383e}
header{border-bottom:1px solid #e3e6e9;padding:26px 0}form,main{width:min(670px,90%);margin-left:clamp(5%,12vw,180px)}
form{display:flex;border:1px solid #ccd0d7;border-radius:26px;padding:12px 20px;box-shadow:0 2px 5px #17395712}
input{width:100%;font:inherit;border:none}button{background:none;border:0;color:#1853ac;font:inherit;cursor:pointer}
article{margin:34px 0}.sponsored{display:block;font-size:14px;margin-bottom:4px}small{display:block;color:#576369}a{display:block;font-size:21px;color:#194bb2;text-decoration:none;margin:4px 0}
a:hover{text-decoration:underline}@media(max-width:860px){form,main{margin:auto}}
</style><header><form><input name="q" type="search" value="${escape(query)}" aria-label="Search"><button>Search</button></form></header>
<main data-search-page="${page}">${list.map((r, i) => `<article>${r.sponsored ? '<strong class="sponsored">Sponsored</strong>' : ""}<small>${escape(new URL(r.url).hostname)}</small>
<a href="${escape(r.url)}" data-search-position="${i + 1}">${escape(r.title)}</a>${escape(r.description)}</article>`).join("") || "<p>No results on this page.</p>"}</main></html>`;
}
