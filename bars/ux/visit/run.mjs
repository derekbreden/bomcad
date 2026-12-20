import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { prepare, root } from "./build.mjs";
import { situation } from "./files.mjs";
import { brief, handoff } from "./handoff.mjs";

const here = import.meta.dirname;
const people = readFileSync(join(here, "../personas.md"), "utf8").split("\n## ").slice(1);
export const names = people.map(p => p.split("\n")[0]);
export const runners = ["antigravity", "codex", "claude"];

function canRun(program, args) {
  try {
    execFileSync(program, args, { stdio: "ignore", timeout: 5000 });
    return true;
  } catch {
    return false;
  }
}

function defaultProbe(name) {
  if (name === "antigravity") return canRun("agy", ["login", "--status"]);
  if (name === "codex") {
    const codexHome = process.env.CODEX_HOME ?? join(homedir(), ".codex");
    return existsSync(join(codexHome, "auth.json")) && canRun("codex", ["--version"]);
  }
  if (name === "claude") {
    if (!canRun("claude", ["--version"])) return false;
    if (process.env.ANTHROPIC_API_KEY) return true;
    try {
      const status = JSON.parse(execFileSync("claude", ["auth", "status"], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"], timeout: 5000 }));
      return status?.loggedIn === true;
    } catch {
      return false;
    }
  }
  return false;
}

export function resolveRunner(choice = "auto", probe = defaultProbe) {
  const selected = (choice || "auto").trim().toLowerCase();
  if (selected !== "auto" && !runners.includes(selected)) {
    throw Error("Choose --runner auto, antigravity, codex or claude.");
  }
  if (selected !== "auto") return selected;
  const available = runners.find(name => probe(name));
  if (!available) throw Error("No authenticated reader CLI found (checked agy, codex, claude). Sign in to one or pass --runner.");
  return available;
}

function configureCodex(work, home, out, realHome) {
  const original = process.env.CODEX_HOME ?? join(realHome, ".codex");
  const privateHome = join(work, "reader");
  mkdirSync(privateHome, { recursive: true });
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

function configureAntigravity(work, home, out, realHome, repoRoot) {
  const isolatedHome = join(work, "agy-home");
  const configDir = join(isolatedHome, ".gemini", "config");
  const cliDir = join(isolatedHome, ".gemini", "antigravity-cli");
  mkdirSync(join(isolatedHome, "Library"), { recursive: true });
  mkdirSync(configDir, { recursive: true });
  mkdirSync(cliDir, { recursive: true });
  const keychains = join(realHome, "Library", "Keychains");
  if (existsSync(keychains)) symlinkSync(keychains, join(isolatedHome, "Library", "Keychains"));
  writeFileSync(join(configDir, "config.json"), "{}\n");
  writeFileSync(join(configDir, "mcp_config.json"), JSON.stringify({
    mcpServers: {
      computer: {
        command: process.execPath,
        args: [join(here, "reader.mjs"), out, home],
        timeoutSeconds: 70,
      },
    },
  }, null, 2));
  writeFileSync(join(cliDir, "settings.json"), JSON.stringify({
    toolPermission: "request-review",
    allowNonWorkspaceAccess: false,
    permissions: {
      allow: [
        "mcp(computer/search)",
        "mcp(computer/use_screen)",
        "mcp(computer/finish)",
        "mcp(computer/reflect)",
      ],
      deny: [
        "command(*)",
        "write_file(*)",
        "read_url(*)",
        "execute_url(*)",
        "download_url(*)",
        `read_file(${repoRoot})`,
        `read_file(${join(realHome, ".gemini")})`,
      ],
    },
  }, null, 2));
  return isolatedHome;
}

function configureClaude(work, home, out) {
  const mcpConfig = join(work, "claude-mcp.json");
  writeFileSync(mcpConfig, JSON.stringify({
    mcpServers: {
      computer: {
        command: process.execPath,
        args: [join(here, "reader.mjs"), out, home],
      },
    },
  }, null, 2));
  return mcpConfig;
}

export function prepareRunner(runner, { work, home, dir, prompt, model, realHome = homedir(), repoRoot = root, pathEnv = process.env.PATH }) {
  if (runner === "antigravity") {
    const isolatedHome = configureAntigravity(work, home, dir, realHome, repoRoot);
    const chosenModel = model || process.env.VISIT_MODEL || "gemini-4-neon-medium";
    return {
      command: "agy",
      args: ["-p", prompt, "--output-format", "stream-json", "--disable-slash-commands", "--model", chosenModel, "--print-timeout", "10m"],
      env: { PATH: pathEnv, HOME: isolatedHome, TMPDIR: tmpdir() },
      stdin: "",
      parseLine(line, started) {
        if (!line.startsWith("{")) return;
        const data = JSON.parse(line);
        if (data.event === "step_update") {
          const step = data.step_update;
          if (step?.step_type === "tool" && step.tool_name === "call_mcp_tool") {
            const params = step.tool_info?.parameters;
            if (step.state === "DONE") {
              const note = params?.Arguments?.note ?? params?.Arguments?.result;
              if (note) console.log(Math.round((Date.now() - started) / 1000) + " s · " + note);
            } else if (step.state === "ERROR") {
              console.error(params?.ToolName || step.tool_name, step.tool_info?.error?.message || "error");
            }
          }
        } else if (data.event === "result") {
          const res = data.result;
          if (res?.status && res.status !== "SUCCESS") console.error(res.error || res.status);
          if (res?.response?.trim()) console.log(res.response.trim());
        }
      },
    };
  }
  if (runner === "claude") {
    const mcpConfig = configureClaude(work, home, dir);
    return {
      command: "claude",
      args: [
        "-p", "--output-format", "stream-json", "--verbose", "--no-session-persistence",
        "--tools", "", "--setting-sources", "", "--strict-mcp-config", "--mcp-config", mcpConfig,
        "--allowedTools", "mcp__computer__*", "--permission-mode", "bypassPermissions",
        ...(model ? ["--model", model] : []),
      ],
      env: {
        PATH: pathEnv,
        HOME: realHome,
        TMPDIR: tmpdir(),
        ...(process.env.ANTHROPIC_API_KEY ? { ANTHROPIC_API_KEY: process.env.ANTHROPIC_API_KEY } : {}),
      },
      stdin: prompt,
      parseLine(line, started) {
        if (!line.startsWith("{")) return;
        const data = JSON.parse(line);
        if (data.type === "assistant") {
          for (const block of data.message?.content ?? []) {
            if (block.type === "tool_use") {
              const note = block.input?.note ?? block.input?.result;
              if (note) console.log(Math.round((Date.now() - started) / 1000) + " s · " + note);
            }
          }
        } else if (data.type === "result") {
          if (data.is_error) console.error(data.result || "Claude reader error");
          else if (data.result?.trim()) console.log(data.result.trim());
        }
      },
    };
  }
  if (runner === "codex") {
    const codexHome = configureCodex(work, home, dir, realHome);
    return {
      command: "codex",
      args: ["exec", "--ephemeral", "--skip-git-repo-check", "--trust", "--json", ...(model ? ["-m", model] : []), "-"],
      env: { PATH: pathEnv, HOME: realHome, TMPDIR: tmpdir(), CODEX_HOME: codexHome },
      stdin: prompt,
      parseLine(line, started) {
        if (!line.startsWith("{")) return;
        const { type, item, message, error } = JSON.parse(line);
        if (type === "error" || type === "turn.failed") console.error(message ?? error?.message);
        if (type === "item.completed" && item.type === "mcp_tool_call") {
          const note = item.arguments?.note ?? item.arguments?.result;
          if (note) console.log(Math.round((Date.now() - started) / 1000) + " s · " + note);
          else if (item.status !== "completed") console.error(item.tool, item.status);
        }
        if (type === "item.completed" && item.type === "agent_message") console.log(item.text);
      },
    };
  }
  throw Error("Choose --runner auto, antigravity, codex or claude.");
}

async function read(work, home, dir, profile, study, signal) {
  const { intent, started, runner, model } = study;
  const cwd = join(work, "desk");
  mkdirSync(cwd, { recursive: true });
  writeFileSync(join(home, "study.json"), JSON.stringify(study));
  const device = study.phone
    ? "You’re on your phone today. Follow the download choice as far as you would on your phone."
    : "You’re on your own Mac today.";
  const prompt = [device, situation(study.brought)].filter(Boolean).join("\n") + "\n\n" +
    readFileSync(join(here, "prompt.md"), "utf8") + "\n## " + profile +
    (intent ? "\nToday's circumstances\n" + JSON.stringify(intent) : "");
  const spec = prepareRunner(runner, { work, home, dir, prompt, model });
  const agent = spawn(spec.command, spec.args, { cwd, env: spec.env, stdio: ["pipe", "pipe", "pipe"] });
  signal.addEventListener("abort", () => agent.kill(), { once: true });
  if (spec.stdin) agent.stdin.end(spec.stdin);
  else agent.stdin.end();
  const exit = once(agent, "exit");
  agent.stderr.on("data", data => process.stderr.write(data));
  const events = createInterface({ input: agent.stdout });
  for await (const line of events) spec.parseLine(line, started);
  return (await exit)[0];
}

export async function visit(person, { out, entry = "match", intent, series, searchCaptures, searchBrowser, sponsoredOffers,
  scenario, earlier, fixture, mac = true, phone = false, pinnedSite, brought = { files: [] }, continues, runner = "auto", model }) {
  const profile = people[names.indexOf(person)];
  if (!fixture && !profile) throw Error("Choose " + names.join(", "));
  const selectedRunner = fixture ? undefined : resolveRunner(runner);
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
          { person, entry, intent, searchCaptures, searchBrowser, sponsoredOffers, started, phone, brought,
            runner: selectedRunner, model }, controller.signal);
        reader.catch(() => controller.abort());
      }
    }, phone, pinnedSite);
    console.log(build.mode + " ready in " + build.readyMs + " ms");
    if (fixture) return await fixture(dir, home);
    const code = await reader;
    const path = join(dir, "visit.json");
    if (!existsSync(path)) throw Error("No visit recorded. Reader exit " + code);
    const state = { ...JSON.parse(readFileSync(path)), continues, runner: selectedRunner };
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
