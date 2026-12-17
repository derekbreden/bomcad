import { readFileSync } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { Room } from "./room.mjs";
import { root } from "./build.mjs";
import { captureSearch } from "./search.mjs";

const [dir, home] = process.argv.slice(2);
const study = JSON.parse(readFileSync(join(home, "study.json")));
const liveSearch = study.searchBrowser && (query => captureSearch(query, study.searchBrowser));
const room = new Room(dir, home, { entry: study.entry, searchCaptures: study.searchCaptures, liveSearch,
  sponsoredOffers: study.sponsoredOffers, brought: study.brought });
Object.assign(room.state, { person: study.person, kind: "reader", supplied: Boolean(study.intent), choseSearch: !study.intent?.query });
const elapsed = () => Date.now() - study.started;
const text = value => ({ type: "text", text: value });
const string = description => ({ type: "string", description, minLength: 1 });
const impression = description => ({ type: "string", description: description + " Leave blank if none." });
const frame = description => ({ type: "integer", description });
const pick = (...values) => ({ type: "string", enum: values });
function tool(name, description, properties) {
  return { name, description, inputSchema: { type: "object", properties,
    additionalProperties: false, required: Object.keys(properties) } };
}
const circumstances = {
  today: string("How do you usually handle things? When do you sit down to look, and why is a change worth considering now?"),
  query: string("Exactly what you would type into search."),
  enough: string("What's the first thing you could see or do that would make this worth your time?"),
  fallback: string("How far would you go before stopping? What would you do instead?"),
};
const start = tool("search", "Begin your search.",
  Object.fromEntries(Object.entries(circumstances).filter(([key]) => !study.intent?.[key])));
const drive = tool("use_screen", "Use the current screen. Record your decision before moving.", {
  note: string("In your own words, what here helped or put you off? What do you expect next?"),
  actions: { type: "array", minItems: 1, maxItems: 16, items: string("One input"),
    description: "click x y | scroll pixels [x y] | type text (YYYY-MM-DD for dates) | key Enter/Tab/SelectAll/Backspace/Escape/ArrowDown/digit | choose visible label or filename | back | search words | wait | open filename | open link | switch | relaunch. Use one move or fill a single visible form." },
});
const finish = tool("finish", "End the visit for good. Reference screen numbers. Use zero for a moment you never reached.", {
  outcome: pick("done", "sample only", "left", "stuck", "study limit"),
  result: string("What you actually got for today's need. What will you do now?"),
  evidence: frame("Decisive screen, including on a decision to leave."),
  useful: frame("First screen that answers your question or lets you take a useful action."),
  hesitation: frame("First point of confusion or doubt."),
  draw: impression("What drew you in? Quote the screen."),
  doubt: impression("If you left or got stuck, what stopped you? Quote that screen. Include your first doubt, any trust problem or words for someone else."),
  delight: impression("What delighted you?"),
  verdict: pick("not ready", "frustrating", "usable but rough", "solid", "ecstatic"),
});
const reflect = tool("reflect", "After the visit only.", { missed: impression("What had you looked for but missed in this list?") });

async function call(name, args) {
  const { state } = room;
  if (name === "reflect" && state.report && state.missed == null) {
    state.missed = args.missed;
    room.save();
    return [text("Visit complete.")];
  }
  if (state.report) throw Error("The visit is closed.");
  if (name === "finish") {
    const { useful, hesitation, evidence } = args;
    if (!state.frames[evidence - 1] || [useful, hesitation].some(n => n !== 0 && !state.frames[n - 1]))
      throw Error("Use recorded screen numbers.");

    if (args.outcome === "done" && !useful)
      throw Error("Which screen first helped you meet today's need?");
    state.report = args;
    if (room.left) state.exit = "Chose a different result";
    state.reportMs = elapsed();
    state.feedbackMs ??= state.reportMs;
    room.save();
    const catalogue = readFileSync(join(root, "README.md"), "utf8").split("![")[0];
    return [text("Your report is saved. No further browsing. Use reflect once to say what you had looked for and missed, if anything.\n" + catalogue)];
  }
  let result;
  if (name === "search") result = await room.start({ ...args, ...study.intent });
  else if (name === "use_screen") {
    state.feedbackMs ??= elapsed();
    result = await room.turn(args.actions, args.note);
  }
  else throw Error("Use search to start and finish when done.");
  const { frame: f, data } = result;
  return [text(`Screen ${f.id} · ${f.url || "Application"} · ${data.readUInt32BE(16)} × ${data.readUInt32BE(20)}\n${f.notice}`),
    { type: "image", mimeType: "image/png", data: data.toString("base64") }];
}

async function handle(request) {
  const { params, method } = request;
  if (method === "initialize") return { protocolVersion: params.protocolVersion,
    serverInfo: { name: "computer", version: "1.0.0" }, capabilities: { tools: {} } };
  if (method === "tools/list") return { tools: [start, drive, finish, reflect] };
  if (method !== "tools/call") return {};
  try {
    const spec = [start, drive, finish, reflect].find(t => t.name === params.name);
    const args = params.arguments ?? {};
    for (const [field, property] of Object.entries(spec.inputSchema.properties)) {
      const value = args[field];
      if (value == null || (property.minLength && !value.trim()) || (property.enum && !property.enum.includes(value)))
        throw Error("Check the value for " + field);
    }
    return { content: await call(params.name, args) };
  } catch (error) {
    room.state.problems.push(error.message);
    room.save();
    return { content: [text(error.message.split("\n")[0])], isError: true };
  }
}

const lines = createInterface({ input: process.stdin });
process.on("SIGTERM", () => lines.close());
try {
  for await (const line of lines) {
    const request = JSON.parse(line);
    if (request.id === undefined) continue;
    const result = await handle(request);
    console.log(JSON.stringify({ jsonrpc: "2.0", id: request.id, result }));
  }
} finally {
  await room.close();
}
