# Pump-Bracket Reference Agent Worker (`PM-0003`)

Pure Python 3 standard-library reference worker demonstrating Bomcad's local
agent revision loop on the `examples/pump-mount` sample project — with **zero**
third-party packages and **zero** LLM API keys.

## Safety & Architecture Boundaries

- **CLI-only queue access**: polls `bomcad-revisions pending` and submits
  structured proposals via `bomcad-revisions propose` (CAS-guarded with
  `--expected-version`). Never calls operator HTTP endpoints.
- **Bounded scope**: accepts only `PM-0003` bracket foot-thickness changes
  (`FOOT_T` strictly inside `[2.0, 12.0]` mm). Out-of-scope prompts,
  unsupported units, no-ops, and out-of-bounds targets are safely declined
  without touching any files or submitting bogus proposals.
- **Zero mutation of operator files**: copies the project excluding `.bomcad/`
  into `tempfile.TemporaryDirectory()`, updates `FOOT_T` in the temporary copy
  of `pump_mount.py`, runs `python3 -I pump_mount.py` inside `<temp>`, and
  verifies before/after SHA-256 digests of every operator file outside
  `.bomcad/` are unchanged (`applies_changes: false`).
- **Offline BambuStudio slicing without repo-root `result.json`**:
  `presets.py` flattens stock BambuStudio `02.08.02.61` `inherits` chains
  (`Bambu Lab A1 mini 0.4 nozzle`, `0.28mm Extra Draft @BBL A1M` with
  `"curr_bed_type": "Textured PEI Plate"`, `Bambu PETG Basic @BBL A1M 0.4 nozzle`)
  into `<temp>/slicer/presets/`, then runs BambuStudio CLI offline with
  absolute `--datadir "<temp>/slicer/data"`, absolute
  `--outputdir "<temp>/slicer/out"`, and `cwd="<temp>/slicer/out"`. When
  BambuStudio is absent on a host, the worker emits an explicit
  `slice.status = "unmeasured"` and `cost.status = "unmeasured"` fallback.
- **Real engineering measurements**: runs `bomcad --no-daemon --json --root <temp>`
  for `print PM-0003`, updates `<temp>/parts.json` (`PM-0008` PETG filament
  grams), runs `checks` (extracting `pump-on-bracket` and `cover-over-pump`
  fits, minimum clearance, and interference volume), and compares
  `bom PM-0001 plan=1 quantity=1` against the baseline project for exact USD
  unit cost delta.

## Files

- `worker.py` — bounded request parser, isolated temp-dir CAD regeneration,
  `bomcad --no-daemon --json` measurement pipeline, strict `ProposalFileInput`
  serialization, and `bomcad-revisions` CLI integration.
- `presets.py` — BambuStudio `inherits` chain merger and offline CLI runner.
- `test_worker.py` — fast mocked `unittest` suite covering preset resolution,
  prompt bounds/rejection, isolated regen, schema conformance, and CLI handoff.

## Running an Isolated Trial

Always copy `examples/pump-mount` into a temporary directory so the sample
fixture stays byte-identical:

```sh
TMP_PUMP=$(mktemp -d)
cp -R examples/pump-mount/. "$TMP_PUMP/"

# Start bomcad-server against the temp copy (with BOMCAD_HSM_ROOT unset)
env -u BOMCAD_HSM_ROOT ./target/release/bomcad-server \
  --workspace "$TMP_PUMP" --port 3489 --web-dir web/erp --default-role engineer &
SERVER_PID=$!

# Submit an operator revision request on PM-0003
curl -sS -X POST http://127.0.0.1:3489/api/engineering/revisions \
  -H 'Content-Type: application/json' \
  -H 'X-Bomcad-Role: engineer' \
  -d '{"action":"request","part":"PM-0003","prompt":"thicken bracket foot from 4 mm to 6 mm"}'

# Run the local reference agent worker once
python3 examples/agents/pump-bracket/worker.py --project "$TMP_PUMP" --once

# Inspect the SHA-256-verified proposal recorded in .bomcad/revisions.sqlite
./target/release/bomcad-revisions list --pretty --project "$TMP_PUMP" --part PM-0003

kill "$SERVER_PID"
```

## Running Unit Tests

```sh
python3 -m unittest discover -s examples/agents/pump-bracket -p 'test_*.py' -v
```
