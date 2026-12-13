import Foundation
import Testing
@testable import BomcadMobileCore

private final class StubURLProtocol: URLProtocol, @unchecked Sendable {
    nonisolated(unsafe) static var handler: (@Sendable (URLRequest) throws -> (HTTPURLResponse, Data))?

    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        guard let handler = Self.handler else {
            client?.urlProtocol(self, didFailWithError: URLError(.badServerResponse))
            return
        }
        do {
            let (response, data) = try handler(request)
            client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
            client?.urlProtocol(self, didLoad: data)
            client?.urlProtocolDidFinishLoading(self)
        } catch {
            client?.urlProtocol(self, didFailWithError: error)
        }
    }

    override func stopLoading() {}
}

@Suite("BomcadAPIClient", .serialized)
struct BomcadAPIClientTests {
    @Test("Probes /api/v2/health, decodes v2 tenants, attaches Bearer token, and never forges X-Bomcad-* headers")
    func fetchesV2HealthAndTenantsWithBearerToken() async throws {
        let server = try ServerURLPolicy.validate("http://192.168.1.42:3480")
        let client = BomcadAPIClient(
            server: server,
            protocolClasses: [StubURLProtocol.self],
            tokenProvider: { _ in "bct_lan_secret_token" }
        )

        StubURLProtocol.handler = { request in
            #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer bct_lan_secret_token")
            #expect(request.value(forHTTPHeaderField: "X-Bomcad-Role") == nil)
            #expect(request.value(forHTTPHeaderField: "X-Bomcad-Actor") == nil)
            #expect(request.value(forHTTPHeaderField: "X-Bomcad-Companies") == nil)

            if request.url?.path == "/api/v2/health" {
                let body = """
                {"ok":true,"data":{"status":"ok","api_version":"v2","version":"2.0.0","auth_mode":"local_single_owner","storage_backend":"sqlite_wal","loopback_enabled":true}}
                """
                let resp = HTTPURLResponse(
                    url: request.url!,
                    statusCode: 200,
                    httpVersion: "HTTP/1.1",
                    headerFields: ["Content-Type": "application/json"]
                )!
                return (resp, Data(body.utf8))
            }

            if request.url?.path == "/api/v2/tenants" {
                let body = """
                {"ok":true,"data":{"tenants":[{"slug":"green-lawn","business_profile":"field_service","schema_version":2,"last_seq":14,"event_count":14,"companies":["US01"],"wal_mode":true}]}}
                """
                let resp = HTTPURLResponse(
                    url: request.url!,
                    statusCode: 200,
                    httpVersion: "HTTP/1.1",
                    headerFields: ["Content-Type": "application/json"]
                )!
                return (resp, Data(body.utf8))
            }

            let resp = HTTPURLResponse(
                url: request.url!,
                statusCode: 404,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "application/json"]
            )!
            return (resp, Data(#"{"ok":false,"error":{"code":"NOT_FOUND","message":"Not found"}}"#.utf8))
        }

        let health = try await client.fetchHealth()
        #expect(health.isHealthy)
        #expect(health.isV2)
        #expect(health.storageBackend == "sqlite_wal")

        let tenantList = try await client.fetchV2Tenants()
        #expect(tenantList.tenants.count == 1)
        #expect(tenantList.tenants.first?.slug == "green-lawn")
        #expect(tenantList.tenants.first?.companies.map(\.code) == ["US01"])
    }

    @Test("Decodes structured /api/v2 error envelopes and falls back to /api/health on legacy servers")
    func structuredV2ErrorsAndLegacyFallback() async throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com")
        let client = BomcadAPIClient(server: server, protocolClasses: [StubURLProtocol.self])

        StubURLProtocol.handler = { request in
            if request.url?.path == "/api/v2/health" {
                let resp = HTTPURLResponse(
                    url: request.url!,
                    statusCode: 404,
                    httpVersion: "HTTP/1.1",
                    headerFields: ["Content-Type": "application/json"]
                )!
                return (resp, Data(#"{"ok":false,"error":{"code":"NOT_FOUND","message":"v2 not mounted"}}"#.utf8))
            }
            if request.url?.path == "/api/health" {
                let resp = HTTPURLResponse(
                    url: request.url!,
                    statusCode: 200,
                    httpVersion: "HTTP/1.1",
                    headerFields: ["Content-Type": "application/json"]
                )!
                return (resp, Data(#"{"ok":true,"data":{"status":"ok","workspace_name":"Legacy Shop","companies":["US01"]}}"#.utf8))
            }
            let resp = HTTPURLResponse(
                url: request.url!,
                statusCode: 403,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "application/json"]
            )!
            return (resp, Data(#"{"ok":false,"error":{"code":"FORBIDDEN","message":"Tenant access denied"}}"#.utf8))
        }

        let health = try await client.fetchHealth()
        #expect(health.isHealthy)
        #expect(!health.isV2)
        #expect(health.displayWorkspaceName == "Legacy Shop")

        await #expect(throws: BomcadAPIError.permissionDenied("Tenant access denied")) {
            try await client.fetchV2Tenants()
        }
    }

    @Test("Fetches /api/engineering without forging headers and attaches scoped cookies only")
    func fetchesEngineeringWithoutForgedHeaders() async throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com")
        let sessionCookie = try #require(
            HTTPCookie(properties: [
                .domain: "bomcad.example.com",
                .path: "/",
                .name: "bomcad_session",
                .value: "sess-123",
                .secure: "TRUE",
            ])
        )
        let foreignCookie = try #require(
            HTTPCookie(properties: [
                .domain: "other.example.com",
                .path: "/",
                .name: "foreign_secret",
                .value: "do-not-send",
                .secure: "TRUE",
            ])
        )

        StubURLProtocol.handler = { request in
            #expect(request.value(forHTTPHeaderField: "X-Bomcad-Role") == nil)
            #expect(request.value(forHTTPHeaderField: "X-Bomcad-Actor") == nil)
            #expect(request.value(forHTTPHeaderField: "X-Bomcad-Companies") == nil)
            let cookieHeader = request.value(forHTTPHeaderField: "Cookie") ?? ""
            #expect(cookieHeader.contains("bomcad_session=sess-123"))
            #expect(!cookieHeader.contains("foreign_secret"))

            let body = """
            {"ok":true,"data":{"project":"Pump Mount","roots":["PM-0001"],"parts":[{"id":"PM-0001","name":"Pump","kind":"assembly","description":null,"unit":"ea","model_url":"/api/engineering/model?part=PM-0001","solids":["pump"],"scene_solids":["pump"],"bom":[],"print":false}]}}
            """
            let resp = HTTPURLResponse(
                url: request.url!,
                statusCode: 200,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "application/json"]
            )!
            return (resp, Data(body.utf8))
        }

        let client = BomcadAPIClient(
            server: server,
            protocolClasses: [StubURLProtocol.self],
            cookieProvider: { _ in [sessionCookie, foreignCookie] }
        )

        let manifest = try await client.fetchEngineeringManifest()
        #expect(manifest.project == "Pump Mount")
        #expect(manifest.parts.count == 1)
    }

