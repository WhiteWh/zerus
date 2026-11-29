package app.zerus.mobile

import app.zerus.mobile.replica.TaskStore
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ConcurrentSkipListMap

/**
 * The phone's task replicas (docs/superpowers/specs/2026-10-18-task-replication-loro-design.md,
 * "Phone"): one folder per relay connection and swarm below [root], so two relays never share
 * documents. The documents are not encrypted further; [root] lies in `noBackupFilesDir`.
 */
class TaskReplicas(private val root: File) {
    /** The project's tasks; close it when done. */
    fun store(key: ProjectKey, name: String) = TaskStore(folder(key).path, key.id, name)
    fun folder(key: ProjectKey) = File(File(root, hex(key.connectionId)), hex(key.swarmId))
    /** Drops every replica the connection holds. */
    fun purge(connectionId: String) { File(root, hex(connectionId)).deleteRecursively() }
    private fun hex(value: String) = MessageDigest.getInstance("SHA-256").digest(value.toByteArray())
        .joinToString("") { "%02x".format(it) }
}

/** A computer of a project that can exchange its tasks now, and the digest its heartbeat names. */
data class TaskPeer(val computerId: String, val digest: String)

/** How a Send now or Cancel ended on the session's computer. */
sealed interface TaskOutcome {
    data object Done : TaskOutcome
    /** Nothing happened: hgs's reason, or why the phone's edits could not reach that computer. */
    data class Refused(val reason: String) : TaskOutcome
    /** It may have happened: the next exchange shows the task's stage. */
    data class Uncertain(val reason: String) : TaskOutcome
}

/** Where the next Done page starts. */
data class DoneCursor(val at: Long, val uuid: String)
data class DoneRow(val uuid: String, val id: String, val text: String, val session: app.zerus.mobile.replica.SessionRef?, val acceptedAt: Long)
/** One page of a computer's Done list, newest first; `recent` counts the last 7 days. */
data class DonePage(val rows: List<DoneRow>, val next: DoneCursor?, val total: Int, val recent: Int, val damaged: Int)

/** Only the original required keys are retained across pages, never a growing refusal journal. */
internal class TaskExchangeEvidence(tasks: Collection<String>, private val mediaUnavailable: String) {
    private val required = tasks.toSet() + "project"
    private val blocked = mutableMapOf<String, String>()
    var digest = ""; private set
    var warning: String? = null; private set
    fun accept(progress: app.zerus.mobile.replica.ExchangeProgress) {
        digest = progress.digest
        fun problem(document: String, reason: String) {
            val message = "${document.take(128)}: ${reason.take(512)}"
            if (warning == null) warning = message
            if (document in required) blocked.putIfAbsent(document, message)
        }
        progress.refusedHere.forEach { problem(it.uuid, it.error) }
        progress.refusedThere.forEach { problem(it.uuid, it.error) }
        progress.unsent.forEach { problem(it, mediaUnavailable) }
    }
    fun clean(task: String) = "project" !in blocked && task !in blocked
    fun requireClean(tasks: Collection<String>) {
        check("project" !in blocked) { blocked.getValue("project") }
        tasks.firstOrNull { it in blocked }?.let { error(blocked.getValue(it)) }
    }
}

object TaskSyncPlan {
    const val OPERATION = "task_exchange"
    const val IDENTITY_FEATURE = "task_session_identity_v2"
    const val UPLOAD_FEATURE = "task_media_upload_v1"

    /** Each catalogued project's computers that are online, not last known, and offer the exchange, as their relay does. */
    fun peers(digests: Map<ProjectKey, Map<String, String>>, relayOperations: Map<String, Set<String>>,
              machineOperations: Map<MachineKey, Set<String>>, machines: List<Machine>): Map<ProjectKey, List<TaskPeer>> =
        digests.mapNotNull { (key, byComputer) ->
            if (OPERATION !in relayOperations[key.connectionId].orEmpty()) return@mapNotNull null
            val peers = byComputer.filter { (computer, _) ->
                OPERATION in machineOperations[MachineKey(key.connectionId, computer)].orEmpty() &&
                    machines.any { it.connectionId == key.connectionId && it.id == computer && it.online && !it.lastKnown }
            }.map { (computer, digest) -> TaskPeer(computer, digest) }.sortedBy { it.computerId }
            if (peers.isEmpty()) null else key to peers
        }.toMap()
}

/**
 * Exchanges a project's tasks with its computers through the relay: one project at a time
 * under its lock, one computer after another, and a computer whose exchange failed waits a
 * minute. After an exchange, the phone and the computer stay quiet until either digest
 * changes: a heartbeat may still name the digest from before, and some projects cannot
 * meet (a document the computer refuses, or one too large to send). The Rust exchange
 * decides every request; this only carries its JSON.
 */
