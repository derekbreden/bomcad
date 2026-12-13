import Foundation
import Testing
@testable import BomcadMobileCore

@Suite("DeepLinkRouter")
struct DeepLinkRouterTests {
    @Test("Parses and serializes Engineering part deep links with fit/print options")
    func engineeringPartsDeepLinks() {
        let fitDest = DeepLinkRouter.parseHash("#engineering/parts?part=PM-0001&mode=fit&a=Pump&b=Cover")
        #expect(fitDest == .engineering(
            EngineeringLocation(section: .parts, partID: "PM-0001", mode: .fit, layer: 1, fitA: "Pump", fitB: "Cover")
        ))
        #expect(DeepLinkRouter.hash(for: fitDest) == "#engineering/parts?part=PM-0001&mode=fit&a=Pump&b=Cover")

        let printDest = DeepLinkRouter.parseHash("#engineering/parts?part=PM-0002&mode=print&layer=42")
        #expect(printDest == .engineering(
            EngineeringLocation(section: .parts, partID: "PM-0002", mode: .print, layer: 42)
        ))
        #expect(DeepLinkRouter.hash(for: printDest) == "#engineering/parts?part=PM-0002&mode=print&layer=42")

        // Default mode=3d and layer=1 omit redundant query parameters matching web/erp/lib/navigation.js.
        let defaultDest = DeepLinkRouter.parseHash("#engineering/parts?part=PM-0001&mode=3d&layer=1")
        #expect(DeepLinkRouter.hash(for: defaultDest) == "#engineering/parts?part=PM-0001")
    }

    @Test("Parses Engineering materials, checks, changes, and guides routes")
    func engineeringSections() {
        #expect(
            DeepLinkRouter.parseHash("#engineering/materials?part=PM-0001")
                == .engineering(EngineeringLocation(section: .materials, partID: "PM-0001"))
        )
        #expect(DeepLinkRouter.parseHash("#engineering/checks") == .engineering(EngineeringLocation(section: .checks)))
        #expect(DeepLinkRouter.parseHash("#engineering/changes") == .engineering(EngineeringLocation(section: .changes)))
        #expect(DeepLinkRouter.parseHash("#engineering/guides") == .engineering(EngineeringLocation(section: .guides)))
        #expect(DeepLinkRouter.parseHash("#engineering") == .engineering(EngineeringLocation(section: .parts)))
    }

    @Test("Parses Books and Operations routes without ever carrying private vault selection")
    func booksAndOperations() {
        #expect(DeepLinkRouter.parseHash("#books/review") == .books(.review))
        #expect(DeepLinkRouter.parseHash("#books/money_out") == .books(.moneyOut))
        #expect(DeepLinkRouter.parseHash("#books/money_in") == .books(.moneyIn))
        #expect(DeepLinkRouter.parseHash("#books/banking") == .books(.banking))
        #expect(DeepLinkRouter.parseHash("#books/builds_close") == .books(.buildsClose))
        #expect(DeepLinkRouter.parseHash("#books/unknown?vault=secret") == .books(.review))

        #expect(DeepLinkRouter.parseHash("#overview") == .operations(.overview))
        #expect(DeepLinkRouter.parseHash("#proposals") == .operations(.copilots))
        #expect(DeepLinkRouter.parseHash("#operations/warehouse") == .operations(.wmsPm))
        #expect(DeepLinkRouter.parseHash("#operations/field") == .operations(.field))
        #expect(DeepLinkRouter.parseHash("#books/invoices") == .books(.moneyIn))
        #expect(DeepLinkRouter.parseHash("#books/receipts") == .books(.moneyOut))
        #expect(DeepLinkRouter.parseHash("#eto-ecm") == .operations(.etoEcm))
        #expect(DeepLinkRouter.parseHash("#sap-atp") == .operations(.sapAtp))
        #expect(DeepLinkRouter.parseHash("#wms-pm") == .operations(.wmsPm))
        #expect(DeepLinkRouter.parseHash("#unknown-route") == .operations(.overview))
    }

    @Test("Incoming URL parsing confines HTTPS links to configured server and accepts bomcad:// links")
    func incomingURLConfinement() throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com")

        let sameOrigin = URL(string: "https://bomcad.example.com/#engineering/parts?part=PM-0001&mode=fit")!
        #expect(
            DeepLinkRouter.parseIncomingURL(sameOrigin, configuredServer: server)
                == .engineering(EngineeringLocation(section: .parts, partID: "PM-0001", mode: .fit))
        )

        let crossOrigin = URL(string: "https://evil.example.com/#engineering/parts?part=PM-0001")!
        #expect(DeepLinkRouter.parseIncomingURL(crossOrigin, configuredServer: server) == nil)

        let customScheme = URL(string: "bomcad://open#books/review")!
        #expect(DeepLinkRouter.parseIncomingURL(customScheme, configuredServer: server) == .books(.review))

        let directCustom = URL(string: "bomcad://engineering/materials?part=PM-0001")!
        #expect(
            DeepLinkRouter.parseIncomingURL(directCustom, configuredServer: server)
                == .engineering(EngineeringLocation(section: .materials, partID: "PM-0001"))
        )
    }
}
