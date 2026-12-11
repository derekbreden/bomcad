import CBomcad
import CoreGraphics
import Foundation
import ImageIO
import os

/// One file as Finder shows it: the engine's picture of it at an exact pixel size, and the line of
/// facts read beneath it. Both read only the file itself, which is all a sandboxed extension may
/// open.
enum FilePicture {
    static let log = Logger(subsystem: "com.bomcad.mac.app.quicklook", category: "draw")

    struct Unavailable: LocalizedError {
        let file: URL
        var errorDescription: String? {
            "\(file.lastPathComponent) has no picture: it is too large to draw here, unreadable, or a sliced file without one."
        }
    }

    /// The picture, exactly `width` × `height` pixels with a clear background.
    static func image(of file: URL, width: Int, height: Int) throws -> CGImage {
        let started = ContinuousClock.now
        var length = 0
        guard width > 0, height > 0, let bytes = bc_file_png(file.path, UInt32(width), UInt32(height), &length) else {
            log.info("no picture of \(file.lastPathComponent) at \(width)x\(height)")
            throw Unavailable(file: file)
        }
        let png = Data(bytes: bytes, count: length)
        bc_bytes_free(bytes, length)
        guard let source = CGImageSourceCreateWithData(png as CFData, nil), let image = CGImageSourceCreateImageAtIndex(source, 0, nil) else {
            throw Unavailable(file: file)
        }
        let elapsed = started.duration(to: .now)
        log.info(
            "drew \(file.lastPathComponent) at \(width)x\(height) in \(elapsed.components.seconds * 1000 + elapsed.components.attoseconds / 1_000_000_000_000_000) ms; footprint \(footprintMegabytes()) MB, peak \(peakMegabytes()) MB"
        )
        return image
    }

    /// What a person reads beneath the picture: `3 solids · 120 × 80 × 45 mm`, or
    /// `40 layers · 4 min 46 s · 0.65 g filament`. Empty when the file states nothing.
    static func facts(of file: URL) -> String {
        guard let reply = bc_file_facts(file.path) else { return "" }
        defer { bc_free(reply) }
        guard let object = try? JSONSerialization.jsonObject(with: Data(String(cString: reply).utf8)) as? [String: Any] else { return "" }
        return object["line"] as? String ?? ""
    }

    /// The memory the system charges this process now, in megabytes.
    static func footprintMegabytes() -> UInt64 {
        usage().map { $0.ri_phys_footprint >> 20 } ?? 0
    }

    /// The most memory the system has charged this process at once, in megabytes.
    static func peakMegabytes() -> UInt64 {
        usage().map { $0.ri_lifetime_max_phys_footprint >> 20 } ?? 0
    }

    private static func usage() -> rusage_info_v4? {
        var info = rusage_info_v4()
        let status = withUnsafeMutablePointer(to: &info) {
            $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(getpid(), RUSAGE_INFO_V4, $0) }
        }
        return status == 0 ? info : nil
    }
}
