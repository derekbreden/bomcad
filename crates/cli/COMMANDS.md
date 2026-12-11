# bomcad commands

A scene command prints one JSON object on stdout: `{"ok":true,"elapsed_ms":N,"result":{...}}`,
or `{"ok":false,"error":"..."}` and exit status 1. Lengths are millimetres and volumes cubic
millimetres, in the world frame (+Z up). Every scene reply names the file's SHA-256 `digest`.
The project commands ([`open`](#open), [`parts`](#parts), [`link`](#link), [`checks`](#checks))
print lines for a person, or with `--json` the engine's reply ([`API.md`](../service/API.md))
unchanged. Every command that shows a thing prints the link to it instead with `--link`
([links](#links)); `--direct` writes `bomcad:` links.

The examples run from the repository root on `examples/bracket/bracket.mesh`, through the
resident daemon. Long arrays are cut to their first two entries (`… N more`); everything else
is the real output.

## Choosing a scene

`--scene <alias|path>` (`-s`), else the environment variable `BOMCAD_SCENE`, else `scene` in
the nearest `bomcad.toml` above the working directory:

```toml
scene = "machine"                 # the default: an alias below, or a path
[scenes]
machine = "cad/assembly.step.mesh"  # paths are relative to this file
[scenes.faucet]
path = "cad/faucet.glb"
units = "mm"                      # mm, cm, m, in, ft: overrides the file's own
up = "z"                          # y or z
```

`--units` and `--up` override both. `--root DIR` looks for `bomcad.toml` from `DIR` instead of
the working directory. `bomcad.toml` may say more about the project
([`PROJECT.md`](../project/PROJECT.md)); a command refuses one with any problem, naming its line. Replies print the scene path relative to the directory holding
`bomcad.toml`, else relative to the working directory, else as written.

## Selectors

A part is named by its name, matched ignoring case: an exact name beats a partial one, and a
name that matches several solids is an error listing them (`#index name`). `#3` is the fourth
solid of the file. `body::feature` names one construction feature of a solid: it has surfaces
but no volume of its own.

## The resident daemon

The first call starts a daemon on a Unix socket under `/tmp/bomcad-<uid>/`, one per build and
configuration, shared by every caller on the machine. It keeps each decoded scene in memory,
found again by device, inode, size and change times and addressed by digest, so a changed file
is read again and two copies of one file share one entry. Past `--cache-mb` (default 768) the
least recently used scene is let go. It exits after `--idle-minutes` (default 15; 0 never)
without a request and logs to `daemon.log` beside its socket. `--no-daemon` answers in the
calling process. `bomcad daemon` runs it in the foreground; `--socket` picks another socket.

## info

What the scene file is: its format, SHA-256 digest, the unit and up axis it was read in, and what it holds. `bounds_mm` is the lowest and highest corner in world millimetres, +Z up.

```sh
bomcad -s examples/bracket/bracket.mesh info
```

```json
{
  "elapsed_ms": 1.700375,
  "ok": true,
  "result": {
    "bounds_mm": [
      [0.0, 0.0, 0.0],
      [120.0, 80.0, 59.79999923706055]
    ],
    "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
    "features": 0,
    "file_units": "mm",
    "file_up": "z",
    "format": "payload",
    "frame": "world millimetres, +Z up",
    "load_ms": 1.6856250000000002,
    "meta": {
      "src": "9d71d137d0e3fcb764f91518a141b3229aac15771f4517dda456517b4a3b6d03"
    },
    "resident": false,
    "scene": "examples/bracket/bracket.mesh",
    "solids": 10,
    "triangles": 11076,
    "units": "mm"
  }
}
```

## where

Solids by name or `#index`: world bounds, size, colour (linear RGB), triangle and face counts. Names match ignoring case, an exact name beats a partial one, and an empty pattern lists every solid. `body::feature` lists that feature instead.

```sh
bomcad -s examples/bracket/bracket.mesh where cover
```

```json
{
  "elapsed_ms": 0.032334,
  "ok": true,
  "result": {
    "data": {
      "parts": [
        {
          "color": [0.6920710802078247, 0.2632734179496765, 0.01960664801299572],
          "faces": 6,
          "id": "#3",
          "max_mm": [60.0, 75.0, 59.79999923706055],
          "min_mm": [10.0, 5.0, 56.79999923706055],
          "name": "cover",
          "size_mm": [50.0, 70.0, 3.0],
          "triangles": 12
        }
      ],
      "scene_solids": 10,
      "scene_triangles": null,
      "selected_triangles": 12
    },
    "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
    "format": "payload",
    "frame": "world millimetres, +Z up",
    "load_ms": 0.009209,
    "resident": true,
    "scene": "examples/bracket/bracket.mesh",
    "units": "mm"
  }
}
```

## around

Solids whose solid clearance to a part is at most `--within` mm (default 25), nearest first. Boxes are compared first; only solids whose boxes come that close are measured. A solid whose clearance cannot be measured is listed under `unresolved`, never dropped.

```sh
bomcad -s examples/bracket/bracket.mesh around carriage --within 2
```

```json
{
  "elapsed_ms": 2.036792,
  "ok": true,
  "result": {
    "data": {
      "candidate_solids": 2,
      "neighbors": [
        {
          "color": [0.34239163994789124, 0.36724647879600525, 0.4200332760810852],
          "distance_mm": 0.9999999999999991,
          "faces": 10,
          "gap": {
            "clearance_mm": 0.9999999999999991,
            "intersection_volume_mm3": 0.0,
            "point_a": [77.83223946212684, 55.0, 6.999999999999999],
            "point_b": [77.83223946212685, 55.0, 6.0],
            "surface_distance_mm": 0.9999999999999991,
            "surface_only": false,
            "unknown": [],
            "volume_error": null
          },
          "id": "#0",
          "max_mm": [120.0, 80.0, 6.0],
          "min_mm": [0.0, 0.0, 0.0],
          "name": "base_plate",
          "size_mm": [120.0, 80.0, 6.0],
          "triangles": 2332
        }
      ],
      "scene_solids": 10,
      "subject": {
        "color": [0.07323895394802094, 0.38005632162094116, 0.10048151016235352],
        "faces": 6,
        "id": "#4",
        "max_mm": [82.0, 55.0, 20.0],
        "min_mm": [72.0, 25.0, 7.0],
        "name": "carriage",
        "size_mm": [10.0, 30.0, 13.0],
        "triangles": 12
      },
      "unresolved": [],
      "within_mm": 2.0
    },
    "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
    "format": "payload",
    "frame": "world millimetres, +Z up",
    "load_ms": 0.006333,
    "resident": true,
    "scene": "examples/bracket/bracket.mesh",
    "units": "mm"
  }
}
```

## features

Named construction features (`body::feature`) with what made them and their bounds. The sample files carry none, so the list is empty.

```sh
bomcad -s examples/bracket/bracket.mesh features
```

```json
{
  "elapsed_ms": 0.015083,
  "ok": true,
  "result": {
    "data": {
      "features": [],
      "scope": "Named surfaces of a solid; a feature has no closed volume of its own."
    },
    "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
    "format": "payload",
    "frame": "world millimetres, +Z up",
    "load_ms": 0.008542000000000001,
    "resident": true,
    "scene": "examples/bracket/bracket.mesh",
    "units": "mm"
  }
}
```

## gap

Between two solids: the shortest distance between their surfaces with the closest point on each (`point_a`, `point_b`), the intersection volume, and the solid clearance. Clearance is 0 when the solids intersect or one is inside the other, even though the surfaces are apart. A value that cannot be measured (a solid that is not closed) is `null` and named under `unknown`, with the reason in `volume_error`. A feature selects surfaces only: its reply sets `surface_only` and gives no volume.

```sh
bomcad -s examples/bracket/bracket.mesh gap motor carriage
```

```json
{
  "elapsed_ms": 0.116916,
  "ok": true,
  "result": {
    "data": {
      "a": {
        "id": "#2",
        "name": "motor"
      },
      "b": {
        "id": "#4",
        "name": "carriage"
      },
      "gap": {
        "clearance_mm": 11.14999961853027,
        "intersection_volume_mm3": 0.0,
        "point_a": [72.0, 40.0, 31.14999961853027],
        "point_b": [72.0, 39.99999999999999, 20.0],
        "surface_distance_mm": 11.14999961853027,
        "surface_only": false,
        "unknown": [],
        "volume_error": null
      }
    },
    "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
    "format": "payload",
    "frame": "world millimetres, +Z up",
    "load_ms": 0.010458,
    "resident": true,
    "scene": "examples/bracket/bracket.mesh",
    "units": "mm"
  }
}
```

## overlap

The intersection volume of two solids in mm³, a solid inside another included. `null`, listed under `unknown`, when a solid is not closed.

```sh
bomcad -s examples/bracket/bracket.mesh overlap base_plate limit_switch
```

```json
{
  "elapsed_ms": 2.4507499999999998,
  "ok": true,
  "result": {
    "data": {
      "a": {
        "id": "#0",
        "name": "base_plate"
      },
      "b": {
        "id": "#5",
        "name": "limit_switch"
      },
      "unknown": [],
      "volume_mm3": 40.00000953674316
    },
    "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
    "format": "payload",
    "frame": "world millimetres, +Z up",
    "load_ms": 0.00825,
    "resident": true,
    "scene": "examples/bracket/bracket.mesh",
    "units": "mm"
  }
}
```

## move

Tries a translation in mm and lists every solid the moved part would then intersect, with the volume. Nothing changes. `--against` tests one solid only; `--min-volume` (default 1e-6 mm³) hides contact residue. `unknown` lists solids that could not be tested and `complete` says whether there were none.

```sh
bomcad -s examples/bracket/bracket.mesh move cover --by 0 0 -2
```

```json
{
  "elapsed_ms": 3.8047910000000003,
  "ok": true,
  "result": {
    "data": {
      "bounds_mm": [
        [10.0, 5.0, 54.79999923706055],
        [60.0, 75.0, 57.79999923706055]
      ],
      "complete": true,
      "min_volume_mm3": 1e-06,
      "overlaps": [
        {
          "part": {
            "id": "#1",
            "name": "bracket"
          },
          "volume_mm3": 700.0000000000001
        }
      ],
      "part": {
        "id": "#3",
        "name": "cover"
      },
      "translation_mm": [0.0, 0.0, -2.0],
      "unknown": []
    },
    "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
    "format": "payload",
    "frame": "world millimetres, +Z up",
    "load_ms": 0.008749999999999999,
    "resident": true,
    "scene": "examples/bracket/bracket.mesh",
    "units": "mm"
  }
}
```

## section

Cuts a part with the plane normal·point = offset. Each segment is one triangle's crossing, in mm, with its triangle and face; segments are not joined into outlines. Triangles lying in the plane are listed in `coplanar_triangles`.

```sh
bomcad -s examples/bracket/bracket.mesh section carriage --normal 0 0 1 --offset 10
```

```json
{
  "elapsed_ms": 0.031416,
  "ok": true,
  "result": {
    "data": {
      "part": {
        "id": "#4",
        "name": "carriage"
      },
      "section": {
        "coplanar_triangles": [],
        "normal": [0.0, 0.0, 1.0],
        "offset_mm": 10.0,
        "segments": [
          {
            "face": 0,
            "points": [
              [72.0, 48.07692307692308, 10.0],
              [72.0, 25.0, 10.0]
            ],
            "triangle": 0
          },
          {
            "face": 0,
            "points": [
              [72.0, 55.0, 10.0],
              [72.0, 48.07692307692308, 10.0]
            ],
            "triangle": 1
          },
          "… 6 more"
        ]
      }
    },
    "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
    "format": "payload",
    "frame": "world millimetres, +Z up",
    "load_ms": 0.006833,
    "resident": true,
    "scene": "examples/bracket/bracket.mesh",
    "units": "mm"
  }
}
```

## ray

The nearest surface hit along a ray: distance in mm, point, surface normal, the solid, triangle and face. The direction need not be unit length. `--part` tests one solid or feature; `--max-distance` (default 1e6 mm) bounds the search. `closest` is `null` on a miss.

```sh
bomcad -s examples/bracket/bracket.mesh ray --origin 77 40 100 --direction 0 0 -1
```

```json
{
  "elapsed_ms": 0.028291,
  "ok": true,
  "result": {
    "data": {
      "closest": {
        "hit": {
          "distance_mm": 63.849998474121094,
          "face": 10,
          "normal": [0.0, -0.021823668413967233, 0.9997618353872874],
          "point": [77.0, 40.0, 36.150001525878906],
          "triangle": 949
        },
        "part": {
          "id": "#2",
          "name": "motor"
        }
      }
    },
    "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
    "format": "payload",
    "frame": "world millimetres, +Z up",
    "load_ms": 0.009792,
    "resident": true,
    "scene": "examples/bracket/bracket.mesh",
    "units": "mm"
  }
}
```

## render

Draws the scene on the GPU (Metal on a Mac, Vulkan elsewhere) and writes a PNG, through the daemon's warm renderer. `--look` frames the solid set with a hue per body, labels, legend, grid and scale bar; `--only`, `--xray`, `--highlight`, `--near`, `--section`, `--views` and the other flags are listed by `bomcad render --help`. `--list` names every body and its box without drawing. The report says what was drawn and from where.

```sh
bomcad -s examples/bracket/bracket.mesh render /tmp/bracket.png --look --view iso
```

```json
{
  "elapsed_ms": 195.662541,
  "ok": true,
  "result": {
    "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
    "reports": [
      {
        "adapter": "Apple M3",
        "bodies": {
          "dropped": [],
          "ghost": [],
          "hidden": [],
          "highlight": [],
          "shell": [],
          "solid": [
            "base_plate",
            "bracket",
            "carriage",
            "cover",
            "limit_switch",
            "motor",
            "screw_1",
            "screw_2",
            "screw_3",
            "screw_4"
          ],
          "xray": []
        },
        "bytes": 259021,
        "camera": {
          "aspect": 1.2727272727272727,
          "far": 306.1282802978129,
          "fov": 45.0,
          "height": 1100,
          "near": 52.41982481386695,
          "position": [146.60254037844388, -46.60254037844388, 116.50253999697415],
          "projection": "perspective",
          "screen_up": [-0.4082482904638629, 0.4082482904638629, 0.8164965809277258],
          "target": [60.0, 40.0, 29.899999618530273],
          "up": [0.0, 0.0, 1.0],
          "view_proj": [
            1.3412981852180017,
            -0.985598559653489,
            -0.6966391589092442,
            -0.5773502691896258,
            1.3412981852180017,
            0.985598559653489,
            0.6966391589092442,
            0.5773502691896258,
            0.0,
            1.971197119306978,
            -0.6966391589092442,
            -0.5773502691896258,
            -134.12981852180016,
            -39.22682192225686,
            152.5039400322142,
            178.80977821232074
          ],
          "width": 1400
        },
        "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
        "gaps": [],
        "height": 1100,
        "legend": [
          "9d71d137d0e3fcb764f91518a141b3229aac15771f4517dda456517b4a3b6d03",
          "persp zoom 2.5  cam 1,-1,1  up 0,0,1  target 60.0,40.0,29.9",
          "10 solid  0 ghost (edges only)  0 hidden   0.113 mm/px"
        ],
        "mm_per_px": 0.11296733519266236,
        "ms": {
          "build": 1.37,
          "draw": 22.96,
          "encode": 4.47,
          "gpu_init": 135.61,
          "materials": 14.78,
          "plan": 0.0,
          "post": 14.34,
          "total": 193.78,
          "upload": 0.12
        },
        "out": "/tmp/bracket.png",
        "picks": [],
        "rays": [],
        "selected": [],
        "text": [
          "",
          "wrote /tmp/bracket.png  (1400x1100)",
          "  view      iso  cam 1,-1,1  up 0,0,1",
          "  framing   perspective, zoom 2.5  target 60,40,29.9  0.1130 mm/px  scale bar 50 mm",
          "  subject   x[0,120] y[0,80] z[0,59.8]  (the solid set's box — what framed the shot)",
          "  frame     covers world lo 29.45,-41.28,-20.83 → hi 90.55,121.28,80.63 at the target plane",
          "  bodies    10 solid   0 x-ray   0 ghost (edges only)   0 hidden"
        ],
        "width": 1400
      }
    ],
    "scene": "examples/bracket/bracket.mesh",
    "text": [
      "",
      "wrote /tmp/bracket.png  (1400x1100)",
      "  view      iso  cam 1,-1,1  up 0,0,1",
      "  framing   perspective, zoom 2.5  target 60,40,29.9  0.1130 mm/px  scale bar 50 mm",
      "  subject   x[0,120] y[0,80] z[0,59.8]  (the solid set's box — what framed the shot)",
      "  frame     covers world lo 29.45,-41.28,-20.83 → hi 90.55,121.28,80.63 at the target plane",
      "  bodies    10 solid   0 x-ray   0 ghost (edges only)   0 hidden"
    ]
  }
}
```

## convert

Writes the scene as binary glTF (`.glb`) or as a `.mesh` scene file, read here and written out.

```sh
bomcad -s examples/bracket/bracket.mesh convert /tmp/bracket.glb
```

```json
{
  "elapsed_ms": 2.62175,
  "ok": true,
  "result": {
    "bytes": 411396,
    "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
    "format": "glb",
    "out": "/tmp/bracket.glb",
    "scene": "examples/bracket/bracket.mesh",
    "solids": 10,
    "triangles": 11076
  }
}
```

## request

Sends one request as the socket protocol reads it: `op` plus the question's fields. For a scene question `scene` may be an alias or a path; without it the default scene is used. Any other op of [`API.md`](../service/API.md), and a scene question that names `project` and `name`, goes to the engine as written and prints its reply unchanged; a project stays open in the daemon between calls.

```sh
bomcad request '{"op": "gap", "a": "#2", "b": "#4", "scene": "examples/bracket/bracket.mesh"}'
```

```json
{
  "elapsed_ms": 0.144875,
  "ok": true,
  "result": {
    "data": {
      "a": {
        "id": "#2",
        "name": "motor"
      },
      "b": {
        "id": "#4",
        "name": "carriage"
      },
      "gap": {
        "clearance_mm": 11.14999961853027,
        "intersection_volume_mm3": 0.0,
        "point_a": [72.0, 40.0, 31.14999961853027],
        "point_b": [72.0, 39.99999999999999, 20.0],
        "surface_distance_mm": 11.14999961853027,
        "surface_only": false,
        "unknown": [],
        "volume_error": null
      }
    },
    "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
    "format": "payload",
    "frame": "world millimetres, +Z up",
    "load_ms": 0.012583,
    "resident": true,
    "scene": "examples/bracket/bracket.mesh",
    "units": "mm"
  }
}
```

## check

Checks the rules in a rules file (default `bomcad.rules.toml` beside `bomcad.toml`). A rule holds a `gap` to `min`/`max` mm of solid clearance, an `overlap` to `max` mm³ (globs `*` and `?` on both sides, every pair whose boxes touch, minus `allow` pairs), or a `move` by `by` mm to `max` mm³ against `against` (default every other solid), testing `steps` positions along the way (default 1: the end position only). A value meets its limit within a tolerance of 1e-6 (mm or mm³), stated as `tolerance` in the result, so a gap designed as exactly 1 mm passes `min = 1.0`.

Exit 0: every rule ran and passed. 1: a rule failed (this wins over 3). 2: the rules file or the scene could not be read. 3: a rule could not be measured (a selector matched nothing, or a solid is not closed). `--text` prints one line per rule; `--pictures DIR` draws one PNG per failed rule when the renderer is built in.

```sh
bomcad check crates/cli/examples/bracket.rules.toml --text
```

```text
PASS     the carriage clears the plate   1.000 mm (min 1.0)
FAIL     no part cuts into another       base_plate ∩ limit_switch 40.000 mm³ (max 0.001), 1 of 5 pairs
PASS     the cover lifts straight off    no pair touches 0.000 mm³ (max 0.0), 0 of 0 pairs
2 passed, 1 failed, 0 unknown · scene examples/bracket/bracket.mesh 66d5a7e74fdd · exit 1
```

Exit status 1.

## check (JSON)

The same check as JSON, the default: every rule with `status` (`pass`, `fail` or `unknown`), the measured `value`, the closest points or the worst pairs, and the scene digest.

```sh
bomcad check crates/cli/examples/bracket.rules.toml
```

```json
{
  "elapsed_ms": 10.539542,
  "ok": true,
  "result": {
    "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
    "failed": 1,
    "load_ms": 0.010332999999999998,
    "passed": 2,
    "resident": true,
    "rules": [
      {
        "kind": "gap",
        "name": "the carriage clears the plate",
        "pairs_checked": 1,
        "pairs_failing": 0,
        "rule": {
          "gap": [
            "carriage",
            "base_plate"
          ],
          "min": 1.0,
          "name": "the carriage clears the plate"
        },
        "status": "pass",
        "unit": "mm",
        "unknown": [],
        "value": 0.9999999999999991,
        "worst": {
          "a": {
            "id": "#4",
            "name": "carriage"
          },
          "b": {
            "id": "#0",
            "name": "base_plate"
          },
          "measure": "clearance_mm",
          "point_a": [77.83223946212684, 55.0, 6.999999999999999],
          "point_b": [77.83223946212685, 55.0, 6.0],
          "surface_distance_mm": 0.9999999999999991,
          "value": 0.9999999999999991
        }
      },
      {
        "kind": "overlap",
        "name": "no part cuts into another",
        "pairs_checked": 5,
        "pairs_failing": 1,
        "rule": {
          "allow": [
            [
              "screw_*",
              "*"
            ]
          ],
          "max": 0.001,
          "name": "no part cuts into another",
          "overlap": [
            "*",
            "*"
          ]
        },
        "status": "fail",
        "unit": "mm3",
        "unknown": [],
        "value": 40.00000953674316,
        "worst": {
          "a": {
            "id": "#0",
            "name": "base_plate"
          },
          "b": {
            "id": "#5",
            "name": "limit_switch"
          },
          "translation_mm": [0.0, 0.0, 0.0],
          "volume_mm3": 40.00000953674316
        },
        "worst_pairs": [
          {
            "a": {
              "id": "#0",
              "name": "base_plate"
            },
            "b": {
              "id": "#5",
              "name": "limit_switch"
            },
            "translation_mm": [0.0, 0.0, 0.0],
            "volume_mm3": 40.00000953674316
          }
        ]
      },
      {
        "kind": "move",
        "moved": {
          "id": "#3",
          "name": "cover"
        },
        "name": "the cover lifts straight off",
        "pairs_checked": 0,
        "pairs_failing": 0,
        "rule": {
          "by": [0.0, 0.0, 40.0],
          "max": 0.0,
          "move": "cover",
          "name": "the cover lifts straight off",
          "steps": 8
        },
        "status": "pass",
        "translation_mm": [0.0, 0.0, 40.0],
        "unit": "mm3",
        "unknown": [],
        "value": 0.0,
        "worst": null,
        "worst_pairs": []
      }
    ],
    "rules_file": "crates/cli/examples/bracket.rules.toml",
    "scene": "examples/bracket/bracket.mesh",
    "tolerance": 1e-06,
    "unknown": 0
  }
}
```

Exit status 1.

## open

Opens a project folder (default: the folder of the nearest `bomcad.toml`, else the working
directory) and prints what it holds: its places, its parts by kind, and every problem with its
file and line. `--config FILE` reads the manifest from another file. `--json` prints the
`project.open` reply.

```sh
bomcad open examples/pump-mount
```

```text
Pump mount (pump-mount) · /path/to/bomcad/examples/pump-mount
places: parts, checks, changes, guides
parts: 7 (assembly 1, bought 2, made 3, tool 1) · with a model 5 · with a print 1
fits 2 · rules 3 · changes 1 · guides 1 · files 14 · read in 9.9 ms
catalog: parts.json
problems: none
```

A problem reads `  FILE:LINE KEY: message`, as `  parts.json:4 bom: part a lists "b" in its bom, and no part has that id`.

## parts

The project's parts in the sections of the app's sidebar: the roots first, then by kind with a
catalog or by folder without one. `QUERY` keeps the parts whose id, name, description, alias,
maker number or model file holds it, ignoring case. Each line is the name a link uses, the
kind, the views it has, and its title.

```sh
bomcad --root examples/pump-mount parts screw
```

```text
Bought
  PM-0005  bought                 Screw, M4 × 10, socket head
Tools
  PM-0007  tool                   Drill jig
```

`--link` prints one link per part that has a view.

## link

`bomcad link VIEW [NAME] [KEY=VALUE…]` prints the link to a view ([`LINKS.md`](../link/LINKS.md)).
Options are the link's keys, written without percent-encoding. Inside a project the name is
looked up first (a name that finds nothing is an error with the nearest names), and the link
gets `in` and the project's `id`. `--direct` writes the `bomcad:` carrier.

```sh
bomcad --root examples/pump-mount link 3d PM-0003 highlight=bracket cam=1,-1,0.6
bomcad --root examples/pump-mount --direct link fit pump-on-bracket pose=apart
```

```text
https://bomcad.com/open#3d/PM-0003?in=/path/to/bomcad/examples/pump-mount&project=pump-mount&cam=1,-1,0.6&highlight=bracket
bomcad:fit/pump-on-bracket?in=/path/to/bomcad/examples/pump-mount&project=pump-mount&pose=apart
```

## checks

Measures the project's checks: each rule of the rules file, each `[[fit]]`, the catalog holding
together, each print against its model, and the solids an assembly's bom accounts for. `--id`
measures one. Exit 0: all pass. 1: a check failed. 2: the project could not be opened. 3: a check
could not be measured.

```sh
bomcad --root examples/bracket checks
```

```text
PASS        rule:motor-clears-the-cover-by-1-5-mm                motor clears the cover by 1.5 mm · 2.000 mm (min 1.5)
PASS        rule:carriage-rides-1-mm-above-the-plate             carriage rides 1 mm above the plate · 1.000 mm (min 1.0)
FAIL        rule:no-part-cuts-into-another                       no part cuts into another · base_plate ∩ limit_switch 40.000 mm³ (max 0.001), 1 of 13 pairs
FAIL        rule:carriage-can-travel-12-5-mm-toward-the-bracket  carriage can travel 12.5 mm toward the bracket · carriage ∩ bracket 195.000 mm³ (max 0.0), 1 of 2 pairs
UNMEASURED  rule:the-encoder-clears-the-motor                    the encoder clears the motor · no solid matches "encoder"; use bomcad where to list names
2 passed, 2 failed, 1 unmeasured
```

Exit status 1.

## links

With `--link`, a command prints the link to what it showed instead of its answer: `gap` and
`overlap` the fit of the two solids, `where`, `around`, `move` and `ray` the scene with the
solids they named highlighted, `section` the scene cut by the plane, `info` the scene, `render`
(without drawing) the scene from the picture's camera with its `only`, `hide`, `xray`, `ghost`,
`highlight`, `select`, `section` and `clip`, `check` every check, and `open`, `parts` and
`checks` their places. The scene is named from the folder of the nearest `bomcad.toml`, else
from its own folder.

```sh
bomcad --root examples/pump-mount --link gap pump bracket
bomcad --root examples/pump-mount --link render out.png --view top --only pump,cover
```

```text
https://bomcad.com/open#fit/pump+bracket?in=/path/to/bomcad/examples/pump-mount&project=pump-mount
https://bomcad.com/open#3d/cad/pump-mount.mesh?in=/path/to/bomcad/examples/pump-mount&project=pump-mount&camera=top&only=pump,cover
```

## pick

Pick text: `compose` writes typed picks as text, `link` turns text into a viewer URL, `read` locates each pick on the scene, `demo` prints one pick of every kind. Text replies print as they stand; `read --json` prints the JSON envelope.

```sh
bomcad pick demo
```

```text
file: models/bracket.step
edge: x=-10.000 y=-5.000 z=-2.000 → x=7.000 y=-5.000 z=-2.000 · len 17.000 · straight · dir x=1.000 y=0.000 z=0.000
edge: x=7.000 y=5.000 z=-2.000 → x=10.000 y=2.000 z=-2.000 · len 4.712 · arc r=3.000 · center x=7.000 y=2.000 z=-2.000 · axis x=0.000 y=0.000 z=1.000
edge: circle ⌀4.000 · center x=0.000 y=0.000 z=2.000 · circumference 12.566 · axis x=0.000 y=0.000 z=1.000
faceA: plane · n x=0.000 y=0.000 z=1.000 · thru x=0.000 y=0.000 z=2.000
sources: unknown provenance; bracket.rs:8 · union · via import at unknown source
faceB: cylinder · r=2.000 · axis x=0.000 y=0.000 z=0.000 · dir x=0.000 y=0.000 z=1.000
face: curved · near x=12.500 y=-3.250 z=40.000
click: x=1.000 y=-2.500 z=3.750 "the click · 3.75 up"
face: x=0.000 y=0.000 z=2.000
box: x=-10.000 y=-5.000 z=-2.000 to x=-6.000 y=5.000 z=2.000 "the far end"
solid: bracket
view: az=-70 el=25
```

## mcp

Serves the tools over MCP: newline-delimited JSON-RPC on stdin and stdout, nothing else on stdout. Tools: `bomcad_where`, `bomcad_around`, `bomcad_features`, `bomcad_gap`, `bomcad_overlap`, `bomcad_move`, `bomcad_section`, `bomcad_ray`, each taking optional `scene` (alias or path) and `root` (directory to find `bomcad.toml` from). Questions go to the shared daemon, or stay in the process with `--no-daemon`.

```sh
printf '%s\n' '{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}' '{"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "bomcad_gap", "arguments": {"a": "motor", "b": "carriage", "scene": "examples/bracket/bracket.mesh"}}}' | bomcad mcp
```

```json
{"id":1,"jsonrpc":"2.0","result":{"capabilities":{"tools":{"listChanged":false}},"instructions":"Geometry instruments over CAD exports: names and world bounds, gaps, overlaps, trial moves, sections and rays, in mm and mm³, world frame +Z up. Each reply names the digest of the file it measured. Without `scene` a call measures the default scene of the bomcad.toml found from the directory this server started in; `root` searches from another directory.","protocolVersion":"2024-11-05","serverInfo":{"name":"bomcad","version":"0.1.0"}}}
{"id":3,"jsonrpc":"2.0","result":{"content":[{"text":"{\"elapsed_ms\":0.11883300000000001,\"ok\":true,\"result\":{\"data\":{\"a\":{\"id\":\"#2\",\"name\":\"motor\"},\"b\":{\"id\":\"#4\",\"name\":\"carriage\"},\"gap\":{\"clearance_mm\":11.14999961853027,\"intersection_volume_mm3\":0.0,\"point_a\":[72.0,40.0,31.14999961853027],\"point_b\":[72.0,39.99999999999999,20.0],\"surface_distance_mm\":11.14999961853027,\"surface_only\":false,\"unknown\":[],\"volume_error\":null}},\"digest\":\"66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77\",\"format\":\"payload\",\"frame\":\"world millimetres, +Z up\",\"load_ms\":0.009917,\"resident\":true,\"scene\":\"examples/bracket/bracket.mesh\",\"units\":\"mm\"}}","type":"text"}],"isError":false,"structuredContent":{"elapsed_ms":0.11883300000000001,"ok":true,"result":{"data":{"a":{"id":"#2","name":"motor"},"b":{"id":"#4","name":"carriage"},"gap":{"clearance_mm":11.14999961853027,"intersection_volume_mm3":0.0,"point_a":[72.0,40.0,31.14999961853027],"point_b":[72.0,39.99999999999999,20.0],"surface_distance_mm":11.14999961853027,"surface_only":false,"unknown":[],"volume_error":null}},"digest":"66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77","format":"payload","frame":"world millimetres, +Z up","load_ms":0.009917,"resident":true,"scene":"examples/bracket/bracket.mesh","units":"mm"}}}}
```

## status

The resident daemon's state: build, process, configuration and the scenes it holds, with their estimated memory. Starts nothing.

```sh
bomcad status
```

```json
{
  "elapsed_ms": 0.013708,
  "ok": true,
  "result": {
    "build_id": "cb0fe1d6e9e8546c90f6ac39edae6adfc00ecc07b5817a1e815379e9a4db1272",
    "cache": {
      "cache_budget_bytes": 805306368,
      "estimated_resident_bytes": 2643928,
      "resident_scenes": 1,
      "scene_loads": 1,
      "scenes": [
        {
          "estimated_bytes": 2643928,
          "key": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77|-|-",
          "solids": 10
        }
      ]
    },
    "configuration": {
      "cache_mb": 768
    },
    "pid": 46374,
    "protocol": 1,
    "render": {
      "adapter": "Apple M3",
      "scenes": [
        {
          "bodies": 10,
          "bytes": 848488,
          "digest": "66d5a7e74fdda12893b99e3af6096cdedc9d2d0f7b4b7625cde99981856bef77",
          "on_gpu": true,
          "solids": 10
        }
      ]
    }
  }
}
```

## endpoint

This build's socket, executable and configuration, and whether a daemon answers there. Starts nothing.

```sh
bomcad endpoint
```

```json
{
  "elapsed_ms": 0.08429199999999999,
  "ok": true,
  "result": {
    "build_id": "cb0fe1d6e9e8546c90f6ac39edae6adfc00ecc07b5817a1e815379e9a4db1272",
    "configuration": {
      "cache_mb": 768
    },
    "executable": "target/release/bomcad",
    "running": true,
    "socket": "/tmp/bomcad-501/engine-1e835cf25ac9b7ea.sock"
  }
}
```

## stop

Stops the resident daemon.

```sh
bomcad stop
```

```json
{
  "elapsed_ms": 0.004,
  "ok": true,
  "result": {
    "stopping": true
  }
}
```

## stop (none running)

With no daemon running:

```sh
bomcad stop
```

```json
{
  "elapsed_ms": 0.100542,
  "ok": true,
  "result": {
    "running": false,
    "socket": "/tmp/bomcad-501/engine-1e835cf25ac9b7ea.sock"
  }
}
```
