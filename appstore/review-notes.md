# Notes for App Review

Paste into App Store Connect › App Review Information › Notes.

---

Bomcad is a viewer for hardware projects that coding agents work on. It opens a folder the
person chooses and shows its 3D models, sliced 3D-print files and checks. No account or sign-in
is needed.

To try it: on first launch, the welcome window offers "Open the Sample". It opens a small
built-in project (a pump on a bracket under a cover). Click a part in the sidebar to see it in
3D; choose Print on the Bracket to play its sliced print; choose Fit on the Pump to see how it
meets the bracket. Choose Checks in the sidebar to see the project's measurements.

THE AGENT CONNECTION (network server entitlement)
Settings › Agents has one switch, "Let agents connect". It is off until the person turns it on.
When on, the app listens on 127.0.0.1 only (a port on this Mac, never on the network) and serves
the Model Context Protocol over HTTP so that agent apps on the same Mac (Claude Code, Codex,
Cursor and others) can ask it to measure the open projects. Every request must carry a random
256-bit token that the app generates and shows in Settings; requests without it get 401, and
requests with an Origin header (from a web page) are refused with 403. Agents can read only the
folders the person has opened in the app, and no tool changes a file.

To exercise it: open the sample, turn on Let agents connect, copy the line shown for any agent
app, or send a request with curl from Terminal using the port and token shown in Settings:

  curl -s http://127.0.0.1:PORT/mcp -H "Authorization: Bearer TOKEN" \
    -H "Content-Type: application/json" -H "Accept: application/json, text/event-stream" \
    -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'

Requests made appear under "Recent requests" in Settings › Agents.

JIT ENTITLEMENT (com.apple.security.cs.allow-jit)
Bomcad reads STEP files (the standard CAD exchange format) with OpenCascade compiled to
WebAssembly, which it runs in JavaScriptCore. JavaScriptCore compiles WebAssembly only with the
JIT entitlement; without it, a STEP file reads 15 to 60 times slower. The WebAssembly module and
its scripts are bundled in Contents/Resources/step. No code is downloaded or loaded from outside
the app bundle; the app has no outgoing network access.

OPEN-SOURCE COMPONENTS
Bomcad is MIT-licensed. It ships occt-import-js and the OpenCascade Technology compiled into it
(GNU LGPL 2.1) as separate, unmodified files in Contents/Resources/step
(occt-import-js.js, occt-import-js.wasm), with both licence texts and a notice that says where
the source is. Nothing of it is compiled into the app's own code. Other components are listed in
THIRD-PARTY.md in the source repository: https://github.com/derekbreden/bomcad

QUICK LOOK
The app includes two Quick Look extensions: Finder thumbnails for model files (its own .mesh,
STL, OBJ, glTF, GLB, 3MF) and G-code, and previews for .mesh, 3MF and G-code. Both are
sandboxed with no other entitlements.

---

Before pasting, check two things in the build being submitted: that the curl request above
answers with the token header (it follows `crates/mcp/src/http.rs`; not yet run against the
app), and that requests appear under "Recent requests" in Settings › Agents.
