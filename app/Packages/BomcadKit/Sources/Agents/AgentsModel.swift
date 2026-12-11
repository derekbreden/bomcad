import Engine
import Foundation
import Security

/// One agent app and what to paste into it.
public struct SetupLine: Decodable, Sendable, Identifiable, Hashable {
    /// The app's id, such as `claude-code`.
    public let app: String
    /// The app's name as people know it.
    public let name: String
    /// `command` to run in Terminal, or `file` to add to a configuration file.
    public let paste: String
    /// The configuration file, for `file`.
    public let file: String?
    public let text: String
    /// Something the person must know, such as a restart.
    public let note: String?

    public var id: String { app }

    /// One sentence on where the text goes.
    public var whereToPaste: String {
        switch (paste, file) {
        case ("file", let file?): "Add this to \(file), creating the file if it isn't there."
        default: "Paste this into Terminal and press Return."
        }
    }
}

/// One request an agent made, as the activity list shows it: never its arguments.
public struct AgentRequest: Decodable, Sendable, Identifiable, Hashable {
    public let tool: String
    /// Seconds from 1970.
    public let at: Double
    public let ms: Double
    public let ok: Bool
    public var id: String { "\(at)-\(tool)" }
    public var date: Date { Date(timeIntervalSince1970: at) }
}

private struct ConnectionStatus: Decodable, Sendable {
    let on: Bool
    let port: Int?
    let requests: Int
}

private struct SetupReply: Decodable, Sendable {
    let lines: [SetupLine]
}

/// Where the connection keeps what it remembers: the token in the Keychain, the rest in the
/// app's user defaults. A demo keeps both in memory.
public final class AgentsStorage: @unchecked Sendable {
    private enum Backing {
        case app
        case memory
    }

    private let backing: Backing
    private let lock = NSLock()
    private var held: [String: Any] = [:]

    private init(_ backing: Backing) { self.backing = backing }

    /// The app's own: the login Keychain and the standard user defaults.
    public static let app = AgentsStorage(.app)

    /// Nothing written anywhere, the port chosen already when one is given; for a demo.
    public static func memory(port: Int? = nil) -> AgentsStorage {
        let storage = AgentsStorage(.memory)
        storage.held["agentsPort"] = port
        return storage
    }

    private static let keychainService = "com.bomcad.mac.agents"
    private static let keychainAccount = "token"

