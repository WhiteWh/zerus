#if DEBUG
import Foundation
import ZerusKit

/// Simulator check for unchanged activity refreshes (`-zerus-demo -zerus-open 0 -zerus-refresh-probe`).
/// It places a long reply at the top as a reader who scrolled away from the end would, replays the same verified
/// frame the way an unchanged poll does, and records what the reader would see: whether the open conversation
/// stopped being verified (status, composer and questions flash), how many content passes re-ran the follow
/// logic, and how far the reading position moved. `scripts/ci/ios-refresh-probe.py` reads the result file.
@MainActor
final class ConversationRefreshProbe {
    static let argument = "-zerus-refresh-probe"
    static let resultName = "zerus-refresh-probe.json"
    static let replays = 6

    private(set) var contentPasses = 0
    private var offset: CGFloat = 0
    private var low: CGFloat = 0
    private var high: CGFloat = 0
    private var recording = false

    static var requested: Bool { ProcessInfo.processInfo.arguments.contains(argument) }

    func contentPass() { if recording { contentPasses += 1 } }

    func moved(_ y: CGFloat) {
        offset = y
        if recording { low = min(low, y); high = max(high, y) }
    }

    func begin() {
        contentPasses = 0
        low = offset
        high = offset
        recording = true
    }

    /// The largest distance the reading position moved while recording.
    func finish() -> CGFloat {
        recording = false
        return high - low
    }

    static func write(_ result: [String: Any]) {
        guard let folder = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first,
              let data = try? JSONSerialization.data(withJSONObject: result, options: [.sortedKeys]) else { return }
        try? data.write(to: folder.appendingPathComponent(resultName), options: .atomic)
    }
}
#endif
