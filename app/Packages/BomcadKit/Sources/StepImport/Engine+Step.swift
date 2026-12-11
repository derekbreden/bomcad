import CBomcad
import Engine
import Foundation

extension StepConverter {
    /// Makes this converter the way `engine`'s process reads STEP files. The engine keeps each
    /// conversion in its cache, so a file converts once; this converter stays in use until the
    /// process ends.
    public func register(with engine: Engine) {
        let context = Unmanaged.passRetained(self).toOpaque()
        version.withCString { version in
            bc_engine_set_step_converter(engine.handle, version, { context, step, out, reason, capacity in
                guard let context, let step, let out else { return false }
                let converter = Unmanaged<StepConverter>.fromOpaque(context).takeUnretainedValue()
                let input = URL(fileURLWithPath: String(cString: step))
                do {
                    try converter.convert(input, to: URL(fileURLWithPath: String(cString: out)))
                    return true
                } catch {
                    if let reason, capacity > 0 {
                        // The engine names the file before the reason; say it once.
                        var said = "\(error)"
                        if said.hasPrefix(input.lastPathComponent + ": ") { said.removeFirst(input.lastPathComponent.count + 2) }
                        let text = Array(said.utf8CString.prefix(capacity))
                        text.withUnsafeBufferPointer { reason.update(from: $0.baseAddress!, count: text.count) }
                        reason[capacity - 1] = 0
                    }
                    return false
                }
            }, context)
        }
    }
}
