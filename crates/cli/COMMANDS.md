# bomcad commands

Start with `bomcad reference`: it prints what an agent reads when it connects over MCP, and the
topics `bomcad reference TOPIC` prints in full (`project`, `rules`, `links`, `picks`).

Every command prints a short answer for a person or an agent: one line per fact, each number
with its unit. `--json` prints the whole reply instead, as one JSON object:
`{"ok":true,"elapsed_ms":N,"result":{...}}`, or `{"ok":false,"error":...}`. Without `--json` an
error is one line on stderr, starting `error:`, with what to do next; the exit status is 1.
Lengths are millimetres and volumes cubic millimetres, in the world frame (+Z up). Every scene
reply names the file's SHA-256 `digest`. Every command that shows a thing prints the link to it
instead with `--link` ([links](#links)); `--direct` writes `bomcad:` links.

Each CAD tool an AI assistant gets is also a command of the same name, with the same answer
([agent tools as commands](#agent-tools-as-commands)): `project`, `parts`, `link`,
`checks` and `pick read` are commands of their own.

The examples measure the bracket sample, `examples/bracket/bracket.mesh` in
[Bomcad's source](https://github.com/derekbreden/bomcad), from the source folder. Most show the
`--json` reply, with long arrays cut to their first two entries (`… N more`).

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

A `--scene` that is neither a `[scenes]` name nor a file from the working directory is looked
up in the project, read with the manifest `--config` gives when it gives one, as every name is
([`LINKS.md`](../link/LINKS.md#how-a-name-is-found)): a
part's id or name draws its first model, and `pump-mount`, `cad/pump-mount` or `Pump mount`
all find the sample's assembly. A name it cannot find, or finds twice, is an error that says so.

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

```text
examples/bracket/bracket.mesh · payload · mm, +Z up · 10 solids · 11076 triangles · bounds 0 0 0 to 120 80 59.8 mm · digest 66d5a7e74fdd
```

```sh
bomcad --json -s examples/bracket/bracket.mesh info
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
bomcad --json -s examples/bracket/bracket.mesh where cover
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
bomcad --json -s examples/bracket/bracket.mesh around carriage --within 2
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
bomcad --json -s examples/bracket/bracket.mesh features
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

Between two solids: the shortest distance between their surfaces with the closest point on each (`point_a`, `point_b`), the intersection volume, and the solid clearance. Clearance is 0 when the solids touch, intersect, or one is inside the other, even though the surfaces are apart. Where the surfaces meet, `point_a` and `point_b` are a point of the contact, and when faces lie against each other `normal_a` is the outward normal of `a`'s face there. A value that cannot be measured (a solid that is not closed) is `null` and named under `unknown`, with the reason in `volume_error`. A feature selects surfaces only: its reply sets `surface_only` and gives no volume.

With a glob (`*`, `?`) on either side, as a rules file writes them, `gap` measures every pair of different solids the two sides name and answers with the least clearance: the pair (`a`, `b`) and its `gap`, `pairs_named`, `pairs_measured` (pairs whose boxes lie no farther apart than the least clearance found), `pairs_at_least` (how many pairs share that least clearance) and `unknown` (pairs that could not be measured). A glob that matches nothing is an error.

```sh
bomcad -s examples/bracket/bracket.mesh gap motor carriage
bomcad -s examples/bracket/bracket.mesh gap motor bracket
bomcad -s examples/bracket/bracket.mesh gap base_plate limit_switch
bomcad -s examples/bracket/bracket.mesh gap 'screw_*' base_plate
```

```text
motor to carriage: clearance 11.15 mm, from 72 40 31.15 on motor to 72 40 20 on carriage
motor and bracket touch, sharing no volume: at 55 61.15 50.8, where motor's surface faces +X
base_plate and limit_switch cut into each other: they share 40 mm³; their surfaces cross at 80 15 6
least clearance among the 4 pairs of "screw_*" and "base_plate":
screw_3 to base_plate: clearance 0.2 mm, from 24.739 71.989 6 on screw_3 to 24.725 72.188 6 on base_plate
```

```sh
bomcad --json -s examples/bracket/bracket.mesh gap motor carriage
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
        "normal_a": null,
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

With a glob (`*`, `?`) on either side, as a rules file writes them, `overlap` answers for every pair of different solids the two sides name, each once: `overlaps` lists each pair that cuts in (more than 1e-6 mm³) with its volume, worst first; `pairs_named` counts the pairs, `pairs_measured` those whose boxes touch (the rest cannot share volume), and `unknown` the pairs that could not be measured, with the reason. `bomcad overlap '*' '*'` answers whether anything in the model collides. A glob that matches nothing is an error that says how to list the names.

```sh
bomcad -s examples/bracket/bracket.mesh overlap '*' '*'
bomcad -s examples/bracket/bracket.mesh overlap motor '*'
```

```text
1 of the 45 pairs of "*" and "*" cut in, worst first (13 pairs with touching boxes measured):
  base_plate ∩ limit_switch  40 mm³
no pair cuts in: of the 9 pairs of "motor" and "*", 2 have touching boxes and none of them share volume
```

```sh
bomcad --json -s examples/bracket/bracket.mesh overlap base_plate limit_switch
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

Tries a translation in mm, written `move PART X Y Z` or `move PART --by X Y Z`, and lists every solid the moved part would then intersect, with the volume. Nothing changes. `--against` tests one solid only; `--min-volume` (default 1e-6 mm³) hides contact residue. `unknown` lists solids that could not be tested and `complete` says whether there were none.

```sh
bomcad --json -s examples/bracket/bracket.mesh move cover --by 0 0 -2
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

Cuts a part with the plane normal·point = offset, written `section PART NX NY NZ OFFSET` or `section PART --normal NX NY NZ --offset OFFSET`. Each segment is one triangle's crossing, in mm, with its triangle and face; segments are not joined into outlines. Triangles lying in the plane are listed in `coplanar_triangles`.

```sh
bomcad --json -s examples/bracket/bracket.mesh section carriage --normal 0 0 1 --offset 10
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

The nearest surface hit along a ray, written `ray X Y Z DX DY DZ` or `ray --origin X Y Z --direction DX DY DZ`: distance in mm, point, the surface's outward normal there (from its triangle's winding), the solid, triangle and face. `leaving` is true when the ray passes out of the solid there, as the first hit of a ray that starts inside a solid does. The direction need not be unit length. `--part` tests one solid or feature; `--max-distance` (default 1e6 mm) bounds the search. `closest` is `null` on a miss.

```sh
bomcad -s examples/bracket/bracket.mesh ray 77 40 100 0 0 -1
bomcad -s examples/bracket/bracket.mesh ray 35 40 59.7 0 0 -1
```

```text
hits motor at 77 40 36.15, 63.85 mm along the ray · outward normal 0 -0.022 1, facing 0 -0.022 1
starts inside cover and leaves it at 35 40 56.8, 2.9 mm along the ray · outward normal 0 0 -1, facing down (-Z)
```

```sh
bomcad --json -s examples/bracket/bracket.mesh ray --origin 77 40 100 --direction 0 0 -1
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
          "leaving": false,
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

Draws the scene on the GPU (Metal on a Mac, Vulkan elsewhere) and writes a PNG, through the daemon's warm renderer. The file is read a solid at a time onto the GPU and let go after the picture, so a large assembly costs about what showing it does; `--pick` and `--ray` read the scene whole. `--look` frames the solid set with a hue per body, labels, legend, grid and scale bar; `--only`, `--xray`, `--highlight`, `--near`, `--section`, `--views` and the other flags are listed by `bomcad render --help`. `--list` names every body and its box without drawing. Every picture of `--jobs` is drawn from one reading of the file, as one `render` request whose `jobs` holds them all. The report says what was drawn and from where.

```sh
bomcad --json -s examples/bracket/bracket.mesh render /tmp/bracket.png --look --view iso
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

Writes the scene as binary glTF (`.glb`) or as a `.mesh` scene file, read here and written out. `digest` is the file read; `out_digest` is the file written, which `bomcad -s OUT info` reports as its own.

```sh
bomcad --json -s examples/bracket/bracket.mesh convert /tmp/bracket.glb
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

Sends one request as the socket protocol reads it: `op` plus the question's fields, and prints the reply as JSON, since a request is already the protocol. For a scene question `scene` may be an alias or a path; without it the default scene is used. Any other op, and a scene question that names `project` and `name`, goes to the engine as written and prints its reply unchanged; a project stays open in the daemon between calls. `bomcad reference requests` lists every op with its fields and its reply; an op the engine does not answer is an error that lists every op.

```sh
bomcad --json request '{"op": "gap", "a": "#2", "b": "#4", "scene": "examples/bracket/bracket.mesh"}'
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
        "normal_a": null,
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

## The rules file

What must stay true of a model, as `bomcad.rules.toml` beside `bomcad.toml` (`[rules] file`
names another). Each `[[rule]]` holds one `gap`, `overlap` or `move`. This one, for
`examples/bracket`, has one rule of each:

```toml
scene = "bracket"                      # a [scenes] name or a path from this file's folder; default: the project's scene

[[rule]]
name = "carriage rides 1 to 1.5 mm above the plate"
gap = ["carriage", "base_plate"]       # solid clearance between the two
min = 1.0                              # mm, at least
max = 1.5                              # mm, at most

[[rule]]
name = "no part cuts into another"
overlap = ["*", "*"]                   # every pair of the solids named, each once
max = 0.001                            # mm³ any one pair may share
allow = [["screw_*", "*"]]             # pairs meant to cut in: screws pass through what they fasten

[[rule]]
name = "the cover lifts straight off"
move = "cover"                         # one solid, moved without changing anything
by = [0.0, 0.0, 40.0]                  # mm
steps = 8                              # positions tested along the way, the last at the full move
against = "*"                          # what it must not cut into
max = 0.0                              # mm³ it may cut into, at any position
```

| Key | Rule | Meaning |
| --- | --- | --- |
| `scene` | | The model the rules measure. Default: the project's `scene`. |
| `name` | every | Required, unique. The rule's check is `rule:` and its name in lower-case words joined by `-`. |
| `gap` | gap | Two selectors. With a glob on a side, every pair named must hold the limits. |
| `min`, `max` | gap | Solid clearance in mm: at least `min`, at most `max`; one of them is required. Clearance is 0 when the solids touch or cut in. |
| `overlap` | overlap | Two selectors; every pair of different solids they name is checked once, measured when their boxes touch. |
| `max` | overlap, move | Required. The most mm³ any one pair may share. |
| `allow` | overlap | Pairs of selectors left out, either way round. |
| `move` | move | One solid. |
| `by` | move | Required. The translation `[x, y, z]` in mm. |
| `against` | move | A selector: what the moved solid must not cut into. Default `"*"`, every other solid. |
| `steps` | move | Positions tested along `by`, evenly spaced, 1 to 1000. Default 1, the end position only. |

A selector is a solid's name ignoring case (an exact name beats a partial one, and it must name
one solid), `#index` (`#3` is the fourth solid), `body::feature` in a `gap` (surfaces only), or a
glob: `*` matches any run of characters and `?` one, over the whole name, ignoring case. A value
meets its limit within a tolerance of 1e-6 (mm or mm³), stated as `tolerance` in the result, so a
gap designed as exactly 1 mm passes `min = 1.0`. A file with a problem (a key no rule takes, a
rule without its limit, a name used twice) is refused whole, naming the line.

`bomcad overlap '*' '*'` and `bomcad gap` take the same globs, to ask once what a rule would
hold.

## check

Checks the rules in a rules file ([above](#the-rules-file); default `bomcad.rules.toml` beside `bomcad.toml`).

Exit 0: every rule ran and passed. 1: a rule failed (this wins over 3). 2: the rules file or the scene could not be read. 3: a rule could not be measured (a selector matched nothing, or a solid is not closed). It prints one line per rule; `--pictures DIR` draws one PNG per failed rule when the renderer is built in.

```sh
bomcad check crates/cli/examples/bracket.rules.toml
```

```text
PASS     the carriage clears the plate   1.000 mm (min 1.0)
FAIL     no part cuts into another       base_plate ∩ limit_switch 40.000 mm³ (max 0.001), 1 of the 5 pairs whose boxes touch cut in, of 15 pairs named
PASS     the cover lifts straight off    cover at 8 positions along 0 0 40 mm against 9 solids: none came within reach, so nothing is cut into (max 0.0 mm³)
2 passed, 1 failed, 0 unknown · scene examples/bracket/bracket.mesh 66d5a7e74fdd · exit 1
```

Exit status 1.

## check (JSON)

The same check with `--json`: every rule with `status` (`pass`, `fail` or `unknown`), the measured `value`, the closest points or the worst pairs, and the scene digest.

```sh
bomcad --json check crates/cli/examples/bracket.rules.toml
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

## project

Reads a project folder (default: the folder of the nearest `bomcad.toml`, else the working
directory) and prints what it holds: its places, its parts by kind, where its checks stand as
the engine already knows them (how many pass, fail and are unmeasured, the failing ids, and how
many are not measured yet; `bomcad checks` measures them), and every problem in its files with
the file and line. It opens no app and changes nothing. `--config FILE` reads the manifest from
another file. `--json` prints the `project.open` reply. The answer is about the folder as it is
now: the engine checks before every answer whether any file or folder it read changed, and
reads again what did.

```sh
bomcad project examples/pump-mount
```

```text
Pump mount (pump-mount) · /path/to/bomcad/examples/pump-mount
places: parts, checks, changes, guides
parts: 8 (assembly 1, bought 3, made 3, tool 1) · with a model 5 · with a print 1
fits 2 · rules 3 · changes 1 · guides 1 · files 17 · read in 4.0 ms
catalog: parts.json
checks: 1 pass, 0 fail, 0 unmeasured, 7 not measured yet; bomcad checks measures them now
problems in its files: none
```

A problem reads `  FILE:LINE KEY: message`, as `  parts.json:4 bom: part a lists "b" in its bom, and no part has that id`.

## parts

The project's parts in the sections of the app's sidebar: the roots first, then by kind with a
catalog or by folder without one. `QUERY` keeps the parts whose id, name, description, alias,
maker number or model file holds it, ignoring case. Each line is the name a link uses, the
kind, the views it has, and its title; a name longer than 32 characters is shown with `…` in
place of its middle (`--json` gives it whole).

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

`bomcad link VIEW [NAME] [KEY=VALUE…]` prints the link to a view; `bomcad reference links` gives
every view and option. Options are the link's keys, written without percent-encoding. Inside a
project the name is looked up first ([how](../link/LINKS.md#how-a-name-is-found): a name that
finds nothing is an error with the nearest names, one that finds two things an error naming
both) and written as given, and the link gets `in` and the project's `id`. A key no link knows is kept, as links keep
it, with a warning on stderr naming the nearest key. Inside a project the link is also checked
against what the app can show, with a warning on stderr and the link still written: a layer,
plate or time past the print's, and a solid named in `only`, `hide`, `xray`, `ghost`,
`highlight` or `select` that the model does not have (with the nearest name). A camera name or
value a link cannot hold is an error that lists the choices. `--direct` writes the `bomcad:`
carrier.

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
FAIL        rule:no-part-cuts-into-another                       no part cuts into another · base_plate ∩ limit_switch 40.000 mm³ (max 0.001), 1 of the 13 pairs whose boxes touch cut in, of 45 pairs named
FAIL        rule:carriage-can-travel-12-5-mm-toward-the-bracket  carriage can travel 12.5 mm toward the bracket · carriage ∩ bracket 195.000 mm³ (max 0.0): carriage at 25 positions along -12.5 0 0 mm against 9 solids, 2 came within reach, 1 cut in
UNMEASURED  rule:the-encoder-clears-the-motor                    the encoder clears the motor · no solid matches "encoder"; use bomcad where to list names
2 passed, 2 failed, 1 unmeasured
```

Exit status 1.

## links

With `--link`, a command prints the link to what it showed instead of its answer: `gap` and
`overlap` the fit of the two solids (with globs, of the pair found; the scene with them
highlighted when several pairs cut in), `where`, `around`, `move` and `ray` the scene with the
solids they named highlighted, `section` the scene cut by the plane, `info` the scene, `render`
(without drawing) the scene from the picture's camera with its `only`, `hide`, `xray`, `ghost`,
`highlight`, `select`, `section` and `clip`, `check` every check, and `project`, `parts` and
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

## Agent tools as commands

`bomcad part`, `bom`, `picture`, `measure`, `compare`, `fit`, `print` and `reference` each ask the agent
tool of that name through the same checks and code as MCP does, so the two answer alike. The
tool's main arguments are written as words, in order; every other argument as `KEY=VALUE`, its
value as the tool's schema types it (numbers, `x,y,z`, globs separated by commas, `1` or `0`,
`section` and `clip` as links write them). `bomcad TOOL --help` lists the keys. The project is
the folder of the nearest `bomcad.toml`, else the working folder; `-s` gives `measure`,
`picture` and `pick` one model file instead. A picture is written to `--out FILE.png`.

| Command | Words | Example |
| --- | --- | --- |
| `part` | name | `bomcad part PM-0003` |
| `bom` | assembly | `bomcad bom` (the products), `bomcad bom PM-0001 quantity=10`, `tree=1` keeps the nesting, `plan=1` the build plan |
| `picture` | view, name | `bomcad picture 3d PM-0001 camera=front xray=cover --out front.png` |
| `measure` | question, then its solids | `bomcad measure gap pump cover`, `bomcad measure overlap '*' '*'`, `bomcad measure move pump by=30,0,0` |
| `compare` | name | `bomcad compare PM-0001`; `picture=1 --out diff.png` draws it |
| `fit` | fit | `bomcad fit pump-on-bracket`, `bomcad fit a=pump b=cover` |
| `print` | name | `bomcad print PM-0003 plate=1` |
| `reference` | topic | `bomcad reference links`, `bomcad reference requests`; no topic prints where to start |

```sh
bomcad --root examples/pump-mount bom quantity=2
```

```text
bill of materials for 2 × PM-0001 Pump mount
To make:
     2  PM-0002  Base plate
     2  PM-0003  Bracket
     2  PM-0006  Cover
To buy:
     2  PM-0004  Pump · DP-12-30
     4  PM-0005  Screw, M4 × 10, socket head · ISO 4762 M4x10
  18 g  PM-0008  PETG filament
Tools:
     -  PM-0007  Drill jig
link: https://bomcad.com/open#build/PM-0001?in=/path/to/bomcad/examples/pump-mount&project=pump-mount&quantity=2
```

A part used in more than one sub-assembly is one line with its total and, after it, the
quantity in each (`12 in A, 6 in B`). A part made here from what its own bom lists is a line
to make, and what it is made from is listed too. A tool no bom names is listed with `-`. The
link opens Materials for that build.

`plan=1` gives the build plan instead ([`PROJECT.md`](../project/PROJECT.md), Costs, labor and
stock): each part with its quantity and its cost for the build, the materials cost, labor,
each part's stock with what reaches it and what is short, what to buy, and how many builds the
stock on hand covers. `name` picks the assembly; `--json` prints the whole reply.

```sh
bomcad --root examples/pump-mount bom plan=1 quantity=2
```

```text
Materials for 2 × PM-0001 Pump mount
         2  PM-0002  Base plate                      37.00 USD
         2  PM-0003  Bracket                                 —
         2  PM-0006  Cover                           19.50 USD
      18 g  PM-0008  PETG filament                    0.40 USD
         2  PM-0004  Pump                            48.00 USD
         4  PM-0005  Screw, M4 × 10, socket head      0.34 USD
Materials cost: 105.23 USD
Labor: 44 min · 29.33 USD at 40.00 USD an hour
Stock:
  PM-0002 Base plate: 3 available, needs 2
  PM-0003 Bracket: 1 available, needs 2, 1 short
  PM-0006 Cover: 1 available, 4 on order, needs 2, 1 short
  PM-0008 PETG filament: balance unknown, needs 9 g, 9 g short, buy 1 × 1000 g · 22.00 USD · Filament Shop · PETG-175-BLK-1KG · https://example.com/filament-shop/petg-black · 4 days
  PM-0004 Pump: 2 available, needs 2
  PM-0005 Screw, M4 × 10, socket head: 3 available (estimate), needs 4, 1 short, buy 1 × 50 · 4.20 USD · Fastener Depot · SHCS-M4-10-50 · https://example.com/fastener-depot/shcs-m4-10 · 3 days
To buy: 26.20 USD for 2 lines from 2 sellers
Stock on hand covers 1 build; limited by Cover · PETG filament · Screw, M4 × 10, socket head; 1 balance unknown, counted as 0
link: https://bomcad.com/open#build/PM-0001?in=/path/to/bomcad/examples/pump-mount&project=pump-mount&quantity=2
```

A `print` picture's answer says what the colours mean: each kind of path's colour, or for
`color=height` and `color=speed` the ramp's ends with their values. A stale slice's answer ends
with `next:`, the model file to slice again.

```sh
bomcad --root examples/pump-mount print PM-0003
```

```text
prints/bracket.gcode.3mf · plate 1 of 1
time: 36 min 51 s (2211 s) · 156 layers
filament: 8.81 g · 2.93 m PETG
Bambu Lab A1 mini · nozzle 0.4 mm · BambuStudio 02.08.02.61 · sliced 2026-12-11T08:53:48
slice: matching geometry · 12720 mm³, 7316 mm², 40 × 40 × 43.5 mm
link: https://bomcad.com/open#print/PM-0003?in=/path/to/bomcad/examples/pump-mount&project=pump-mount
```

```sh
bomcad --root examples/pump-mount fit pump-on-bracket
```

```text
Fits. Least clearance 0.200 mm (meant 0.05 to 0.30). Mostly 0.200 to 0.250 mm over 705 of 904 mm² of pump; the least 0.200 to 0.250 mm over 704.8 mm². Pulled along +X, pump moves at least 100.00 mm with nothing in the way, as far as it was tested.
least clearance: 0.2 mm, at 50.2 18.1 22.869 on pump, 50 18.1 22.869 on bracket
link: https://bomcad.com/open#fit/pump-on-bracket?in=/path/to/bomcad/examples/pump-mount&project=pump-mount
```

## pick

Pick text: `compose` writes typed picks as text, `link` writes the link that lights the picks (a `3d` view of the text's `file:`, else the default scene, with each line as a `pick`: the link `bomcad link 3d FILE pick=…` writes), `read` is the `pick` tool: the solid and face each pick lies on, how far, and what the mesh measures there (a plane's normal, flatness, area and box; an edge's length; a circle's diameter), against the text's `file:` else the default scene (`--printed FILE.stl` reads them against a printed STL as well). `demo` prints one pick of every kind. `--json` prints the reading whole.

```sh
bomcad --root examples/pump-mount pick read "$(pbpaste)"
```

The argument is the pick text as pasted, in quotes (it has several lines, or a line of the
grammar), else a file holding it; with none, the text comes from standard input.

```text
model: cad/pump-mount.mesh
face: plane · n x=1.000 y=0.000 z=0.000 · thru x=50.000 y=30.000 z=30.000
  thru 50 30 30 is on bracket (no stated faces), 0 mm off
  plane n 1 0 0 · thru 50 30 26.75 · flatness 0 mm · 0° from the pick · flat region of 2 triangles · area 1740 mm² · from 50 10 5 to 50 50 48.5
link: https://bomcad.com/open#3d/cad/pump-mount.mesh?in=/path/to/bomcad/examples/pump-mount&project=pump-mount&pick=face:%20plane%20%C2%B7%20n%20x%3D1.000%20y%3D0.000%20z%3D0.000%20%C2%B7%20thru%20x%3D50.000%20y%3D30.000%20z%3D30.000
```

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

Serves the agent tools over MCP in this process: newline-delimited JSON-RPC on stdin and stdout,
nothing else on stdout. Tools: `project`, `parts`, `part`, `link`, `picture`, `measure`,
`compare`, `fit`, `print`, `checks`, `pick` and `reference`, each about a project folder
(`project`, an absolute path) or, for `measure`, `link`, `picture` and `pick`, one model file
(`scene`). Every reply that shows something carries its link; [`TOOLS.md`](../tools/TOOLS.md)
describes each tool. Each is also a command ([below](#agent-tools-as-commands)).

```sh
printf '%s\n' '{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "sh", "version": "1"}}}' "{\"jsonrpc\": \"2.0\", \"id\": 2, \"method\": \"tools/call\", \"params\": {\"name\": \"measure\", \"arguments\": {\"question\": \"gap\", \"a\": \"motor\", \"b\": \"carriage\", \"scene\": \"$PWD/examples/bracket/bracket.mesh\"}}}" | bomcad mcp
```

The second reply's `structuredContent` is the measure with its link:

```json
{"data": {"a": {"id": "#2", "name": "motor"}, "b": {"id": "#4", "name": "carriage"}, "gap": {"clearance_mm": 11.15, "...": "..."}}, "link": "https://bomcad.com/open#3d/bracket.mesh?in=/path/to/bomcad/examples/bracket&highlight=motor,carriage", "scene": "bracket.mesh", "...": "..."}
```

## status

The resident daemon's state: build, process, configuration and the scenes it holds, with their estimated memory. Starts nothing.

```sh
bomcad --json status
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
bomcad --json endpoint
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
bomcad --json stop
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
bomcad --json stop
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
