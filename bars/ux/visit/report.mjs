import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { basename, join, relative } from "node:path";
import { escape as html, hasProposedAd } from "./search.mjs";
import { decisionFrame, handoff, keepFirst, lost, outsidePaidPlacement, sameQuestion, stopAt } from "./handoff.mjs";

export function readVisit(dir) {
  const { sponsoredOffer, ...visit } = JSON.parse(readFileSync(join(dir, "visit.json")));
  visit.sponsoredOffers ??= sponsoredOffer ? [sponsoredOffer] : [];
  visit.brought ??= { files: [] };
  visit.saved ??= [];
  for (const [i, frame] of visit.frames.entries()) {
    if (frame.file !== (i + 1) + ".png" || !existsSync(join(dir, frame.file)))
      throw Error("Missing or invalid screen " + (i + 1));
  }
  return visit;
}

export function finding(visit) {
  const { frames, report, kind, problems } = visit;
  if (kind === "script") return "Scripted check";
  if (outsidePaidPlacement(visit)) return "Query outside the tested placement";
  if (frames.at(-1)?.left) return "Chose another result";
  if (!report) return "Incomplete visit";
  if (decisionFrame(visit)?.installer) return "Installer selected";
  if (report.outcome === "study limit" || decisionFrame(visit)?.documentLimit || (problems.length && !lost(visit))) return "Study limitation";
  const surface = frames[report.evidence - 1].surface;
  if (report.outcome === "done") {
    if (surface === "Trial") return "Result in the sample";
    if (surface === "Document") return "Result in the downloaded document";
    if (surface === "Preview") return visit.build.launch === "browser" ? "Result in the preview" : "Result after sign-in";
    return "Reported a result · " + surface;
  }
  if (report.outcome === "sample only") return "Sample only";
  const where = { Search: "at the search results", Site: "on the site", Trial: "in the sample",
    Download: "at the download", "First launch": "at first launch", App: "in the app" };
  return (report.outcome === "left" ? "Left " : "Stuck ") + where[stopAt(visit)];
}

const seconds = ms => ms == null ? "—" : (ms / 1000).toFixed(1) + " s";
const badge = (label, value) => `<div><dt>${label}</dt><dd>${html(value)}</dd></div>`;