    var token: String? {
        get {
            switch backing {
            case .memory: return lock.withLock { held["token"] as? String }
            case .app:
                let query: [String: Any] = [
                    kSecClass as String: kSecClassGenericPassword,
                    kSecAttrService as String: Self.keychainService,
                    kSecAttrAccount as String: Self.keychainAccount,
                    kSecReturnData as String: true,
                    kSecMatchLimit as String: kSecMatchLimitOne,
                ]
                var item: CFTypeRef?
                guard SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess, let data = item as? Data else { return nil }
                return String(data: data, encoding: .utf8)
            }
        }
        set {
            switch backing {
            case .memory: lock.withLock { held["token"] = newValue }
            case .app:
                let match: [String: Any] = [
                    kSecClass as String: kSecClassGenericPassword,
                    kSecAttrService as String: Self.keychainService,
                    kSecAttrAccount as String: Self.keychainAccount,
                ]
                SecItemDelete(match as CFDictionary)
                guard let newValue else { return }
                var item = match
                item[kSecValueData as String] = Data(newValue.utf8)
                item[kSecAttrLabel as String] = "Bomcad agent connection"
                SecItemAdd(item as CFDictionary, nil)
            }
        }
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

/// The agent connection: whether it is on, the lines to paste, and what agents asked lately.
/// One per engine, shared by Settings › Agents and the sidebar's row.
@MainActor
@Observable
public final class AgentsModel {
    /// The port the connection asks for first; the next free one when it is taken.
    public static let defaultPort = 47823
    /// How many requests the activity list keeps.
    public static let recentLimit = 8

    /// The server is listening.
    public private(set) var isOn = false
    /// Turning on or off is under way.
    public private(set) var isBusy = false
    /// Why the connection could not turn on, in words for the person.
    public private(set) var failure: String?
    public private(set) var port: Int?
    public private(set) var lines: [SetupLine] = []
    public private(set) var recent: [AgentRequest] = []
    public private(set) var requestCount = 0
    /// The agent app whose line Settings shows.
    public var chosenApp: String {
        didSet { storage.set(chosenApp, for: Keys.app) }
    }

    @ObservationIgnored private let engine: Engine
    @ObservationIgnored private let storage: AgentsStorage
    @ObservationIgnored private let command: String
    @ObservationIgnored private var listening: Task<Void, Never>?

    private enum Keys {
        static let on = "agentsOn"
        static let port = "agentsPort"
        static let app = "agentsApp"
    }

    @ObservationIgnored private static var models: [ObjectIdentifier: AgentsModel] = [:]

    /// The connection of `engine`, made the first time it is asked for. Turns itself on when the
    /// person left it on.
    public static func shared(for engine: Engine, storage: AgentsStorage = .app) -> AgentsModel {
        if let model = models[ObjectIdentifier(engine)] { return model }
        let model = AgentsModel(engine: engine, storage: storage)
        models[ObjectIdentifier(engine)] = model
        return model
    }

    private init(engine: Engine, storage: AgentsStorage) {
        self.engine = engine
        self.storage = storage
        command = Bundle.main.url(forAuxiliaryExecutable: "bomcad")?.path ?? "bomcad"
        chosenApp = storage.value(Keys.app) as? String ?? "claude-code"
        listening = Task { [weak self, engine] in
            for await event in engine.events() where event.name == "agent.request" {
                guard let request = try? event.decode(AgentRequest.self) else { continue }
                self?.heard(request)
            }
        }
        if storage.value(Keys.on) as? Bool == true {
            Task { await turn(on: true) }
        }
    }

    /// The line for the chosen app.
    public var chosenLine: SetupLine? { lines.first { $0.app == chosenApp } ?? lines.first }

    private func heard(_ request: AgentRequest) {
        requestCount += 1
        recent.insert(request, at: 0)
        if recent.count > Self.recentLimit { recent.removeLast(recent.count - Self.recentLimit) }
    }

    /// Turns the connection on or off, and remembers the choice.
    public func turn(on: Bool) async {
        storage.set(on, for: Keys.on)
        isBusy = true
        defer { isBusy = false }
        if !on {
            _ = try? await engine.call("agents.stop", as: ConnectionStatus.self)
            isOn = false
            failure = nil
            return
        }
        let remembered = storage.value(Keys.port) as? Int
        let asked = remembered ?? Self.defaultPort
        do {
            let status: ConnectionStatus = try await engine.call(
                "agents.start", ["port": asked, "token": token(), "next_free": remembered == nil])
            if let bound = status.port { storage.set(bound, for: Keys.port) }
            port = status.port
            requestCount = status.requests
            isOn = status.on
            failure = nil
            await loadLines()
        } catch {
            isOn = false
            failure = Self.describe(error, port: asked)
        }
    }

    /// Makes a new token: every line pasted before stops connecting.
    public func newToken() async {
        storage.token = Self.makeToken()
        guard isOn else { return }
        await turn(on: true)
    }

    private func loadLines() async {
        guard let reply = try? await engine.call("agents.setup", ["command": command], as: SetupReply.self) else { return }
        lines = reply.lines
    }

    private func token() -> String {
        if let token = storage.token, !token.isEmpty { return token }
        let token = Self.makeToken()
        storage.token = token
        return token
    }

    /// 256 random bits as 64 hex digits.
    private static func makeToken() -> String {
        var bytes = [UInt8](repeating: 0, count: 32)
        _ = SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes)
        return bytes.map { String(format: "%02x", $0) }.joined()
    }

    private static func describe(_ error: Error, port: Int) -> String {
        guard let error = error as? EngineError else { return error.localizedDescription }
        if error.code == "port_in_use" {
            return "Port \(port) is in use by another app, so agents can't connect. Quit that app and turn this on again."
        }
        return error.message
    }
}
