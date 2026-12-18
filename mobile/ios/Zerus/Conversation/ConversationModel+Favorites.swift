import Foundation
import ZerusKit

extension ConversationModel {
    func canChangeFavorite(_ row: Session) -> Bool {
        let target = row.target
        return !demo && app.storageReady && !app.busy && app.machine(target.machineKey)?.lastKnown == false &&
            app.online(row) && app.relayOperations[target.connectionId]?.contains(SessionFavorites.operation) == true &&
            app.machineOperations[target.machineKey]?.contains(SessionFavorites.operation) == true && SessionFavorites.payload(row) != nil
    }

    /// The catalog already carries the exact versioned selector, so starring
    /// does not open a conversation or change the reader's scroll position.
    func toggleFavorite(_ row: Session) {
        let target = row.target
        guard canChangeFavorite(row), let payload = SessionFavorites.payload(row),
              let connection = app.connections.first(where: { $0.id == target.connectionId }),
              SessionFavorites.pending(messageState.sessionActions, for: target) == nil,
              !contextBlocked(target), preparingTargets.insert(target.key).inserted else {
            app.notice = "Resolve any pending action and refresh the session list."
            return
        }
        let action = SessionAction(requestId: UUID().uuidString.lowercased(), target: target,
                                   operation: SessionFavorites.operation, arguments: payload)
        actionFlights.insert(action.requestId)
        Task {
            defer {
                actionFlights.remove(action.requestId)
                preparingTargets.remove(target.key)
            }
            var attempted = false
            do {
                try await app.durableMessages({ state in
                    guard !state.pendingSessionAction(target), SessionFavorites.pending(state.sessionActions, for: target) == nil else {
                        throw ZerusError.invalid("Check the previous favorite change in Drafts.")
                    }
                    return state.action(action)
                }, acknowledge: { live, written in
                    written.sessionActions.contains(action) ? live.action(action) : live
                })
                guard app.connections.contains(connection), let live = app.catalogRows.first(where: { $0.target == target }),
                      canChangeFavorite(live), SessionFavorites.payload(live) == payload, messageState.sessionActions.contains(action) else {
                    throw ZerusError.invalid("Session changed. Refresh the list.")
                }
                attempted = true
                let initial: JSONObject
                do {
                    initial = try await app.client.submit(connection, target: target, operation: action.operation,
                                                          payload: payload, id: action.requestId)
                } catch let error as RelayError {
                    if Self.rejectedStatuses.contains(error.status) { attempted = false }
                    throw error
                }
                await settleSessionAction(action, try await app.client.waitForReceipt(connection, initial: initial))
            } catch {
                let unknown = attempted
                let reason = unknown ? "Favorite change unconfirmed. Check the original receipt in Drafts." : "Favorite change was not sent. Refresh the list."
                app.notice = reason
                do {
                    try await app.durableMessages { state in
                        guard state.sessionActions.contains(action) else { return state }
                        var result = action
                        result.status = unknown ? "uncertain" : "failed"
                        result.error = reason
                        return state.action(result)
                    }
                } catch {
                    app.error = "Could not save the favorite result. Check Drafts before trying again."
                }
            }
        }
    }
}
