import Foundation
import Testing
@testable import BomcadMobileCore

@Suite("Engineering, Health, Books Models & CSV Export")
struct EngineeringModelsTests {
    @Test("Decodes exact GET /api/engineering manifest contract")
    func decodeEngineeringManifest() throws {
        let json = """
        {
          "project": "Pump Mount",
          "roots": ["PM-0001"],
          "parts": [
            {
              "id": "PM-0001",
              "name": "Pump Mount Assembly",
              "kind": "assembly",
              "description": "Main mounting bracket with pump body and cover",
              "unit": "ea",
              "model_url": "/api/engineering/model?part=PM-0001",
              "solids": ["bracket", "cover"],
              "scene_solids": ["bracket", "cover", "pump"],
              "fits": [{"name": "Cover clearance", "a": "pump", "b": "cover"}],
              "bom": [
                {"part": "PM-0002", "quantity": 1, "unit": "ea", "solids": ["bracket"]},
                {"part": "PM-0003", "quantity": 4, "unit": "ea", "solids": []}
              ],
              "print": false
            },
            {
              "id": "PM-0002",
              "name": "Bracket",
              "kind": "made",
              "description": "3D-printed PETG bracket",
              "unit": "ea",
              "model_url": "/api/engineering/model?part=PM-0002",
              "solids": ["bracket"],
              "scene_solids": ["bracket", "cover", "pump"],
              "bom": [],
              "print": true
            }
          ]
        }
        """

        let manifest = try JSONDecoder().decode(EngineeringManifest.self, from: Data(json.utf8))
        #expect(manifest.project == "Pump Mount")
        #expect(manifest.roots == ["PM-0001"])
        #expect(manifest.parts.count == 2)

        let assembly = try #require(manifest.preferredPart())
        #expect(assembly.id == "PM-0001")
        #expect(assembly.hasModel)
        #expect(assembly.canMeasureFit)
        #expect(assembly.defaultFitPair()?.0 == "pump")
        #expect(assembly.defaultFitPair()?.1 == "cover")

        let parents = manifest.parents(using: "PM-0002")
        #expect(parents.map(\.id) == ["PM-0001"])
    }

    @Test("Decodes fit, print layer, materials plan, and exports safe CSV")
    func decodeFitPrintMaterials() throws {
        let fitJSON = """
        {
          "part": "PM-0001",
          "a": "pump",
          "b": "cover",
          "gap_mm": 0.45,
          "surface_distance_mm": 0.45,
          "intersection_volume_mm3": 0.0,
          "point_a": [1.0, 2.0, 3.0],
          "point_b": [1.45, 2.0, 3.0],
          "surface_only": false
        }
        """
        let fit = try JSONDecoder().decode(EngineeringFitResult.self, from: Data(fitJSON.utf8))
        #expect(fit.classification == .clearance)
        #expect(fit.formattedValue == "0.45 mm")

        let printJSON = """
        {
          "part": "PM-0002",
          "layer": 12,
          "layers": 140,
          "z_mm": 2.4,
          "seconds": 18.5,
          "segments": [[0, 0, 10, 0], [10, 0, 10, 20]]
        }
        """
        let layer = try JSONDecoder().decode(EngineeringPrintLayer.self, from: Data(printJSON.utf8))
        let bounds = try #require(layer.computedBounds())
        #expect(bounds.minX == 0)
        #expect(bounds.maxX == 10)
        #expect(bounds.maxY == 20)

        let matJSON = """
        {
          "part": "PM-0001",
          "quantity": 5,
          "rows": [
            {
              "part": "PM-0002",
              "name": "=Dangerous Formula Name",
              "kind": "made",
              "assembly": false,
              "unit": "ea",
              "need": 5,
              "net_need": 3,
              "available": 2,
              "on_order": 0,
              "shortage": 1,
              "estimated": false,
              "unit_cost": 4.25,
              "cost": 21.25,
              "supplier": "In-house",
              "lead_days": 2
            }
          ],
          "buildable": 2,
          "currency": "USD",
          "cost": 21.25,
          "known_cost": 21.25,
          "unpriced": 0
        }
        """
        let plan = try JSONDecoder().decode(EngineeringMaterialsPlan.self, from: Data(matJSON.utf8))
        #expect(plan.hasStockData)
        #expect(plan.shortageCount == 1)

        let csv = String(decoding: MaterialsCSVExporter.csvData(for: plan, projectName: "Pump Mount"), as: UTF8.self)
        #expect(csv.contains("'=Dangerous Formula Name"))
        #expect(MaterialsCSVExporter.suggestedFilename(for: plan) == "PM-0001-materials-x5.csv")
    }

