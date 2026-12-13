import Foundation
import Testing
@testable import Remote

private func choices() throws -> ApplicationOptions {
    try JSONDecoder().decode(
        ApplicationOptions.self, from: Data(
            """
            {
              "companies":[{"code":"US01","name":"One"},{"code":"US02","name":"Two"}],
              "plants":[{"id":"P1","company":"US01","name":"Main"}],
              "vaults":[
                {"slug":"first","company_name":"One","company_code":"US01","currency":"USD"},
                {"slug":"other","company_name":"One","company_code":"US02","currency":"CAD"},
                {"slug":"independent","company_name":"Separate","company_code":"QB","currency":"EUR"}
              ]
            }
            """.utf8))
}

private func status(connection: String = "live", grants: Bool = true) throws -> RemoteStatus {
    let application = """
        {"device_id":"phone","connection_id":"\(connection)","project":"handle","scope":{"operations":"buyer","companies":["US01"]}}
        """
    return try JSONDecoder().decode(
        RemoteStatus.self, from: Data(
            """
            {
              "on":true,"state":"connected",
              "devices":[{"id":"phone","prefix":"abc","status":"connected","connection_id":"\(connection)"}],
              "applications":[\(grants ? application : "")]
            }
            """.utf8))
}

@Test func applicationRolesAndScopeAreOptIn() throws {
    let data = try choices()
    var draft = AccessDraft()
    #expect(draft.scope(in: data) == nil)
    #expect(ApplicationRole(rawValue: "admin") == nil)
    draft.operations = .buyer
    #expect(draft.scope(in: data) == nil)
    draft.limit = .plant("unknown")
    #expect(draft.scope(in: data) == nil)
    draft.limit = .plant("P1")
    let plant = try #require(draft.scope(in: data))
    #expect(plant.operations == "buyer")
    #expect(plant.companies == ["US01"])
    #expect(plant.plants == ["P1"])
    #expect(plant.books == nil)
    #expect(plant.vault == nil)
    #expect(!draft.changes.isEmpty)
    draft.limit = .company("unknown")
    #expect(draft.scope(in: data) == nil)
    draft.limit = .company("US02")
    #expect(draft.scope(in: data)?.companies == ["US02"])
    #expect(draft.scope(in: data)?.plants == [])
    draft.limit = .project
    draft.operations = .auditor
    let whole = try #require(draft.scope(in: data))
    #expect(whole.companies.isEmpty)
    #expect(whole.description.contains("All companies"))
    #expect(draft.changes.isEmpty)
}

@Test func booksRequiresAnExistingFileAndItsFullCompany() throws {
    let data = try choices()
    var draft = AccessDraft(books: .accountant)
    #expect(draft.scope(in: data) == nil)
    draft.vault = "missing"
    #expect(draft.scope(in: data) == nil)
    draft.vault = "first"
    let books = try #require(draft.scope(in: data))
    #expect(books.companies == ["US01"])
    #expect(books.vault == "first")
    #expect(books.books == "accountant")
    #expect(books.operations == nil)
    #expect(draft.changes.contains("close periods"))
    draft.vault = "independent"
    let separate = try #require(draft.scope(in: data))
    #expect(separate.companies.isEmpty)
    #expect(separate.operations == nil)
    #expect(separate.vault == "independent")
    draft.books = .engineer
    #expect(draft.scope(in: data) == nil)
    draft.books = .auditor
    draft.operations = .shopFloor
    draft.limit = .company("US01")
    draft.vault = "other"
    #expect(draft.scope(in: data) == nil)
    draft.vault = "first"
    #expect(draft.scope(in: data)?.operations == "shop_floor")
    draft.limit = .plant("P1")
    #expect(draft.scope(in: data) == nil)
    draft.books = nil
    #expect(draft.scope(in: data)?.vault == nil)
}

