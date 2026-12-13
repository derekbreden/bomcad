import Engine
import Foundation
import Observation
import SystemConfiguration

/// Connection state reported by the remote host engine.
public enum RemoteConnectionState: String, Codable, Sendable, Hashable {
    case connected
    case connecting
    case disconnected
    case error

    public init(from decoder: Decoder) throws {
        let raw = try decoder.singleValueContainer().decode(String.self)
        self = RemoteConnectionState(rawValue: raw) ?? .disconnected
    }
}

/// A paired device or pending one-time pairing key.
public struct RemoteDevice: Decodable, Sendable, Identifiable, Hashable {
    public enum Status: String, Codable, Sendable, Hashable {
        case connected
        case paired
        case pending

        public init(from decoder: Decoder) throws {
            let raw = try decoder.singleValueContainer().decode(String.self)
            self = Status(rawValue: raw) ?? .paired
        }
    }

    public let id: String
    public let prefix: String
    public let label: String
    public let status: Status
    let connectionID: String?
    public let platform: String?
    public let browser: String?
    public let createdAt: Double
    public let lastSeen: Double?
    public let expiresAt: Double?
    public let requests: Int

    public init(
        id: String,
        prefix: String,
        label: String,
        status: Status,
        connectionID: String? = nil,
        platform: String? = nil,
        browser: String? = nil,
        createdAt: Double,
        lastSeen: Double? = nil,
        expiresAt: Double? = nil,
        requests: Int = 0
    ) {
        self.id = id
        self.prefix = prefix
        self.label = label
        self.status = status
        self.connectionID = connectionID
        self.platform = platform
        self.browser = browser
        self.createdAt = createdAt
        self.lastSeen = lastSeen
        self.expiresAt = expiresAt
        self.requests = requests
    }

    enum CodingKeys: String, CodingKey {
        case id, prefix, label, status, platform, browser, requests
        case connectionID = "connection_id"
        case createdAt = "created_at"
        case lastSeen = "last_seen"
        case expiresAt = "expires_at"
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(String.self, forKey: .id)
        prefix = try container.decodeIfPresent(String.self, forKey: .prefix) ?? ""
        label = try container.decodeIfPresent(String.self, forKey: .label) ?? "Device"
        status = try container.decodeIfPresent(Status.self, forKey: .status) ?? .paired
        connectionID = try container.decodeIfPresent(String.self, forKey: .connectionID)
        platform = try container.decodeIfPresent(String.self, forKey: .platform)
        browser = try container.decodeIfPresent(String.self, forKey: .browser)
        createdAt = try container.decodeIfPresent(Double.self, forKey: .createdAt) ?? 0
        lastSeen = try container.decodeIfPresent(Double.self, forKey: .lastSeen)
        expiresAt = try container.decodeIfPresent(Double.self, forKey: .expiresAt)
        requests = try container.decodeIfPresent(Int.self, forKey: .requests) ?? 0
    }

    public var createdDate: Date { Date(timeIntervalSince1970: createdAt) }
    public var lastSeenDate: Date? { lastSeen.map { Date(timeIntervalSince1970: $0) } }
    public var expiresDate: Date? { expiresAt.map { Date(timeIntervalSince1970: $0) } }

    /// SF Symbol representing this device's platform or pending key state.
    public var platformSymbol: String {
        if status == .pending { return "key.horizontal" }
        let normalized = (platform ?? "").lowercased()
        if normalized.contains("ipad") { return "ipad" }
        if normalized.contains("iphone") || normalized.contains("ios") || normalized.contains("android") { return "iphone" }
        if normalized.contains("mac") || normalized.contains("windows") || normalized.contains("linux") || normalized.contains("desktop") {
            return "laptopcomputer"
        }
        return "ipad.and.iphone"
    }