    @Test("Decodes GET /api/engineering/revisions queue with Fit/Slice/Cost proposal evidence and strict action encoding")
    func decodeRevisionsAndEncodeActions() throws {
        let digest = String(repeating: "a", count: 64)
        let queueJSON = """
        {
          "project": "Pump Mount",
          "part": { "id": "PM-0003", "name": "Bracket", "kind": "made" },
          "applies_changes": false,
          "disclaimer": "Decisions are recorded in .bomcad/ only. Approving a proposal does not modify project source files or execute local commands.",
          "counts": {
            "total": 1,
            "pending": 0,
            "proposed": 1,
            "approved": 0,
            "rejected": 0,
            "withdrawn": 0
          },
          "requests": [
            {
              "id": "REV-01",
              "part_id": "PM-0003",
              "part_name": "Bracket",
              "status": "proposed",
              "version": 2,
              "prompt": "Thicken bracket foot from 4 mm to 6 mm",
              "constraints": "Keep 0.20 mm pump clearance",
              "requested_by": "local-admin",
              "requested_role": "engineer",
              "proposal_id": "PROP-01",
              "proposal_digest": "\(digest)",
              "decision_by": null,
              "decision_role": null,
              "decision_note": null,
              "decision_at": null,
              "created_at": "2026-12-12T10:00:00Z",
              "updated_at": "2026-12-12T10:05:00Z",
              "latest_proposal": {
                "id": "PROP-01",
                "request_id": "REV-01",
                "part_id": "PM-0003",
                "proposal_number": 1,
                "agent_name": "pump-bracket-worker",
                "summary": "Increased FOOT_T from 4.0 mm to 6.0 mm",
                "rationale": "Preserves pump mount datum while strengthening base flange",
                "affected_files": ["pump_mount.py", "cad/pump-mount.mesh", "parts.json"],
                "fit": {
                  "status": "pass",
                  "summary": "All declared fits remain within range.",
                  "min_clearance_mm": 0.20,
                  "target_range_mm": "0.15..0.30 mm",
                  "interference_mm3": 0.0,
                  "pairs": [
                    { "a": "pump", "b": "bracket", "gap_mm": 0.20, "state": "fits" }
                  ]
                },
                "slice": {
                  "status": "current",
                  "summary": "Resliced cleanly with BambuStudio 02.08.02.61",
                  "printer": "Bambu Lab A1 mini",
                  "material": "PETG Basic",
                  "layers": 164,
                  "print_time_minutes": 40.5,
                  "filament_grams": 10.42,
                  "slice_fresh": true
                },
                "cost": {
                  "status": "within_budget",
                  "summary": "Unit material delta +$0.04",
                  "currency": "USD",
                  "current_unit_cost": 52.62,
                  "proposed_unit_cost": 52.66,
                  "delta_unit_cost": 0.04,
                  "tooling_cost": 0.0,
                  "lead_time_days": 1,
                  "notes": "No tooling change"
                },
                "content_digest": "\(digest)",
                "created_at": "2026-12-12T10:05:00Z"
              },
              "proposals": [],
              "history": [
                {
                  "seq": 1,
                  "request_id": "REV-01",
                  "part_id": "PM-0003",
                  "event_type": "requested",
                  "from_status": null,
                  "to_status": "pending",
                  "request_version": 1,
                  "actor": "local-admin",
                  "actor_role": "engineer",
                  "proposal_id": null,
                  "proposal_digest": null,
                  "note": "Thicken bracket foot from 4 mm to 6 mm",
                  "created_at": "2026-12-12T10:00:00Z"
                }
              ]
            }
          ]
        }
        """

        let queue = try JSONDecoder().decode(EngineeringRevisionQueue.self, from: Data(queueJSON.utf8))
        #expect(queue.project == "Pump Mount")
        #expect(queue.part?.id == "PM-0003")
        #expect(queue.appliesChanges == false)
        #expect(queue.counts.proposed == 1)

        let req = try #require(queue.requests.first)
        #expect(req.parsedStatus == .proposed)
        #expect(req.canApprove)
        #expect(req.canReject)
        #expect(req.canCorrect)
        #expect(req.canWithdraw)

        let proposal = try #require(req.activeProposal)
        #expect(proposal.fit?.minClearanceMM == 0.20)
        #expect(proposal.fit?.pairs.count == 1)
        #expect(proposal.slice?.layers == 164)
        #expect(proposal.slice?.formattedDuration == "40m 30s")
        #expect(proposal.slice?.sliceFresh == true)
        #expect(proposal.cost?.deltaUnitCost == 0.04)
        #expect(proposal.contentDigest == digest)

        // Verify strict deny_unknown_fields key set for approve payload.
        let approveBody = EngineeringRevisionActionRequest.approve(
            part: "PM-0003",
            id: "REV-01",
            expectedVersion: 2,
            proposalID: "PROP-01",
            proposalDigest: digest,
            note: "Verified fit and slice",
            confirm: true
        )
        let encoded = try JSONEncoder().encode(approveBody)
        let jsonObject = try #require(JSONSerialization.jsonObject(with: encoded) as? [String: Any])
        #expect(jsonObject["action"] as? String == "approve")
        #expect(jsonObject["part"] as? String == "PM-0003")
        #expect(jsonObject["id"] as? String == "REV-01")
        #expect(jsonObject["expected_version"] as? Int == 2)
        #expect(jsonObject["confirm"] as? Bool == true)
        #expect(jsonObject["proposal_id"] as? String == "PROP-01")
        #expect(jsonObject["proposal_digest"] as? String == digest)
        #expect(jsonObject["note"] as? String == "Verified fit and slice")
        #expect(jsonObject["prompt"] == nil)
        #expect(jsonObject["constraints"] == nil)
        #expect(jsonObject["reason"] == nil)
    }

