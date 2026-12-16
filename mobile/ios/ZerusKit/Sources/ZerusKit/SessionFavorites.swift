import Foundation

/// A star belongs to a durable session on one computer. A change targets the
/// exact run, conversation and revision the person saw.
public enum SessionFavorites {
    public static let operation = "session_favorite"

    public struct Star: Hashable, Codable, Sendable {
        public let on: Bool
        public let revision: Int64
    }

    private struct Key: Hashable {
        let machine: MachineKey
        let session: String

        init?(_ target: Target) {
            guard let id = target.durableSessionID, target.agentId.isEmpty else { return nil }
            machine = target.machineKey
            session = id
        }
    }

    public static func read(_ row: Session) -> Star? {
        guard let key = Key(row.target), row.raw["session_id"] == .string(key.session),
              case .bool(let on)? = row.raw["favorite"],
              case .int(let revision)? = row.raw["favorite_revision"], revision >= 0 else { return nil }
        return Star(on: on, revision: revision)
    }

    public static func payload(_ row: Session) -> JSONObject? {
        let t = row.target
        guard let star = read(row), let id = t.durableSessionID, !SessionFilters.archived(row),
              !row.raw.bool("last_known"), !t.run.isEmpty, !t.conversation.isEmpty,
              row.raw["run_id"] == .string(t.run), row.raw["conversation_id"] == .string(t.conversation) else { return nil }
        return ["session_id": .string(id), "run_id": .string(t.run), "conversation_id": .string(t.conversation),
                "favorite": .bool(!star.on), "expected_revision": .int(star.revision)]
    }

    public static func pending(_ actions: [SessionAction], for target: Target) -> SessionAction? {
        guard let key = Key(target) else { return nil }
        return actions.last { $0.operation == operation && $0.blocksSending && Key($0.target) == key }
    }

    private static func matches(_ action: SessionAction) -> Bool {
        guard let key = Key(action.target), action.target.archiveId.isEmpty else { return false }
        let args = action.arguments
        return args.count == 5 && args["session_id"] == .string(key.session) &&
            args["run_id"] == .string(action.target.run) && args["conversation_id"] == .string(action.target.conversation)
    }

    static func result(_ action: SessionAction, _ receipt: JSONObject) -> SessionAction {
        var copy = action
        copy.status = "uncertain"
        copy.error = "Favorite change unconfirmed. Check the original receipt."
        copy.confirmedFavoriteRevision = nil
        guard matches(action), receipt["request_id"] == .string(action.requestId), receipt["state"] == "completed",
              case .bool(let on)? = action.arguments["favorite"],
              case .int(let expected)? = action.arguments["expected_revision"], expected >= 0,
              let reply = receipt.object("result") else { return copy }
        if reply["ok"] == false, reply["applied"] == nil,
           ["conflict", "not_found", "stale_identity", "capacity", "revision_exhausted"].contains(reply.string("error")) {
            copy.status = "failed"
            copy.error = "The computer refused the favorite change. Refresh the session list."
            return copy
        }
        guard reply["ok"] == true, reply["favorite"] == .bool(on),
              ["session_id", "run_id", "conversation_id"].allSatisfy({ reply[$0] == action.arguments[$0] }),
              case .bool(let applied)? = reply["applied"], case .int(let revision)? = reply["revision"],
              !applied || expected < Int64.max, revision == expected + (applied ? 1 : 0) else { return copy }
        copy.status = "completed"
        copy.error = ""
        copy.confirmedFavoriteRevision = revision
        return copy
    }

    /// A slow catalog request can return after a newer receipt. Only update
    /// the two star fields, never any capability, target or freshness mark.
    public static func merge(_ rows: [Session], retained: [Session], actions: [SessionAction]) -> [Session] {
        var latest: [Key: Star] = [:]
        func remember(_ target: Target, _ star: Star) {
            if let key = Key(target), star.revision > (latest[key]?.revision ?? 0) { latest[key] = star }
        }
        for row in retained {
            if let star = read(row) { remember(row.target, star) }
        }
        for a in actions where a.operation == operation && a.status == "completed" && matches(a) {
            if let revision = a.confirmedFavoriteRevision, case .bool(let on)? = a.arguments["favorite"] {
                remember(a.target, Star(on: on, revision: revision))
            }
        }
        guard !latest.isEmpty else { return rows }
        return rows.map { row in
            guard let key = Key(row.target), let star = latest[key], let old = read(row), old.revision < star.revision else { return row }
            var copy = row
            copy.raw["favorite"] = .bool(star.on)
            copy.raw["favorite_revision"] = .int(star.revision)
            return copy
        }
    }
}