    /// Compact "iPadOS · Safari" label when platform or browser is known.
    public var environmentSummary: String? {
        let parts = [platform, browser].compactMap { value -> String? in
            guard let value, !value.isEmpty else { return nil }
            return value
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    func withLabel(_ newLabel: String) -> RemoteDevice {
        RemoteDevice(
            id: id,
            prefix: prefix,
            label: newLabel,
            status: status,
            connectionID: connectionID,
            platform: platform,
            browser: browser,
            createdAt: createdAt,
            lastSeen: lastSeen,
            expiresAt: expiresAt,
            requests: requests
        )
    }
}

/// Snapshot of the remote host, relay connection, and paired devices.
public struct RemoteStatus: Decodable, Sendable, Hashable {
    public let on: Bool
    public let state: RemoteConnectionState
    public let error: String?
    public let hostId: String?
    public let hostName: String
    public let relayUrl: String
    public let webUrl: String
    public let localRelayPort: Int?
    public let connectedCount: Int
    public let devices: [RemoteDevice]
    let applications: [ApplicationAccess]
    public let since: Double?
    public let requests: Int

    public init(
        on: Bool,
        state: RemoteConnectionState,
        error: String? = nil,
        hostId: String? = nil,
        hostName: String = "",
        relayUrl: String = RemoteModel.defaultRelayURL,
        webUrl: String = RemoteModel.defaultWebURL,
        localRelayPort: Int? = nil,
        connectedCount: Int? = nil,
        devices: [RemoteDevice] = [],
        since: Double? = nil,
        requests: Int = 0
    ) {
        self.on = on
        self.state = state
        self.error = error
        self.hostId = hostId
        self.hostName = hostName
        self.relayUrl = relayUrl
        self.webUrl = webUrl
        self.localRelayPort = localRelayPort
        self.connectedCount = connectedCount ?? devices.filter { $0.status == .connected }.count
        self.devices = devices
        applications = []
        self.since = since
        self.requests = requests
    }

    enum CodingKeys: String, CodingKey {
        case on, state, error, devices, applications, since, requests
        case hostId = "host_id"
        case hostName = "host_name"
        case relayUrl = "relay_url"
        case webUrl = "web_url"
        case localRelayPort = "local_relay_port"
        case connectedCount = "connected_count"
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        on = try container.decode(Bool.self, forKey: .on)
        state = try container.decodeIfPresent(RemoteConnectionState.self, forKey: .state) ?? (on ? .connected : .disconnected)
        error = try container.decodeIfPresent(String.self, forKey: .error)
        hostId = try container.decodeIfPresent(String.self, forKey: .hostId)
        hostName = try container.decodeIfPresent(String.self, forKey: .hostName) ?? ""
        relayUrl = try container.decodeIfPresent(String.self, forKey: .relayUrl) ?? RemoteModel.defaultRelayURL
        webUrl = try container.decodeIfPresent(String.self, forKey: .webUrl) ?? RemoteModel.defaultWebURL
        localRelayPort = try container.decodeIfPresent(Int.self, forKey: .localRelayPort)
        devices = try container.decodeIfPresent([RemoteDevice].self, forKey: .devices) ?? []
        applications = try container.decodeIfPresent([ApplicationAccess].self, forKey: .applications) ?? []
        connectedCount = try container.decodeIfPresent(Int.self, forKey: .connectedCount) ?? devices.filter { $0.status == .connected }.count
        since = try container.decodeIfPresent(Double.self, forKey: .since)
        requests = try container.decodeIfPresent(Int.self, forKey: .requests) ?? 0
    }
}

/// Ephemeral one-time pairing secret returned by `remote.pair.create`.
/// Held strictly in memory while the Pairing Sheet is open; never persisted or shown again.
public struct PairingOffer: Decodable, Sendable, Identifiable, Hashable {
    public let id: String
    public let prefix: String
    public let label: String
    public let url: String
    public let expiresAt: Double

    public init(id: String, prefix: String, label: String, url: String, expiresAt: Double) {
        self.id = id
        self.prefix = prefix
        self.label = label
        self.url = url
        self.expiresAt = expiresAt
    }

    enum CodingKeys: String, CodingKey {
        case id, prefix, label, url
        case expiresAt = "expires_at"
    }

    public var expiresDate: Date { Date(timeIntervalSince1970: expiresAt) }

    func withLabel(_ newLabel: String) -> PairingOffer {
        PairingOffer(id: id, prefix: prefix, label: newLabel, url: url, expiresAt: expiresAt)
    }
}

/// One event in the remote activity log.
public struct RemoteActivity: Decodable, Sendable, Identifiable, Hashable {
    public let id: String
    public let deviceId: String?
    public let label: String
    public let action: String
    public let detail: String?
    public let at: Double
    public let ok: Bool

    public init(
        id: String = UUID().uuidString,
        deviceId: String? = nil,
        label: String,
        action: String,
        detail: String? = nil,
        at: Double,
        ok: Bool = true
    ) {
        self.id = id
        self.deviceId = deviceId
        self.label = label
        self.action = action
        self.detail = detail
        self.at = at
        self.ok = ok
    }

    enum CodingKeys: String, CodingKey {
        case label, action, detail, at, ok
        case deviceId = "device_id"
    }

    public init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = UUID().uuidString
        deviceId = try container.decodeIfPresent(String.self, forKey: .deviceId)
        label = try container.decodeIfPresent(String.self, forKey: .label) ?? "Device"
        action = try container.decode(String.self, forKey: .action)
        detail = try container.decodeIfPresent(String.self, forKey: .detail)
        at = try container.decode(Double.self, forKey: .at)
        ok = try container.decodeIfPresent(Bool.self, forKey: .ok) ?? true
    }

    public var date: Date { Date(timeIntervalSince1970: at) }

    /// Short plain-English description of what happened.
    public var summary: String {
        let verb = switch action {
        case "paired": "Paired"
        case "connected": "Connected"
        case "disconnected": "Disconnected"
        case "viewed": "Viewed"
        case "revoked": "Revoked"
        default: action.capitalized
        }
        if let detail, !detail.isEmpty {
            if action == "access" { return detail }
            return action == "viewed" ? "\(verb) \(detail)" : "\(verb) · \(detail)"
        }
        return verb
    }
}

/// Lifecycle of the open Show-Once Pairing Sheet.
public enum PairingSessionState: Equatable, Sendable {
    case idle
    case creating
    case waiting(PairingOffer)
    case paired(RemoteDevice)
    case failed(String)

