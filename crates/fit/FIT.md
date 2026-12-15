# How two parts meet

Bomcad measures a fit from the triangles of the model, every time it is asked. A fit has two
sides:

- `a`: the part that moves.
- `b`: what it sits in or against.

Each side is one or more solids. `around` names other solids `a` must not run into as it travels.
What the fit should be comes from the project's `[[fit]]`: `kind`, `gap`, `pull` and `travel`
([Project folders](../project/PROJECT.md), "Fits"). Lengths are millimetres in the model's world
frame, +Z up.

## The two sides

Each side is its solids' own triangles (wound outward), and, when every solid is closed, their
union as one closed solid. Near the other side (the overlap of the two sides' boxes, grown by
twice the band and 5 mm) the side's outer surface is kept as a mesh with merged vertices and
outward pseudo-normals, so the distance from a point to it is signed: negative inside. A side
that is not closed has no volume and its distances are never negative.

## The band and the meeting region

The band is three times the most clearance meant (the least, when the range has no upper end),
and at least 2 mm. The meeting region of a side is every triangle of its own solids whose box
comes within the band of the other side's surface, split across its longest edge until no edge
is longer than 1 mm. When that would make more than the budget (200,000 triangles over both
sides), the edge grows until it does not. Each vertex is measured against the other side's
surface; triangles with no vertex within the band are dropped.

The meeting region of `a` (measured against `b`) and of `b` (measured against `a`) is each a
patch. A patch holds every vertex with its signed clearance to the other side, and every triangle
with the solid and the triangle it came from. The app colours each part's surface by clearance
from its patch. An answer gives each patch's `triangles`, `vertices`, `area_mm2` and `histogram`.

## Least clearance

When the parts do not cut into each other: the least distance between the two surfaces, found
triangle against triangle (exact for the triangles), with the closest point on each. The search
starts from the least clearance among the patch vertices, an upper bound, and opens only
bounding boxes closer than the best so far.

When they cut into each other: minus the depth of the deepest point of either surface inside the
other, measured to the other's surface, that is along its local normal there; `on_a` and `on_b`
are that point and its foot. This is the depth a gap range describes: the 0.05 mm interference
of a 10.1 mm pin in a 10 mm bore, all round. It is also reported along the pull as
`depth_along_pull_mm`: how far `a` must move along the pull before no measured point of either
patch lies inside the other side (the farthest exit), which for a pressed pin is its whole
engagement. When the volume says they cut in but no measured point lies inside (edges crossing
between vertices), the least is minus the depth along the pull. The least clearance's `from`
says which.

When a side is not closed and no point of the other is found inside it, the least is the
unsigned surface distance, and the verdict is `unmeasured`: a part wholly inside another has a
positive surface distance too.

## Interference volume

The volume the two sides share, cut as solids. Touching and coincident faces leave a
residue of either sign; a volume no larger than the touching area (patch area within 0.0001 mm)
times 0.0001 mm, or than 1e-6 mm³, is zero. `None`, with `volume_error`, when a side is not
closed.

## The pull

Given, or found. Candidates, from the meeting region of both sides (`b`'s outward normals and
`a`'s inward normals, area weighted): the normal of each flat part holding at least 2% of the
area (normals within 3°); the axis of the rest, both ways, when its normals all lie across one
direction (a pin, a bore, a tube); and the six world axes. For each, its clear distance: how far
`a` moves before nothing of `b` lies ahead of it or beside it within the band (the highest point
along the direction of any triangle of `b` in the shadow of `a`'s box grown by the band, less
`a`'s lowest point). Candidates are tried in order of clear distance; the first that frees `a`
is the pull.

The move test is a sweep. Every vertex of `a` (and of its patch) is cast forward along the
direction into `b`, and every vertex of `b` (and of its patch) backward into `a`; the first ray
that enters a surface (crossing a face against its outward normal) is the contact. A ray counts
only when material of its own side lies just behind its start (an inside test 0.0001 mm back,
by ray parity), so a face coincident with what it already cuts into, or a trailing face, carries
nothing in: a pressed pin slides out freely, a box on a floor cannot move down. Contacts between
two edges that pass between sampled points are not seen; the patch vertices, 1 mm apart or less,
bound how far they can hide.

## Travel

Along the pull, the same sweep against `b` and every solid of `around` whose box meets the box
`a` sweeps, up to 100 mm (or the travel meant, when longer). `blocked_by` is the solid met
first (its file index) and `meets` its name. Surroundings are read as their own triangles: every
crossing of them counts.

The summary says the pull in words: which way (`up (+Z)`, `down (-Z)`, along `+X`, or along a
unit vector such as `0.707 0 0.707`), how far `a` moves, and what it meets first, as in "Pulled
down (-Z), motor moves 1.50 mm, then meets bracket.", or that nothing is in the way as far as it
was tested. The vector itself is `pull.direction`. No number is written as `-0`.

## Sections

Through the tightest point (the midpoint of the least clearance's two points). The first
contains the pull and the direction across the gap there (the closest points' difference, less
its part along the pull; when that is nothing, the way most of the region's normals face across
the pull). A second, at right angles and also containing the pull, is added unless the region is
the same all the way round: its normals, in eight sectors around the pull, hold like areas
(each at least half the mean) and like least clearances (within 0.02 mm or 10%). Each section
gives `normal` and `offset_mm` (`normal · p = offset_mm`), the point, and `along` (the pull) and
`across` as the drawn section's up and right.

## Histogram

Per patch: area in mm² per bin of the mean clearance of each triangle, at most 40 bins of a
round width from the lowest clearance to the band. The fit's summary sentence names the bin with
the most area and the lowest bin with any.

## Verdict

Against the range meant (the stated `gap`, or the kind's: fixed 0.05 to 0.30, sliding 0.15 to
0.50, press -0.20 to -0.01, clear 0.5 and up):

| State | When |
| --- | --- |
| `cuts` | The parts cut into each other and the range has no negative values; or `a` cannot travel the distance meant. |
| `tight` | The least clearance is below the range. |
| `loose` | The least clearance is above the range. |
| `fits` | The least clearance lies in the range, and the travel meant is free. |
| `unmeasured` | No meeting region within the band (the parts do not meet); or a side is not closed and nothing shows they cut in. |

A press fit whose interference depth lies in its range fits. `reasons` says why, one sentence
each.

## Poses

`seated` is the identity. `apart` moves `a` along the pull by its clear distance and a margin
(a tenth of `a`'s length along the pull, at least 2 mm). When nothing frees `a`, `apart` follows
the candidate with the least clear distance and `apart_frees` is false. Both carry a translation
and a column-major 4×4 matrix.
