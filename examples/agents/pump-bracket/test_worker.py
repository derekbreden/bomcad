#!/usr/bin/env python3
"""Fast, stdlib-only unit tests for the bounded Pump-Bracket reference agent worker.

Exercises preset inheritance merging, BambuStudio CLI invocation guardrails
(without launching real BambuStudio), bounded foot-thickness parsing, isolated
temp-copy CAD regeneration, strict ``ProposalFileInput`` schema conformance,
and mocked ``bomcad`` / ``bomcad-revisions`` end-to-end handoffs.
"""

from __future__ import annotations

import json
import os
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path
from typing import Any

import presets
import worker

REPO_ROOT = Path(__file__).resolve().parent.parent.parent.parent
PUMP_MOUNT_SAMPLE = REPO_ROOT / "examples" / "pump-mount"


def _make_fake_profiles(root: Path) -> None:
    """Create a minimal multi-level BBL preset hierarchy matching BambuStudio layout."""
    for sub in ("machine", "process", "filament"):
        (root / sub).mkdir(parents=True, exist_ok=True)

    # Machine chain: fdm_machine_common -> fdm_bbl_3dp_001_common -> A1 mini 0.4
    (root / "machine" / "fdm_machine_common.json").write_text(
        json.dumps({"type": "machine", "gcode_flavor": "marlin", "nozzle_diameter": ["0.4"]}),
        encoding="utf-8",
    )
    (root / "machine" / "fdm_bbl_3dp_001_common.json").write_text(
        json.dumps(
            {
                "type": "machine",
                "inherits": "fdm_machine_common",
                "printer_model": "Bambu Lab A1 mini",
                "printable_height": "180",
            }
        ),
        encoding="utf-8",
    )
    (root / "machine" / f"{presets.DEFAULT_MACHINE_PROFILE}.json").write_text(
        json.dumps(
            {
                "type": "machine",
                "name": presets.DEFAULT_MACHINE_PROFILE,
                "inherits": "fdm_bbl_3dp_001_common",
                "instantiation": "true",
                "nozzle_diameter": ["0.4"],
            }
        ),
        encoding="utf-8",
    )

    # Process chain: fdm_process_common -> fdm_process_single_0.28 -> 0.28mm Extra Draft
    (root / "process" / "fdm_process_common.json").write_text(
        json.dumps({"type": "process", "layer_height": "0.20", "sparse_infill_density": "15%"}),
        encoding="utf-8",
    )
    (root / "process" / "fdm_process_single_0.28.json").write_text(
        json.dumps(
            {
                "type": "process",
                "inherits": "fdm_process_common",
                "layer_height": "0.28",
            }
        ),
        encoding="utf-8",
    )
    (root / "process" / f"{presets.DEFAULT_PROCESS_PROFILE}.json").write_text(
        json.dumps(
            {
                "type": "process",
                "name": presets.DEFAULT_PROCESS_PROFILE,
                "inherits": "fdm_process_single_0.28",
                "instantiation": "true",
                "travel_speed": "500",
            }
        ),
        encoding="utf-8",
    )

    # Filament chain: fdm_filament_common -> Bambu PETG Basic @base -> @BBL A1M 0.4 nozzle
    (root / "filament" / "fdm_filament_common.json").write_text(
        json.dumps({"type": "filament", "filament_diameter": ["1.75"], "filament_density": ["1.24"]}),
        encoding="utf-8",
    )
    (root / "filament" / "Bambu PETG Basic @base.json").write_text(
        json.dumps(
            {
                "type": "filament",
                "inherits": "fdm_filament_common",
                "filament_type": ["PETG"],
                "filament_density": ["1.25"],
            }
        ),
        encoding="utf-8",
    )
    (root / "filament" / f"{presets.DEFAULT_FILAMENT_PROFILE}.json").write_text(
        json.dumps(
            {
                "type": "filament",
                "name": presets.DEFAULT_FILAMENT_PROFILE,
                "inherits": "Bambu PETG Basic @base",
                "instantiation": "true",
                "filament_flow_ratio": ["0.95"],
            }
        ),
        encoding="utf-8",
    )


