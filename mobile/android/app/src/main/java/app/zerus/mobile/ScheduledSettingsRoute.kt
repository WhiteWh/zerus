package app.zerus.mobile

import org.json.JSONObject

/** Proof that the current catalog offered a unique route for this saved intent. */
internal class ScheduledSettingsRoute private constructor(val intent: SessionAction, val target: Target) {
    fun admits(frameTarget: Target, raw: JSONObject): Boolean =
        target == frameTarget && matchesInspection(target, raw)

    companion object {
        /**
         * Uses the current label of the unique eligible catalog row. An ID-less intent still needs
         * the exact saved label, and a retry still needs the original run.
         */
        fun find(intent: SessionAction, connectionId: String, computers: List<JSONObject>): ScheduledSettingsRoute? {
            if (intent.target.connectionId != connectionId) return null
            val computer = computers.singleOrNull { it.string("id") == intent.target.computerId && it.optBoolean("online") } ?: return null
            val row = computer.optJSONObject("snapshot")?.optJSONArray("sessions")?.objects().orEmpty().singleOrNull {
                val eligible = if (intent.applyAttemptId.isBlank()) it.string("activity") == "idle" && it.string("phase") == "idle"
                    else it.string("run_id") == intent.target.run
                eligible && it.string("session_id") == intent.target.sessionId &&
                    (intent.target.sessionId.isNotBlank() || it.string("name") == intent.target.session) &&
                    it.string("conversation_id") == intent.target.conversation && it.string("archive_id").isBlank()
            } ?: return null
            val target = Target(
                computerId = intent.target.computerId,
                session = row.string("name"),
                run = row.string("run_id"),
                conversation = row.string("conversation_id"),
                connectionId = connectionId,
                sessionId = row.string("session_id").takeIf(AttachmentPolicy::validId).orEmpty()
            )
            return ScheduledSettingsRoute(intent, target)
        }

        /** A bound route needs the ID supplied by the inspection itself. */
        fun matchesInspection(target: Target, raw: JSONObject): Boolean =
            raw.string("name") == target.session && raw.string("run_id") == target.run &&
                raw.string("conversation_id") == target.conversation &&
                (target.sessionId.isBlank() || raw.opt("session_id") == target.sessionId)
    }
}