    public var activeOffer: PairingOffer? {
        if case .waiting(let offer) = self { offer } else { nil }
    }

    public var pairedDevice: RemoteDevice? {
        if case .paired(let device) = self { device } else { nil }
    }
}

/// Persistent preferences and durable storage location for Remote Access.
/// Uses Application Support (never Caches) in the app, and in-memory preferences for demos & tests.
public final class RemoteStorage: @unchecked Sendable {
    private enum Backing {
        case app
        case memory
    }

    private let backing: Backing
    private let lock = NSLock()
    private var held: [String: Any] = [:]
    public let dataDirectory: URL

    private init(_ backing: Backing, dataDirectory: URL) {
        self.backing = backing
        self.dataDirectory = dataDirectory
    }

    /// Production app storage: `UserDefaults.standard` + durable `Application Support/Remote`.
    public static let app = RemoteStorage(
        .app,
        dataDirectory: URL.applicationSupportDirectory.appending(path: "Remote", directoryHint: .isDirectory)
    )

    /// In-memory storage backed by a temporary directory, for demos and tests.
    public static func memory(
        dataDirectory: URL? = nil,
        on: Bool = false,
        preventSleep: Bool = false,
        relayURL: String? = nil,
        webURL: String? = nil,
        useLocalRelay: Bool = false
    ) -> RemoteStorage {
        let dir = dataDirectory
            ?? FileManager.default.temporaryDirectory.appending(path: "bomcad-remote-\(UUID().uuidString)", directoryHint: .isDirectory)
        let storage = RemoteStorage(.memory, dataDirectory: dir)
        storage.held[RemoteModel.Keys.on] = on
        storage.held[RemoteModel.Keys.preventSleep] = preventSleep
        if let relayURL { storage.held[RemoteModel.Keys.relayURL] = relayURL }
        if let webURL { storage.held[RemoteModel.Keys.webURL] = webURL }
        storage.held[RemoteModel.Keys.useLocalRelay] = useLocalRelay
        return storage
    }

    func value(_ key: String) -> Any? {
        switch backing {
        case .memory: lock.withLock { held[key] }
        case .app: UserDefaults.standard.object(forKey: key)
        }
    }

    func set(_ value: Any?, for key: String) {
        switch backing {
        case .memory: lock.withLock { held[key] = value }
        case .app: UserDefaults.standard.set(value, forKey: key)
        }
    }
}

/// Manages Remote Access: relay connection, paired devices, one-time pairing offers, activity,
/// Mac sleep assertion, and bidirectional Follow Mac view sync.
@MainActor
@Observable
public final class RemoteModel {
    public nonisolated static let defaultRelayURL = "wss://relay.bomcad.com"
    public nonisolated static let defaultWebURL = "https://bomcad.com/remote/"
    public nonisolated static let defaultPairingTTL = 600
    public nonisolated static let activityLimit = 30

    nonisolated enum Keys {
        static let on = "remoteOn"
        static let preventSleep = "remotePreventSleep"
        static let relayURL = "remoteRelayURL"
        static let webURL = "remoteWebURL"
        static let useLocalRelay = "remoteUseLocalRelay"
    }

    /// Populated snapshot presets for demos, previews, and tests.
    public enum PreviewPreset: String, CaseIterable, Sendable {
        case off
        case ready
        case pairing
        case paired
        case connected
        case error
    }

    /// Whether remote access is currently running in the engine.
    public private(set) var isOn = false
    /// What the user last asked for with the toggle.
    public private(set) var wantsOn = false
    /// Starting, stopping, or reconnecting is in progress.
    public private(set) var isBusy = false
    public private(set) var connectionState: RemoteConnectionState = .disconnected
    public private(set) var failure: String?
    public private(set) var hostId: String?
    public private(set) var hostName: String
    public private(set) var localRelayPort: Int?
    public private(set) var connectedCount = 0
    public private(set) var devices: [RemoteDevice] = []
    private(set) var applications: [ApplicationAccess] = []
    public private(set) var recentActivity: [RemoteActivity] = []
    public private(set) var since: Double?
    public private(set) var requestCount = 0

    /// Optional toggle to keep this Mac awake while remote access is on.
    public private(set) var preventSleep: Bool
    /// Coordinator WebSocket relay URL (defaults to `wss://relay.bomcad.com`).
    public private(set) var relayURL: String
    /// Web entry URL used in pairing links (defaults to `https://bomcad.com/remote/`).
    public private(set) var webURL: String
    /// Run a local relay on this Mac for same-network / development testing.
    public private(set) var useLocalRelay: Bool

    /// Ephemeral state of the open Show-Once Pairing Sheet.
    public private(set) var pairingSession: PairingSessionState = .idle

    /// Invoked when a connected remote device asks to open a view on this Mac (`remote.open_view`).
    @ObservationIgnored public var onOpenView: (@MainActor (_ project: String, _ view: ViewSpec) -> Void)?

