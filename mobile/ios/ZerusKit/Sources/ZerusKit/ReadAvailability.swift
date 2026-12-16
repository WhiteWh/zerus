import Foundation

/// Wait for a change to the main-actor flight table. Waking a waiter grants
/// no slot: callers recheck capacity and look for a newly shared request.
@MainActor
public final class ReadAvailability {
    private var waiters: [UUID: CheckedContinuation<Void, Never>] = [:]
    public init() {}

    public func wait() async throws {
        try Task.checkCancellation()
        let id = UUID()
        await withTaskCancellationHandler {
            await withCheckedContinuation { waiters[id] = $0 }
        } onCancel: {
            Task { @MainActor in self.waiters.removeValue(forKey: id)?.resume() }
        }
        try Task.checkCancellation()
    }

    public func changed() {
        let waiting = waiters.values
        waiters.removeAll()
        for waiter in waiting { waiter.resume() }
    }

    var count: Int { waiters.count }
}
