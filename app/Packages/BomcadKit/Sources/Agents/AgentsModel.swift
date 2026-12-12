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
    /// The line runs the `bomcad` command, so it works only where that is installed.
    public let needsCommand: Bool
    /// Optional commands to install the first-party 3D viewer plugin for this agent app.
    public let pluginText: String?
    /// One sentence describing what the first-party plugin adds.
    public let pluginNote: String?

    public var id: String { app }

    enum CodingKeys: String, CodingKey {
        case app, name, paste, file, text, note
        case needsCommand = "needs_command"
        case pluginText = "plugin_text"
        case pluginNote = "plugin_note"
    }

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

    /// The app's own: the token in the data protection Keychain, or, for a build signed to run
    /// only on this Mac (which that Keychain refuses), in a file only this app's sandbox can
    /// read; the rest in the standard user defaults. Never the file-based login Keychain, whose
    /// item a rebuilt app may read only after the person types their password.
    public static let app = AgentsStorage(.app)

    /// Nothing written anywhere, the port chosen already when one is given; for a demo.
    public static func memory(port: Int? = nil) -> AgentsStorage {
        let storage = AgentsStorage(.memory)
        storage.held["agentsPort"] = port
        return storage
    }

    private static let keychainService = "com.bomcad.mac.agents"
    private static let keychainAccount = "token"
    private static var tokenFile: URL { URL.applicationSupportDirectory.appending(path: "Agents/token") }

    /// The token. Reading or writing it may wait on the Keychain: never do it on the main thread.
    var token: String? {
        get {
            switch backing {
            case .memory: return lock.withLock { held["token"] as? String }
            case .app:
                var query = Self.keychainMatch
                query[kSecReturnData as String] = true
                query[kSecMatchLimit as String] = kSecMatchLimitOne
                var item: CFTypeRef?
                switch SecItemCopyMatching(query as CFDictionary, &item) {
                case errSecSuccess: return (item as? Data).flatMap { String(data: $0, encoding: .utf8) }
                case errSecMissingEntitlement: return (try? String(contentsOf: Self.tokenFile, encoding: .utf8)).flatMap { $0.isEmpty ? nil : $0 }
                default: return nil
                }
            }
        }
        set {
            switch backing {
            case .memory: lock.withLock { held["token"] = newValue }
            case .app:
                let deleted = SecItemDelete(Self.keychainMatch as CFDictionary)
                if deleted == errSecMissingEntitlement {
                    Self.writeFile(newValue)
                    return
                }
                guard let newValue else { return }
                var item = Self.keychainMatch
                item[kSecValueData as String] = Data(newValue.utf8)
                item[kSecAttrLabel as String] = "Bomcad agent connection"
                if SecItemAdd(item as CFDictionary, nil) == errSecMissingEntitlement { Self.writeFile(newValue) }
            }
        }
    }

    private static var keychainMatch: [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: keychainAccount,
            kSecUseDataProtectionKeychain as String: true,
        ]
    }

    /// Writes the token readable by this user alone, inside the app's sandbox container.
    private static func writeFile(_ token: String?) {
        let file = tokenFile
        guard let token else {
            try? FileManager.default.removeItem(at: file)
            return
        }
        let folder = file.deletingLastPathComponent()
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        guard FileManager.default.createFile(atPath: file.path, contents: Data(token.utf8), attributes: [.posixPermissions: 0o600]) else { return }
        try? FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: file.path)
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
    /// What the person last asked for with the switch: the connection is on, or on its way on.
    public private(set) var wantsOn = false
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
    @ObservationIgnored private var listening: Task<Void, Never>?
    /// The work that brings the connection to what the person asked for, while it runs.
    @ObservationIgnored private var settling: Task<Void, Never>?
    /// The token changed since the connection last started.
    @ObservationIgnored private var tokenChanged = false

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
        chosenApp = storage.value(Keys.app) as? String ?? "claude-code"
        listening = Task { [weak self, engine] in
            for await event in engine.events() where event.name == "agent.request" {
                guard let request = try? event.decode(AgentRequest.self) else { continue }
                self?.heard(request)
            }
        }
        if storage.value(Keys.on) as? Bool == true {
            wantsOn = true
            Task { await turn(on: true) }
        }
    }

    /// The line for the chosen app.
    public var chosenLine: SetupLine? { lines.first { $0.app == chosenApp } ?? lines.first }

    /// The line would fail here: it runs the `bomcad` command, which is not installed.
    public func cannotRun(_ line: SetupLine) -> Bool { line.needsCommand && !commandInstalled }

    /// The `bomcad` command is installed where agent apps look for it.
    public private(set) var commandInstalled = false

    /// How to install the `bomcad` command, for a line that needs it when it is not installed.
    public static let installCommand = "Install the bomcad command first: in a copy of bomcad's source, run cargo install --path crates/cli."

    /// The folders searched for the `bomcad` command: this app's `PATH`, and the folders a shell's
    /// usually adds.
    private nonisolated static func findCommand() -> Bool {
        let home = getpwuid(getuid()).map { String(cString: $0.pointee.pw_dir) } ?? NSHomeDirectory()
        let path = ProcessInfo.processInfo.environment["PATH"]?.split(separator: ":").map(String.init) ?? []
        let folders = path + ["/opt/homebrew/bin", "/usr/local/bin", "\(home)/.cargo/bin", "\(home)/.local/bin"]
        return folders.contains { FileManager.default.isExecutableFile(atPath: "\($0)/bomcad") }
    }

    private func heard(_ request: AgentRequest) {
        requestCount += 1
        recent.insert(request, at: 0)
        if recent.count > Self.recentLimit { recent.removeLast(recent.count - Self.recentLimit) }
    }

    /// Turns the connection on or off, and remembers the choice. A click while an earlier one is
    /// still being carried out is never lost: the connection ends as the last click asked.
    public func turn(on: Bool) async {
        wantsOn = on
        storage.set(on, for: Keys.on)
        await settle()
    }

    /// Makes a new token: every line pasted before stops connecting.
    public func newToken() async {
        let storage = storage
        let fresh = Self.makeToken()
        await Task.detached { storage.token = fresh }.value
        tokenChanged = true
        await settle()
    }

    /// Reads whether the connection is listening, so the sidebar's row says what is so.
    public func refresh() async {
        guard settling == nil, let status = try? await engine.call("agents.status", as: ConnectionStatus.self) else { return }
        isOn = status.on
        port = status.port ?? port
        requestCount = status.requests
    }

    /// Starts or stops the connection until it is as the person last asked, one step at a time.
    private func settle() async {
        if let settling {
            await settling.value
            return
        }
        let task = Task {
            isBusy = true
            defer { isBusy = false }
            while wantsOn != isOn || (wantsOn && tokenChanged) || (!wantsOn && failure != nil) {
                if wantsOn { await start() } else { await stop() }
                if wantsOn, failure != nil { break }
            }
        }
        settling = task
        await task.value
        settling = nil
    }

    private func stop() async {
        _ = try? await engine.call("agents.stop", as: ConnectionStatus.self)
        isOn = false
        failure = nil
    }

    private func start() async {
        let remembered = storage.value(Keys.port) as? Int
        let asked = remembered ?? Self.defaultPort
        tokenChanged = false
        let token = await token()
        do {
            let status: ConnectionStatus = try await engine.call(
                "agents.start", ["port": asked, "token": token, "next_free": remembered == nil])
            if let bound = status.port { storage.set(bound, for: Keys.port) }
            port = status.port
            requestCount = status.requests
            isOn = status.on
            failure = status.on ? nil : "The connection did not start. Turn it on again."
            await loadLines()
        } catch {
            isOn = false
            failure = Self.describe(error, port: asked)
        }
    }

    private func loadLines() async {
        guard let reply = try? await engine.call("agents.setup", as: SetupReply.self) else { return }
        commandInstalled = await Task.detached { Self.findCommand() }.value
        lines = reply.lines
    }

    /// The token agents connect with, made the first time; read off the main thread.
    private func token() async -> String {
        let storage = storage
        return await Task.detached {
            if let token = storage.token, !token.isEmpty { return token }
            let token = Self.makeToken()
            storage.token = token
            return token
        }.value
    }

    /// 256 random bits as 64 hex digits.
    private nonisolated static func makeToken() -> String {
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
