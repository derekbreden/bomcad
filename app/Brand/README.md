# bomcad artwork

![Machined clevis and copper bushing](previews/icon-256.png)

The Mac icon shows a copper bushing seated in a clevis. Both bores share an axis.
The open slot and upper bore carry through to the one-color mark.

- **Mac** — Edit the two SVGs in `AppIcon.icon/Assets` and their lighting in Icon Composer.
  Both drawings use a 1024 × 1024 canvas. macOS applies the outer mask and lighting.
- **Web** — Use [the mark](mark.svg) at 22 px alongside [the wordmark](wordmark.svg).
  The mark uses marine teal `#007C79` on light surfaces and mint `#50D6BF` on dark ones.
  The [home screen artwork](touch.svg) layers the same parts on the full square.
- **Exports** — Run `./export.sh` here with Xcode and librsvg installed. It writes the
  [small](previews/icon-128.png), [medium](previews/icon-256.png) and
  [large](previews/icon-512.png) system previews plus the two PNGs for the web.
