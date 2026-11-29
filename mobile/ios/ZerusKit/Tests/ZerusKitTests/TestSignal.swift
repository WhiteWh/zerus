import Dispatch

/// Keep a fixture's blocking wait off the executor running the code under test.
func waitForTestSignal(_ signal: DispatchSemaphore) async -> Bool {
    await withCheckedContinuation { continuation in
        DispatchQueue.global(qos: .utility).async {
            continuation.resume(returning: signal.wait(timeout: .now() + 10) == .success)
        }
    }
}
