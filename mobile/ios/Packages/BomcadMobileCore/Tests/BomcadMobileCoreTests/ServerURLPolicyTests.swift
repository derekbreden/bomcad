import Foundation
import Testing
@testable import BomcadMobileCore

@Suite("ServerURLPolicy")
struct ServerURLPolicyTests {
    @Test("Accepts trusted HTTPS servers and normalizes default port and trailing slash")
    func acceptsTrustedHTTPS() throws {
        let validated = try ServerURLPolicy.validate("  HTTPS://Bomcad.Example.com:443/team/  ")
        #expect(validated.baseURL.absoluteString == "https://bomcad.example.com/team")
        #expect(validated.origin == ServerOrigin(scheme: "https", host: "bomcad.example.com", port: 443))
        #expect(!validated.isLoopbackDevelopment)
        #expect(validated.basePath == "/team")
    }

    @Test("Accepts custom port HTTPS servers")
    func acceptsCustomPortHTTPS() throws {
        let validated = try ServerURLPolicy.validate("https://erp.factory.internal:8443/")
        #expect(validated.baseURL.absoluteString == "https://erp.factory.internal:8443")
        #expect(validated.origin.port == 8443)
    }

    @Test("Accepts local loopback HTTP servers for development")
    func acceptsLoopbackHTTP() throws {
        for raw in [
            "http://127.0.0.1:8080",
            "http://localhost:3000",
            "http://[::1]:8080",
        ] {
            let validated = try ServerURLPolicy.validate(raw)
            #expect(validated.isLoopbackDevelopment)
        }
    }

    @Test("Rejects plain HTTP for non-loopback hosts including LAN IPs")
    func rejectsNonLoopbackHTTP() {
        for raw in [
            "http://bomcad.example.com",
            "http://192.168.1.25:8080",
            "http://10.0.0.5:8080",
            "http://0.0.0.0:8080",
            "http://localhost.evil.com:8080",
        ] {
            #expect(throws: ServerURLValidationError.self) {
                try ServerURLPolicy.validate(raw)
            }
        }
    }

    @Test("Rejects embedded credentials, queries, fragments, and unsafe schemes")
    func rejectsCredentialsAndUnsafeSchemes() {
        #expect(throws: ServerURLValidationError.embeddedCredentialsForbidden) {
            try ServerURLPolicy.validate("https://alice:secret@bomcad.example.com")
        }
        #expect(throws: ServerURLValidationError.embeddedCredentialsForbidden) {
            try ServerURLPolicy.validate("https://alice@bomcad.example.com")
        }
        #expect(throws: ServerURLValidationError.queryOrFragmentForbidden) {
            try ServerURLPolicy.validate("https://bomcad.example.com?token=abc")
        }
        #expect(throws: ServerURLValidationError.queryOrFragmentForbidden) {
            try ServerURLPolicy.validate("https://bomcad.example.com#overview")
        }
        #expect(throws: ServerURLValidationError.unsupportedScheme("javascript")) {
            try ServerURLPolicy.validate("javascript:alert(1)")
        }
        #expect(throws: ServerURLValidationError.unsupportedScheme("file")) {
            try ServerURLPolicy.validate("file:///etc/passwd")
        }
    }

    @Test("Enforces strict same-origin matching across scheme, host, and port")
    func sameOriginMatching() throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com:8443/app")
        #expect(ServerURLPolicy.isSameOrigin(URL(string: "https://bomcad.example.com:8443/api/health")!, as: server))
        #expect(!ServerURLPolicy.isSameOrigin(URL(string: "https://bomcad.example.com/api/health")!, as: server))
        #expect(!ServerURLPolicy.isSameOrigin(URL(string: "http://bomcad.example.com:8443/api/health")!, as: server))
        #expect(!ServerURLPolicy.isSameOrigin(URL(string: "https://evil.example.com:8443/api/health")!, as: server))

        // WKSecurityOrigin uses port 0 for default scheme port.
        let defaultPortServer = try ServerURLPolicy.validate("https://bomcad.example.com")
        #expect(ServerURLPolicy.isSameOrigin(scheme: "https", host: "bomcad.example.com", port: 0, as: defaultPortServer))
        #expect(!ServerURLPolicy.isSameOrigin(scheme: "http", host: "bomcad.example.com", port: 0, as: defaultPortServer))
    }

    @Test("Resolves relative endpoints safely without allowing host override")
    func resolveEndpoints() throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com/erp")
        let resolved = ServerURLPolicy.resolveEndpoint(
            path: "/api/engineering/fit",
            queryItems: [URLQueryItem(name: "part", value: "PM-0001")],
            against: server
        )
        #expect(resolved?.absoluteString == "https://bomcad.example.com/erp/api/engineering/fit?part=PM-0001")
        #expect(ServerURLPolicy.resolveEndpoint(path: "//evil.com/api/health", against: server) == nil)
        #expect(ServerURLPolicy.resolveEndpoint(path: "https://evil.com/api/health", against: server) == nil)
    }

    @Test("ServerProfileStore persists only non-secret validated profiles")
    func profileStoreRoundTrip() throws {
        let suite = "com.bomcad.mobile.tests.\(UUID().uuidString)"
        let store = ServerProfileStore(suiteName: suite)
        defer { store.clearAll() }

        let server = try ServerURLPolicy.validate("https://shop.bomcad.internal")
        let profile = ServerProfile(label: "Shop Server", validatedURL: server, lastConnectedAt: Date())
        let saved = try store.upsert(profile)
        #expect(saved.count == 1)
        #expect(store.loadProfiles().first?.baseURLString == "https://shop.bomcad.internal")

        let afterDelete = store.remove(id: profile.id)
        #expect(afterDelete.isEmpty)
    }
}
