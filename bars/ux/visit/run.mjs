import { spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { prepare } from "./build.mjs";
import { situation } from "./files.mjs";
import { brief, handoff } from "./handoff.mjs";

const here = import.meta.dirname;
const people = readFileSync(join(here, "../personas.md"), "utf8").split("\n## ").slice(1);
export const names = people.map(p => p.split("\n")[0]);

function configure(work, home, out) {
  const original = process.env.CODEX_HOME ?? join(homedir(), ".codex");
  const privateHome = join(work, "reader");
  mkdirSync(privateHome);
  for (const file of ["auth.json", "auth.json.lock"]) {
    const path = join(original, file);
    if (existsSync(path)) symlinkSync(path, join(privateHome, file));
  }
  const features = ["apps", "browser_use", "browser_use_external", "computer_use", "in_app_browser",
    "image_generation", "memories", "plugins", "shell_tool", "view_image", "multi_agent"];
  writeFileSync(join(privateHome, "config.toml"), `web_search = "disabled"
approval_policy = "never"
sandbox_mode = "read-only"
model_reasoning_effort = "medium"
[features]
${features.map(name => name + " = false").join("\n")}

[mcp_servers.computer]
command = ${JSON.stringify(process.execPath)}
args = ${JSON.stringify([join(here, "reader.mjs"), out, home])}
default_tools_approval_mode = "approve"
tool_timeout_sec = 70
`);
  return privateHome;
}

async function read(work, home, dir, profile, study, signal) {
  const { intent, started } = study;
  const cwd = join(work, "desk");
  mkdirSync(cwd);
  writeFileSync(join(home, "study.json"), JSON.stringify(study));
  const device = study.phone
    ? "You’re on your phone today. Follow the download choice as far as you would on your phone."
    : "You’re on your own Mac today.";
  const prompt = [device, situation(study.brought)].filter(Boolean).join("\n") + "\n\n" +
    readFileSync(join(here, "prompt.md"), "utf8") + "\n## " + profile +
    (intent ? "\nToday's circumstances\n" + JSON.stringify(intent) : "");
  const agent = spawn("codex", ["exec", "--ephemeral", "--skip-git-repo-check", "--trust", "--json", "-"],
    { cwd, env: { PATH: process.env.PATH, HOME: homedir(), TMPDIR: tmpdir(),
      CODEX_HOME: configure(work, home, dir) }, stdio: ["pipe", "pipe", "pipe"] });
  signal.addEventListener("abort", () => agent.kill(), { once: true });
  agent.stdin.end(prompt);
  const exit = once(agent, "exit");
  agent.stderr.on("data", data => process.stderr.write(data));
  const events = createInterface({ input: agent.stdout });
  for await (const line of events) {
    if (!line.startsWith("{")) continue;
    const { type, item, message, error } = JSON.parse(line);
    if (type === "error" || type === "turn.failed") console.error(message ?? error?.message);
    if (type === "item.completed" && item.type === "mcp_tool_call") {
      const note = item.arguments?.note ?? item.arguments?.result;
      if (note) console.log(Math.round((Date.now() - started) / 1000) + " s · " + note);
      else if (item.status !== "completed") console.error(item.tool, item.status);
    }
    if (type === "item.completed" && item.type === "agent_message") console.log(item.text);
  }
  return (await exit)[0];
}

export async function visit(person, { out, entry = "match", intent, series, searchCaptures, searchBrowser, sponsoredOffers,
  scenario, earlier, fixture, mac = true, phone = false, pinnedSite, brought = { files: [] }, continues }) {
  const profile = people[names.indexOf(person)];
  if (!fixture && !profile) throw Error("Choose " + names.join(", "));
  const started = Date.now();
  const work = mkdtempSync(join(tmpdir(), "visit-"));
  const home = join(work, "mac");
  mkdirSync(home);
  mkdirSync(out, { recursive: true });
  const dir = mkdtempSync(join(out, (fixture ? "check" : person) + "-"));
  console.log(dir);
  const controller = new AbortController();
  let reader;
  try {
    const build = await prepare(home, mac, site => {
      console.log("Site and trial ready in " + site.browseMs + " ms");
      if (!fixture) {
        reader = read(work, home, dir, profile,
          { person, entry, intent, searchCaptures, searchBrowser, sponsoredOffers, started, phone, brought }, controller.signal);
        reader.catch(() => controller.abort());
      }
    }, phone, pinnedSite);
    console.log(build.mode + " ready in " + build.readyMs + " ms");
    if (fixture) return await fixture(dir, home);
    const code = await reader;
    const path = join(dir, "visit.json");
    if (!existsSync(path)) throw Error("No visit recorded. Reader exit " + code);
    const state = { ...JSON.parse(readFileSync(path)), continues };
    state.build = build;
    state.totalMs = Date.now() - started;
    const priority = handoff(state, dir, earlier);
    writeFileSync(path, JSON.stringify({ priority, scenario, series, ...state }, null, 2));
    console.log(brief(priority));
    if (!state.report) throw Error("Incomplete visit. Do not count as a reader verdict.");
    return dir;
  } finally {
    controller.abort();
    rmSync(work, { recursive: true, force: true, maxRetries: 3 });
  }
}
