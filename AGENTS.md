# Bomcad

The [README](README.md) says what Bomcad is and where each part lives.

## Written fresh

The stack is held to [the written-fresh bar](bars/written-fresh/README.md): it reads as if one
author wrote all of it in one sitting, knowing everything we know now. Read that page before you
change code, tests or documents here.

- Replace, never add beside. When new code does a job, the old code that did it leaves in the
  same change, with its tests, documents and callers. Nothing here has outside users.
- Name a thing for what it is. No wave, phase, round, gate or `v2` in a name, a comment or a line
  of help.
- Run `python3 bars/written-fresh/audit.py` before and after your change. No measure rises.
- [The server](bars/written-fresh/server.md) is the first part to be written fresh. A new route,
  handler or store belongs in the fresh server, not the one it replaces.
