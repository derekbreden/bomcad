import Foundation
import Testing
@testable import BomcadMobileCore

@Suite("ServerURLPolicy")
struct ServerURLPolicyTests {
    @Test("Accepts trusted HTTPS servers and E2EE paired relay")
    func acceptsTrustedHTTPSAndPairedRelay() throws {
        let validated = try ServerURLPolicy.validate("  HTTPS://Bomcad.Example.com:443/team/  ")
        #expect(validated.baseURL.absoluteString == "https://bomcad.example.com/team")
        #expect(validated.origin == ServerOrigin(scheme: "https", host: "bomcad.example.com", port: 443))
        #expect(validated.transportClass == .trustedHTTPS)
        #expect(!validated.requiresExplicitLANTrust)
        #expect(!validated.isPairedRelay)
        #expect(validated.basePath == "/team")

        let relay = try ServerURLPolicy.validate(ServerURLPolicy.pairedRelayURLString)
        #expect(relay.isPairedRelay)
        #expect(relay.transportClass == .trustedHTTPS)
        #expect(!relay.requiresExplicitLANTrust)
    }

    @Test("Accepts custom port HTTPS servers")
    func acceptsCustomPortHTTPS() throws {
        let validated = try ServerURLPolicy.validate("https://erp.factory.internal:8443/")
        #expect(validated.baseURL.absoluteString == "https://erp.factory.internal:8443")
        #expect(validated.origin.port == 8443)
        #expect(validated.transportClass == .trustedHTTPS)
    }

    @Test("Accepts local loopback HTTP servers for development")
    func acceptsLoopbackHTTP() throws {
        for raw in [
            "http://127.0.0.1:3480",
            "http://localhost:3480",
            "http://[::1]:3480",
        ] {
            let validated = try ServerURLPolicy.validate(raw)
            #expect(validated.isLoopbackDevelopment)
            #expect(validated.transportClass == .localLoopback)
            #expect(!validated.requiresExplicitLANTrust)
        }
    }

    @Test("Accepts private LAN and mDNS HTTP servers with explicit trust + token gate")
    func acceptsPrivateLANAndMDNSWithExplicitTrustAndToken() throws {
        for raw in [
            "http://192.168.1.25:3480",
            "http://10.0.0.5:3480",
            "http://172.16.4.12:3480",
            "http://172.31.255.1:3480",
            "http://100.64.12.8:3480",
            "http://workshop-mac.local:3480",
            "http://shop.lan:3480",
            "http://bomcad.home.arpa:3480",
            "http://[fd12:3456:789a::1]:3480",
        ] {
            let validated = try ServerURLPolicy.validate(raw)
            #expect(validated.isLocalNetworkHTTP)
            #expect(validated.transportClass == .localNetworkHTTP)
            #expect(validated.requiresExplicitLANTrust)

            // Must fail closed without explicit trust confirmation.
            #expect(throws: ServerConnectionTrustError.lanTrustNotConfirmed(validated.origin.displayString)) {
                try ServerURLPolicy.authorizeConnection(
                    to: validated,
                    lanTrustConfirmed: false,
                    bearerToken: "bct_valid_token"
                )
            }

            // Must fail closed without a bearer/session auth token.
            #expect(throws: ServerConnectionTrustError.lanAuthTokenRequired(validated.origin.displayString)) {
                try ServerURLPolicy.authorizeConnection(
                    to: validated,
                    lanTrustConfirmed: true,
                    bearerToken: "   "
                )
            }

