import Design
import Engine
import Foundation
import Testing

@testable import Places

@MainActor
struct ErpTests {
    @Test func sectionsMapCleanlyToUnifiedWebAppRoutesAndGroups() {
        #expect(ErpSection.allCases.count == 12)
        #expect(ErpSection.allCases.map(\.route) == [
            "overview", "approvals", "configurator", "eto-ecm",
            "mrp", "inventory", "mes", "wms",
            "sales", "field", "finance", "compliance",
        ])
        #expect(ErpSection.configurator.groupHeading == "Product")
        #expect(ErpSection.planning.groupHeading == "Production")
        #expect(ErpSection.salesAvailability.groupHeading == "Commercial")
        #expect(ErpSection.journal.groupHeading == "Finance")
    }

    @Test func densityAndAppearancePersistInUserDefaults() {
        let suite = "com.bomcad.erp.tests.\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }

        let model1 = ErpWorkbenchModel(
            workspacePath: "/Workspace/Shop",
            requests: Requests { _, _ in Data() },
            userDefaults: defaults
        )
        #expect(model1.density == .comfortable)
        #expect(model1.appearance == .system)

        model1.density = .dense
        model1.appearance = .dark
        #expect(defaults.string(forKey: ErpWorkbenchModel.densityDefaultsKey) == "dense")
        #expect(defaults.string(forKey: ErpWorkbenchModel.appearanceDefaultsKey) == "dark")

        let model2 = ErpWorkbenchModel(
            workspacePath: "/Workspace/Shop",
            requests: Requests { _, _ in Data() },
            userDefaults: defaults
        )
        #expect(model2.density == .dense)
        #expect(model2.appearance == .dark)
    }

    @Test func refreshStatusReadsStatusAndTenantsOverApiRequest() async throws {
        let requests = Requests { op, raw in
            #expect(op == "api.request")
            let body = (try? JSONSerialization.jsonObject(with: Data(raw.utf8))) as? [String: Any]
            let path = body?["path"] as? String ?? ""
            let payload: String
            if path == "/api/status" {
                payload = #"{"ok":true,"data":{"status":"ok"}}"#
            } else {
                payload = #"{"ok":true,"data":{"tenants":[{"slug":"pump-shop","companies":["US01"],"event_count":12}]}}"#
            }
            let encoded = Data(payload.utf8).base64EncodedString()
            return Data(
                #"{"ok":true,"result":{"status":200,"contentType":"application/json","body":"\#(encoded)"}}"#.utf8
            )
        }

        let model = ErpWorkbenchModel(workspacePath: "/Workspace/PumpShop", requests: requests)
        await model.refreshStatus()
        #expect(model.apiHealthy)
        #expect(model.tenants.count == 1)
        #expect(model.tenants[0].slug == "pump-shop")
        #expect(model.selectedTenantSlug == "pump-shop")

        model.syncRoute("mrp")
        #expect(model.section == .planning)
        model.syncRoute("/finance")
        #expect(model.section == .journal)
    }
}