    @Test("Evaluates capability-gated areas, Project folder caption, and single-company chevron rules")
    func capabilityGatedAreasAndChevrons() {
        #expect(WorkArea.engineering.contextCaption == "Project folder")
        #expect(WorkArea.operations.contextCaption == "Workspace")
        #expect(WorkArea.books.contextCaption == "Company")

        // Single-vs-multi scope chevron rules
        #expect(AreaCapabilities.canSwitchBooksCompany(vaultCount: 0) == false)
        #expect(AreaCapabilities.canSwitchBooksCompany(vaultCount: 1) == false)
        #expect(AreaCapabilities.canSwitchBooksCompany(vaultCount: 2) == true)
        #expect(AreaCapabilities.canSwitchOperationsCompany(companyCount: 0) == false)
        #expect(AreaCapabilities.canSwitchOperationsCompany(companyCount: 1) == false)
        #expect(AreaCapabilities.canSwitchOperationsCompany(companyCount: 2) == true)

        // Full 3-area server
        let fullHealth = ServerHealth(status: "ok", webERPAvailable: true)
        let fullCaps = AreaCapabilities.evaluate(
            health: fullHealth,
            engineeringLoaded: true,
            engineeringError: nil,
            booksLoaded: true,
            booksError: nil,
            requiresServerSignIn: false
        )
        #expect(fullCaps.availableAreas == [.engineering, .operations, .books])
        #expect(fullCaps.canSwitchArea)

        // Headless CAD-only server (web_erp_available == false)
        let cadOnlyHealth = ServerHealth(status: "ok", webERPAvailable: false)
        let cadOnlyCaps = AreaCapabilities.evaluate(
            health: cadOnlyHealth,
            engineeringLoaded: true,
            engineeringError: nil,
            booksLoaded: false,
            booksError: nil,
            requiresServerSignIn: false
        )
        #expect(cadOnlyCaps.availableAreas == [.engineering])
        #expect(cadOnlyCaps.canSwitchArea == false)
        #expect(cadOnlyCaps.resolvedArea(preferring: .operations) == .engineering)

        // Operations + Books only server (Engineering 404)
        let noEngCaps = AreaCapabilities.evaluate(
            health: fullHealth,
            engineeringLoaded: false,
            engineeringError: .notFound("No CAD project"),
            booksLoaded: true,
            booksError: nil,
            requiresServerSignIn: false
        )
        #expect(noEngCaps.availableAreas == [.operations, .books])
        #expect(noEngCaps.canSwitchArea)
        #expect(noEngCaps.resolvedArea(preferring: .engineering) == .operations)

        // Operations-only scoped actor (Engineering 403 + Books 403)
        let opsOnlyCaps = AreaCapabilities.evaluate(
            health: fullHealth,
            engineeringLoaded: false,
            engineeringError: .permissionDenied("Scoped actor"),
            booksLoaded: false,
            booksError: .permissionDenied("No Books access"),
            requiresServerSignIn: false
        )
        #expect(opsOnlyCaps.availableAreas == [.operations])
        #expect(opsOnlyCaps.canSwitchArea == false)

        // Transient network error does not hide Engineering
        let transientCaps = AreaCapabilities.evaluate(
            health: fullHealth,
            engineeringLoaded: false,
            engineeringError: .networkFailure("Timed out"),
            booksLoaded: true,
            booksError: nil,
            requiresServerSignIn: false
        )
        #expect(transientCaps.engineeringAvailable)

        // Sign-in required keeps Operations open for gateway authentication
        let signInCaps = AreaCapabilities.evaluate(
            health: nil,
            engineeringLoaded: false,
            engineeringError: nil,
            booksLoaded: false,
            booksError: nil,
            requiresServerSignIn: true
        )
        #expect(signInCaps.availableAreas == [.operations])
    }
}