    @Test("Blocks cross-origin redirects on API requests")
    func blocksCrossOriginRedirects() async throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com")
        let client = BomcadAPIClient(server: server, protocolClasses: [StubURLProtocol.self])

        StubURLProtocol.handler = { request in
            let resp = HTTPURLResponse(
                url: request.url!,
                statusCode: 302,
                httpVersion: "HTTP/1.1",
                headerFields: ["Location": "https://evil.example.net/steal"]
            )!
            return (resp, Data())
        }

        await #expect(throws: BomcadAPIError.crossOriginRedirectBlocked("evil.example.net")) {
            try await client.fetchV2Health()
        }
    }

    @Test("Posts Books receipt ingest to /api/v2/tenants/{tenant}/books/op/books.receipts.ingest cleanly")
    func booksReceiptIngestV2() async throws {
        let server = try ServerURLPolicy.validate("http://192.168.1.42:3480")
        let client = BomcadAPIClient(
            server: server,
            protocolClasses: [StubURLProtocol.self],
            tokenProvider: { _ in "bct_books_token" }
        )

        StubURLProtocol.handler = { request in
            #expect(request.httpMethod == "POST")
            #expect(request.url?.path == "/api/v2/tenants/pump-shop/books/op/books.receipts.ingest")
            #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer bct_books_token")
            let body = """
            {"ok":true,"data":{"receipt_id":"RCP-001","attachment_id":"ATT-001","filename":"receipt.jpg","mime_type":"image/jpeg","status":"pending_review","extracted":{"vendor":"Fastenal","date":"2026-12-13","total":"42.50","suggested_category":"6320"}}}
            """
            let resp = HTTPURLResponse(
                url: request.url!,
                statusCode: 200,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "application/json"]
            )!
            return (resp, Data(body.utf8))
        }

        let payload = BooksReceiptIngestRequest(
            vault: "pump-shop",
            filename: "../receipt.jpg",
            mimeType: "image/jpeg",
            contentData: Data([0xFF, 0xD8, 0xFF, 0xD9]),
            rawText: "Fastenal Total $42.50",
            searchStatementAccount: "2050",
            confirmed: true
        )
        #expect(payload.filename == "receipt.jpg")
        #expect(payload.confirmed)

        let record = try await client.ingestReceipt(payload, tenantSlug: "pump-shop")
        #expect(record.receiptID == "RCP-001")
        #expect(record.extracted?.vendor == "Fastenal")
        #expect(record.extracted?.total == "42.50")
    }
}
