import CoreServices
import Foundation

/// Watches a project folder with FSEvents and hands on the paths that changed, gathered until
/// the folder has been quiet for a moment.
final class FolderWatcher {
    private var stream: FSEventStreamRef?
    private var changed = Set<String>()
    private var flush: DispatchWorkItem?
    private let onChange: ([String]) -> Void

    /// How long the folder must be quiet before the changes are handed on.
    static let quiet: TimeInterval = 0.4

    init?(root: URL, onChange: @escaping ([String]) -> Void) {
        self.onChange = onChange
        var context = FSEventStreamContext(
            version: 0, info: Unmanaged.passUnretained(self).toOpaque(), retain: nil, release: nil, copyDescription: nil)
        let flags = FSEventStreamCreateFlags(
            kFSEventStreamCreateFlagFileEvents | kFSEventStreamCreateFlagUseCFTypes | kFSEventStreamCreateFlagNoDefer)
        guard
            let stream = FSEventStreamCreate(
                nil,
                { _, info, count, paths, _, _ in
                    guard let info, let paths = unsafeBitCast(paths, to: NSArray.self) as? [String] else { return }
                    let watcher = Unmanaged<FolderWatcher>.fromOpaque(info).takeUnretainedValue()
                    MainActor.assumeIsolated { watcher.received(Array(paths.prefix(count))) }
                },
                &context, [root.path(percentEncoded: false)] as CFArray, FSEventStreamEventId(kFSEventStreamEventIdSinceNow), 0.2, flags)
        else { return nil }
        self.stream = stream
        FSEventStreamSetDispatchQueue(stream, .main)
        FSEventStreamStart(stream)
    }

    private func received(_ paths: [String]) {
        changed.formUnion(paths)
        flush?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self, !changed.isEmpty else { return }
            let paths = changed.sorted()
            changed.removeAll()
            onChange(paths)
        }
        flush = work
        DispatchQueue.main.asyncAfter(deadline: .now() + Self.quiet, execute: work)
    }

    func stop() {
        flush?.cancel()
        guard let stream else { return }
        FSEventStreamStop(stream)
        FSEventStreamInvalidate(stream)
        FSEventStreamRelease(stream)
        self.stream = nil
    }

    isolated deinit {
        stop()
    }
}
