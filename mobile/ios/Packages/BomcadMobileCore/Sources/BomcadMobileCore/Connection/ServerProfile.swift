import Foundation

/// A user-saved Bomcad server target.
/// Deliberately stores ONLY non-secret connection metadata (label, normalized base URL, timestamp).
/// Passwords, tokens, and account credentials are NEVER persisted here or anywhere on disk.
public struct ServerProfile: Identifiable, Equatable, Hashable, Sendable, Codable {
    public let id: UUID
    public var label: String
    public let baseURLString: String
    public var lastConnectedAt: Date?

    public init(
        id: UUID = UUID(),
        label: String,
        validatedURL: ValidatedServerURL,
        lastConnectedAt: Date? = nil
    ) {
        self.id = id
        let cleanLabel = label.trimmingCharacters(in: .whitespacesAndNewlines)
        self.label = cleanLabel.isEmpty ? validatedURL.origin.host : cleanLabel
        self.baseURLString = validatedURL.baseURL.absoluteString
        self.lastConnectedAt = lastConnectedAt
    }

    public func validatedURL() throws -> ValidatedServerURL {
        try ServerURLPolicy.validate(baseURLString)
    }

    public var isLoopback: Bool {
        (try? validatedURL().isLoopbackDevelopment) ?? false
    }

    public var hostDisplay: String {
        (try? validatedURL().origin.displayString) ?? baseURLString
    }
}
