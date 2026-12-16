import Foundation

/// A display-only companion to the bounded encrypted conversation index.
/// Capabilities, task digests, routes and live process state never survive here.
public struct SavedWorkspace: Codable, Hashable, Sendable {
    private var names: [MachineKey: String]
    public private(set) var projects: [ProjectSummary]
    public private(set) var observedAt: [String: Int64]

    public init(machines: [Machine], projects: [ProjectSummary], observedAt: [String: Int64]) {
        names = Dictionary(machines.prefix(256).map { ($0.key, String($0.nativeName.prefix(512))) }, uniquingKeysWith: { first, _ in first })
        self.observedAt = observedAt
        self.projects = []
        var bytes = 1_048_576
        let encoder = JSONEncoder()
        for project in projects.prefix(1000) {
            var next = project
            next.stale = true
            next.folders = Array(project.folders.prefix(64))
            guard let size = try? encoder.encode(next).count, size <= bytes else { continue }
            bytes -= size
            self.projects.append(next)
        }
    }

    public func restored(for connected: Set<String>) -> Self {
        var copy = self
        copy.names = names.filter { connected.contains($0.key.connectionId) }
        copy.projects = projects.filter { connected.contains($0.key.connectionId) }
        copy.observedAt = observedAt.filter { connected.contains($0.key) }
        return copy
    }

    public var machines: [Machine] {
        names.map { Machine(connectionId: $0.key.connectionId, id: $0.key.computerId, name: $0.value,
                            online: false, lastKnown: true) }.sorted { ($0.connectionId, $0.id) < ($1.connectionId, $1.id) }
    }
}

/// Keep fan-out bounded and publish workspaces in their original order,
/// independent of which relay answered first.
public enum WorkspaceReads {
    public static func ordered<Item: Sendable, Value: Sendable>(_ items: [Item],
        read: @escaping @Sendable (Item) async -> Value) async -> [Value] {
        await withTaskGroup(of: (Int, Value).self) { group in
            var next = 0
            var results = [Int: Value]()
            while next < items.count && next < 3 {
                let index = next
                group.addTask { (index, await read(items[index])) }
                next += 1
            }
            for await (index, value) in group {
                if Task.isCancelled { group.cancelAll(); return [] }
                results[index] = value
                if next < items.count {
                    let index = next
                    group.addTask { (index, await read(items[index])) }
                    next += 1
                }
            }
            return items.indices.compactMap { results[$0] }
        }
    }
}