class TaskSync(private val api: () -> RelayApi, private val replicas: TaskReplicas,
               private val exchangeTimeoutMs: Long = EXCHANGE_MS,
               private val mediaUnavailable: String = "Update Zerus on this computer to transfer this task's media.",
               private val heldSend: String = "It may have been sent already; its stage arrives with the next sync",
               private val capabilities: () -> Map<MachineKey, Set<String>> = { emptyMap() },
               private val clock: () -> Long = System::currentTimeMillis) {
    private val locks = ConcurrentHashMap<ProjectKey, Mutex>()
    private val waiting = ConcurrentHashMap<Pair<ProjectKey, String>, Long>()
    /** After an exchange: the phone's digest, the heartbeat's it answered, and the computer's after it. */
    private val quiet = ConcurrentHashMap<Pair<ProjectKey, String>, Triple<String, String, String>>()
    /** An unconfirmed POST needs its own terminal receipt before a task exchange can release the hold. */
    private data class PendingSend(val project: ProjectKey, val computerId: String, val requestId: String, val needsReceipt: Boolean)
    private val sends = ConcurrentSkipListMap<String, PendingSend>()
    private val settleAfter = ConcurrentHashMap<String, String>()

    /** Exchanges `key`'s tasks with each of `peers` whose digest is not the phone's; the failures by computer. */
    suspend fun sync(connection: Connection, key: ProjectKey, name: String, peers: List<TaskPeer>): Map<String, String> =
        locks.getOrPut(key) { Mutex() }.withLock {
            val failures = linkedMapOf<String, String>()
            val store = withContext(Dispatchers.IO) { replicas.store(key, name) }
            try {
                for (peer in peers.sortedBy { it.computerId }) {
                    val wait = key to peer.computerId
                    if (clock() < (waiting[wait] ?: 0L)) continue
                    try {
                        val mine = withContext(Dispatchers.IO) { store.liveDigest() }
                        if (mine == peer.digest) continue
                        val known = quiet[wait]
                        if (known != null && known.first == mine && peer.digest in setOf(known.second, known.third)) continue
                        val evidence = bounded { exchange(connection, store, peer.computerId) }
                        quiet[wait] = Triple(withContext(Dispatchers.IO) { store.liveDigest() }, peer.digest, evidence.digest)
                        evidence.warning?.let { failures[peer.computerId] = it }
                        waiting.remove(wait)
                    } catch (e: CancellationException) { throw e }
                    catch (e: Exception) {
                        waiting[wait] = clock() + RETRY_MS
                        failures[peer.computerId] = e.message.orEmpty().ifBlank { "The tasks could not be exchanged." }
                    }
                }
            } finally { store.close() }
            failures
        }

    /** One exchange with this computer now, whatever the digests: the phone's edits reach it, and `fetch` brings tasks it does not hold. */
    suspend fun exchangeNow(connection: Connection, key: ProjectKey, name: String, computerId: String, fetch: List<String> = emptyList()) {
        require(connection.id == key.connectionId)
        require(fetch.size <= SCOPED_TASKS)
        project(key, name) { store -> bounded { exchange(connection, store, computerId, fetch, fetch) }.requireClean(fetch) }
    }

    /** Send now: the phone's edits reach the session's computer first, then it sends, then its copy comes back. */
    suspend fun send(connection: Connection, key: ProjectKey, name: String, computerId: String, task: String, session: String,
                     computerName: String = computerId, sessionId: String = ""): TaskOutcome {
        val identity = identitySchema(connection, computerId, sessionId)
        val payload = JSONObject().put("schema", if (identity) 2 else 1).put("project", key.id).put("task", task).put("session", session)
        if (identity) payload.put("session_id", sessionId)
        return act(connection, key, name, computerId, computerName, "task_send", payload)
    }

    private fun identitySchema(connection: Connection, computerId: String, sessionId: String) =
        connection.protocolVersion == 2 && sessionId.isNotEmpty() &&
            TaskSyncPlan.IDENTITY_FEATURE in capabilities()[MachineKey(connection.id, computerId)].orEmpty()

    /** A Send now that may have happened holds the task while its outcome is checked. */
    fun held(task: String) = sends.containsKey(task)
    fun heldTasks(): Set<String> = sends.keys.toSet()

    /** Check queued originals by receipt, then exchange the selected tasks with their computers. */
    suspend fun settleSends(connection: Connection, names: (ProjectKey) -> String) {
        fun page(after: String?) = (if (after == null) sends else sends.tailMap(after, false)).entries.asSequence()
            .filter { it.value.project.connectionId == connection.id }.take(SCOPED_TASKS).map { it.key to it.value }.toList()
        val pending = page(settleAfter[connection.id]).ifEmpty { page(null) }
        pending.lastOrNull()?.let { settleAfter[connection.id] = it.first }
        for ((original, tasks) in pending.groupBy { it.second.project to it.second.computerId }) {
            try {
                val settled = project(original.first, names(original.first)) { store ->
                    bounded {
                        val checked = tasks.mapNotNull { (task, send) ->
                            if (!send.needsReceipt) return@mapNotNull task to send
                            if (!originalResultAvailable(connection, send.requestId)) return@mapNotNull null
                            // Keep verified settlement if refreshing the task fails after this read.
                            val confirmed = send.copy(needsReceipt = false)
                            if (sends.replace(task, send, confirmed)) task to confirmed else null
                        }
                        if (checked.isEmpty()) return@bounded emptyList()
                        val ids = checked.map { it.first }
                        val evidence = exchange(connection, store, original.second, ids, ids)
                        checked.filter { evidence.clean(it.first) }
                    }
                }
                settled.forEach { sends.remove(it.first, it.second) }
            } catch (e: CancellationException) { throw e }
            catch (_: Exception) { /* The next sync tries again. */ }
        }
    }

    private suspend fun originalResultAvailable(connection: Connection, id: String): Boolean = try {
        val relay = api()
        if (connection.protocolVersion == 2) relay.encryptedReceipt(connection, id).verifiedNativeResult
        else relay.receipt(connection, id).string("state") in listOf("completed", "failed")
    } catch (e: CancellationException) { throw e }
    catch (_: Exception) { false }

    suspend fun cancel(connection: Connection, key: ProjectKey, name: String, computerId: String, task: String, reason: String,
                       computerName: String = computerId): TaskOutcome =
        act(connection, key, name, computerId, computerName, "task_cancel", JSONObject().put("schema", 1).put("project", key.id).put("task", task)
            .also { if (reason.isNotBlank()) it.put("reason", reason) })

    /** One page of that computer's Done list; with `session`, of the tasks sent to it. */
    suspend fun donePage(connection: Connection, key: ProjectKey, computerId: String, before: DoneCursor?, limit: Int = 50,
                         session: app.zerus.mobile.replica.SessionRef? = null): DonePage {
        require(connection.id == key.connectionId)
        val identity = session != null && identitySchema(connection, computerId, session.sessionId)
        val payload = JSONObject().put("schema", if (identity) 2 else 1).put("project", key.id).put("limit", limit)
        before?.let { payload.put("before", JSONObject().put("at", it.at).put("uuid", it.uuid)) }
        session?.let {
            val ref = JSONObject().put("machine", it.machine).put("session", it.session)
            if (identity) ref.put("session_id", it.sessionId)
            payload.put("session", ref)
        }
        val receipt = request(connection, computerId, "task_done", payload)
        check(receipt.string("state") == "completed") { receipt.string("error").ifBlank { "The computer did not list its Done tasks." } }
        val result = receipt.optJSONObject("result") ?: error("The computer's Done list has no result.")
        val rows = result.optJSONArray("tasks")?.objects().orEmpty().map { row ->
            val session = row.optJSONObject("session")?.let {
                val id = if (!it.has("session_id")) "" else it.get("session_id").also { value ->
                    require(value is String) { "The Done task has an invalid session identity." }
                } as String
                app.zerus.mobile.replica.SessionRef(it.string("machine"), it.string("session"), id)
            }
            DoneRow(row.string("uuid"), row.string("id"), row.string("text"), session, row.optLong("accepted_at"))
        }
        val next = result.optJSONObject("next")?.let { DoneCursor(it.optLong("at"), it.string("uuid")) }
        return DonePage(rows, next, result.optInt("total"), result.optInt("recent"), result.optInt("damaged"))
    }

    /** The exchange, then `operation` on that computer, then the exchange that shows its result. */
    private suspend fun act(connection: Connection, key: ProjectKey, name: String, computerId: String, computerName: String,
                            operation: String, payload: JSONObject): TaskOutcome = project(key, name) { store ->
        val task = payload.getString("task")
        if (operation == "task_send") sends[task]?.let { pending ->
            return@project if (pending.needsReceipt) TaskOutcome.Uncertain(heldSend) else TaskOutcome.Refused(heldSend)
        }
        try {
            require(connection.id == key.connectionId)
            bounded { exchange(connection, store, computerId, required = listOf(task)) }.requireClean(listOf(task))
        }
        catch (e: CancellationException) { throw e }
        catch (e: Exception) { return@project TaskOutcome.Refused("The tasks could not reach $computerName: ${e.message.orEmpty()}") }
        val originalRequestId = UUID.randomUUID().toString()
        val attempt = SendAttempt()
        var initial: JSONObject? = null
        fun holdSend() {
            if (operation != "task_send" || attempt.stage != TransportStage.Enqueued) return
            // A v2 relay hint can look like an explicit uncertain computer result.
            val hasOriginalResult = if (connection.protocolVersion == 2) attempt.hasVerifiedPostReceipt
                else initial?.string("state") in listOf("completed", "failed", "uncertain")
            sends[task] = PendingSend(key, computerId, originalRequestId, needsReceipt = !hasOriginalResult)
        }
        val outcome = try {
            val relay = api()
            val posted = submit(relay, connection, computerId, operation, payload, originalRequestId, attempt)
            initial = posted
            val receipt = relay.await(connection, posted, maxPolls = 150, pollDelayMs = 400)
            val reason = receipt.string("error")
            when (receipt.string("state")) {
                "completed" -> TaskOutcome.Done
                "failed" -> TaskOutcome.Refused(reason.ifBlank { "The computer refused it." })
                "uncertain" -> TaskOutcome.Uncertain(reason.ifBlank { "The computer could not confirm it." })
                else -> TaskOutcome.Uncertain("The computer has not answered yet.")
            }
        } catch (e: CancellationException) {
            holdSend()
            throw e
        }
        catch (e: Exception) {
            val reason = e.message.orEmpty().ifBlank { e.javaClass.simpleName }
            if (attempt.stage == TransportStage.Local || initial == null && e is RelayException && e.rejectsMutation) {
                TaskOutcome.Refused(reason)
            } else {
                TaskOutcome.Uncertain("The relay did not confirm it: $reason")
            }
        }
        if (outcome is TaskOutcome.Uncertain) holdSend()
        // Its copy comes back now; when that fails the next sync brings it.
        try { bounded { exchange(connection, store, computerId) } }
        catch (e: CancellationException) { throw e }
        catch (_: Exception) { }
        outcome
    }

    private suspend fun <T> project(key: ProjectKey, name: String, block: suspend (TaskStore) -> T): T =
        locks.getOrPut(key) { Mutex() }.withLock {
            val store = withContext(Dispatchers.IO) { replicas.store(key, name) }
            try { block(store) } finally { store.close() }
        }

    /** Besides its request budget, an exchange ends after its time. */
    private suspend fun <T> bounded(block: suspend () -> T): T = withTimeoutOrNull(exchangeTimeoutMs) { block() }
        ?: error("The task exchange took longer than ${exchangeTimeoutMs / 1000} seconds.")

    private suspend fun request(connection: Connection, computerId: String, operation: String, payload: JSONObject,
                                maxPolls: Int = 80): JSONObject {
        val relay = api()
        val initial = submit(relay, connection, computerId, operation, payload, UUID.randomUUID().toString(), SendAttempt())
        return relay.await(connection, initial, maxPolls = maxPolls, pollDelayMs = 400)
    }

    private suspend fun submit(relay: RelayApi, connection: Connection, computerId: String, operation: String,
                               payload: JSONObject, id: String, attempt: SendAttempt): JSONObject =
        relay.submit(connection, Target(computerId, "", "", "", connection.id), operation, payload, id, attempt)

    /** Drops the connection's replicas once its running exchanges end, so none writes them again. */
    suspend fun purge(connectionId: String) {
        val held = locks.filterKeys { it.connectionId == connectionId }.toSortedMap(compareBy { it.key }).values.toList()
        held.forEach { it.lock() }
        try { withContext(Dispatchers.IO) { replicas.purge(connectionId) }; settleAfter.remove(connectionId) }
        finally { held.forEach { it.unlock() } }
    }

    /** One whole exchange with the computer; its live digest after the last answer. */
    private suspend fun exchange(connection: Connection, store: TaskStore, computerId: String, fetch: List<String> = emptyList(),
                                 required: List<String> = emptyList()): TaskExchangeEvidence {
        require(required.size <= SCOPED_TASKS)
        val uploads = TaskSyncPlan.UPLOAD_FEATURE in capabilities()[MachineKey(connection.id, computerId)].orEmpty()
        val exchange = withContext(Dispatchers.IO) {
            if (uploads) store.exchangeUploading(fetch) else if (fetch.isEmpty()) store.exchange() else store.exchangeFetching(fetch)
        }
        val evidence = TaskExchangeEvidence(required, mediaUnavailable)
        try {
            while (true) {
                val payload = withContext(Dispatchers.IO) { exchange.nextRequest() } ?: return evidence
                val receipt = request(connection, computerId, TaskSyncPlan.OPERATION, JSONObject(payload))
                check(receipt.string("state") == "completed") {
                    receipt.string("error").ifBlank { "The computer did not answer the task exchange." }
                }
                val result = receipt.optJSONObject("result") ?: error("The computer's answer has no result.")
                withContext(Dispatchers.IO) { evidence.accept(exchange.accept(result.toString())) }
            }
        } finally { exchange.close() }
    }

    companion object {
        const val RETRY_MS = 60_000L
        const val EXCHANGE_MS = 5 * 60_000L
        const val SCOPED_TASKS = 64
    }
}