function column(v, title, path, priority) {
  const { frames, report: r, build } = v;
  const offerTerms = v.sponsoredOffers.map(({ result, queryTerms, excludeTerms }) => {
    const terms = queryTerms.map(group => group.join(" or ")).join(" · ");
    const excluded = excludeTerms?.length ? `<br>Excluded terms · ${html(excludeTerms.join(" · "))}` : "";
    return `<aside><strong>${html(result.title)}</strong><br>Required terms · ${html(terms)}${excluded}</aside>`;
  });
  const searches = [...new Map(v.searches?.map(s => [s.query, s])).values()];
  const searchLabels = searches.some(s => s.capturedAt || s.unavailable) ? searches.map(search => {
    const { query, proposedPosition, capturedAt, unavailable } = search;
    const label = hasProposedAd(search) ? `Sponsored replay · Proposed result at position ${proposedPosition}`
      : proposedPosition ? `Search replay · Proposed result at position ${proposedPosition}`
      : capturedAt ? "Captured search" : unavailable ? "Search results unavailable" : "Study results";
    const parts = [label];
    if (searches.length > 1 || query !== v.intent?.query) parts.push(query);
    if (capturedAt) parts.push(capturedAt.replace("T", " ").slice(0, 16) + " UTC");
    return `<aside>${html(parts.join(" · "))}</aside>`;
  }) : [];
  const choices = (v.searchChoices ?? []).map(({ search, position }) => {
    const shown = v.searches?.[search - 1];
    const choice = shown?.list?.[position - 1];
    if (!choice) return "";
    const label = position === shown.proposedPosition && choice.sponsored ? "Selected proposed sponsored result" : "Selected result";
    return `<aside>${label} ${position} · ${html(choice.title)}</aside>`;
  });
  const pathTo = f => html([path, f.file].filter(Boolean).join("/"));
  const link = v.brought.link && new URL(v.brought.link);
  const listed = (label, files, where) => files.length ? `${label} · ${files.map(file => {
    const href = html([path, ...file.path.split("/").map(encodeURIComponent)].filter(Boolean).join("/"));
    return `<a href="${href}">${html(file.name)}</a>${where ? " in " + html(file.place) : ""}`;
  }).join(" · ")}` : "";
  const held = [listed("Brought", v.brought.files, true), link && "Link · " + html(link.hostname + link.pathname),
    listed("Saved", v.saved, false)].filter(Boolean);
  const first = frames.find(f => f.downloaded);
  const app = frames.find(f => f.surface === build.mode);
  const assisted = app && build.mode === "Preview" && build.launch !== "browser";
  const surface = assisted ? "Assisted preview" : app ? build.mode
    : build.mode === "Browser" ? "Phone-sized Chrome" : "Browser";
  const decision = decisionFrame(v)?.id;
  const important = decision || frames.length;
  const { conditional } = priority;
  const result = lost(v) ? "stopped" : conditional ? "conditional" : "";
  const isDownload = f => f === first || f.installer;
  const label = f => f.filePicker ? "Study Files" : isDownload(f) ? "Download" : f.surface;
  const points = frames.filter((f, i) => !i || f.surface !== frames[i - 1].surface || f.filePicker !== frames[i - 1].filePicker || isDownload(f));
  const button = (f, text) => `<button data-frame="${f.id}">${html(text)}</button>`;
  const issue = (id, name) => id ? button(frames[id - 1], name + " · " + id) : "";
  const drawer = (heading, body) => body ? `<p><b>${heading}</b> ${html(body)}</p>` : "";
  function reaction(f) {
    if (f.note) return f.note;
    if (f.id === r?.evidence) return r.outcome === "left" && r.doubt ? r.doubt : r.result;
    return "";
  }
  const notes = frames.map(f => `
    <figure data-id="${f.id}" ${f.id === important ? "" : "hidden"}>
      <a href="${pathTo(f)}" target="_blank" rel="noopener"><img loading="${f.id === important ? "eager" : "lazy"}" src="${pathTo(f)}"
        alt="${html(f.surface)} · screen ${f.id}" /></a>
      <figcaption><small>${f.id} / ${frames.length} &nbsp; ${label(f)} &nbsp; ${html(f.notice)}</small>
        ${html(reaction(f))}</figcaption>
    </figure>`).join("");
  return `<article class="${result}">
    <div>
      <div class="caption">${html(title)} · ${surface}</div>
      <h2>${html(finding(v))}</h2>
      ${offerTerms.join("")}
      ${searchLabels.join("")}
      ${choices.join("")}
      ${held.length ? `<aside>${held.join("<br>")}</aside>` : ""}
      ${conditional ? `<aside><strong>Conditional</strong> · ${html(priority.gaps.join(" "))}</aside>` : ""}
    </div>
    <nav>${points.map(f => button(f, label(f))).join('<span>›</span>')}</nav>
    <div><section data-show="${important}">
      ${notes}
      <div class="pages"><button aria-label="Previous screen" data-by="-1">←</button>
      <input type="range" aria-label="Screen" min="1" max="${frames.length}" value="${important}">
      <button aria-label="Next screen" data-by="1">→</button></div>
      <div class="markers">${issue(r?.hesitation, "First doubt")}${issue(r?.useful, "First useful action")}${issue(decision, "Decision")}</div>
    </section>
    ${v.problems.length ? '<aside>Computer issues · ' + html(v.problems.join(" · ")) + "</aside>" : ""}
    <dl>${badge("Ready", seconds(build.readyMs))}${badge("First reaction", seconds(v.feedbackMs))}
    ${badge("Verdict", seconds(v.reportMs))}${badge("Finished", seconds(v.totalMs))}</dl>
    ${r ? `<p class="decision">${html(r.result)}</p>
      <details><summary>Reader’s own words</summary>
      ${drawer("What drew me in", r.draw)}${drawer("What gave me pause", r.doubt)}
      ${drawer("What delighted me", r.delight)}${drawer("My rating", r.verdict)}
      ${drawer("After seeing the product list", v.missed)}</details>` : ""}
    <details><summary>Build and timing</summary>
      ${build.pinned ? `<p>Copied the staged site in ${seconds(build.readyMs)}.</p>` :
      `<p>Site ${seconds(build.siteMs)} · Interface ${seconds(build.webMs)}${build.engine ? " · Engine " + seconds(build.engineMs) : ""}. These overlap.</p>`}
      <p>${frames.length} screens · ${frames.flatMap(f => f.actions).filter(a => a === "back").length} backtracks</p>
      ${!build.pinned && build.browseMs ? `<p>Site with trial ready in ${seconds(build.browseMs)}.</p>` : ""}
      ${build.engineTarget == null ? "" : `<p>Existing compiler output · Engine ${build.engineTarget ? "yes" : "no"}${build.mode === "Mac" ? ", Mac " + (build.shellTarget ? "yes" : "no") : ""}.</p>`}
      ${build.commit ? `<p>Checkout ${html(build.commit.slice(0, 8))}. Local edits are included.</p>` : ""}
      <p>Site ${html(build.site.slice(0, 12))} · App ${html(build.app.slice(0, 12))}${build.engine ? " · Engine " + html(build.engine.slice(0, 12)) : ""}</p>
    </details></div>
  </article>`;
}

