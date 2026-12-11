# Bomcad brand

The icon is **a part and its tag**: a machined block with a milled step and a bored hole,
and a parts tag tied to it by a string from the hole. The part is the CAD and the tag is
the BOM.

The app icon is variant **B, slate and steel**. It uses the stage colours from
[`../DESIGN.md`](../DESIGN.md), so the only strong colour is the blue tag.

## Files

| File | What it is |
| --- | --- |
| `AppIcon.icon` | Icon Composer bundle for the app (variant B). It holds the fill and two groups, Part and Tag, so the system can apply Liquid Glass to each. Includes dark, clear and tinted settings. |
| `wordmark.svg` | "bomcad" drawn as outlines, so it needs no font. Ink `#1F2629`. On dark backgrounds, change the fill to `#F3F5F6`. |
| `mark.svg` | The part and tag in one colour (`#2F6DF0`), with edges and holes cut out. Use it for a website header. |
| `favicon-32.png` | `mark.svg` at 32 px. |
| `favicon-180.png` | Home-screen icon (`apple-touch-icon`): the full-colour art on a square, without rounded corners. iOS rounds it. |
| `source/<variant>/` | The layers of each variant on a 1024 canvas that stands for the icon body: `background.svg`, `part.svg` and `tag.svg`. In B, the string runs from the bore to the tag's hole and is part of `tag.svg`. In A and C, which are kept as the owner first saw them, the string is part of `part.svg` and `tag.svg` holds a loop around the tag's end. |
| `source/make_layers.py` | Writes those layers. The part comes from its real dimensions in an isometric view. Each variant's palette is set here, along with B's small-size settings (`simple`, `r_bore`, `string_w`, `tag_at`, `tag_angle`). |
| `source/render.py` | Renders the flat macOS previews, the contact sheets and the Dock strip into `previews/`. |
| `source/make_icon.py` | Builds `AppIcon.icon` from one variant and renders `previews/appicon-appearances.png` with Icon Composer's `ictool`. |
| `source/make_marks.py` | Writes `wordmark.svg`, `mark.svg` and both favicons. |
| `previews/compare.png` | The three variants side by side at 256, 32 and 16 px. |
| `previews/<variant>/contact-sheet.png` | One variant at every size on a light and a dark backdrop, with 32 and 16 px magnified. |
| `previews/<variant>/<variant>-<size>.png` | Flat previews at 1024, 256, 128, 64, 32 and 16 px. The icon sits in the standard 824-of-1024 macOS shape with a drop shadow. `<variant>-flat.svg` is the SVG they are rendered from. |
| `previews/dock-strip.png` | B at 128 px in a Dock-like frosted bar on a drawn wallpaper, beside five plain coloured squares that stand in for other apps. |
| `previews/appicon-appearances.png` | `AppIcon.icon` as the system renders it: Default, Dark, Clear (light and dark) and Tinted (light and dark). |

## Colours

**B, slate and steel (the app icon)**

| Role | Hex |
| --- | --- |
| Background, top to bottom | `#7D8B93`, `#66737A`, `#4F5B62` |
| Background in dark mode (`AppIcon.icon`) | `#3E484E` to `#1F2629` |
| Part: top, from its lit end to its far end | `#F7F8F8` to `#E4E8EA` |
| Part: left side | `#BCC3C8` to `#A8B1B7` |
| Part: right side and riser | `#5F6970` to `#50595F` |
| Part: edge light, bore, bore wall | `#FFFFFF`, `#2A3238`, `#707B82` |
| Tag, ring around the hole, rules | `#2F6DF0`, `#8FB1FA`, `#FFFFFF` |
| String, shadow | `#1B2830`, `#1E272C` |
| Tag in tinted mode (`tag-tinted.svg`) | `#F2F2F2`, ring `#C8C8C8`, rules `#7A7A7A` |

**A, layout blue**: background `#2D56DA`, `#1C3AA3`, `#142C84`. Part `#E6ECF6`, `#AEBCD6`,
`#7486AB`. Tag `#FFFFFF`, rules `#1F3FB4`. String `#0E1E5C`.

**C, layout blue with a manila tag**: A's background and part, with the tag in `#F3DE9C`, ring
`#FFF6D8`, rules `#1C3AA3`.

**Wordmark and mark**: ink `#1F2629` (on dark, `#F3F5F6`), mark `#2F6DF0`.

## Regenerating

You need Python 3 and `rsvg-convert` (Homebrew `librsvg`). `make_icon.py` also uses Icon
Composer's `ictool`, which comes with Xcode, to render the appearance sheet. Run these from
`source/`:

```sh
python3 make_layers.py              # layer SVGs for every variant
python3 render.py                   # previews/ and contact sheets (optional: one variant name)
python3 make_icon.py b-slate-steel  # AppIcon.icon and previews/appicon-appearances.png
python3 make_marks.py               # wordmark, mark, favicons
```

To check that the bundle compiles the way Xcode will compile it:

```sh
xcrun actool AppIcon.icon --compile <out-dir> --platform macosx \
  --minimum-deployment-target 26.0 --app-icon AppIcon \
  --output-partial-info-plist <out-dir>/partial.plist
```

## Notes

- The vertical edges of the part fall on whole pixels in the 32 px flat preview (see the comment
  on `U` in `make_layers.py`). The tag is rotated, so its edges cannot fall on whole pixels.
- B is simplified for small sizes. It has a plain bore with no counterbore ledge, and a
  30-unit string that still shows at 64 px. The string ends in the tag's hole, and the tag
  overlaps the part's lower corner, so the two still read as one object at 32 px, where the
  string is gone.
- In the flat previews the tag's shadow is painted on. In `AppIcon.icon` it is removed, because
  the system casts the shadow.
- The wordmark is geometric, and the a has a single storey. Where a bowl or an arch of the m
  meets a stem, it thins (`JOIN` in `make_marks.py`), so the joins do not look heavy. The a's
  bowl is narrower than the d's. "bom" and "cad" are the same weight. Different weights would
  make the name look like two words.
