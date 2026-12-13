import Foundation

/// Stores the user's chosen server URLs in UserDefaults (non-secret metadata only).
/// Never stores passwords, auth tokens, cookies, or hardcoded default/demo accounts.
public struct ServerProfileStore: Sendable {
    public static let storageKey = "com.bomcad.mobile.savedServerProfiles.v1"
    public static let lastConnectedIDKey = "com.bomcad.mobile.lastConnectedProfileID.v1"

    private let suiteName: String?

    public init(suiteName: String? = nil) {
        self.suiteName = suiteName
    }

    private func defaults() -> UserDefaults {
        if let suiteName, let custom = UserDefaults(suiteName: suiteName) {
            return custom
        }
        return .standard
    }

    public func loadLastConnectedProfileID() -> UUID? {
        guard let raw = defaults().string(forKey: Self.lastConnectedIDKey) else { return nil }
        return UUID(uuidString: raw)
    }

    public func setLastConnectedProfileID(_ id: UUID?) {
        if let id {
            defaults().set(id.uuidString, forKey: Self.lastConnectedIDKey)
        } else {
            defaults().removeObject(forKey: Self.lastConnectedIDKey)
        }
    }

    /// Loads saved profiles, silently discarding any entry that fails `ServerURLPolicy` validation.
    public func loadProfiles() -> [ServerProfile] {
        guard let data = defaults().data(forKey: Self.storageKey),
              let decoded = try? JSONDecoder().decode([ServerProfile].self, from: data)
        else {
            return []
        }
        return decoded.filter { (try? $0.validatedURL()) != nil }
    }

    /// Saves or updates a validated profile keyed by canonical base URL string.
    @discardableResult
    public func upsert(_ profile: ServerProfile) throws -> [ServerProfile] {
        _ = try profile.validatedURL()
        var list = loadProfiles()
        if let index = list.firstIndex(where: { $0.baseURLString == profile.baseURLString || $0.id == profile.id }) {
            list[index] = profile
        } else {
            list.insert(profile, at: 0)
        }
        list.sort { lhs, rhs in
            (lhs.lastConnectedAt ?? .distantPast) > (rhs.lastConnectedAt ?? .distantPast)
        }
        persist(list)
        return list
    }

    @discardableResult
    public func remove(id: UUID) -> [ServerProfile] {
        var list = loadProfiles()
        list.removeAll { $0.id == id }
        persist(list)
        return list
    }

    public func clearAll() {
        defaults().removeObject(forKey: Self.storageKey)
        defaults().removeObject(forKey: Self.lastConnectedIDKey)
    }

    private func persist(_ profiles: [ServerProfile]) {
        if let data = try? JSONEncoder().encode(profiles) {
            defaults().set(data, forKey: Self.storageKey)
        }
    }
}
