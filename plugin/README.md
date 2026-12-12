# Bomcad Plugin (Antigravity & Codex)

Inspect `.mesh`, `.glb`, and `.stl` CAD files directly inside **Antigravity** and **Codex**, push live 3D views into the side panel from your agent, pick faces/edges straight into your next prompt, and jump to **Bomcad for Mac** in one click for large assemblies, Fit, and Print.

## Surfaces

- **Custom file viewer (`.mesh`, `.glb`, `.stl`)**: Clicking a model file opens `<bomcad-viewer>` directly inside a viewer tab.
- **Side / thread panel (`Bomcad 3D`)**: Agents call `view_3d` to open or update a 3D model beside the conversation (including `.step`, `.3mf`, and `.obj` converted on the fly by `bomcad`).
- **Pick → Prompt**: Switch to **Pick**, click any face or edge, and attach it to your next prompt or ask your agent directly from the viewer bar.

## Prerequisites

Install the `bomcad` CLI binary (the plugin launcher looks in `~/.local/bin/bomcad`, `~/.cargo/bin/bomcad`, and `PATH`):

```sh
cargo install --path crates/cli
```

## Rebuild the viewer bundle

```sh
(cd web/mcp-app && npm ci && npm run build)
```
