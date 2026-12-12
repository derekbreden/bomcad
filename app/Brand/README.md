# bomcad artwork

![A pointer and a command prompt on two faces of one part](previews/icon-256.png)

The pointer is the person choosing a feature on the Mac. The prompt is the
coding agent working on the design. The hole in the top belongs to the
part they share.

- **Mac** — Edit the part and tools in `AppIcon.icon/Assets` and their lighting in Icon Composer.
  Both drawings use a 1024 × 1024 canvas. macOS applies the outer mask and lighting.
- **Web** — Pair [the mark](mark.svg) with [the wordmark](wordmark.svg).
  The [home screen artwork](touch.svg) layers the Mac drawings on a full square.
- **Exports** — Run `./export.sh` here with Xcode and librsvg installed. It writes the
  [small](previews/icon-128.png), [medium](previews/icon-256.png) and
  [large](previews/icon-512.png) system previews plus the two PNGs for the web.
  Run `python3 scripts/build-site.py` at the project root to copy the web artwork into the site.