            // Succeeds when both explicit trust and auth token are provided.
            try ServerURLPolicy.authorizeConnection(
                to: validated,
                lanTrustConfirmed: true,
                bearerToken: "bct_lan_token_123"
            )
        }
    }

    @Test("Still rejects plain HTTP for public internet hosts, 0.0.0.0, and spoofed domains")
    func rejectsPublicPlainHTTP() {
        for raw in [
            "http://bomcad.example.com",
            "http://8.8.8.8:3480",
            "http://172.32.0.1:3480",
            "http://172.15.0.1:3480",
            "http://0.0.0.0:3480",
            "http://255.255.255.255:3480",
            "http://localhost.evil.com:3480",
            "http://evil.local.example.com:3480",
            "http://.local:3480",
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

    @Test("Derives stable, tenant-isolated persistent WKWebsiteDataStore UUIDs")
    func deterministicPersistentDataStoreIDs() throws {
        let lanA = try ServerURLPolicy.validate("http://192.168.1.42:3480")
        let lanB = try ServerURLPolicy.validate("http://192.168.1.42:3480/")
        let other = try ServerURLPolicy.validate("http://192.168.1.43:3480")

        #expect(lanA.persistentDataStoreIdentifier(tenantSlug: "acme") == lanB.persistentDataStoreIdentifier(tenantSlug: "ACME"))
        #expect(lanA.persistentDataStoreIdentifier(tenantSlug: "acme") != lanA.persistentDataStoreIdentifier(tenantSlug: "beta"))
        #expect(lanA.persistentDataStoreIdentifier(tenantSlug: "acme") != other.persistentDataStoreIdentifier(tenantSlug: "acme"))
    }

    @Test("Enforces strict same-origin matching across scheme, host, and port")
    func sameOriginMatching() throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com:8443/app")
        #expect(ServerURLPolicy.isSameOrigin(URL(string: "https://bomcad.example.com:8443/api/v2/health")!, as: server))
        #expect(!ServerURLPolicy.isSameOrigin(URL(string: "https://bomcad.example.com/api/v2/health")!, as: server))
        #expect(!ServerURLPolicy.isSameOrigin(URL(string: "http://bomcad.example.com:8443/api/v2/health")!, as: server))
        #expect(!ServerURLPolicy.isSameOrigin(URL(string: "https://evil.example.com:8443/api/v2/health")!, as: server))

        let defaultPortServer = try ServerURLPolicy.validate("https://bomcad.example.com")
        #expect(ServerURLPolicy.isSameOrigin(scheme: "https", host: "bomcad.example.com", port: 0, as: defaultPortServer))
        #expect(!ServerURLPolicy.isSameOrigin(scheme: "http", host: "bomcad.example.com", port: 0, as: defaultPortServer))
    }

    @Test("Resolves relative endpoints safely without allowing host override")
    func resolveEndpoints() throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com/erp")
        let resolved = ServerURLPolicy.resolveEndpoint(
            path: "/api/v2/tenants",
            against: server
        )
        #expect(resolved?.absoluteString == "https://bomcad.example.com/erp/api/v2/tenants")
        #expect(ServerURLPolicy.resolveEndpoint(path: "//evil.com/api/v2/health", against: server) == nil)
        #expect(ServerURLPolicy.resolveEndpoint(path: "https://evil.com/api/v2/health", against: server) == nil)
    }

    @Test("ServerProfileStore persists non-secret LAN trust and last connected ID")
    func profileStoreRoundTrip() throws {
        let suite = "com.bomcad.mobile.tests.\(UUID().uuidString)"
        let store = ServerProfileStore(suiteName: suite)
        defer { store.clearAll() }

        let server = try ServerURLPolicy.validate("http://192.168.1.50:3480")
        let profile = ServerProfile(
            label: "Workshop Mac",
            validatedURL: server,
            lastConnectedAt: Date(),
            lanTrustConfirmed: true,
            lastTenantSlug: "mowing-co"
        )
        let saved = try store.upsert(profile)
        store.setLastConnectedProfileID(profile.id)

        #expect(saved.count == 1)
        let loaded = try #require(store.loadProfiles().first)
        #expect(loaded.baseURLString == "http://192.168.1.50:3480")
        #expect(loaded.lanTrustConfirmed)
        #expect(loaded.lastTenantSlug == "mowing-co")
        #expect(store.loadLastConnectedProfileID() == profile.id)

        let afterDelete = store.remove(id: profile.id)
        #expect(afterDelete.isEmpty)
    }
}
