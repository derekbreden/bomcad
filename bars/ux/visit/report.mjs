import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join, relative } from "node:path";
import { escape as html } from "./search.mjs";

export function readVisit(dir) {
  const visit = JSON.parse(readFileSync(join(dir, "visit.json")));
  for (const [i, frame] of visit.frames.entries()) {
    if (frame.file !== (i + 1) + ".png" || !existsSync(join(dir, frame.file)))
      throw Error("Missing or invalid screen " + (i + 1));
  }
  return visit;
}

export function sameQuestion(a, b) {
  return a.person === b.person && a.entry === b.entry && a.kind === "reader" && b.kind === "reader" &&
    ["today", "enough", "fallback", "query"].every(key => a.intent[key] === b.intent[key]);
}

export function finding(visit) {
  const { frames, report, kind, problems } = visit;
  if (kind === "script") return "Scripted check";
  if (!report) return "Incomplete visit";
  if (frames.at(-1).left) return "Chose another result";
  if (problems.length || report.outcome === "study limit") return "Study limitation";
  const surface = frames[report.evidence - 1].surface;
  if (report.outcome === "done") {
    if (surface === "Trial") return "Result in the sample";
    if (surface === "Preview") return visit.build.launch === "browser" ? "Result in the preview" : "Result after sign-in";
    return "Reported a result · " + surface;
  }
  if (report.outcome === "sample only") return "Sample only";
  if (report.outcome === "left" && surface === "Mac" && report.evidence === frames.find(f => f.surface === "Mac").id)
    return "Left at first launch";
  return (report.outcome === "left" ? "Left" : "Stuck") + " · " + surface;
}

const seconds = ms => ms == null ? "—" : (ms / 1000).toFixed(1) + " s";
const badge = (label, value) => `<div><dt>${label}</dt><dd>${html(value)}</dd></div>`;

function column(v, title, path) {
  const { frames, report: r, build } = v;
  const pathTo = f => html([path, f.file].filter(Boolean).join("/"));
  const first = frames.find(f => f.downloaded);
  const app = frames.find(f => f.surface === build.mode);
  const limited = app && build.mode === "Preview";
  const assisted = limited && build.launch !== "browser";
  const important = r?.evidence || r?.hesitation || frames.length;
  const label = f => f === first ? "Download" : f.surface;
  const points = frames.filter((f, i) => !i || f.surface !== frames[i - 1].surface || f === first);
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
  return `<article>
    <div class="caption">${html(title)} · ${assisted ? "Assisted preview" : app ? build.mode : "Browser"}</div>
    <h2>${html(finding(v))}</h2>
    <nav>${points.map(f => button(f, label(f))).join('<span>›</span>')}</nav>
    <section data-show="${important}">
      ${notes}
      <div class="pages"><button aria-label="Previous screen" data-by="-1">←</button>
      <input type="range" aria-label="Screen" min="1" max="${frames.length}" value="${important}">
      <button aria-label="Next screen" data-by="1">→</button></div>
      <div class="markers">${issue(r?.hesitation, "First doubt")}${issue(r?.useful, "First useful action")}${issue(r?.evidence, "Decision")}</div>
    </section>
    ${assisted ? '<aside>Assisted launch. The preview signed in automatically. This cannot establish whether someone can start on Mac.</aside>' : ""}
    ${limited && !assisted ? '<aside>Local ZIP opened in Chrome. The Mac installer, desktop shell and its connection to the server are untested.</aside>' : ""}
    ${app && !limited ? "<aside>Local Mac build. The computer mounted and copied the app. Public signing and Finder prompts are outside this visit.</aside>" : ""}
    ${v.problems.length ? '<aside>Computer issues · ' + html(v.problems.join(" · ")) + "</aside>" : ""}
    <dl>${badge("Ready", seconds(build.readyMs))}${badge("First reaction", seconds(v.feedbackMs))}
    ${badge("Verdict", seconds(v.reportMs))}${badge("Finished", seconds(v.totalMs))}</dl>
    ${r ? `<p class="decision"><b>${html(r.verdict)}</b> · ${html(r.result)}</p>
      <details><summary>Reader’s own words</summary>
      ${drawer("What drew me in", r.draw)}${drawer("What gave me pause", r.doubt)}
      ${drawer("What delighted me", r.delight)}${drawer("My rating", r.verdict)}
      ${drawer("After seeing the product list", v.missed)}</details>` : ""}
    <details><summary>Build and timing</summary>
      <p>Site ${seconds(build.siteMs)} · Interface ${seconds(build.webMs)} · Engine ${seconds(build.engineMs)}. These overlap.</p>
      <p>${frames.length} screens · ${frames.flatMap(f => f.actions).filter(a => a === "back").length} backtracks</p>
      ${build.browseMs ? `<p>Site with trial ready in ${seconds(build.browseMs)}.</p>` : ""}
      ${build.engineTarget == null ? "" : `<p>Existing compiler output · Engine ${build.engineTarget ? "yes" : "no"}${build.mode === "Mac" ? ", Mac " + (build.shellTarget ? "yes" : "no") : ""}.</p>`}
      <p>Checkout ${html(build.commit.slice(0, 8))}. Local edits are included.</p>
      <p>Site ${html(build.site.slice(0, 12))} · App ${html(build.app.slice(0, 12))} · Engine ${html(build.engine.slice(0, 12))}</p>
    </details>
  </article>`;
}

export function report(output, sources) {
  const visits = sources.map(({ dir }) => readVisit(dir));
  const base = visits[0];
  if (!visits.slice(1).every(v => sameQuestion(base, v))) throw Error("Compare visits to the same question and entry condition.");
  const intent = base.intent;
  const title = base.kind === "script" ? "Check the route" : base.person + "’s search";
  const intro = base.kind === "script" ? "Scripted actions. No reader verdict." : intent.today;
  const content = `<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1"><title>${html(title)} · Bomcad</title>
<style>${readFileSync(join(import.meta.dirname, "report.css"))}</style>
<main style="--count:${sources.length}"><header>
  <div class="caption">Bomcad &nbsp; / &nbsp; First visits &nbsp; / &nbsp; ${visits.length === 1 ? "One visit" : "Same need, fresh readers"}</div>
  <h1>${html(title)}</h1><p class="story">${html(intro)}</p>
  <div class="intent"><div><b>Search</b>${html(intent.query)}</div>
  ${intent.enough ? `<div><b>Enough for today</b>${html(intent.enough)}</div><div><b>Fallback</b>${html(intent.fallback)}</div>` : ""}</div>
</header><div class="columns">
${visits.map((v, i) => column(v, sources[i].label || "Visit " + (i + 1),
  relative(output, sources[i].dir).split("/").map(encodeURIComponent).join("/"))).join("")}
</div>
<footer>Controlled search · ${base.entry === "home" ? "Home page" : "Closest matching page"} with local title and description. Other results are invented alternatives. This does not measure search ranking. Times start with the build request and include model time. Select any screen to see it full size.</footer></main>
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
