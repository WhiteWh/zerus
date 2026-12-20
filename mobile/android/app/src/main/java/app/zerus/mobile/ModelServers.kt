package app.zerus.mobile

import org.json.JSONObject
import java.util.Locale

/**
 * WhiteWh fork: a computer's model servers (`hgs model-server`), as its connector
 * reports them. Computer-scoped operations: the overview of every server, a
 * detached start of one model and its outcome, and a model's stop. The
 * computer owns the servers and their commands; the phone only asks.
 */
data class ModelRow(val name: String, val label: String, val state: String, val detail: String,
    val fit: String, val needsGib: Double?, val memoryGib: Double?, val tokS: Double?, val tokSKind: String,
    val useFor: String, val canUp: Boolean, val canDown: Boolean) {
    val running get() = state in ModelServersProtocol.runningStates
}

data class ModelServerRow(val name: String, val kind: String, val up: Boolean, val down: Boolean,
    val error: String, val memory: String, val models: List<ModelRow>, val truncated: Boolean)

/** A start or stop the phone asked for: a detached start is followed until hgs reports its end. */
data class ModelAction(val server: String, val model: String, val runId: String, val status: String,
    val message: String, val startedAt: Long)

internal object ModelServersProtocol {
    const val READ = "model_servers"
    const val UP = "model_server_up"
    const val UP_RESULT = "model_server_up_result"
    const val DOWN = "model_server_down"
    val operations = setOf(READ, UP, UP_RESULT, DOWN)
    val runningStates = setOf("running", "loaded", "ready", "serving", "up", "active")

    fun supported(relay: Set<String>, computer: Set<String>) = operations.all { it in relay && it in computer }

    fun reason(online: Boolean, relay: Set<String>, computer: Set<String>, name: String): String = when {
        !online -> "$name is offline. Try again when it is connected."
        operations.any { it !in computer } -> "Update Zerus on $name to manage its model servers from the phone."
        operations.any { it !in relay } -> "Update the relay to manage model servers from the phone."
        else -> ""
    }

    private fun number(row: JSONObject, key: String): Double? =
        if (row.has(key) && !row.isNull(key)) row.optDouble(key).takeIf { !it.isNaN() } else null

    fun gib(value: Double) = String.format(Locale.ROOT, if (value >= 10) "%.0f" else "%.1f", value)

    fun parse(result: JSONObject): List<ModelServerRow> =
        result.optJSONArray("servers")?.objects().orEmpty().map { server ->
            val memory = server.optJSONObject("memory")?.let { m ->
                val free = number(m, "free"); val total = number(m, "total")
                val unit = m.string("unit").ifBlank { "GB" }
                if (free != null && total != null) "${gib(free)} of ${gib(total)} $unit free" else ""
            }.orEmpty()
            val error = server.optJSONObject("error")?.let { e ->
                listOf(e.string("error"), e.string("detail")).filter(String::isNotBlank).joinToString(": ")
            }.orEmpty()
            ModelServerRow(server.string("name"), server.string("kind"), server.optBoolean("up"), server.optBoolean("down"),
                error, memory,
                server.optJSONArray("models")?.objects().orEmpty().filter { it.string("name").isNotBlank() }.map { model ->
                    val actions = model.optJSONObject("actions")
                    ModelRow(model.string("name"), model.string("display_name").ifBlank { model.string("name") },
                        model.string("state").lowercase(Locale.ROOT), model.string("state_detail"), model.string("fit"),
                        number(model, "needs_gib"), number(model, "memory_gib"), number(model, "tok_s"),
                        model.string("tok_s_kind"), model.string("use_for"),
                        actions?.optBoolean("up") ?: server.optBoolean("up"),
                        actions?.optBoolean("down") ?: server.optBoolean("down"))
                },
                server.optBoolean("models_truncated"))
        }

    fun speed(row: ModelRow): String = row.tokS?.let { value ->
        val kind = when (row.tokSKind) { "live" -> "now"; "last" -> "last answer"; "mean" -> "average"; else -> "" }
        String.format(Locale.ROOT, "%.1f tok/s", value) + if (kind.isBlank()) "" else " ($kind)"
    }.orEmpty()

    fun details(row: ModelRow): String = listOfNotNull(
        row.detail.takeIf { it.isNotBlank() && it != row.state },
        speed(row).takeIf(String::isNotBlank),
        row.memoryGib?.takeIf { it > 0 }?.let { "uses ${gib(it)} GiB" },
        row.needsGib?.takeIf { !row.running && it > 0 }?.let { "needs ${gib(it)} GiB" },
        row.fit.takeIf { it.isNotBlank() && it != "fits" && !row.running }?.let { "does not fit now ($it)" },
    ).joinToString(", ")

    fun arguments(requestId: String, server: String, model: String): JSONObject {
        require(serverName(server) && modelName(model)) { "This model or server name cannot be sent." }
        return JSONObject().put("request_id", requestId).put("server", server).put("model", model)
    }
    fun serverName(value: String) = value.isNotEmpty() && value.length <= 64 && !value.startsWith("-") && !value.startsWith(".") &&
        value.all { it.isLetterOrDigit() && it.code < 128 || it in "-_." }
    fun modelName(value: String) = value.isNotEmpty() && value.length <= 200 && !value.startsWith("-") &&
        value.all { it.isLetterOrDigit() && it.code < 128 || it in "-_.:/@+" }

    /** A finished receipt's native result, or its failure as an exception. */
    fun native(receipt: JSONObject): JSONObject {
        check(receipt.string("state") == "completed") {
            receipt.string("error").ifBlank { "The computer did not confirm this request. Refresh to see the model's state; it has not been repeated." }
        }
        return receipt.optJSONObject("result") ?: error("The computer answered without a result.")
    }

    /** What a finished or running start shows. */
    fun startMessage(result: JSONObject): Pair<String, String> {
        val status = result.string("status")
        val tail = result.string("tail").lines().lastOrNull { it.isNotBlank() }.orEmpty().take(300)
        val failed = status == "ran" && result.opt("exit") != 0
        return (if (failed) "failed" else status) to when (status) {
            "running" -> "Starting…"
            "ran" -> if (result.opt("exit") == 0) "Started." else if (result.optBoolean("timed_out")) "The start ran past its time limit."
                else "The start failed (exit ${result.opt("exit")})" + if (tail.isBlank()) "." else ": $tail"
            "refused" -> result.string("error").ifBlank { "The computer refused the start." }
            else -> tail.ifBlank { "Start finished: $status" }
        }
    }
}
