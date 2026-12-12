import Foundation
import IOKit.pwr_mgt

/// Prevents user-idle system sleep while remote access is on, releasing cleanly on stop or deinit.
public final class SleepAssertion: @unchecked Sendable {
    private let lock = NSLock()
    private var assertionID: IOPMAssertionID?

    public init() {}

    deinit {
        release()
    }

    public var isActive: Bool {
        lock.withLock { assertionID != nil }
    }

    /// Acquires the sleep assertion if it is not already held.
    @discardableResult
    public func acquire(reason: String = "Bomcad remote access is active") -> Bool {
        lock.withLock {
            if assertionID != nil { return true }
            var id: IOPMAssertionID = 0
            let status = IOPMAssertionCreateWithName(
                kIOPMAssertionTypePreventUserIdleSystemSleep as CFString,
                IOPMAssertionLevel(kIOPMAssertionLevelOn),
                reason as CFString,
                &id
            )
            guard status == kIOReturnSuccess else { return false }
            assertionID = id
            return true
        }
    }

    /// Releases the sleep assertion if held.
    public func release() {
        lock.withLock {
            guard let id = assertionID else { return }
            IOPMAssertionRelease(id)
            assertionID = nil
        }
    }

    /// Acquires or releases the assertion to match `active`.
    public func setActive(_ active: Bool, reason: String = "Bomcad remote access is active") {
        if active {
            acquire(reason: reason)
        } else {
            release()
        }
    }
}