def _sample_checks_json(
    *,
    pump_gap: float = 0.20,
    cover_gap: float = 1.50,
    overlap: float = 0.0,
    rule_state: str = "pass",
) -> dict[str, Any]:
    return {
        "ok": True,
        "result": {
            "checks": [
                {"id": "catalog", "kind": "catalog", "state": "pass", "evidence": []},
                {
                    "id": "rule:pump-clears-the-cover-by-1-mm",
                    "kind": "rule",
                    "state": rule_state,
                    "evidence": {"kind": "gap", "value": cover_gap, "unit": "mm"},
                },
                {
                    "id": "rule:no-part-cuts-into-another",
                    "kind": "rule",
                    "state": "fail" if overlap > 0.001 else "pass",
                    "evidence": {"kind": "overlap", "value": overlap, "unit": "mm3"},
                },
                {
                    "id": "rule:pump-slides-out-20-mm-along-x",
                    "kind": "rule",
                    "state": "pass",
                    "evidence": {"kind": "move", "value": 0.0, "unit": "mm3"},
                },
                {
                    "id": "fit:pump-on-bracket",
                    "kind": "fit",
                    "state": "pass" if overlap == 0.0 else "fail",
                    "verdict": "fits" if overlap == 0.0 else "cuts",
                    "meant": "0.05 to 0.3 mm clearance (fixed)",
                    "evidence": {"least_mm": pump_gap, "interference_mm3": overlap},
                },
                {
                    "id": "fit:cover-over-pump",
                    "kind": "fit",
                    "state": "pass",
                    "verdict": "fits",
                    "meant": "0.5 mm clearance or more (clear)",
                    "evidence": {"least_mm": cover_gap, "interference_mm3": 0.0},
                },
                {"id": "print:PM-0003", "kind": "print", "state": "pass", "evidence": {}},
                {"id": "solids:PM-0001", "kind": "solids", "state": "pass", "evidence": []},
            ],
            "counts": {"pass": 8},
        },
    }


def _sample_print_json(*, layers: int = 156, seconds: float = 2412.0, grams: float = 10.42) -> dict[str, Any]:
    return {
        "ok": True,
        "result": {
            "layers": layers,
            "seconds": seconds,
            "grams": grams,
            "printer": "Bambu Lab A1 mini",
            "slicer": "BambuStudio 02.08.02.61",
            "stale": False,
            "filament": [{"material": "PETG", "grams": grams, "tool": 0}],
            "slice": {
                "state": "current",
                "said": "matching geometry · 15920 mm³, 40 × 40 × 43.5 mm",
            },
        },
    }


def _sample_bom_json(cost: float, *, currency: str = "USD") -> dict[str, Any]:
    return {
        "ok": True,
        "result": {
            "id": "PM-0001",
            "name": "Pump mount",
            "cost": cost,
            "currency": currency,
            "minutes": 22.0,
            "hourlyRate": 40.0,
        },
    }