@Test func applicationCallsRequireTheExactConnectedDeviceAndHandle() throws {
    let snapshot = try status()
    let entry = try #require(snapshot.applications.first)
    let phone = try #require(snapshot.devices.first)
    let grant = try #require(entry.arguments(for: phone, grant: true))
    #expect(grant["connection_id"] as? String == "live")
    #expect(grant["device_id"] as? String == "phone")
    #expect(grant["project"] as? String == "handle")
    let payload = try #require(grant["scope"] as? [String: Any])
    #expect(payload["operations"] as? String == "buyer")
    #expect(payload["companies"] as? [String] == ["US01"])
    #expect(payload["plants"] as? [String] == [])
    #expect(payload["vault"] == nil)
    #expect(payload["books"] == nil)
    #expect(JSONSerialization.isValidJSONObject(grant))
    let revoke = try #require(entry.arguments(for: phone, grant: false))
    #expect(Set(revoke.keys) == ["device_id", "connection_id", "project"])
    #expect(revoke["connection_id"] as? String == "live")
    for device in [
        RemoteDevice(id: "phone", prefix: "abc", label: "Old app", status: .connected, createdAt: 0),
        RemoteDevice(id: "phone", prefix: "abc", label: "Reconnected", status: .connected, connectionID: "new", createdAt: 0),
        RemoteDevice(id: "other", prefix: "abc", label: "Other", status: .connected, connectionID: "live", createdAt: 0),
        RemoteDevice(id: "phone", prefix: "abc", label: "Offline", status: .paired, connectionID: "live", createdAt: 0),
    ] {
        #expect(entry.arguments(for: device, grant: true) == nil)
        #expect(entry.arguments(for: device, grant: false) == nil)
    }
}

@Test @MainActor func reconnectingInvalidatesTheApprovalUnderReview() async throws {
    let model = RemoteModel.preview(.connected)
    model.applyStatus(try status())
    let first = try #require(model.devices.first)
    #expect(model.isConnected(first))
    #expect(model.applications.count == 1)
    await model.renameDevice(id: first.id, label: "Bench")
    #expect(model.isConnected(first))
    model.applyStatus(try status(connection: "new", grants: false))
    #expect(!model.isConnected(first))
    #expect(model.applications.isEmpty)
    let current = try #require(model.devices.first)
    #expect(model.isConnected(current))
    model.applyStatus(try status(connection: "new"))
    await model.revokeDevice(id: current.id)
    #expect(!model.isConnected(current))
    #expect(model.applications.isEmpty)
    model.applyStatus(try status())
    await model.setOn(false)
    #expect(model.applications.isEmpty)
    #expect(!model.isConnected(first))
}

@Test @MainActor func ordinaryPairingDoesNotEnableApplications() throws {
    let model = RemoteModel.preview(.connected)
    model.applyStatus(try status())
    let old = try JSONDecoder().decode(RemoteStatus.self, from: Data(
        #"{"on":true,"devices":[{"id":"phone","status":"connected"}]}"#.utf8))
    model.applyStatus(old)
    #expect(model.applications.isEmpty)
    #expect(model.connectedCount == 1)
    let device = try #require(model.devices.first)
    #expect(!model.isConnected(device))
}

@Test @MainActor func liveStatusDropsClosedProjectsAndGrantsForOtherConnections() throws {
    let model = RemoteModel.preview(.connected)
    model.applyStatus(try status())
    let phone = try #require(model.devices.first)
    let event = Data(
        """
        {
          "event":"remote.changed",
          "status":{
            "on":true,
            "devices":[{"id":"phone","status":"connected","connection_id":"live"}],
            "applications":[
              {"device_id":"phone","connection_id":"older","project":"other","scope":{"operations":"buyer"}},
              {"device_id":"phone","connection_id":"live","project":"current","scope":{"books":"auditor","vault":"first"}}
            ]
          }
        }
        """.utf8)
    model.handleEvent(name: "remote.changed", json: event)
    #expect(model.isConnected(phone))
    #expect(model.applications.map(\.project) == ["current"])
    let scope = try #require(model.applications.first?.scope)
    #expect(scope.operations == nil)
    #expect(scope.books == "auditor")
    #expect(scope.vault == "first")
    #expect(scope.companies.isEmpty)
    #expect(scope.plants.isEmpty)
    model.applyStatus(try status(grants: false))
    #expect(model.applications.isEmpty)
    #expect(model.isConnected(phone))
}
