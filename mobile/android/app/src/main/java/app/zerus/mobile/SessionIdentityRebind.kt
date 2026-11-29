package app.zerus.mobile

/**
 * Rebind stored targets to the catalog's durable session identity (zerus-30m1e / T-v8va2c).
 *
 * A session name is only a label over a machine + durable session ID. When the catalog provides a
 * session_id for the same immutable (connection, computer, run, conversation), stored drafts and
 * outgoing messages are rebound to the catalog target: the durable `sessionId` is adopted and the
 * display label (`session`) is refreshed. Unmatched data stays under its legacy label key and
 * remains recoverable.
 */
object SessionIdentityRebind {
    private fun index(sessions: List<Session>): Map<String, List<Session>> = sessions
        .groupBy { "${it.target.connectionId}\n${it.target.computerId}\n${it.target.run}\n${it.target.conversation}" }

    /** Rebind one target to the catalog session with the same immutable run/conversation, if uniquely proven. */
    fun target(target: Target, sessions: List<Session>): Target {
        if (target.sessionId.isNotBlank()) return target // already bound: never change a stored target with its own ID
        val matches = index(sessions)["${target.connectionId}\n${target.computerId}\n${target.run}\n${target.conversation}"]
            ?: return target
        if (matches.size != 1) return target // any competitor (with or without a UUID) -> no rebind
        val catalog = matches.single()
        if (catalog.target.sessionId.isBlank()) return target // the single row proves no durable ID
        return target.copy(session = catalog.target.session, sessionId = catalog.target.sessionId)
    }

    /** Rebind drafts only: their keys follow the durable session ID, not the label. In-flight intents stay pinned. */
    fun state(state: MessageState, sessions: List<Session>): MessageState {
        val bound = state.drafts.map { draft ->
            val next = target(draft.target, sessions)
            if (next == draft.target) draft else draft.copy(target = next)
        }
        if (bound == state.drafts) return state
        return state.copy(drafts = bound)
    }

    /** Rebind reading-position records so viewport restoration follows the durable session ID. */
    fun readState(state: ConversationReadState, sessions: List<Session>): ConversationReadState {
        val bound = state.records.map { record ->
            val next = target(record.target, sessions)
            if (next == record.target) record else record.copy(target = next)
        }
        if (bound == state.records) return state
        return state.copy(records = bound)
    }
}