class TestPresetsResolution(unittest.TestCase):
    def test_inherits_chain_merges_parent_to_child_and_drops_inherits(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            profiles = root / "BBL"
            _make_fake_profiles(profiles)
            out_dir = root / "merged"

            resolved = presets.write_resolved_presets(profiles, out_dir)
            self.assertEqual(
                resolved.machine_chain,
                ("fdm_machine_common", "fdm_bbl_3dp_001_common", presets.DEFAULT_MACHINE_PROFILE),
            )
            self.assertEqual(
                resolved.process_chain,
                ("fdm_process_common", "fdm_process_single_0.28", presets.DEFAULT_PROCESS_PROFILE),
            )
            self.assertEqual(
                resolved.filament_chain,
                ("fdm_filament_common", "Bambu PETG Basic @base", presets.DEFAULT_FILAMENT_PROFILE),
            )

            proc = json.loads(resolved.process_json.read_text(encoding="utf-8"))
            self.assertNotIn("inherits", proc)
            self.assertEqual(proc["layer_height"], "0.28")
            self.assertEqual(proc["sparse_infill_density"], "15%")
            self.assertEqual(proc["curr_bed_type"], "Textured PEI Plate")

            fil = json.loads(resolved.filament_json.read_text(encoding="utf-8"))
            self.assertNotIn("inherits", fil)
            self.assertEqual(fil["filament_density"], ["1.25"])
            self.assertEqual(fil["filament_diameter"], ["1.75"])
            self.assertEqual(fil["filament_flow_ratio"], ["0.95"])

    def test_cycle_and_path_traversal_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            profiles = Path(tmp) / "BBL"
            (profiles / "process").mkdir(parents=True)
            (profiles / "process" / "a.json").write_text(json.dumps({"inherits": "b"}), encoding="utf-8")
            (profiles / "process" / "b.json").write_text(json.dumps({"inherits": "a"}), encoding="utf-8")

            with self.assertRaises(ValueError):
                presets.resolve_preset_chain(profiles, "process", "a")
            with self.assertRaises(ValueError):
                presets.resolve_preset_chain(profiles, "process", "../escape")

    def test_missing_bambustudio_returns_unmeasured_fallback(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            stl = root / "bracket.stl"
            stl.write_bytes(b"fake-stl")
            res = presets.slice_stl_with_bambustudio(
                stl,
                root / "prints" / "bracket.gcode.3mf",
                root / "slicer",
                bambustudio_bin=root / "missing-bambustudio",
                profiles_root=root / "missing-profiles",
            )
            self.assertFalse(res.available)
            self.assertFalse(res.ok)
            self.assertEqual(res.status, "unmeasured")

    def test_mocked_bambustudio_runs_in_temp_out_cwd_with_absolute_dirs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            profiles = root / "BBL"
            _make_fake_profiles(profiles)
            fake_bin = root / "BambuStudio"
            fake_bin.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            fake_bin.chmod(fake_bin.stat().st_mode | stat.S_IXUSR)
            stl = root / "bracket.stl"
            stl.write_bytes(b"solid-stl")
            dest_3mf = root / "workspace" / "prints" / "bracket.gcode.3mf"
            work_dir = root / "slicer"

            captured: dict[str, Any] = {}

            def fake_runner(cmd: list[str], **kwargs: Any) -> subprocess.CompletedProcess[str]:
                captured["cmd"] = cmd
                captured["cwd"] = kwargs.get("cwd")
                out_dir = Path(cmd[cmd.index("--outputdir") + 1])
                (out_dir / "result.json").write_text(
                    json.dumps({"return_code": 0, "error_string": "Success."}),
                    encoding="utf-8",
                )
                (out_dir / "bracket.gcode.3mf").write_bytes(b"PK\x03\x04fake-3mf")
                return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

            res = presets.slice_stl_with_bambustudio(
                stl,
                dest_3mf,
                work_dir,
                bambustudio_bin=fake_bin,
                profiles_root=profiles,
                runner=fake_runner,
            )
            self.assertTrue(res.available)
            self.assertTrue(res.ok)
            self.assertEqual(res.status, "sliced")
            self.assertTrue(dest_3mf.is_file())
            self.assertEqual(dest_3mf.read_bytes(), b"PK\x03\x04fake-3mf")

            cmd = captured["cmd"]
            datadir = Path(cmd[cmd.index("--datadir") + 1])
            outputdir = Path(cmd[cmd.index("--outputdir") + 1])
            self.assertTrue(datadir.is_absolute())
            self.assertTrue(outputdir.is_absolute())
            self.assertEqual(Path(captured["cwd"]), outputdir)
            self.assertTrue((outputdir / "result.json").is_file())
            self.assertIn("--arrange", cmd)
            self.assertIn("--ensure-on-bed", cmd)
            self.assertIn("--export-3mf", cmd)

    @unittest.skipUnless(
        presets.DEFAULT_PROFILES_ROOT.is_dir(),
        "Stock BambuStudio BBL profiles not installed on this host",
    )
    def test_real_installed_bbl_profiles_flatten_cleanly_without_launching_slicer(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            resolved = presets.write_resolved_presets(
                presets.DEFAULT_PROFILES_ROOT, Path(tmp) / "presets"
            )
            machine = json.loads(resolved.machine_json.read_text(encoding="utf-8"))
            proc = json.loads(resolved.process_json.read_text(encoding="utf-8"))
            fil = json.loads(resolved.filament_json.read_text(encoding="utf-8"))

            for data in (machine, proc, fil):
                self.assertNotIn("inherits", data)
            self.assertEqual(machine.get("printer_model"), "Bambu Lab A1 mini")
            self.assertEqual(proc.get("curr_bed_type"), "Textured PEI Plate")
            self.assertIn("filament_density", fil)
            self.assertIn("filament_diameter", fil)


class TestBoundedPromptParser(unittest.TestCase):
    def test_valid_foot_thickness_prompts(self) -> None:
        cases = [
            ("thicken bracket foot from 4 mm to 6 mm", 6.0),
            ("Change foot thickness to 5.5mm", 5.5),
            ("set FOOT_T = 8.0", 8.0),
            ("increase bracket foot by 2 mm", 6.0),
            ("reduce foot thickness by 1.5 mm", 2.5),
            ("make bracket foot 2.0 mm thick", 2.0),
            ("12 mm bracket foot", 12.0),
            ("thicken foot to 6 mm while keeping cover clearance >= 1 mm", 6.0),
        ]
        for prompt, expected in cases:
            with self.subTest(prompt=prompt):
                parsed = worker.parse_foot_thickness_request(prompt, current_foot_t=4.0)
                self.assertTrue(parsed.accepted, msg=parsed.reason)
                self.assertAlmostEqual(parsed.target_mm or 0.0, expected, places=4)

    def test_budget_constraint_extraction(self) -> None:
        parsed = worker.parse_foot_thickness_request(
            "thicken bracket foot from 4 mm to 6 mm",
            constraints="keep unit cost under $60; max delta $1.50",
            current_foot_t=4.0,
        )
        self.assertTrue(parsed.accepted)
        self.assertAlmostEqual(parsed.max_unit_cost_usd or 0.0, 60.0)
        self.assertAlmostEqual(parsed.max_delta_cost_usd or 0.0, 1.5)

    def test_out_of_bounds_and_out_of_scope_prompts_safely_declined(self) -> None:
        rejected = [
            "",
            "thicken bracket foot from 4 mm to 15 mm",
            "thin bracket foot from 4 mm to 1.5 mm",
            "set bracket foot to 4 mm",
            "thicken bracket foot to 2 inches",
            "increase bracket foot by 2 cm",
            "change pump diameter to 20 mm",
            "switch material to aluminum",
            "modify cover ventilation slots to 9 slots",
            "thicken bracket foot to 6 mm and drill extra mounting holes",
            "run shell command rm -rf / on foot",
        ]
        for prompt in rejected:
            with self.subTest(prompt=prompt):
                parsed = worker.parse_foot_thickness_request(prompt, current_foot_t=4.0)
                self.assertFalse(parsed.accepted, msg=f"Should have declined: {prompt!r}")


class TestIsolatedModelAndEvidence(unittest.TestCase):
    def test_rewrite_foot_t_leaves_foot_t_before_untouched(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            script = Path(tmp) / "pump_mount.py"
            script.write_text("FOOT_T = 4.0\nFOOT_T_BEFORE = 3.0\n", encoding="utf-8")
            old = worker.rewrite_foot_thickness(script, 6.0)
            self.assertEqual(old, 4.0)
            text = script.read_text(encoding="utf-8")
            self.assertIn("FOOT_T = 6.0\n", text)
            self.assertIn("FOOT_T_BEFORE = 3.0\n", text)

    def test_copy_excludes_dot_bomcad_and_real_python_regen_preserves_source(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            src_proj = worker.copy_project_isolated(PUMP_MOUNT_SAMPLE, root / "operator-copy")
            (src_proj / ".bomcad").mkdir()
            (src_proj / ".bomcad" / "revisions.sqlite").write_bytes(b"sqlite-placeholder")

            before = worker.snapshot_source_digests(src_proj)
            tmp_work = worker.copy_project_isolated(src_proj, root / "isolated-work")
            self.assertFalse((tmp_work / ".bomcad").exists())

            worker.rewrite_foot_thickness(tmp_work / "pump_mount.py", 6.0)
            worker.run_pump_mount_generator(tmp_work)

            self.assertNotEqual(
                (src_proj / "cad" / "bracket.stl").read_bytes(),
                (tmp_work / "cad" / "bracket.stl").read_bytes(),
            )
            self.assertTrue((tmp_work / "cad" / "pump-mount.mesh").stat().st_size > 0)
            self.assertTrue((tmp_work / "docs" / "assembly.pdf").stat().st_size > 0)
            self.assertEqual(before, worker.snapshot_source_digests(src_proj))

    def test_evidence_builders_conform_strictly_to_proposal_schema(self) -> None:
        declared = worker.load_declared_fit_pairs(PUMP_MOUNT_SAMPLE / "bomcad.toml")
        self.assertEqual(declared["pump-on-bracket"], ("PM-0004", "PM-0003"))
        self.assertEqual(declared["cover-over-pump"], ("PM-0006", "PM-0004"))

        fit_ev = worker.build_fit_evidence(_sample_checks_json(), declared)
        self.assertEqual(fit_ev["status"], "pass")
        self.assertAlmostEqual(fit_ev["min_clearance_mm"], 0.2)
        self.assertAlmostEqual(fit_ev["interference_mm3"], 0.0)
        self.assertEqual(len(fit_ev["pairs"]), 2)

        slice_ev, grams = worker.build_slice_evidence(
            presets.SliceRunResult(available=True, ok=True, status="sliced", slicer_version="02.08.02.61"),
            _sample_print_json(layers=156, seconds=2412.0, grams=10.42),
        )
        self.assertEqual(slice_ev["status"], "current")
        self.assertTrue(slice_ev["slice_fresh"])
        self.assertEqual(slice_ev["layers"], 156)
        self.assertAlmostEqual(slice_ev["print_time_minutes"], 40.2)
        self.assertAlmostEqual(grams or 0.0, 10.42)

        cost_ev = worker.build_cost_evidence(
            _sample_bom_json(52.616),
            _sample_bom_json(52.66),
            old_filament_qty=9,
            new_filament_qty=11,
            measured_grams=10.42,
        )
        self.assertEqual(cost_ev["status"], "within_budget")
        self.assertAlmostEqual(cost_ev["current_unit_cost"], 52.616)
        self.assertAlmostEqual(cost_ev["proposed_unit_cost"], 52.66)
        self.assertAlmostEqual(cost_ev["delta_unit_cost"], 0.044)

        payload = {
            "agent_name": "pump-bracket-worker",
            "summary": "Thicken PM-0003 bracket foot from 4.0 mm to 6.0 mm",
            "rationale": "Verified in isolated temp directory.",
            "affected_files": list(worker.AFFECTED_FILES),
            "fit": fit_ev,
            "slice": slice_ev,
            "cost": cost_ev,
        }
        worker.validate_proposal_payload(payload)

        # Unknown key (deny_unknown_fields) must fail validation.
        bad_payload = json.loads(json.dumps(payload))
        bad_payload["slice"]["slicer_version"] = "02.08.02.61"
        with self.assertRaises(ValueError):
            worker.validate_proposal_payload(bad_payload)

    def test_fit_overlap_fails_closed_as_cuts(self) -> None:
        declared = {"pump-on-bracket": ("PM-0004", "PM-0003")}
        fit_ev = worker.build_fit_evidence(_sample_checks_json(overlap=1.25), declared)
        self.assertEqual(fit_ev["status"], "cuts")
        self.assertAlmostEqual(fit_ev["interference_mm3"], 1.25)

    def test_update_temp_parts_filament_grams_matches_sample_rounding(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            parts_path = Path(tmp) / "parts.json"
            parts_path.write_text(
                (PUMP_MOUNT_SAMPLE / "parts.json").read_text(encoding="utf-8"),
                encoding="utf-8",
            )
            old_qty, new_qty = worker.update_temp_parts_filament_grams(parts_path, 8.81)
            self.assertEqual(old_qty, 9.0)
            self.assertEqual(new_qty, 9)

            old_qty2, new_qty2 = worker.update_temp_parts_filament_grams(parts_path, 10.42)
            self.assertEqual(old_qty2, 9.0)
            self.assertEqual(new_qty2, 11)
            updated = json.loads(parts_path.read_text(encoding="utf-8"))
            bracket = next(p for p in updated["parts"] if p["id"] == "PM-0003")
            self.assertEqual(bracket["bom"][0]["quantity"], 11)
            self.assertIn("10.42 g in the slice", bracket["bom"][0]["note"])


class TestEndToEndMockedWorker(unittest.TestCase):
    def _run_mocked_cycle(
        self,
        pending_requests: list[dict[str, Any]],
        *,
        slicer_available: bool = True,
    ) -> tuple[list[worker.WorkOutcome], list[dict[str, Any]], dict[str, str], dict[str, str]]:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            proj = worker.copy_project_isolated(PUMP_MOUNT_SAMPLE, root / "pump-copy")
            before_digests = worker.snapshot_source_digests(proj)

            submitted_proposals: list[dict[str, Any]] = []

            def fake_runner(cmd: list[str], **kwargs: Any) -> subprocess.CompletedProcess[str]:
                exe = Path(cmd[0]).name
                if exe.startswith("python"):
                    return subprocess.run(cmd, **kwargs)
                if exe == "bomcad-revisions":
                    sub = cmd[1]
                    if sub == "pending":
                        return subprocess.CompletedProcess(
                            cmd,
                            0,
                            stdout=json.dumps(
                                {
                                    "ok": True,
                                    "data": {
                                        "project": "Pump mount",
                                        "applies_changes": False,
                                        "count": len(pending_requests),
                                        "requests": pending_requests,
                                    },
                                }
                            ),
                            stderr="",
                        )
                    if sub == "propose":
                        prop_path = Path(cmd[cmd.index("--proposal-json") + 1])
                        self.assertFalse(prop_path.is_symlink())
                        self.assertTrue(prop_path.is_file())
                        prop_data = json.loads(prop_path.read_text(encoding="utf-8"))
                        worker.validate_proposal_payload(prop_data)
                        submitted_proposals.append(
                            {
                                "id": cmd[cmd.index("--id") + 1],
                                "expected_version": int(cmd[cmd.index("--expected-version") + 1]),
                                "payload": prop_data,
                            }
                        )
                        return subprocess.CompletedProcess(
                            cmd,
                            0,
                            stdout=json.dumps(
                                {
                                    "ok": True,
                                    "data": {
                                        "project": "Pump mount",
                                        "applies_changes": False,
                                        "request": {
                                            "id": cmd[cmd.index("--id") + 1],
                                            "status": "proposed",
                                            "version": int(cmd[cmd.index("--expected-version") + 1]) + 1,
                                            "proposal_id": "PROP-test-1",
                                            "proposal_digest": "a" * 64,
                                        },
                                    },
                                }
                            ),
                            stderr="",
                        )
                if exe == "bomcad":
                    root_arg = Path(cmd[cmd.index("--root") + 1]).resolve()
                    if "print" in cmd:
                        return subprocess.CompletedProcess(
                            cmd, 0, stdout=json.dumps(_sample_print_json()), stderr=""
                        )
                    if "checks" in cmd:
                        return subprocess.CompletedProcess(
                            cmd, 0, stdout=json.dumps(_sample_checks_json()), stderr=""
                        )
                    if "bom" in cmd:
                        cost = 52.616 if root_arg == proj else 52.66
                        return subprocess.CompletedProcess(
                            cmd, 0, stdout=json.dumps(_sample_bom_json(cost)), stderr=""
                        )
                raise AssertionError(f"Unexpected subprocess invocation: {cmd}")

            def fake_slicer(
                stl_path: Path, dest_3mf: Path, work_dir: Path, **_kwargs: Any
            ) -> presets.SliceRunResult:
                if not slicer_available:
                    return presets.SliceRunResult(
                        available=False,
                        ok=False,
                        status="unmeasured",
                        reason="BambuStudio absent in test.",
                    )
                dest_3mf.parent.mkdir(parents=True, exist_ok=True)
                dest_3mf.write_bytes(b"PK\x03\x04sliced-6mm")
                return presets.SliceRunResult(
                    available=True,
                    ok=True,
                    status="sliced",
                    output_3mf=dest_3mf,
                    slicer_version="02.08.02.61",
                )

            outcomes = worker.process_pending_once(
                proj,
                bomcad_bin=Path("/mock/bomcad"),
                bomcad_revisions_bin=Path("/mock/bomcad-revisions"),
                runner=fake_runner,
                slicer_fn=fake_slicer,
            )
            after_digests = worker.snapshot_source_digests(proj)
            return outcomes, submitted_proposals, before_digests, after_digests

    def test_valid_and_out_of_scope_requests_handled_cleanly(self) -> None:
        reqs = [
            {
                "id": "REV-100",
                "part_id": "PM-0003",
                "version": 1,
                "prompt": "thicken bracket foot from 4 mm to 6 mm",
                "constraints": "keep unit cost under $60",
            },
            {
                "id": "REV-101",
                "part_id": "PM-0003",
                "version": 1,
                "prompt": "change pump diameter to 22 mm",
                "constraints": "",
            },
        ]
        outcomes, submitted, before, after = self._run_mocked_cycle(reqs, slicer_available=True)

        self.assertEqual(before, after)
        self.assertEqual(len(outcomes), 2)
        self.assertEqual(outcomes[0].status, "proposed")
        self.assertEqual(outcomes[0].proposal_id, "PROP-test-1")
        self.assertEqual(outcomes[0].proposal_digest, "a" * 64)
        self.assertEqual(outcomes[1].status, "declined")

        self.assertEqual(len(submitted), 1)
        sub = submitted[0]
        self.assertEqual(sub["id"], "REV-100")
        self.assertEqual(sub["expected_version"], 1)
        p = sub["payload"]
        self.assertEqual(p["fit"]["status"], "pass")
        self.assertEqual(p["slice"]["status"], "current")
        self.assertEqual(p["cost"]["status"], "within_budget")
        self.assertAlmostEqual(p["cost"]["delta_unit_cost"], 0.044)

    def test_slicer_absent_emits_unmeasured_slice_and_cost(self) -> None:
        reqs = [
            {
                "id": "REV-200",
                "part_id": "PM-0003",
                "version": 2,
                "prompt": "change bracket foot thickness to 5.5 mm",
                "constraints": "",
            }
        ]
        outcomes, submitted, before, after = self._run_mocked_cycle(reqs, slicer_available=False)
        self.assertEqual(before, after)
        self.assertEqual(outcomes[0].status, "proposed")
        self.assertEqual(len(submitted), 1)
        p = submitted[0]["payload"]
        self.assertEqual(p["fit"]["status"], "pass")
        self.assertEqual(p["slice"]["status"], "unmeasured")
        self.assertEqual(p["cost"]["status"], "unmeasured")
        self.assertNotIn("proposed_unit_cost", p["cost"])


if __name__ == "__main__":
    unittest.main()
