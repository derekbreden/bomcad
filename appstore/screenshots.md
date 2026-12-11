# Screenshots for the Mac App Store

Apple's requirement for Mac apps: at least 1 and up to 10 screenshots, 16:10, one of
1280 × 800, 1440 × 900, 2560 × 1600 or 2880 × 1800 pixels, JPEG or PNG, with no transparency
(App Store Connect Help, "Screenshot specifications").

Take them from the real app with its window at 1280 × 800 points on a Retina display: a window
capture is then exactly 2560 × 1600. `screencapture -o -l <window id>` leaves the window's
rounded corners transparent, so flatten each onto a plain colour before upload
(`magick in.png -background '#ECEFF1' -alpha remove -alpha off out.png`).

Each view opens from a link (`open "bomcad:…"`); `PROJECT` is the folder's absolute path.

| # | View | Link | What it shows |
| --- | --- | --- | --- |
| 1 | Fit | `bomcad:fit/pump-on-bracket?in=PROJECT&project=pump-mount` | The sample's pump and bracket in two colours, 0.20 mm apart, "Fits, meant 0.05 to 0.30", Seated, Apart and Section. |
| 2 | 3D, a whole machine | `bomcad:3d/hardware/manifold-layout/enclosure-assembly.step.mesh?in=PROJECT&camera=iso` | A real soda machine assembly, 737 solids, with the sidebar of parts and the details panel. |
| 3 | 3D, section | `…enclosure-assembly.step.mesh?in=PROJECT&cam=1,-0.35,0.45&section=0,240,180:1,0,0&rulers=1` | The machine cut in half, capped, with rulers. |
| 4 | 3D, x-ray | `…enclosure-assembly.step.mesh?in=PROJECT&camera=iso&xray=enclosure-*,cold-core/foam-*&highlight=pump-a-*,pump-b-*` | The enclosure see-through, the pumps lit. |
| 5 | Print | `bomcad:print/PM-0003?in=PROJECT&project=pump-mount&layer=100&color=speed` | The sample bracket's print at layer 100 of 133, the dock and the Print button. |
| 6 | Check | `bomcad:check/rule:pump-clears-the-cover-by-1-mm?in=PROJECT&project=pump-mount` | One check, what it measured, and the geometry on the stage. |
| 7 | Checks | `bomcad:check?in=PROJECT&project=pump-mount` | All eight checks of the sample, passing. |

Captures of all seven, taken on 2026-12-11 and flattened to 2560 × 1600 PNG, were made with the
site's screenshots; the lead has their paths. Retake them from the build being submitted, and
check each for a home-folder path (the Details panel of a print can show the sliced file's
absolute path) and for an inactive window (grey traffic lights).

A stronger Print screenshot would be the soda machine's funnel plate
(`bomcad:print/HSM-0073?in=PROJECT&layer=120`), once its summary, dock and layer slider are no
longer cut off at the window's edges.
