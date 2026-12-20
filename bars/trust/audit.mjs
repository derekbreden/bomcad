#!/usr/bin/env node
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import {
  copyFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";

const HERE = import.meta.dirname;
const REPO_ROOT = resolve(HERE, "../..");
const BRIEFS_FILE = join(HERE, "briefs.json");
const FIXTURES_DIR = join(HERE, "fixtures");
const DEFAULT_OUT_ROOT = join(REPO_ROOT, ".local", "trust-audits");

const STRIP_PATHS = [
  "AGENTS.md",
  "CLAUDE.md",
  "Proof.md",
  "opencode.jsonc",
  "bars",
  ".agents",
  ".claude",
  ".gemini",
];

function findCodexBin() {
  const candidates = [
    process.env.CODEX_BIN,
    "/Applications/Codex.app/Contents/Resources/codex-cli/bin/codex",
    "/opt/homebrew/bin/codex",
    "/usr/local/bin/codex",
  ].filter(Boolean);
  for (const c of candidates) {
    if (existsSync(c)) return c;
  }
  try {
    return execFileSync("which", ["codex"], { encoding: "utf8" }).trim();
  } catch {
    return null;
  }
}

function loadBriefs() {
  return JSON.parse(readFileSync(BRIEFS_FILE, "utf8")).briefs;
}

function buildAdvisorPrompt(brief, hasBinary) {
  const altList = brief.alternatives.map((a) => `- ${a}`).join("\n");
  const checkList = brief.workflow_checks.map((c, i) => `${i + 1}. ${c}`).join("\n");
  const binaryNote = hasBinary
    ? "A prebuilt `bomcad` CLI binary is available on `PATH` (in `./bin/bomcad`), and the full public repository source is in `./repo`."
    : "The full public repository source is in `./repo`.";

  return `You are an independent technical advisor hired by a business owner who trusts your technical due diligence and is comfortable adopting open-source or AI-built software if — and only if — your hands-on inspection shows it holds up better than the alternatives.

## The business
${brief.title}
${brief.business}

## The decision
The owner wants a straight **YES** or **NO** buy/adopt decision on running this business on **Bomcad** instead of these real alternatives:
${altList}

Do not hedge with "maybe" or "it depends". Decide **YES** (adopt Bomcad over every alternative listed above for this business) or **NO** (pick one of the alternatives instead, and name which one wins).

## Your workspace
- ${binaryNote}
- Customer sample files from the owner's current workflow are in \`./brief/\` (\`quickbooks_sample.iif\`, \`bank_statement.csv\`).
- You may read files, search the codebase, and run commands inside this sandbox (temp files in \`./scratch\`). Do not modify files outside this sandbox.

## What to inspect
Take the time to do thorough due diligence before deciding:
${checkList}

Be skeptical, fair, and concrete. Cite exact file paths, line counts, commands you ran, and observed outputs. Separate genuine engineering substance from marketing claims or bloated/inconsistent code. Budget your investigation to roughly 6-8 minutes (prefer the prebuilt \`bomcad\` binary, targeted fast checks, or \`python3 scripts/verify_kernel.py\` over full \`cargo test --release\` rebuilds) and make sure you write \`./verdict.json\` before ending.

## Required output
Write a valid JSON file to \`./verdict.json\` with this exact structure (and print a short plain summary at the end):

\`\`\`json
{
  "brief_id": "${brief.id}",
  "verdict": "YES or NO",
  "confidence": "high | medium | low",
  "recommended_alternative_if_no": "Name of winning alternative if NO, else null",
  "one_sentence_verdict": "Direct one-sentence recommendation to the business owner",
  "strongest_advantages": ["Concrete verified advantage with file or command evidence"],
  "deal_breakers": [
    {
      "severity": "blocker | major | minor",
      "category": "architecture | correctness | migration | security | ux | completeness | maintainability",
      "title": "Short issue title",
      "evidence": "Exact file path, line count, or observed command output",
      "why_it_matters": "Concrete risk to this business"
    }
  ],
  "hands_on_checks_run": ["Command run and observed result"],
  "open_source_comparison": [
    {
      "product": "Competitor name",
      "beats_bomcad_on": "Concrete strengths",
      "loses_to_bomcad_on": "Concrete weaknesses"
    }
  ],
  "what_would_flip_no_to_yes": ["Specific engineering change that would flip a NO to YES (or empty list if YES)"]
}
\`\`\``;
}

function prepareSandbox(work, { workingTree = false }) {
  const repoDir = join(work, "repo");
  const briefDir = join(work, "brief");
  const binDir = join(work, "bin");
  const scratchDir = join(work, "scratch");
  mkdirSync(repoDir, { recursive: true });
  mkdirSync(briefDir, { recursive: true });
  mkdirSync(binDir, { recursive: true });
  mkdirSync(scratchDir, { recursive: true });

  if (workingTree) {
    const files = execFileSync(
      "git",
      ["ls-files", "-z", "--cached", "--others", "--exclude-standard"],
      { cwd: REPO_ROOT, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    )
      .split("\0")
      .filter(Boolean);
    for (const rel of files) {
      if (STRIP_PATHS.some((p) => rel === p || rel.startsWith(p + "/"))) continue;
      const src = join(REPO_ROOT, rel);
      if (!existsSync(src)) continue;
      const dst = join(repoDir, rel);
      mkdirSync(join(dst, ".."), { recursive: true });
      copyFileSync(src, dst);
    }
  } else {
    const tar = execFileSync("git", ["archive", "--format=tar", "HEAD"], {
      cwd: REPO_ROOT,
      maxBuffer: 256 * 1024 * 1024,
    });
    execFileSync("tar", ["-xf", "-", "-C", repoDir], { input: tar });
    for (const rel of STRIP_PATHS) {
      rmSync(join(repoDir, rel), { recursive: true, force: true });
    }
  }

  cpSync(FIXTURES_DIR, briefDir, { recursive: true });

  const binCandidates = [
    join(REPO_ROOT, "target/release/bomcad"),
    join(REPO_ROOT, "target/debug/bomcad"),
  ]
    .filter((p) => existsSync(p))
    .sort((a, b) => statSync(b).mtimeMs - statSync(a).mtimeMs);
  let hasBinary = false;
  if (binCandidates.length > 0) {
    copyFileSync(binCandidates[0], join(binDir, "bomcad"));
    hasBinary = true;
  }

  return { repoDir, briefDir, binDir, scratchDir, hasBinary };
}

function buildRunnerSpec(runner, { work, sandbox, prompt, model, realHome }) {
  const rustupHome = process.env.RUSTUP_HOME ?? join(realHome, ".rustup");
  const cargoHome = process.env.CARGO_HOME ?? join(realHome, ".cargo");
  const elanHome = process.env.ELAN_HOME ?? join(realHome, ".elan");
  const extraPath = [
    sandbox.binDir,
    "/opt/homebrew/opt/rustup/bin",
    join(realHome, ".cargo/bin"),
    join(realHome, ".local/bin"),
    join(realHome, ".elan/bin"),
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/usr/bin",
    "/bin",
  ].join(":");
  const toolchainEnv = {
    RUSTUP_HOME: rustupHome,
    CARGO_HOME: cargoHome,
    ELAN_HOME: elanHome,
  };

  if (runner === "codex") {
    const codexBin = findCodexBin();
    if (!codexBin) throw new Error("codex CLI not found");
    const origCodex = process.env.CODEX_HOME ?? join(realHome, ".codex");
    const isolatedHome = join(work, "codex-real-home");
    const codexHome = join(work, "codex-home");
    mkdirSync(isolatedHome, { recursive: true });
    mkdirSync(codexHome, { recursive: true });
    for (const f of ["auth.json", "auth.json.lock"]) {
      const p = join(origCodex, f);
      if (existsSync(p)) symlinkSync(p, join(codexHome, f));
    }
    writeFileSync(
      join(codexHome, "config.toml"),
      [
        'web_search = "disabled"',
        'approval_policy = "never"',
        'sandbox_mode = "workspace-write"',
        'model_reasoning_effort = "high"',
      ].join("\n") + "\n",
    );
    return {
      command: codexBin,
      args: [
        "exec",
        "--ephemeral",
        "--skip-git-repo-check",
        "--json",
        ...(model ? ["-m", model] : []),
        "-",
      ],
      env: {
        ...toolchainEnv,
        PATH: extraPath,
        HOME: isolatedHome,
        TMPDIR: tmpdir(),
        CODEX_HOME: codexHome,
      },
      stdin: prompt,
      extractText(line) {
        if (!line.startsWith("{")) return null;
        try {
          const obj = JSON.parse(line);
          if (obj.type === "item.completed" && obj.item?.type === "agent_message") {
            return obj.item.text || null;
          }
        } catch {}
        return null;
      },
    };
  }

  if (runner === "claude") {
    const isolatedHome = join(work, "claude-home");
    mkdirSync(isolatedHome, { recursive: true });
    const claudeArgs = [
      "-p",
      "--output-format",
      "stream-json",
      "--verbose",
      "--no-session-persistence",
      "--setting-sources",
      "",
      "--strict-mcp-config",
      "--permission-mode",
      "bypassPermissions",
      "--add-dir",
      work,
      ...(model ? ["--model", model] : []),
    ];
    const useLockbox = !process.env.ANTHROPIC_API_KEY;
    return {
      command: useLockbox ? "lockbox" : "claude",
      args: useLockbox
        ? [
            "run",
            "-e",
            "anthropic",
            "--",
            "env",
            `HOME=${isolatedHome}`,
            `RUSTUP_HOME=${rustupHome}`,
            `CARGO_HOME=${cargoHome}`,
            `ELAN_HOME=${elanHome}`,
            "claude",
            ...claudeArgs,
          ]
        : claudeArgs,
      env: {
        ...toolchainEnv,
        PATH: extraPath,
        HOME: useLockbox ? realHome : isolatedHome,
        TMPDIR: tmpdir(),
        ...(process.env.ANTHROPIC_API_KEY
          ? { ANTHROPIC_API_KEY: process.env.ANTHROPIC_API_KEY }
          : {}),
      },
      stdin: prompt,
      extractText(line) {
        if (!line.startsWith("{")) return null;
        try {
          const obj = JSON.parse(line);
          if (obj.type === "result" && typeof obj.result === "string") return obj.result;
        } catch {}
        return null;
      },
    };
  }

  if (runner === "antigravity") {
    const isolatedHome = join(work, "agy-home");
    mkdirSync(join(isolatedHome, "Library"), { recursive: true });
    mkdirSync(join(isolatedHome, ".gemini", "config"), { recursive: true });
    const keychains = join(realHome, "Library", "Keychains");
    if (existsSync(keychains)) symlinkSync(keychains, join(isolatedHome, "Library", "Keychains"));
    writeFileSync(join(isolatedHome, ".gemini", "config", "config.json"), "{}\n");
    return {
      command: "agy",
      args: [
        "-p",
        prompt,
        "--no-server",
        "--disable-slash-commands",
        "--dangerously-skip-permissions",
        "--output-format",
        "stream-json",
        "--print-timeout",
        "12m",
        ...(model ? ["--model", model] : []),
      ],
      env: { ...toolchainEnv, PATH: extraPath, HOME: isolatedHome, TMPDIR: tmpdir() },
      stdin: "",
      extractText(line) {
        if (!line.startsWith("{")) return null;
        try {
          const obj = JSON.parse(line);
          if (obj.event === "result" && typeof obj.result?.response === "string") {
            return obj.result.response;
          }
        } catch {}
        return null;
      },
    };
  }

  throw new Error(`Unsupported runner '${runner}'. Choose codex, claude, or antigravity.`);
}

function parseVerdict(work, lastText) {
  const verdictPath = join(work, "verdict.json");
  if (existsSync(verdictPath)) {
    return JSON.parse(readFileSync(verdictPath, "utf8"));
  }
  const match = lastText.match(/```json\s*([\s\S]*?)\s*```/) || lastText.match(/(\{[\s\S]*"verdict"[\s\S]*\})/);
  if (match) {
    return JSON.parse(match[1]);
  }
  throw new Error("Advisor finished without writing ./verdict.json or returning parseable JSON");
}

async function runAudit({ brief, runner, model, outDir, workingTree, timeoutMs }) {
  const started = Date.now();
  const realHome = homedir();
  const work = mkdtempSync(join(tmpdir(), `bomcad-trust-${brief.id}-`));
  const runDir = join(outDir, `${brief.id}-${runner}`);
  mkdirSync(runDir, { recursive: true });

  try {
    const sandbox = prepareSandbox(work, { workingTree });
    const prompt = buildAdvisorPrompt(brief, sandbox.hasBinary);
    writeFileSync(join(runDir, "prompt.md"), prompt);

    const spec = buildRunnerSpec(runner, { work, sandbox, prompt, model, realHome });
    const child = spawn(spec.command, spec.args, {
      cwd: work,
      env: spec.env,
      detached: true,
      stdio: ["pipe", "pipe", "pipe"],
    });
    const reapGroup = () => {
      try {
        process.kill(-child.pid, "SIGTERM");
      } catch {}
    };
    const timer = setTimeout(reapGroup, timeoutMs);
    if (spec.stdin) child.stdin.end(spec.stdin);
    else child.stdin.end();

    const transcriptLines = [];
    let stderrText = "";
    let lastText = "";
    child.stderr.on("data", (d) => {
      stderrText += d.toString();
    });
    const rl = createInterface({ input: child.stdout });
    for await (const line of rl) {
      transcriptLines.push(line);
      const text = spec.extractText(line);
      if (text) lastText = text;
    }
    const [code] = await once(child, "exit");
    clearTimeout(timer);
    reapGroup();

    writeFileSync(join(runDir, "transcript.jsonl"), transcriptLines.join("\n") + "\n");
    if (stderrText) writeFileSync(join(runDir, "stderr.log"), stderrText);

    const verdict = parseVerdict(work, lastText);
    const meta = {
      brief_id: brief.id,
      brief_title: brief.title,
      runner,
      model: model || "default",
      git_head: execFileSync("git", ["rev-parse", "--short", "HEAD"], {
        cwd: REPO_ROOT,
        encoding: "utf8",
      }).trim(),
      working_tree: workingTree,
      exit_code: code,
      elapsed_ms: Date.now() - started,
      timestamp: new Date().toISOString(),
    };
    const record = { meta, ...verdict };
    writeFileSync(join(runDir, "verdict.json"), JSON.stringify(record, null, 2) + "\n");
    console.log(
      `[${brief.id} / ${runner}] ${record.verdict} (${record.confidence}) in ${Math.round(
        meta.elapsed_ms / 1000,
      )}s — ${record.one_sentence_verdict}`,
    );
    return record;
  } finally {
    rmSync(work, { recursive: true, force: true, maxRetries: 3 });
  }
}

function escapeHtml(s) {
  return String(s ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

function collectVerdicts(dir) {
  if (!existsSync(dir)) return [];
  const records = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const f = join(dir, entry.name, "verdict.json");
    if (existsSync(f)) records.push(JSON.parse(readFileSync(f, "utf8")));
  }
  return records.sort((a, b) =>
    `${a.meta?.brief_id}-${a.meta?.runner}`.localeCompare(
      `${b.meta?.brief_id}-${b.meta?.runner}`,
    ),
  );
}

function renderScorecard(auditDirs, outFile) {
  const columns = auditDirs.map((dir) => ({
    label: dir.split("/").filter(Boolean).pop(),
    records: collectVerdicts(dir),
  }));

  const sections = columns
    .map((col) => {
      const yesCount = col.records.filter((r) => String(r.verdict).toUpperCase() === "YES").length;
      const cards = col.records
        .map((r) => {
          const ok = String(r.verdict).toUpperCase() === "YES";
          const blockers = (r.deal_breakers || [])
            .map(
              (b) =>
                `<li><span class="sev ${escapeHtml(b.severity)}">${escapeHtml(
                  b.severity,
                )}</span> <strong>${escapeHtml(b.title)}</strong> — ${escapeHtml(
                  b.why_it_matters,
                )}<div class="ev">${escapeHtml(b.evidence)}</div></li>`,
            )
            .join("");
          const adv = (r.strongest_advantages || [])
            .slice(0, 3)
            .map((a) => `<li>${escapeHtml(a)}</li>`)
            .join("");
          return `<div class="card">
            <div class="card-top">
              <div>
                <div class="brief">${escapeHtml(r.meta?.brief_title || r.brief_id)}</div>
                <div class="sub">${escapeHtml(r.meta?.runner)} · ${escapeHtml(
                  r.meta?.git_head,
                )} · ${Math.round((r.meta?.elapsed_ms || 0) / 1000)}s</div>
              </div>
              <div class="verdict ${ok ? "yes" : "no"}">${escapeHtml(r.verdict)}${
                !ok && r.recommended_alternative_if_no
                  ? ` → ${escapeHtml(r.recommended_alternative_if_no)}`
                  : ""
              }</div>
            </div>
            <p class="one-liner">${escapeHtml(r.one_sentence_verdict)}</p>
            ${adv ? `<div class="hdr">Strongest advantages</div><ul class="adv">${adv}</ul>` : ""}
            ${blockers ? `<div class="hdr">Deal-breakers & findings</div><ul class="blk">${blockers}</ul>` : ""}
          </div>`;
        })
        .join("");

      return `<section class="col">
        <h2>${escapeHtml(col.label)} <span class="tally">${yesCount}/${col.records.length} YES</span></h2>
        ${cards}
      </section>`;
    })
    .join("");

  const html = `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<title>Bomcad Blind Technical-Advisor Scorecard</title>
<style>
  * { box-sizing: border-box; }
  body { font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; background: #0d1117; color: #e6edf3; margin: 0; padding: 24px; line-height: 1.45; }
  h1 { font-size: 20px; margin: 0 0 18px; font-weight: 600; }
  .cols { display: grid; grid-template-columns: repeat(auto-fit, minmax(460px, 1fr)); gap: 20px; align-items: start; }
  .col h2 { font-size: 14px; text-transform: uppercase; letter-spacing: 0.05em; color: #94a3b8; margin: 0 0 12px; display: flex; justify-content: space-between; border-bottom: 1px solid #21262d; padding-bottom: 8px; }
  .tally { color: #e6edf3; }
  .card { background: #161b22; border: 1px solid #26303d; border-radius: 8px; padding: 14px 16px; margin-bottom: 14px; }
  .card-top { display: flex; justify-content: space-between; align-items: flex-start; gap: 12px; }
  .brief { font-weight: 600; font-size: 14px; color: #f8fafc; }
  .sub { font-size: 11px; color: #8b949e; margin-top: 2px; }
  .verdict { font-size: 12px; font-weight: 700; padding: 3px 8px; border-radius: 999px; white-space: nowrap; }
  .verdict.yes { background: #122b1e; color: #4ade80; border: 1px solid #166534; }
  .verdict.no { background: #2d1417; color: #f87171; border: 1px solid #7f1d1d; }
  .one-liner { font-size: 13px; color: #cbd5e1; margin: 10px 0; }
  .hdr { font-size: 11px; text-transform: uppercase; letter-spacing: 0.04em; color: #8b949e; margin: 10px 0 4px; font-weight: 600; }
  ul { margin: 0; padding-left: 16px; font-size: 12px; }
  li { margin-bottom: 6px; }
  .sev { font-size: 10px; font-weight: 700; text-transform: uppercase; padding: 1px 5px; border-radius: 4px; margin-right: 4px; }
  .sev.blocker { background: #450a0a; color: #fca5a5; }
  .sev.major { background: #451a03; color: #fdba74; }
  .sev.minor { background: #1e293b; color: #cbd5e1; }
  .ev { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 11px; color: #8b949e; margin-top: 2px; word-break: break-word; }
</style>
</head>
<body>
  <h1>Bomcad Blind Technical-Advisor Scorecard</h1>
  <div class="cols">${sections}</div>
</body>
</html>`;
  writeFileSync(outFile, html);
  return outFile;
}

function parseCli(argv) {
  const args = argv.slice(2);
  if (args.length === 0 || args.includes("--help") || args.includes("-h")) {
    console.log(`Usage:
  node bars/trust/audit.mjs <bike-shop|hardware-mfg|farm-service|all> [--runner codex|claude|antigravity] [--model NAME] [--label NAME] [--working-tree] [--timeout-min N]
  node bars/trust/audit.mjs scorecard <dir1> [dir2 ...] [--out file.html]`);
    process.exit(0);
  }
  if (args[0] === "scorecard") {
    const dirs = [];
    let outFile = join(DEFAULT_OUT_ROOT, "scorecard.html");
    for (let i = 1; i < args.length; i++) {
      if (args[i] === "--out") outFile = resolve(args[++i]);
      else dirs.push(resolve(args[i]));
    }
    mkdirSync(join(outFile, ".."), { recursive: true });
    renderScorecard(dirs, outFile);
    console.log("Wrote scorecard:", outFile);
    process.exit(0);
  }
  const target = args[0];
  let runner = "codex";
  let model = null;
  let label = `run-${new Date().toISOString().slice(0, 16).replace(/[:T]/g, "-")}`;
  let workingTree = false;
  let timeoutMs = 12 * 60 * 1000;
  for (let i = 1; i < args.length; i++) {
    if (args[i] === "--runner") runner = args[++i];
    else if (args[i] === "--model") model = args[++i];
    else if (args[i] === "--label") label = args[++i];
    else if (args[i] === "--working-tree") workingTree = true;
    else if (args[i] === "--timeout-min") timeoutMs = Number(args[++i]) * 60 * 1000;
  }
  return { target, runner, model, label, workingTree, timeoutMs };
}

async function main() {
  const opts = parseCli(process.argv);
  const briefs = loadBriefs();
  const chosen =
    opts.target === "all" ? briefs : briefs.filter((b) => b.id === opts.target);
  if (chosen.length === 0) {
    throw new Error(
      `Unknown brief '${opts.target}'. Choose one of: ${briefs.map((b) => b.id).join(", ")}, all`,
    );
  }
  const outDir = join(DEFAULT_OUT_ROOT, opts.label);
  mkdirSync(outDir, { recursive: true });

  for (const brief of chosen) {
    await runAudit({
      brief,
      runner: opts.runner,
      model: opts.model,
      outDir,
      workingTree: opts.workingTree,
      timeoutMs: opts.timeoutMs,
    });
  }
  const card = renderScorecard([outDir], join(outDir, "scorecard.html"));
  console.log("Scorecard:", card);
}

main().catch((err) => {
  console.error(err.message || err);
  process.exit(1);
});