export function report(output, sources) {
  const visits = sources.map(({ dir }) => readVisit(dir));
  const base = visits[0];
  if (!visits.slice(1).every(v => sameQuestion(base, v))) throw Error("Compare visits to the same question and entry condition.");
  const labels = sources.map((s, i) => s.label || "Visit " + (i + 1));
  let first;
  const priorities = visits.map((v, i) => {
    const priority = handoff(v, sources[i].dir, first);
    first = priority.first;
    return priority;
  });
  const { next } = priorities.at(-1);
  const source = first && labels[sources.findIndex(s => basename(s.dir) === first.visit)];
  const action = first && (first.decision === "Stuck" ? "got stuck" : first.decision.toLowerCase());
  const focus = first ? `<div class="focus">
    <strong>${html(next)}</strong> &nbsp; ${html(base.person)} ${html(action)} on screen ${html(first.screen)}${source && visits.length === 1 ? "" : " · " + html(source || first.visit)}
    <p>${html(first.reason)}</p><small>${keepFirst}</small></div>` : "";
  const intent = base.intent;
  const title = base.kind === "script" ? "Check the route" : base.person + (base.continues ? "’s return" : "’s search");
  const intro = base.kind === "script" ? "Scripted actions. No reader verdict." : intent.today;
  const content = `<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1"><title>${html(title)} · Bomcad</title>
<style>${readFileSync(join(import.meta.dirname, "report.css"))}</style>
<main style="--count:${sources.length}"><header>
  <div class="caption">Bomcad &nbsp; / &nbsp; ${base.continues ? "Returns" : "First visits"} &nbsp; / &nbsp; ${visits.length === 1 ? "One visit" : "Same need, separate readers"}</div>
  <h1>${html(title)}</h1>${focus}<p class="story">${html(intro)}</p>
  <div class="intent"><div><b>Search</b>${html(intent.query)}</div>
  ${intent.enough ? `<div><b>Enough for today</b>${html(intent.enough)}</div><div><b>Fallback</b>${html(intent.fallback)}</div>` : ""}</div>
</header><div class="columns">
${visits.map((v, i) => column(v, labels[i],
  relative(output, sources[i].dir).split("/").map(encodeURIComponent).join("/"), priorities[i])).join("")}
</div>
<footer>${visits.some(v => v.searches?.some(s => s.capturedAt))
  ? "Replays keep the captured results in order. A proposed result appears at its study position. Bomcad links open the prepared site. "
  : ""}Controlled searches use the ${base.entry === "home" ? "home page" : "closest matching page"} with its local title and description alongside study alternatives. Times start with the build request and include model time. Select any screen to see it full size.</footer></main>
<script>
for(const article of document.querySelectorAll("article")){
 const section=article.querySelector("section"), range=section.querySelector("input");
 function show(id) {
   range.value=id;
   for(const f of section.querySelectorAll("figure"))f.hidden=f.dataset.id!==range.value;
   for(const b of article.querySelectorAll("button[data-frame]"))b.setAttribute("aria-pressed",b.dataset.frame===range.value);
   for(const b of section.querySelectorAll("[data-by]"))b.disabled=+range.value + +b.dataset.by<1 || +range.value + +b.dataset.by>+range.max;
 }
 range.oninput=()=>show(range.value);
 article.onclick=e=>{const b=e.target.closest("button");if(b)show(b.dataset.frame||(+range.value + +b.dataset.by));};
 show(section.dataset.show);
}
</script></html>`;
  const file = join(output, "index.html");
  writeFileSync(file, content);
  return file;
}