    @ObservationIgnored private let engine: Engine?
    @ObservationIgnored private let storage: RemoteStorage
    @ObservationIgnored private let isPreview: Bool
    @ObservationIgnored private var statusRevision = 0
    @ObservationIgnored private let sleepAssertion = SleepAssertion()
    @ObservationIgnored private var listening: Task<Void, Never>?
    @ObservationIgnored private var settling: Task<Void, Never>?
    @ObservationIgnored private var configChanged = false
    @ObservationIgnored private var activeViewTask: Task<Void, Never>?
    @ObservationIgnored private var pendingActiveView: ActiveView?
    @ObservationIgnored private var lastSentActiveView: ActiveView?

    private struct ActiveView: Equatable {
        let project: String
        let view: ViewSpec
        let title: String
    }

    @ObservationIgnored private static var models: [ObjectIdentifier: RemoteModel] = [:]

    /// The shared remote controller for `engine`. Restores the user's saved toggle state.
    public static func shared(for engine: Engine, storage: RemoteStorage = .app) -> RemoteModel {
        if let model = models[ObjectIdentifier(engine)] { return model }
        let model = RemoteModel(engine: engine, storage: storage, isPreview: false)
        models[ObjectIdentifier(engine)] = model
        return model
    }

    /// A standalone preview model populated with realistic sample data (no live relay required).
    public static func preview(_ preset: PreviewPreset, now: Date = .now) -> RemoteModel {
        let storage = RemoteStorage.memory(on: preset != .off, preventSleep: preset == .connected)
        let model = RemoteModel(engine: nil, storage: storage, isPreview: true)
        model.hostName = "Derek’s MacBook Air"
        model.hostId = "m9K2xQ7pL4vN8wR1tY6zBc"
        let t = now.timeIntervalSince1970

        let ipad = RemoteDevice(
            id: "dev_ipad_01",
            prefix: "bcr_d_8f3a",
            label: "Workshop iPad",
            status: preset == .connected || preset == .paired ? .connected : .paired,
            connectionID: preset == .connected || preset == .paired ? "preview-session" : nil,
            platform: "iPadOS",
            browser: "Safari",
            createdAt: t - 86_400 * 3,
            lastSeen: preset == .connected || preset == .paired ? t - 20 : t - 3_600 * 5,
            expiresAt: nil,
            requests: 42
        )
        let iphone = RemoteDevice(
            id: "dev_iphone_02",
            prefix: "bcr_d_2c9e",
            label: "Shop Floor iPhone",
            status: .paired,
            platform: "iOS",
            browser: "Safari",
            createdAt: t - 86_400 * 12,
            lastSeen: t - 7_200,
            expiresAt: nil,
            requests: 19
        )
        let pendingOffer = PairingOffer(
            id: "pair_9x4m",
            prefix: "bcr_p_4a7d",
            label: "Bench iPad",
            url: "https://bomcad.com/remote/#h=m9K2xQ7pL4vN8wR1tY6zBc&pk=BH7v8sN2qW9pK1mL5tR3xZ6cV0bY4nF8jG2hD7kS9aE1wQ5uP3oI6mN0xC8vB4zA2yT7rW1eK5jH9fG3dS0aP&p=bcr_p_4a7d9kM2nQ8vX1cZ5bL7pR3wT6yH0jF4gS8dN2mK",
            expiresAt: t + 582
        )
        let pendingDevice = RemoteDevice(
            id: pendingOffer.id,
            prefix: pendingOffer.prefix,
            label: pendingOffer.label,
            status: .pending,
            platform: nil,
            browser: nil,
            createdAt: t - 18,
            lastSeen: nil,
            expiresAt: pendingOffer.expiresAt,
            requests: 0
        )

        switch preset {
        case .off:
            model.wantsOn = false
            model.isOn = false
            model.connectionState = .disconnected
            model.devices = [iphone]
            model.connectedCount = 0
        case .ready:
            model.wantsOn = true
            model.isOn = true
            model.connectionState = .connected
            model.devices = []
            model.connectedCount = 0
            model.since = t - 180
        case .pairing:
            model.wantsOn = true
            model.isOn = true
            model.connectionState = .connected
            model.devices = [pendingDevice, iphone]
            model.connectedCount = 0
            model.since = t - 320
            model.pairingSession = .waiting(pendingOffer)
        case .paired:
            model.wantsOn = true
            model.isOn = true
            model.connectionState = .connected
            model.devices = [ipad, iphone]
            model.connectedCount = 1
            model.since = t - 420
            model.pairingSession = .paired(ipad)
        case .connected:
            model.wantsOn = true
            model.isOn = true
            model.preventSleep = true
            model.connectionState = .connected
            model.devices = [ipad, iphone, pendingDevice]
            model.connectedCount = 1
            model.since = t - 2_400
            model.requestCount = 61
            model.recentActivity = [
                RemoteActivity(deviceId: ipad.id, label: ipad.label, action: "viewed", detail: "Pump Mount · 3D", at: t - 25, ok: true),
                RemoteActivity(deviceId: ipad.id, label: ipad.label, action: "viewed", detail: "Bracket · Print", at: t - 95, ok: true),
                RemoteActivity(deviceId: ipad.id, label: ipad.label, action: "connected", detail: "iPadOS · Safari", at: t - 410, ok: true),
                RemoteActivity(deviceId: iphone.id, label: iphone.label, action: "disconnected", detail: nil, at: t - 7_200, ok: true),
            ]
        case .error:
            model.wantsOn = true
            model.isOn = false
            model.connectionState = .error
            model.failure = "Couldn’t reach relay.bomcad.com. Check your internet connection and try again."
            model.devices = [ipad, iphone]
            model.connectedCount = 0
        }
        return model
    }

