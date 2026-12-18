package app.zerus.mobile

import java.io.ByteArrayOutputStream
import java.util.zip.Inflater
import org.json.JSONObject

/**
 * Only immutable message sources from a live, verified response can be reused.
 * The current inspection always supplies status, permissions, questions and read
 * evidence. No token or raw stream needs to survive process death.
 */
internal object ChatSync {
    const val FIELD = "inspect_sync_v1"
    private const val LIMIT = 1024 * 1024
    private val streams = setOf("events", "message_events", "provider_messages", "attachment_messages", "user_message_bodies")
    private val digest = Regex("[0-9a-f]{64}")

    class Inspection(val raw: JSONObject, val revisions: Map<String, String> = emptyMap())

    class Request(val target: Target, private val base: Inspection?, private val processes: Boolean) {
        fun hint() = JSONObject().put("known", JSONObject(base?.revisions.orEmpty())).put("processes", processes)

        /** Called only after envelope verification and journal settlement. */
        fun restore(receipt: JSONObject): Inspection {
            val result = receipt.getJSONObject("result")
            if (!receipt.has(FIELD)) return Inspection(result) // older gateway or crash recovery
            val sync = receipt.getJSONObject(FIELD)
            val row = if (sync.has("zlib")) {
                require(result.length() == 0)
                inflate(sync.get("zlib") as String)
            } else result
            val tokens = sync.getJSONObject("revisions")
            require(tokens.length() <= streams.size)
            val revisions = mutableMapOf<String, String>()
            for (field in tokens.keys()) {
                val revision = tokens.get(field)
                require(field in streams && revision is String && digest.matches(revision))
                if (!row.has(field)) {
                    // A missing token means deletion, never "keep everything".
                    require(base != null && base.revisions[field] == revision && base.raw.has(field))
                    require(matches(target, row) && matches(target, base.raw) &&
                        row.string("session_id") == base.raw.string("session_id"))
                    row.put(field, base.raw.get(field))
                }
                revisions[field] = revision
            }
            return Inspection(row, revisions)
        }
    }

    private fun matches(target: Target, raw: JSONObject) =
        target.run.isNotBlank() && target.conversation.isNotBlank() &&
            raw.string("name") == target.session && raw.string("run_id") == target.run &&
            raw.string("conversation_id") == target.conversation &&
            (target.sessionId.isBlank() || raw.string("session_id") == target.sessionId) &&
            raw.string("archive_id").isBlank() && raw.string("agent_id").isBlank()

    fun request(connection: Connection, target: Target, previous: Inspection?, processes: Boolean): Request? {
        if (connection.protocolVersion != 2 || target.connectionId != connection.id ||
            target.archiveId.isNotBlank() || target.agentId.isNotBlank()) return null
        return Request(target, previous?.takeIf { matches(target, it.raw) }, processes)
    }

    private fun inflate(text: String): JSONObject {
        val inflater = Inflater()
        try {
            inflater.setInput(WorkspaceProtocol.decode(text, max = LIMIT))
            val output = ByteArrayOutputStream()
            val block = ByteArray(16 * 1024)
            while (!inflater.finished()) {
                val count = inflater.inflate(block)
                require((count > 0 || inflater.finished()) && count <= LIMIT - output.size())
                output.write(block, 0, count)
            }
            require(inflater.remaining == 0)
            return JSONObject(output.toString("UTF-8"))
        } finally {
            inflater.end()
        }
    }
}
