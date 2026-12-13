import Foundation
import Testing

@testable import Places

private struct Reply: Decodable {
    let result: BuildPlan
}

/// The sample's plan for two pump mounts, as the engine answers it.
private func samplePlan() throws -> BuildPlan {
    let file = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .appending(path: "../../../crates/service/fixtures/build.plan.json")
    return try JSONDecoder().decode(Reply.self, from: Data(contentsOf: file)).result
}

@Test func theSamplePlanReadsWithItsCurrencyStockAndOrders() throws {
    let plan = try samplePlan()
    #expect(plan.currency == "USD")
    #expect(plan.quantity == 2)
    #expect(plan.buildable?.quantity == 1)
    #expect(plan.buildable?.limitedBy.map(\.name) == ["Cover", "PETG filament", "Screw, M4 × 10, socket head"])
    #expect(plan.toBuy?.lines == 2)
    #expect(plan.toBuy?.cost == 26.2)
    let filament = try #require(plan.stock.first { $0.id == "PM-0008" })
    #expect(filament.available == nil, "a balance never counted is unknown, not 0")
    #expect(filament.location == "Dry box")
    #expect(plan.orders.map(\.id).sorted() == ["PM-0005", "PM-0008"])
}

@Test func aPartMadeFromRawMaterialIsMadeNotAnAssembly() throws {
    let plan = try samplePlan()
    let groups = Dictionary(uniqueKeysWithValues: plan.groups.map { ($0.0, $0.1.map(\.id)) })
    #expect(groups["Make"] == ["PM-0002", "PM-0003", "PM-0006"])
    #expect(groups["Buy"] == ["PM-0008", "PM-0004", "PM-0005"])
    #expect(groups["Assemblies"] == nil)
}

@Test func buyLinesSayPacksCostSellerAndLeadTime() throws {
    let plan = try samplePlan()
    let screw = try #require(plan.stock.first { $0.id == "PM-0005" })
    #expect(plan.buyLine(screw) == "Buy 1 pack of 50 · $4.20 · Fastener Depot · 3 days")
    let filament = try #require(plan.stock.first { $0.id == "PM-0008" })
    #expect(plan.buyLine(filament) == "Buy 1 pack of 1,000 g · $22.00 · Filament Shop · 4 days")
    let pump = try #require(plan.stock.first { $0.id == "PM-0004" })
    #expect(plan.buyLine(pump) == nil)
}

@Test func theOrderListIsPlainTextBySeller() throws {
    let list = try samplePlan().orderList
    #expect(list == """
        Fastener Depot
          Screw, M4 × 10, socket head · SHCS-M4-10-50 · 1 pack of 50 · 50 · $4.20 · https://example.com/fastener-depot/shcs-m4-10

        Filament Shop
          PETG filament · PETG-175-BLK-1KG · 1 pack of 1,000 g · 1,000 g · $22.00 · https://example.com/filament-shop/petg-black

        """)
}

@Test func theBuildSummaryNamesShortagesAndWhatToBuy() throws {
    let brief = try samplePlan().brief
    #expect(brief.contains("4 shortages across 6 planned parts and supplies"))
    #expect(brief.contains("To buy: $26.20 across 2 order lines."))
    #expect(brief.contains("Stock on hand covers 1 build."))
}

@Test func amountsWithoutACurrencyArePlainNumbers() {
    #expect(money(4.2, nil) == "4.20")
    #expect(money(4.2, "USD") == "$4.20")
    #expect(money(4.2, "EUR").contains("4.20"))
}
