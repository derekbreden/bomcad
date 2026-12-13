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
    @Test("Fetches /api/engineering without forging role/actor headers and attaches scoped cookies only")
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

    @Test("Preserves server 403 permission denial and 401 authentication requirements")
    func preservesServerPermissions() async throws {
        let server = try ServerURLPolicy.validate("http://127.0.0.1:8080")
        let client = BomcadAPIClient(server: server, protocolClasses: [StubURLProtocol.self])

        StubURLProtocol.handler = { request in
            let body = #"{"ok":false,"error":"Engineering requires access to the whole project."}"#
            let resp = HTTPURLResponse(
                url: request.url!,
                statusCode: 403,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "application/json"]
            )!
            return (resp, Data(body.utf8))
        }

        await #expect(throws: BomcadAPIError.permissionDenied("Engineering requires access to the whole project.")) {
            try await client.fetchEngineeringManifest()
        }

        StubURLProtocol.handler = { request in
            let resp = HTTPURLResponse(
                url: request.url!,
                statusCode: 401,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "text/html"]
            )!
            return (resp, Data("<html><body>Sign in</body></html>".utf8))
        }

        await #expect(throws: BomcadAPIError.authenticationRequired("Sign in on your Bomcad server to continue.")) {
            try await client.fetchHealth()
        }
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
            try await client.fetchHealth()
        }
    }

    @Test("Posts Books receipt ingest with base64 content, OCR text, and explicit confirmation")
    func booksReceiptIngest() async throws {
        let server = try ServerURLPolicy.validate("http://localhost:8080")
        let client = BomcadAPIClient(server: server, protocolClasses: [StubURLProtocol.self])

        StubURLProtocol.handler = { request in
            #expect(request.httpMethod == "POST")
            #expect(request.url?.path == "/api/books/op/books.receipts.ingest")
            let body = """
            {"ok":true,"data":{"receipt_id":"RCP-001","attachment_id":"ATT-001","filename":"receipt.jpg","mime_type":"image/jpeg","status":"pending_review","extracted":{"vendor":"Fastenal","date":"2026-12-12","total":"42.50","suggested_category":"6320"}}}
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

        let record = try await client.ingestReceipt(payload)
        #expect(record.receiptID == "RCP-001")
        #expect(record.extracted?.vendor == "Fastenal")
        #expect(record.extracted?.total == "42.50")
    }

    @Test("Revisions API never forges X-Bomcad-Role silently and sends it only when explicitly confirmed")
    func revisionsHeaderRBACAndMutations() async throws {
        let server = try ServerURLPolicy.validate("http://127.0.0.1:3480")
        let client = BomcadAPIClient(server: server, protocolClasses: [StubURLProtocol.self])
        let digest = String(repeating: "b", count: 64)

        // 1. Default call sends NO X-Bomcad-Role header and surfaces 403 cleanly.
        StubURLProtocol.handler = { request in
            #expect(request.httpMethod == "GET")
            #expect(request.url?.path == "/api/engineering/revisions")
            #expect(request.url?.query == "part=PM-0003")
            #expect(request.value(forHTTPHeaderField: "X-Bomcad-Role") == nil)
            #expect(request.value(forHTTPHeaderField: "X-Bomcad-Actor") == nil)
            let body = #"{"ok":false,"error":"Engineering revisions require an explicit engineer or admin role in X-Bomcad-Role."}"#
            let resp = HTTPURLResponse(
                url: request.url!,
                statusCode: 403,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "application/json"]
            )!
            return (resp, Data(body.utf8))
        }

        await #expect(
            throws: BomcadAPIError.permissionDenied(
                "Engineering revisions require an explicit engineer or admin role in X-Bomcad-Role."
            )
        ) {
            try await client.fetchEngineeringRevisions(part: "PM-0003")
        }

        // 2. Explicit operatorRole sends X-Bomcad-Role and decodes queue.
        StubURLProtocol.handler = { request in
            #expect(request.value(forHTTPHeaderField: "X-Bomcad-Role") == "engineer")
            let body = """
            {"ok":true,"data":{"project":"Pump Mount","part":{"id":"PM-0003","name":"Bracket","kind":"made"},"applies_changes":false,"disclaimer":"Decisions are recorded in .bomcad/ only.","counts":{"total":0,"pending":0,"proposed":0,"approved":0,"rejected":0,"withdrawn":0},"requests":[]}}
            """
            let resp = HTTPURLResponse(
                url: request.url!,
                statusCode: 200,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "application/json"]
            )!
            return (resp, Data(body.utf8))
        }

        let queue = try await client.fetchEngineeringRevisions(part: "PM-0003", operatorRole: .engineer)
        #expect(queue.project == "Pump Mount")
        #expect(queue.appliesChanges == false)

        // 3. POST approve sends confirm: true + expected_version + proposal_digest and returns applies_changes: false.
        StubURLProtocol.handler = { request in
            #expect(request.httpMethod == "POST")
            #expect(request.url?.path == "/api/engineering/revisions")
            #expect(request.value(forHTTPHeaderField: "X-Bomcad-Role") == "engineer")
            let rawBody = Self.readRequestBody(request)
            let json = (rawBody.flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }) ?? [:]
            #expect(json["action"] as? String == "approve")
            #expect(json["part"] as? String == "PM-0003")
            #expect(json["id"] as? String == "REV-01")
            #expect(json["expected_version"] as? Int == 2)
            #expect(json["confirm"] as? Bool == true)
            #expect(json["proposal_id"] as? String == "PROP-01")
            #expect(json["proposal_digest"] as? String == digest)

            let reply = """
            {"ok":true,"data":{"project":"Pump Mount","part":{"id":"PM-0003","name":"Bracket","kind":"made"},"action":"approve","applies_changes":false,"disclaimer":"Decisions are recorded in .bomcad/ only.","request":{"id":"REV-01","part_id":"PM-0003","part_name":"Bracket","status":"approved","version":3,"prompt":"Thicken foot to 6 mm","constraints":"","requested_by":"local-admin","requested_role":"engineer","proposal_id":"PROP-01","proposal_digest":"\(digest)","decision_by":"local-admin","decision_role":"engineer","decision_note":"Looks good","decision_at":"2026-12-12T10:10:00Z","created_at":"2026-12-12T10:00:00Z","updated_at":"2026-12-12T10:10:00Z","latest_proposal":null,"proposals":[],"history":[]},"counts":{"total":1,"pending":0,"proposed":0,"approved":1,"rejected":0,"withdrawn":0},"requests":[]}}
            """
            let resp = HTTPURLResponse(
                url: request.url!,
                statusCode: 200,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "application/json"]
            )!
            return (resp, Data(reply.utf8))
        }

        let mutation = try await client.postEngineeringRevision(
            .approve(
                part: "PM-0003",
                id: "REV-01",
                expectedVersion: 2,
                proposalID: "PROP-01",
                proposalDigest: digest,
                note: "Looks good",
                confirm: true
            ),
            operatorRole: .engineer
        )
        #expect(mutation.action == "approve")
        #expect(mutation.appliesChanges == false)
        #expect(mutation.request.parsedStatus == .approved)
        #expect(mutation.request.version == 3)

        // 4. Maps HTTP 409 CAS conflicts and HTTP 422 integrity failures distinctly.
        StubURLProtocol.handler = { request in
            let body = #"{"ok":false,"error":"Version conflict: expected 2, current 3"}"#
            let resp = HTTPURLResponse(
                url: request.url!,
                statusCode: 409,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "application/json"]
            )!
            return (resp, Data(body.utf8))
        }

        do {
            _ = try await client.postEngineeringRevision(
                .withdraw(part: "PM-0003", id: "REV-01", expectedVersion: 2, reason: "Superseded"),
                operatorRole: .engineer
            )
            Issue.record("Expected HTTP 409 conflict error.")
        } catch let err as BomcadAPIError {
            #expect(err.isVersionConflict)
            #expect(err.statusCode == 409)
        }

        StubURLProtocol.handler = { request in
            let body = #"{"ok":false,"error":"Stored proposal digest mismatch."}"#
            let resp = HTTPURLResponse(
                url: request.url!,
                statusCode: 422,
                httpVersion: "HTTP/1.1",
                headerFields: ["Content-Type": "application/json"]
            )!
            return (resp, Data(body.utf8))
        }

        do {
            _ = try await client.postEngineeringRevision(
                .reject(part: "PM-0003", id: "REV-01", expectedVersion: 3, reason: "Tampered"),
                operatorRole: .admin
            )
            Issue.record("Expected HTTP 422 integrity error.")
        } catch let err as BomcadAPIError {
            #expect(err.isIntegrityFailure)
            #expect(err.statusCode == 422)
        }
    }

    private static func readRequestBody(_ request: URLRequest) -> Data? {
        if let body = request.httpBody {
            return body
        }
        guard let stream = request.httpBodyStream else { return nil }
        stream.open()
        defer { stream.close() }
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        while stream.hasBytesAvailable {
            let count = stream.read(&buffer, maxLength: buffer.count)
            if count > 0 {
                data.append(buffer, count: count)
            } else {
                break
            }
        }
        return data
    }
}
