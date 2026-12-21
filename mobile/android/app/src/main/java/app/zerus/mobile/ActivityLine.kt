package app.zerus.mobile

import org.json.JSONObject
import kotlin.math.max

/**
 * WhiteWh fork: the line above the composer that says what the session does
 * right now ("Running Bash: cargo test", "Thinking", "Compacting context"),
 * with the time the current turn has taken, so a long turn never reads as a
 * frozen screen. Null when the session is not working.
 */
object ActivityLine {
    data class Line(val text: String, val elapsed: String)

    private fun text(raw: JSONObject, key: String): String = (raw.opt(key) as? String).orEmpty().trim()
    private fun number(raw: JSONObject, key: String): Double = (raw.opt(key) as? Number)?.toDouble()?.takeIf { it.isFinite() } ?: 0.0

    private fun clip(value: String, max: Int): String {
        val line = value.lineSequence().firstOrNull { it.isNotBlank() }.orEmpty().trim()
        return if (line.length <= max) line else line.take(max - 1).trimEnd() + "…"
    }

    /** "45s", "2m 05s", "1h 03m". */
    fun duration(seconds: Double): String {
        val total = max(0, seconds.toInt())
        return when {
            total < 60 -> "${total}s"
            total < 3600 -> "%dm %02ds".format(total / 60, total % 60)
            else -> "%dh %02dm".format(total / 3600, total % 3600 / 60)
        }
    }

    fun of(raw: JSONObject?, online: Boolean, now: Double = System.currentTimeMillis() / 1000.0): Line? {
        if (raw == null || !online) return null
        val state = SessionStateContract.state(raw, online, now)
        val phase = text(raw, "phase")
        val tool = text(raw, "current_tool")
        val detail = clip(text(raw, "tool_detail"), 90)
        val subagents = (raw.opt("subagent_count") as? Number)?.toInt() ?: 0
        val text = when (state) {
            SessionState.Working -> when {
                phase == "compacting" -> "Compacting context"
                tool.isNotEmpty() && detail.isNotEmpty() -> "Running $tool: $detail"
                tool.isNotEmpty() -> "Running $tool"
                subagents > 0 -> if (subagents == 1) "Working with 1 subagent" else "Working with $subagents subagents"
                else -> clip(SessionStateContract.reason(raw), 120).ifEmpty { "Thinking" }
            }
            SessionState.Building -> clip(SessionStateContract.line3(raw, state, now), 120).ifEmpty { "Building" }
            SessionState.Deps -> clip(SessionStateContract.reason(raw), 120).ifEmpty { "Waiting for its work to finish" }
            else -> return null
        }
        val since = when {
            phase == "compacting" && number(raw, "compaction_started") > 0 -> number(raw, "compaction_started")
            tool.isNotEmpty() && number(raw, "tool_started") > 0 -> number(raw, "tool_started")
            else -> number(raw, "turn_started")
        }
        val elapsed = if (since > 0 && since <= now + 5) duration(now - since) else ""
        return Line(text, elapsed)
    }
}