    private init(engine: Engine?, storage: RemoteStorage, isPreview: Bool) {
        self.engine = engine
        self.storage = storage
        self.isPreview = isPreview
        self.hostName = Self.localHostName()
        self.preventSleep = storage.value(Keys.preventSleep) as? Bool ?? false
        self.relayURL = Self.nonEmpty(storage.value(Keys.relayURL) as? String) ?? Self.defaultRelayURL
        self.webURL = Self.nonEmpty(storage.value(Keys.webURL) as? String) ?? Self.defaultWebURL
        self.useLocalRelay = storage.value(Keys.useLocalRelay) as? Bool ?? false

        if let engine {
            listening = Task { [weak self, engine] in
                for await event in engine.events() {
                    guard let self else { break }
                    self.handleEvent(event)
                }
            }
            if storage.value(Keys.on) as? Bool == true {
                wantsOn = true
                Task { await setOn(true) }
            } else {
                Task { await refresh() }
            }
        }
    }

    // MARK: Presentation helpers

    /// Concise status string for the sidebar footer row.
    public var sidebarStatusText: String {
        if isOn {
            if connectedCount > 0 { return "\(connectedCount) connected" }
            switch connectionState {
            case .connecting: return "Connecting…"
            case .error: return "Error"
            case .connected, .disconnected: return "Ready"
            }
        }
        if wantsOn && (isBusy || connectionState == .connecting) { return "Connecting…" }
        if failure != nil || connectionState == .error { return "Error" }
        return "Off"
    }

    /// Friendly host label shown in status lines (e.g. `bomcad.com` for the default relay).
    public var relayDisplayHost: String {
        if let port = localRelayPort {
            return "local relay (port \(port))"
        }
        if useLocalRelay {
            return "local relay"
        }
        guard let host = URL(string: relayURL)?.host, !host.isEmpty else { return relayURL }
        if host == "relay.bomcad.com" { return "bomcad.com" }
        return host
    }

    /// Whether advanced connection fields differ from their standard defaults.
    public var hasCustomConnectionSettings: Bool {
        relayURL != Self.defaultRelayURL || webURL != Self.defaultWebURL || useLocalRelay
    }

    /// Devices ordered with live connections first, then paired devices, then pending links.
    public var orderedDevices: [RemoteDevice] {
        devices.sorted { lhs, rhs in
            let rank: (RemoteDevice.Status) -> Int = { status in
                switch status {
                case .connected: 0
                case .paired: 1
                case .pending: 2
                }
            }
            let r1 = rank(lhs.status)
            let r2 = rank(rhs.status)
            if r1 != r2 { return r1 < r2 }
            return (lhs.lastSeen ?? lhs.createdAt) > (rhs.lastSeen ?? rhs.createdAt)
        }
    }

    // MARK: Controls

    /// Turns remote access on or off, persisting the choice and settling cleanly.
    public func setOn(_ on: Bool) async {
        wantsOn = on
        storage.set(on, for: Keys.on)
        if !on {
            endPairingSession()
        }
        if isPreview {
            isOn = on
            connectionState = on ? .connected : .disconnected
            failure = nil
            if !on {
                connectedCount = 0
                applications = []
                devices = devices.map { device in
                    device.status == .connected
                        ? RemoteDevice(
                            id: device.id, prefix: device.prefix, label: device.label, status: .paired,
                            platform: device.platform, browser: device.browser, createdAt: device.createdAt,
                            lastSeen: device.lastSeen, expiresAt: device.expiresAt, requests: device.requests
                        )
                        : device
                }
            }
            return
        }
        await settle()
    }

    /// Enables or disables the Mac idle-sleep assertion while remote access is on.
    public func setPreventSleep(_ prevent: Bool) {
        preventSleep = prevent
        storage.set(prevent, for: Keys.preventSleep)
        updateSleepAssertion()
    }

    /// Updates the coordinator relay URL and restarts the connection if running.
    public func setRelayURL(_ url: String) async {
        let normalized = Self.nonEmpty(url) ?? Self.defaultRelayURL
        guard normalized != relayURL else { return }
        relayURL = normalized
        storage.set(normalized, for: Keys.relayURL)
        configChanged = true
        if !isPreview, wantsOn { await settle() }
    }

