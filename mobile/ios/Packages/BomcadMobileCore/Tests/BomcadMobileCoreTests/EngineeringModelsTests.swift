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

    @Test("Evaluates standalone Books & Operations on v2 servers without an open CAD project")
    func capabilityGatedAreasStandaloneBooksAndOps() {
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

        // Pure v2 Books + Operations server with NO CAD project open (`/api/engineering` -> 404, legacy `/api/books/vaults` -> 404)
        let v2Health = ServerHealth(status: "ok", apiVersion: "v2", version: "2.0.0", storageBackend: "sqlite_wal")
        let v2NoCadCaps = AreaCapabilities.evaluate(
            health: v2Health,
            engineeringLoaded: false,
            engineeringError: .notFound("No CAD project open"),
            booksLoaded: false,
            booksError: .notFound("Legacy vaults not mounted"),
            requiresServerSignIn: false,
            hasAuthorizedTenants: true
        )
        #expect(v2NoCadCaps.availableAreas == [.operations, .books])
        #expect(v2NoCadCaps.booksAvailable)
        #expect(v2NoCadCaps.operationsAvailable)
        #expect(!v2NoCadCaps.engineeringAvailable)
        #expect(v2NoCadCaps.canSwitchArea)
        #expect(v2NoCadCaps.resolvedArea(preferring: .engineering) == .operations)
        #expect(v2NoCadCaps.resolvedArea(preferring: .books) == .books)

        // Headless CAD-only legacy server hides Operations and Books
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
    }
}
