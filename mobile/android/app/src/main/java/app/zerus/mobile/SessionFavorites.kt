package app.zerus.mobile

import org.json.JSONObject
import java.util.UUID

/** A star survives a rename, a new run and a new conversation. Only the exact
 * run shown to the person may change it. Legacy targets have no shared star. */
internal object SessionFavorites {
    const val operation = "session_favorite"
    data class Star(val on: Boolean, val revision: Long)
    private data class Key(val connection: String, val computer: String, val session: String)
    private fun key(target: Target) = Key(target.connectionId, target.computerId, target.sessionId)
    private fun integer(value: Any?): Long? = when (value) {
        is Int -> value.toLong()
        is Long -> value
        else -> null
    }?.takeIf { it >= 0 }

    fun read(row: Session): Star? {
        val raw = row.raw
        val on = raw.opt("favorite") as? Boolean ?: return null
        val revision = integer(raw.opt("favorite_revision")) ?: return null
        val id = row.target.sessionId
        if (id.isEmpty() || raw.opt("session_id") != id ||
            runCatching { UUID.fromString(id).toString() }.getOrNull() != id) return null
        return Star(on, revision)
    }

    fun editable(row: Session): Boolean {
        val t = row.target
        return t.agentId.isBlank() && t.archiveId.isBlank() && !SessionFilters.archived(row) &&
            t.run.isNotBlank() && t.conversation.isNotBlank() &&
            row.raw.opt("run_id") == t.run && row.raw.opt("conversation_id") == t.conversation && read(row) != null
    }

    fun payload(row: Session): JSONObject {
        require(editable(row))
        val t = row.target
        val star = requireNotNull(read(row))
        return JSONObject().put("run_id", t.run).put("conversation_id", t.conversation).put("session_id", t.sessionId)
            .put("favorite", !star.on).put("expected_revision", star.revision)
    }

    fun result(action: SessionAction, receipt: JSONObject): SessionAction {
        val result = receipt.optJSONObject("result")
        val request = runCatching { JSONObject(action.arguments) }.getOrNull()
        val uncertain = action.copy(status = "uncertain", error = "Favorite change unconfirmed. Check the original receipt.")
        if (receipt.opt("request_id") != action.requestId || receipt.opt("state") != "completed" ||
            result == null || request == null) return uncertain
        if (result.opt("ok") == false && !result.has("applied") && result.opt("error") in setOf(
                "conflict", "not_found", "stale_identity", "capacity", "revision_exhausted"))
            return action.copy(status = "failed", error = "The computer refused this favorite change. Refresh the session list.")
        val expected = integer(request.opt("expected_revision")) ?: return uncertain
        val applied = result.opt("applied") as? Boolean ?: return uncertain
        val next = integer(result.opt("revision")) ?: return uncertain
        if (expected == Long.MAX_VALUE && applied || next != expected + (if (applied) 1 else 0) ||
            result.opt("ok") != true || result.opt("favorite") !is Boolean ||
            result.opt("favorite") != request.opt("favorite") || result.opt("session_id") != action.target.sessionId ||
            result.opt("run_id") != action.target.run || result.opt("conversation_id") != action.target.conversation ||
            request.opt("session_id") != action.target.sessionId || request.opt("run_id") != action.target.run ||
            request.opt("conversation_id") != action.target.conversation) return uncertain
        return action.copy(status = "completed", error = "", confirmedFavoriteRevision = next)
    }

    /** A slow snapshot can predate an already displayed report or a receipt. A
     * receipt changes the star only, never the action capabilities or identity. */
    fun merge(rows: List<Session>, previous: List<Session>, actions: List<SessionAction>): List<Session> {
        val latest = mutableMapOf<Key, Star>()
        fun remember(t: Target, star: Star) {
            val k = key(t)
            if ((latest[k]?.revision ?: -1) < star.revision) latest[k] = star
        }
        previous.forEach { row -> read(row)?.takeIf { it.revision > 0 }?.let { remember(row.target, it) } }
        for (action in actions) {
            if (action.operation != operation || action.status != "completed") continue
            val rev = action.confirmedFavoriteRevision ?: continue
            val value = runCatching { JSONObject(action.arguments).opt("favorite") as? Boolean }.getOrNull() ?: continue
            remember(action.target, Star(value, rev))
        }
        if (latest.isEmpty()) return rows
        return rows.map { row ->
            val star = latest[key(row.target)] ?: return@map row
            val current = read(row) ?: return@map row
            if (current.revision >= star.revision) row else withStar(row, star)
        }
    }

    fun withStar(row: Session, star: Star) = row.copy(raw = JSONObject(row.raw.toString())
        .put("favorite", star.on).put("favorite_revision", star.revision))
}