    /// Updates the web entry URL used in pairing links and restarts if running.
    public func setWebURL(_ url: String) async {
        let normalized = Self.nonEmpty(url) ?? Self.defaultWebURL
        guard normalized != webURL else { return }
        webURL = normalized
        storage.set(normalized, for: Keys.webURL)
        configChanged = true
        if !isPreview, wantsOn { await settle() }
    }

    /// Switches between the hosted coordinator relay and the built-in local relay.
    public func setUseLocalRelay(_ useLocal: Bool) async {
        guard useLocal != useLocalRelay else { return }
        useLocalRelay = useLocal
        storage.set(useLocal, for: Keys.useLocalRelay)
        if !useLocal { localRelayPort = nil }
        configChanged = true
        if isPreview {
            localRelayPort = useLocal ? 47824 : nil
            return
        }
        if wantsOn { await settle() }
    }

    /// Resets relay URL, web URL, and local relay toggle back to standard defaults.
    public func resetConnectionDefaults() async {
        let changed = hasCustomConnectionSettings
        relayURL = Self.defaultRelayURL
        webURL = Self.defaultWebURL
        useLocalRelay = false
        localRelayPort = nil
        storage.set(relayURL, for: Keys.relayURL)
        storage.set(webURL, for: Keys.webURL)
        storage.set(false, for: Keys.useLocalRelay)
        guard changed else { return }
        configChanged = true
        if !isPreview, wantsOn { await settle() }
    }

    /// Retries connecting after an error.
    public func retry() async {
        failure = nil
        configChanged = true
        if isPreview {
            wantsOn = true
            isOn = true
            connectionState = .connected
            return
        }
        wantsOn = true
        storage.set(true, for: Keys.on)
        await settle()
    }

    /// Pulls the latest `remote.status` snapshot from the engine.
    public func refresh() async {
        guard !isPreview, settling == nil, let engine else { return }
        let revision = statusRevision
        let args: [String: Any] = ["data_dir": storage.dataDirectory.path]
        guard let status = try? await engine.call("remote.status", args, as: RemoteStatus.self),
            statusRevision == revision else { return }
        applyStatus(status)
    }

    // MARK: Pairing (show-once secret lifecycle)

    /// Creates a fresh one-time pairing offer. The returned URL is shown once and never stored.
    public func createPairing(label: String, ttlSeconds: Int = defaultPairingTTL) async throws -> PairingOffer {
        let trimmed = label.trimmingCharacters(in: .whitespacesAndNewlines)
        let finalLabel = trimmed.isEmpty ? "Phone or Tablet" : trimmed

        if isPreview {
            let now = Date().timeIntervalSince1970
            let token = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
            let short = String(token.prefix(4))
            let offer = PairingOffer(
                id: "pair_\(short)",
                prefix: "bcr_p_\(short)",
                label: finalLabel,
                url: "\(webURL)#h=\(hostId ?? "previewHostId1234567890")&pk=BH7v8sN2qW9pK1mL5tR3xZ6cV0bY4nF8jG2hD7kS9aE1wQ5uP3oI6mN0xC8vB4zA2yT7rW1eK5jH9fG3dS0aP&p=bcr_p_\(token)",
                expiresAt: now + Double(ttlSeconds)
            )
            let pending = RemoteDevice(
                id: offer.id,
                prefix: offer.prefix,
                label: finalLabel,
                status: .pending,
                createdAt: now,
                expiresAt: offer.expiresAt
            )
            devices.removeAll { $0.id == pending.id }
            devices.insert(pending, at: 0)
            return offer
        }

        guard let engine else {
            throw EngineError(code: "unavailable", message: "Remote access is not available.")
        }
        let offer: PairingOffer = try await engine.call(
            "remote.pair.create",
            ["label": finalLabel, "ttl_seconds": ttlSeconds]
        )
        Task { await refresh() }
        return offer
    }

    /// Opens or regenerates the ephemeral show-once pairing session for `PairingSheet`.
    public func beginPairing(label: String? = nil) async {
        let initialLabel = label?.trimmingCharacters(in: .whitespacesAndNewlines)
        let chosen = (initialLabel?.isEmpty == false ? initialLabel! : defaultNewDeviceLabel())
        pairingSession = .creating
        do {
            let offer = try await createPairing(label: chosen)
            guard pairingSession == .creating else { return }
            pairingSession = .waiting(offer)
        } catch {
            guard pairingSession == .creating else { return }
            pairingSession = .failed(Self.describe(error))
        }
    }

    /// Immediately clears any active pairing secret from memory.
    public func endPairingSession() {
        pairingSession = .idle
    }

    // MARK: Device management

    /// Renames a paired device or pending pairing key.
    public func renameDevice(id: String, label: String) async {
        let trimmed = label.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }

        if case .waiting(let offer) = pairingSession, offer.id == id {
            pairingSession = .waiting(offer.withLabel(trimmed))
        }
        if let idx = devices.firstIndex(where: { $0.id == id }) {
            devices[idx] = devices[idx].withLabel(trimmed)
        }

