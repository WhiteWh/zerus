import Foundation

/// Local ownership for a legacy attempt. Its stored route remains the one
/// used for receipts and settlement.
struct LegacyTargetAdoption: Codable, Hashable, Sendable {
    let original: Target
    let destination: Target

    func target(for source: Target) -> Target? {
        guard original == source, source.sessionId == nil, let id = destination.durableSessionID else { return nil }
        var bound = source
        bound.sessionId = id
        return bound.sameDurableIdentity(as: destination) ? destination : nil
    }
}

struct LegacyPickerAdoption: Codable, Hashable, Sendable {
    let selectionId: String
    let generation: String
    let adoption: LegacyTargetAdoption

    func target(for draft: Draft, selectionId: String) -> Target? {
        guard !selectionId.isEmpty, self.selectionId == selectionId, generation == draft.generation else { return nil }
        return adoption.target(for: draft.target)
    }
}

/// Bounded, sealed alongside the navigation index. Replacing that index must
/// not erase evidence that two UUIDs claimed the same legacy scope.
public struct LegacySessionIdentityConflicts: Codable, Hashable, Sendable {
    struct Scope: Hashable, Codable, Sendable {
        let machine: MachineKey
        let run: String
        let conversation: String

        init?(_ target: Target) {
            guard target.archiveId.isEmpty, target.agentId.isEmpty, target.parentConversation.isEmpty,
                  !target.connectionId.isEmpty, !target.computerId.isEmpty, !target.session.isEmpty,
                  !target.run.isEmpty, !target.conversation.isEmpty else { return nil }
            machine = target.machineKey
            run = target.run
            conversation = target.conversation
        }
    }

    fileprivate var rows: Set<Scope> = []
    fileprivate var overflow = false

    public mutating func removeWorkspace(_ connection: String) {
        rows = rows.filter { $0.machine.connectionId != connection }
    }
}

/// A fresh catalog can bind a legacy root only when it contains one exact run
/// and conversation in the same workspace and computer. Include ID-less rows
/// in the count and keep any conflicting retained identity as a veto.
public struct SessionIdentityRebind: Equatable, Sendable {
    private typealias Scope = LegacySessionIdentityConflicts.Scope
    private var unique: [Scope: Target] = [:]
    private var conflicts: LegacySessionIdentityConflicts

    public init(catalog: [Session], retained: [IndexedConversation] = [], conflicts previous: LegacySessionIdentityConflicts? = nil) {
        conflicts = previous ?? LegacySessionIdentityConflicts()
        var seen = Set<Scope>()
        var ambiguous = Set<Scope>()
        var identities: [Scope: Set<String>] = [:]
        for row in catalog {
            guard let scope = Scope(row.target), !SessionFilters.archived(row) else { continue }
            if !seen.insert(scope).inserted { ambiguous.insert(scope) }
            if let id = row.target.durableSessionID {
                identities[scope, default: []].insert(id)
                if !row.raw.bool("last_known") { unique[scope] = row.target }
            }
        }
        for row in retained {
            guard let scope = Scope(row.target), let id = row.target.durableSessionID, identities[scope] != nil else { continue }
            identities[scope, default: []].insert(id)
        }
        for (scope, ids) in identities where ids.count > 1 { conflicts.rows.insert(scope) }
        if conflicts.rows.count > 1000 {
            conflicts.rows.removeAll()
            conflicts.overflow = true
        }
        for scope in ambiguous { unique[scope] = nil }
    }

    public func target(_ original: Target) -> Target? {
        guard let scope = Scope(original), let match = unique[scope] else { return nil }
        if original.sessionId != nil { return original.sameDurableIdentity(as: match) ? match : nil }
        guard !conflicts.overflow, !conflicts.rows.contains(scope) else { return nil }
        return match
    }

    public func messages(_ state: MessageState) -> MessageState {
        let candidates: [Draft?] = state.drafts.map { draft in
            guard draft.target.sessionId == nil, draft.status == "editing", draft.requestId.isEmpty,
                  let destination = target(draft.target) else { return nil }
            var moved = draft
            moved.target = destination
            return moved
        }
        let occupied = Set(state.drafts.map(\.key))
        let destinations = Dictionary(grouping: candidates.compactMap { $0 }, by: \.key)
        var result = state
        result.legacyIdentityConflicts = conflicts.rows.isEmpty && !conflicts.overflow ? nil : conflicts
        result.drafts = zip(state.drafts, candidates).map { original, candidate in
            guard let candidate, !occupied.contains(candidate.key), destinations[candidate.key]?.count == 1 else { return original }
            return candidate
        }
        var actions: [String: LegacyTargetAdoption] = [:]
        for action in state.sessionActions where action.blocksSending && !action.requestId.isEmpty && action.target.sessionId == nil {
            if let saved = state.legacyActionAdoptions?[action.requestId], saved.target(for: action.target) != nil {
                actions[action.requestId] = saved
            } else if let destination = target(action.target) {
                actions[action.requestId] = LegacyTargetAdoption(original: action.target, destination: destination)
            }
        }
        result.legacyActionAdoptions = actions.isEmpty ? nil : actions
        result.legacyPickerAdoption = nil
        if let picker = state.pickerDraft, !state.pickerId.isEmpty, picker.target.sessionId == nil {
            if let saved = state.legacyPickerAdoption, saved.target(for: picker, selectionId: state.pickerId) != nil {
                result.legacyPickerAdoption = saved
            } else if let destination = target(picker.target) {
                result.legacyPickerAdoption = LegacyPickerAdoption(selectionId: state.pickerId, generation: picker.generation,
                    adoption: LegacyTargetAdoption(original: picker.target, destination: destination))
            }
        }
        return result
    }

    public func reading(_ state: ConversationReadState) -> ConversationReadState {
        let candidates: [ConversationReadRecord?] = state.records.map { record in
            guard record.target.sessionId == nil, let destination = target(record.target) else { return nil }
            var moved = record
            moved.target = destination
            return moved
        }
        let occupied = Set(state.records.map { ConversationReadPolicies.key($0.target) })
        let destinations = Dictionary(grouping: candidates.compactMap { $0 }) { ConversationReadPolicies.key($0.target) }
        var result = state
        result.records = zip(state.records, candidates).map { original, candidate in
            guard let candidate else { return original }
            let key = ConversationReadPolicies.key(candidate.target)
            return !occupied.contains(key) && destinations[key]?.count == 1 ? candidate : original
        }
        return result
    }
}