        guard !isPreview, let engine else { return }
        let args: [String: Any] = ["id": id, "label": trimmed, "data_dir": storage.dataDirectory.path]
        if let reply = try? await engine.call("remote.device.rename", args, as: JSONValue.self) {
            applyStatusIfPresent(reply)
        }
    }

    /// Immediately revokes a paired device or pending pairing link.
    public func revokeDevice(id: String) async {
        if case .waiting(let offer) = pairingSession, offer.id == id {
            endPairingSession()
        }
        devices.removeAll { $0.id == id }
        applications.removeAll { $0.deviceID == id }
        connectedCount = devices.filter { $0.status == .connected }.count

        guard !isPreview, let engine else { return }
        let args: [String: Any] = ["id": id, "data_dir": storage.dataDirectory.path]
        if let reply = try? await engine.call("remote.device.revoke", args, as: JSONValue.self) {
            applyStatusIfPresent(reply)
        }
    }

    /// Immediately revokes every paired device and pending pairing link.
    public func revokeAllDevices() async {
        endPairingSession()
        devices.removeAll()
        applications.removeAll()
        connectedCount = 0

        guard !isPreview, let engine else { return }
        let args: [String: Any] = ["data_dir": storage.dataDirectory.path]
        if let reply = try? await engine.call("remote.device.revoke_all", args, as: JSONValue.self) {
            applyStatusIfPresent(reply)
        }
    }

    // MARK: Access for this connection

    func isConnected(_ device: RemoteDevice) -> Bool {
        guard wantsOn, isOn, !isBusy, device.status == .connected, let id = device.connectionID,
            !id.isEmpty else { return false }
        return devices.contains { $0.status == .connected && $0.id == device.id && $0.connectionID == id }
    }

    func applicationOptions(project: String) async throws -> ApplicationOptions {
        guard !project.isEmpty, let engine else {
            throw EngineError(code: "unavailable", message: "Choose an open project on this Mac.")
        }
        return try await engine.call("remote.application.vaults", ["project": project])
    }

    func changeAccess(_ access: ApplicationAccess, for device: RemoteDevice, grant: Bool) async throws {
        let expired = EngineError(code: "expired", message: "This connection ended. Open Access again for the connected device.")
        guard isConnected(device), let args = access.arguments(for: device, grant: grant), let engine else { throw expired }
        let current = applications.first { $0.deviceID == device.id && $0.project == access.project }
        guard grant ? current == nil : current == access else {
            throw EngineError(code: "changed", message: "Access changed. Review the current permissions and try again.")
        }
        let revision = statusRevision
        let operation = grant ? "remote.application.grant" : "remote.application.revoke"
        let status: RemoteStatus = try await engine.call(operation, args)
        guard isConnected(device) else { throw expired }
        if statusRevision == revision {
            applyStatus(status)
        } else {
            await refresh()
        }
        guard isConnected(device) else { throw expired }
        let result = applications.first { $0.deviceID == device.id && $0.project == access.project }
        guard grant ? result == access : result == nil else {
            throw EngineError(code: "changed", message: "Couldn’t confirm this change. Review the current permissions before continuing.")
        }
    }

    // MARK: Follow Mac sync

    /// Reports the Mac's currently active project view to connected remote devices (debounced).
    public func reportActiveView(project: String, view: ViewSpec, title: String) {
        let next = ActiveView(project: project, view: view, title: title)
        pendingActiveView = next
        guard isOn, !isPreview, let engine else { return }
        guard next != lastSentActiveView else { return }

        activeViewTask?.cancel()
        activeViewTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(150))
            guard !Task.isCancelled, let self, self.isOn, self.pendingActiveView == next else { return }
            self.lastSentActiveView = next
            _ = try? await engine.call(
                "remote.mac_view",
                [
                    "project": next.project,
                    "view": JSONValue.object(next.view.object).any,
                    "title": next.title,
                ],
                as: JSONValue.self
            )
        }
    }

    // MARK: Engine event handling

    func handleEvent(_ event: EngineEvent) {
        handleEvent(name: event.name, json: event.json)
    }

    func handleEvent(name: String, json: Data) {
        switch name {
        case "remote.changed":
            guard let payload = try? JSONDecoder().decode(RemoteChangedEvent.self, from: json) else { return }
            applyStatus(payload.status)
        case "remote.paired":
            guard let payload = try? JSONDecoder().decode(RemotePairedEvent.self, from: json) else { return }
            handlePaired(pairId: payload.pairId, device: payload.device)
        case "remote.activity":
            guard let activity = try? JSONDecoder().decode(RemoteActivity.self, from: json) else { return }
            handleActivity(activity)
        case "remote.open_view":
            guard let payload = try? JSONDecoder().decode(RemoteOpenViewEvent.self, from: json) else { return }
            handleOpenView(project: payload.project, view: payload.view)
        default:
            break
        }
    }

    func applyStatus(_ status: RemoteStatus) {
        statusRevision += 1
        let becameOn = !isOn && status.on
        isOn = status.on
        connectionState = status.state
        failure = status.error
        hostId = status.hostId ?? hostId
        if !status.hostName.isEmpty { hostName = status.hostName }
        localRelayPort = status.localRelayPort
        devices = status.devices
        applications = status.on ? status.applications.filter { grant in
            devices.contains { $0.id == grant.deviceID && $0.status == .connected && $0.connectionID == grant.connectionID }
        } : []
        connectedCount = status.connectedCount
        since = status.since
        requestCount = status.requests
        updateSleepAssertion()
        if becameOn, let pending = pendingActiveView {
            lastSentActiveView = nil
            reportActiveView(project: pending.project, view: pending.view, title: pending.title)
        }
    }

    func handlePaired(pairId: String, device: RemoteDevice) {
        // Immediately wipe the ephemeral pairing secret and show confirmation.
        if case .waiting(let offer) = pairingSession, offer.id == pairId {
            pairingSession = .paired(device)
        }
        devices.removeAll { $0.id == pairId || $0.id == device.id }
        applications.removeAll { $0.deviceID == device.id }
        devices.insert(device, at: 0)
        connectedCount = devices.filter { $0.status == .connected }.count
    }

    func handleActivity(_ activity: RemoteActivity) {
        recentActivity.insert(activity, at: 0)
        if recentActivity.count > Self.activityLimit {
            recentActivity.removeLast(recentActivity.count - Self.activityLimit)
        }
    }

    func handleOpenView(project: String, view: ViewSpec) {
        onOpenView?(project, view)
    }

    // MARK: Start / stop state machine

    private func settle() async {
        if let settling {
            await settling.value
            return
        }
        let task = Task {
            isBusy = true
            defer { isBusy = false }
            while wantsOn != isOn || (wantsOn && configChanged) || (!wantsOn && failure != nil) {
                if wantsOn { await start() } else { await stop() }
                if wantsOn, failure != nil { break }
            }
        }
        settling = task
        await task.value
        settling = nil
    }

    private func start() async {
        guard let engine else { return }
        configChanged = false
        failure = nil
        connectionState = .connecting
        let dataDir = storage.dataDirectory
        try? FileManager.default.createDirectory(
            at: dataDir,
            withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700]
        )
        let version = Self.appVersion()
        let args: [String: Any] = [
            "data_dir": dataDir.path(percentEncoded: false),
            "host_name": hostName,
            "relay_url": relayURL,
            "web_url": webURL,
            "local_relay_port": useLocalRelay ? 0 : NSNull(),
            "app_version": version,
        ]
        do {
            let status: RemoteStatus = try await engine.call("remote.start", args)
            applyStatus(status)
            if !status.on && failure == nil {
                failure = "Remote access did not start. Try turning it on again."
                connectionState = .error
            }
        } catch {
            isOn = false
            connectionState = .error
            failure = Self.describe(error)
            updateSleepAssertion()
        }
    }

    private func stop() async {
        guard let engine else { return }
        configChanged = false
        activeViewTask?.cancel()
        lastSentActiveView = nil
        if let reply = try? await engine.call("remote.stop", as: JSONValue.self) {
            applyStatusIfPresent(reply)
        }
        isOn = false
        connectionState = .disconnected
        failure = nil
        localRelayPort = nil
        connectedCount = 0
        applications.removeAll()
        updateSleepAssertion()
    }

    private func updateSleepAssertion() {
        sleepAssertion.setActive(preventSleep && isOn && !isPreview)
    }

    private func applyStatusIfPresent(_ value: JSONValue) {
        guard case .object(let dict) = value, dict["on"] != nil else { return }
        guard let data = try? JSONEncoder().encode(value),
              let status = try? JSONDecoder().decode(RemoteStatus.self, from: data)
        else { return }
        applyStatus(status)
    }

    private func defaultNewDeviceLabel() -> String {
        let existing = Set(devices.map(\.label))
        if !existing.contains("Phone or Tablet") { return "Phone or Tablet" }
        var n = 2
        while existing.contains("Device \(n)") { n += 1 }
        return "Device \(n)"
    }

    private static func appVersion() -> String {
        let short = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
        return nonEmpty(short) ?? "0.1.0"
    }

    private static func localHostName() -> String {
        if let name = SCDynamicStoreCopyComputerName(nil, nil) as String?, !name.isEmpty {
            return name
        }
        let host = ProcessInfo.processInfo.hostName
        return host.isEmpty ? "This Mac" : host
    }

    private static func nonEmpty(_ string: String?) -> String? {
        guard let trimmed = string?.trimmingCharacters(in: .whitespacesAndNewlines), !trimmed.isEmpty else { return nil }
        return trimmed
    }

    static func describe(_ error: Error) -> String {
        if let error = error as? EngineError { return error.description }
        return error.localizedDescription
    }
}

private struct RemoteChangedEvent: Decodable {
    let status: RemoteStatus
}

private struct RemotePairedEvent: Decodable {
    let pairId: String
    let device: RemoteDevice

    enum CodingKeys: String, CodingKey {
        case device
        case pairId = "pair_id"
    }
}

private struct RemoteOpenViewEvent: Decodable {
    let project: String
    let view: ViewSpec
}
