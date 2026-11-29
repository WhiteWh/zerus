package app.zerus.mobile

import app.zerus.mobile.replica.SessionRef
import app.zerus.mobile.replica.TaskPosition
import app.zerus.mobile.replica.TaskStage
import app.zerus.mobile.replica.TaskStore
import app.zerus.mobile.replica.TaskTarget
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.async
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import okhttp3.mockwebserver.SocketPolicy
import org.junit.Assert.assertFalse
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/** The phone's Send now, Cancel, Done pages and fetches through a relay whose computer answers from its replica. */
class TaskActionsTest {
    @get:Rule val folders = TemporaryFolder()
    private val key = ProjectKey("workspace-a", "swarm-1", "project-1")

    private class Computer(val store: TaskStore) : Dispatcher() {
        val envelopes = mutableListOf<JSONObject>()
        /** Receipts for the operations other than the exchange: state, result, error. */
        val receipts = mutableMapOf<String, (JSONObject) -> Triple<String, Any, Any>>()
        /** Whole responses for an operation instead of its receipt: a lost answer, a relay refusal. */
        val raw = mutableMapOf<String, () -> MockResponse>()
        private val reads = mutableListOf<String>()
        @Volatile var readReceipt: ((String) -> MockResponse)? = null
        @Volatile var exchangeFails = false
        @Volatile var exchangeError = "the project's tasks are busy; try again"
        @Volatile var modifyExchange: ((JSONObject) -> Unit)? = null
        override fun dispatch(request: RecordedRequest): MockResponse {
            if (request.method == "GET") {
                val id = checkNotNull(request.requestUrl).pathSegments.last()
                check(request.path == "/v1/requests/$id")
                synchronized(this) { reads += id }
                return checkNotNull(readReceipt)(id)
            }
            val envelope = JSONObject(request.body.readUtf8())
            synchronized(this) { envelopes += envelope }
            val id = envelope.getString("request_id")
            val operation = envelope.getString("operation")
            raw[operation]?.let { return it() }
            val payload = envelope.getJSONObject("payload")
            val (state, result, error) = when {
                operation == "task_exchange" && exchangeFails -> Triple("failed", JSONObject.NULL, exchangeError)
                operation == "task_exchange" -> Triple("completed", JSONObject(store.answerExchange(payload.toString())).also { modifyExchange?.invoke(it) }, JSONObject.NULL)
                else -> receipts.getValue(operation)(payload)
            }
            return MockResponse().setBody(JSONObject().put("request_id", id).put("state", state).put("result", result)
                .put("error", error).toString())
        }
        fun operations() = synchronized(this) { envelopes.map { it.getString("operation") } }
        fun receiptReads() = synchronized(this) { reads.toList() }
    }

    private fun world(block: suspend (Computer, Connection, TaskReplicas, TaskSync) -> Unit) = runBlocking {
        MockWebServer().use { server ->
            val computer = Computer(TaskStore(folders.newFolder().path, key.id, "orchard"))
            server.dispatcher = computer
            server.start()
            val connection = Connection(key.connectionId, "Workspace", server.url("/").toString().trimEnd('/'), "token")
            val replicas = TaskReplicas(folders.newFolder())
            block(computer, connection, replicas, TaskSync({ RelayApi() }, replicas))
        }
    }

    private fun added(store: TaskStore, text: String) = store.add(text, TaskStage.TODO, TaskTarget.AnySession, TaskPosition.End)

    @Test fun aSendFirstBringsThePhonesEdits() = world { computer, connection, replicas, sync ->
        val task = added(computer.store, "Add rate limiting")
        sync.exchangeNow(connection, key, "orchard", "computer-1")
        replicas.store(key, "orchard").use { it.editText(task.uuid, "Add rate limiting per account") }
        var textAtSend = ""
        computer.receipts["task_send"] = { payload ->
            textAtSend = computer.store.get(payload.getString("task")).text
            Triple("completed", JSONObject().put("schema", 1).put("ok", true).put("task", task.uuid).put("stage", "active"), JSONObject.NULL)
        }
        computer.envelopes.clear()
        assertEquals(TaskOutcome.Done, sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api"))
        assertEquals("Add rate limiting per account", textAtSend)
        val operations = computer.operations()
        assertEquals("task_exchange", operations.first())
        assertEquals("task_send", operations.single { it != "task_exchange" })
        assertEquals("task_exchange", operations.last())
        val send = computer.envelopes.single { it.getString("operation") == "task_send" }
        assertEquals("", send.getString("session"))
        assertEquals("computer-1", send.getString("computer_id"))
        val payload = send.getJSONObject("payload")
        assertEquals(listOf("project-1", task.uuid, "codex/api"), listOf(payload.getString("project"), payload.getString("task"), payload.getString("session")))
    }

    @Test fun aFailedExchangeSendsNothing() = world { computer, connection, _, sync ->
        val task = added(computer.store, "Add rate limiting")
        computer.exchangeFails = true
        val outcome = sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api", computerName = "Studio")
        assertTrue(outcome is TaskOutcome.Refused)
        assertTrue((outcome as TaskOutcome.Refused).reason, outcome.reason.contains("busy"))
        assertTrue(outcome.reason, outcome.reason.startsWith("The tasks could not reach Studio"))
        assertTrue(computer.operations().none { it == "task_send" })
    }

    @Test fun anUncertainSendSaysSo() = world { computer, connection, _, sync ->
        val task = added(computer.store, "Add rate limiting")
        val unrecorded = "the prompt was sent, but the task could not record it: disk full"
        computer.receipts["task_send"] = { Triple("uncertain", JSONObject.NULL, unrecorded) }
        assertEquals(TaskOutcome.Uncertain(unrecorded), sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api"))
    }

    @Test fun aLostInvalidOrForeignPostAcknowledgementHoldsTheOriginalSend() {
        val acknowledgements: List<() -> MockResponse> = listOf(
            { MockResponse().setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST) },
            { MockResponse().setBody("invalid JSON") },
            { MockResponse().setBody("""{"request_id":"foreign","state":"queued"}""") },
        )
        for (acknowledgement in acknowledgements) world { computer, connection, _, sync ->
            val task = added(computer.store, "Original task")
            computer.raw["task_send"] = acknowledgement
            computer.readReceipt = { id -> MockResponse().setBody("""{"request_id":"$id","state":"queued"}""") }
            suspend fun send() = sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api")

            val outcome = send()
            assertTrue(outcome.toString(), outcome is TaskOutcome.Uncertain)
            assertTrue(sync.held(task.uuid))
            val original = computer.envelopes.single { it.getString("operation") == "task_send" }.getString("request_id")
            sync.exchangeNow(connection, key, "orchard", "computer-1", listOf(task.uuid))
            val beforeCheck = computer.operations()
            sync.settleSends(connection) { "orchard" }
            assertTrue("A clean task exchange cannot settle a possibly accepted original", sync.held(task.uuid))
            assertTrue(send() is TaskOutcome.Uncertain)
            assertEquals(listOf(original), computer.receiptReads())
            assertEquals(beforeCheck, computer.operations())
        }
    }

    @Test fun aDefinitePostRefusalDoesNotHoldTheTask() {
        for (status in listOf(400, 403, 404)) world { computer, connection, _, sync ->
            val task = added(computer.store, "Add rate limiting")
            computer.raw["task_send"] = { MockResponse().setResponseCode(status).setBody("""{"error":"request not admitted"}""") }
            assertEquals(TaskOutcome.Refused("request not admitted"), sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api"))
            assertFalse(sync.held(task.uuid))
            assertTrue(computer.receiptReads().isEmpty())
            assertEquals(1, computer.operations().count { it == "task_send" })
        }
    }

    @Test fun aReceiptReadFailureHoldsTheOriginalQueuedSend() {
        for ((status, initialState) in listOf(403 to "queued", 404 to "queued", 404 to "claimed")) world { computer, connection, _, sync ->
            val task = added(computer.store, "Original task")
            computer.receipts["task_send"] = { Triple(initialState, JSONObject.NULL, JSONObject.NULL) }
            computer.readReceipt = { MockResponse().setResponseCode(status).setBody("""{"error":"receipt cannot be read"}""") }
            suspend fun send() = sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api")

            val unknown = send()
            assertTrue(unknown.toString(), unknown is TaskOutcome.Uncertain)
            val original = computer.envelopes.single { it.getString("operation") == "task_send" }.getString("request_id")
            assertEquals(listOf(original), computer.receiptReads())

            val beforeCheck = computer.operations()
            sync.settleSends(connection) { "orchard" }
            assertTrue("A clean task exchange cannot settle a queued original", sync.held(task.uuid))
            assertTrue(send() is TaskOutcome.Uncertain)
            assertEquals(listOf(original, original), computer.receiptReads())
            assertEquals(beforeCheck, computer.operations())

            computer.readReceipt = { MockResponse().setBody("""{"request_id":"foreign","state":"completed"}""") }
            sync.settleSends(connection) { "orchard" }
            assertTrue("A terminal receipt for another request cannot settle this one", sync.held(task.uuid))

            computer.readReceipt = { id -> MockResponse().setBody("""{"request_id":"$id","state":"queued"}""") }
            sync.settleSends(connection) { "orchard" }
            assertTrue("A queued receipt cannot settle this send", sync.held(task.uuid))
            assertEquals(beforeCheck, computer.operations())

            val terminalState = if (status == 403) "completed" else "failed"
            computer.readReceipt = { id -> MockResponse().setBody("""{"request_id":"$id","state":"$terminalState"}""") }
            computer.exchangeFails = true
            sync.settleSends(connection) { "orchard" }
            assertTrue("The task still needs a clean exchange", sync.held(task.uuid))
            computer.exchangeFails = false
            computer.readReceipt = { MockResponse().setResponseCode(404) }
            sync.settleSends(connection) { "orchard" }
            assertFalse(sync.held(task.uuid))
            assertEquals(List(5) { original }, computer.receiptReads())
            assertEquals(1, computer.operations().count { it == "task_send" })
        }
    }

    @Test fun anUncertainSendHoldsUntilAnExchangeWithThatComputerEnds() = world { computer, connection, replicas, sync ->
        val task = added(computer.store, "Add rate limiting")
        computer.receipts["task_send"] = {
            // Its copy cannot come back now either.
            computer.exchangeFails = true
            Triple("uncertain", JSONObject.NULL, "delivery uncertain")
        }
        assertEquals(TaskOutcome.Uncertain("delivery uncertain"), sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api"))
        assertTrue(sync.held(task.uuid))
        // A sync that exchanges nothing shows no stage: the heartbeat names the phone's own digest.
        val mine = replicas.store(key, "orchard").use { it.liveDigest() }
        assertTrue(sync.sync(connection, key, "orchard", listOf(TaskPeer("computer-1", mine))).isEmpty())
        assertTrue(sync.held(task.uuid))
        sync.settleSends(connection) { "orchard" }
        assertTrue(sync.held(task.uuid))
        computer.exchangeFails = false
        sync.settleSends(connection) { "orchard" }
        assertFalse(sync.held(task.uuid))
    }

    @Test fun aRefusedSendGivesHgsReason() = world { computer, connection, _, sync ->
        val task = added(computer.store, "Add rate limiting")
        computer.receipts["task_send"] = { Triple("failed", JSONObject.NULL, "codex/api cannot take it now: a question is open") }
        assertEquals(TaskOutcome.Refused("codex/api cannot take it now: a question is open"),
            sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api"))
    }

    @Test fun aCancelCarriesItsReason() = world { computer, connection, _, sync ->
        val task = added(computer.store, "Add rate limiting")
        var reason = ""
        computer.receipts["task_cancel"] = { payload ->
            reason = payload.optString("reason")
            Triple("completed", JSONObject().put("schema", 1).put("ok", true).put("stage", "review"), JSONObject.NULL)
        }
        assertEquals(TaskOutcome.Done, sync.cancel(connection, key, "orchard", "computer-1", task.uuid, "Wrong approach"))
        assertEquals("Wrong approach", reason)
    }

    @Test fun donePagesParseAndContinue() = world { computer, connection, _, sync ->
        val row = { n: Int -> JSONObject().put("uuid", "0b9d6c55-2f5e-4c39-9a51-0d6f3c2a7e1$n").put("id", "T-aaaaa$n")
            .put("text", "Task $n").put("session", JSONObject().put("machine", "m").put("session", "codex/api")).put("accepted_at", 100L - n) }
        computer.receipts["task_done"] = { payload ->
            val first = !payload.has("before")
            val rows = if (first) JSONArray(listOf(row(1), row(2))) else JSONArray(listOf(row(3)))
            val next = if (first) JSONObject().put("at", 98).put("uuid", row(2).getString("uuid")) else JSONObject.NULL
            Triple("completed", JSONObject().put("schema", 1).put("tasks", rows).put("next", next).put("total", 3)
                .put("recent", 1).put("damaged", 0), JSONObject.NULL)
        }
        val first = sync.donePage(connection, key, "computer-1", null)
        assertEquals(listOf("Task 1", "Task 2"), first.rows.map { it.text })
        assertEquals(Triple(3, 1, 0), Triple(first.total, first.recent, first.damaged))
        assertEquals("codex/api", first.rows.first().session?.session)
        val rest = sync.donePage(connection, key, "computer-1", first.next)
        assertEquals(listOf("Task 3"), rest.rows.map { it.text })
        assertEquals(null, rest.next)
        val asked = computer.envelopes.last().getJSONObject("payload")
        assertEquals(98L, asked.getJSONObject("before").getLong("at"))
        assertEquals(50, asked.getInt("limit"))
    }

    @Test fun openingADoneTaskFetchesIt() = world { computer, connection, replicas, sync ->
        // Only hgs accepts a task into Done; the crate and bindings tests fetch a real one.
        val done = added(computer.store, "Document the limits")
        sync.exchangeNow(connection, key, "orchard", "computer-1", fetch = listOf(done.uuid))
        // The phone held nothing: its first request asks for that task by name.
        val first = computer.envelopes.first { it.getString("operation") == "task_exchange" }
        assertTrue(first.getJSONObject("payload").getJSONObject("inventory").getJSONObject("tasks").has(done.uuid))
        replicas.store(key, "orchard").use { assertEquals("Document the limits", it.get(done.uuid).text) }
    }

    @Test fun aDonePageForOneSessionNamesIt() = world { computer, connection, _, sync ->
        computer.receipts["task_done"] = {
            Triple("completed", JSONObject().put("schema", 1).put("tasks", JSONArray()).put("next", JSONObject.NULL)
                .put("total", 0).put("recent", 0).put("damaged", 0), JSONObject.NULL)
        }
        sync.donePage(connection, key, "computer-1", null, session = SessionRef("node-1", "codex/api"))
        val asked = computer.envelopes.last().getJSONObject("payload").getJSONObject("session")
        assertEquals(listOf("node-1", "codex/api"), listOf(asked.getString("machine"), asked.getString("session")))
    }

    @Test fun editsReachTheComputer() = world { computer, connection, replicas, sync ->
        val task = replicas.store(key, "orchard").use { added(it, "Filed on the phone") }
        sync.exchangeNow(connection, key, "orchard", "computer-1")
        assertEquals("Filed on the phone", computer.store.get(task.uuid).text)
    }

    @Test fun doneRowsRetainOpaqueIdentityAndMissingIdentityRemainsLegacy() = world { computer, connection, _, sync ->
        computer.receipts["task_done"] = {
            val original = JSONObject().put("machine", "node-1").put("session", "codex/old-label").put("session_id", "launch_id:original")
            val legacy = JSONObject().put("machine", "node-1").put("session", "codex/legacy")
            val rows = JSONArray().put(JSONObject().put("uuid", "task-1").put("id", "T-first1").put("text", "Original").put("session", original).put("accepted_at", 2))
                .put(JSONObject().put("uuid", "task-2").put("id", "T-second").put("text", "Legacy").put("session", legacy).put("accepted_at", 1))
            Triple("completed", JSONObject().put("schema", 1).put("tasks", rows).put("next", JSONObject.NULL)
                .put("total", 2).put("recent", 2).put("damaged", 0), JSONObject.NULL)
        }
        val rows = sync.donePage(connection, key, "computer-1", null).rows
        assertEquals("launch_id:original", rows[0].session?.sessionId)
        assertEquals("", rows[1].session?.sessionId)
    }

    @Test fun aMalformedDoneIdentityCannotBecomeANameOnlyLegacyKey() = world { computer, connection, _, sync ->
        computer.receipts["task_done"] = {
            val session = JSONObject().put("machine", "node-1").put("session", "codex/api").put("session_id", 7)
            val rows = JSONArray().put(JSONObject().put("uuid", "task-1").put("id", "T-first1").put("text", "Original").put("session", session).put("accepted_at", 2))
            Triple("completed", JSONObject().put("schema", 1).put("tasks", rows).put("next", JSONObject.NULL)
                .put("total", 1).put("recent", 1).put("damaged", 0), JSONObject.NULL)
        }
        var refused = false
        try { sync.donePage(connection, key, "computer-1", null) }
        catch (_: IllegalArgumentException) { refused = true }
        assertTrue("Malformed identity must stay untrusted", refused)
    }

    private fun refuse(answer: JSONObject, vararg documents: String) {
        answer.put("refused", JSONArray(documents.map { JSONObject().put("uuid", it).put("error", "Forced private document refusal") }))
    }
    @Test fun aRefusedSelectedTaskCannotAuthorizeSend() = world { computer, connection, _, sync ->
        val task = added(computer.store, "Selected requirement")
        computer.modifyExchange = { refuse(it, task.uuid) }
        computer.receipts["task_send"] = { Triple("completed", JSONObject(), JSONObject.NULL) }
        assertTrue(sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api") is TaskOutcome.Refused)
        assertFalse(computer.operations().contains("task_send"))
    }
    @Test fun aRefusedProjectCannotAuthorizeSend() = world { computer, connection, _, sync ->
        val task = added(computer.store, "Selected requirement")
        computer.modifyExchange = { refuse(it, "project") }
        computer.receipts["task_send"] = { Triple("completed", JSONObject(), JSONObject.NULL) }
        assertTrue(sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api") is TaskOutcome.Refused)
        assertFalse(computer.operations().contains("task_send"))
    }
    @Test fun anUnrelatedRefusedDocumentStillAllowsTheSelectedTask() = world { computer, connection, _, sync ->
        val task = added(computer.store, "Selected requirement"); val other = added(computer.store, "Unrelated requirement")
        computer.modifyExchange = { refuse(it, other.uuid) }
        computer.receipts["task_send"] = { Triple("completed", JSONObject(), JSONObject.NULL) }
        assertEquals(TaskOutcome.Done, sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api"))
        assertEquals(1, computer.operations().count { it == "task_send" })
    }
    @Test fun aLaterCleanPageCannotEraseASelectedTaskRefusal() = world { computer, connection, _, sync ->
        val task = added(computer.store, "Selected requirement"); val pages = java.util.concurrent.atomic.AtomicInteger()
        computer.modifyExchange = { if (pages.incrementAndGet() == 1) { refuse(it, task.uuid); it.put("more", true) } }
        computer.receipts["task_send"] = { Triple("completed", JSONObject(), JSONObject.NULL) }
        assertTrue(sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api") is TaskOutcome.Refused)
        assertTrue("The proof must span multiple pages", pages.get() >= 2)
        assertFalse(computer.operations().contains("task_send"))
    }
    @Test fun aSelectedFetchRefusalCannotBeReportedAsFreshTaskState() = world { computer, connection, _, sync ->
        val task = added(computer.store, "Selected requirement")
        computer.modifyExchange = { refuse(it, task.uuid) }
        assertTrue(runCatching { sync.exchangeNow(connection, key, "orchard", "computer-1", fetch = listOf(task.uuid)) }.isFailure)
    }
    @Test fun settlingUnknownHoldsKeepsTheRefusedTaskAndNeverRepeatsSend() = world { computer, connection, _, sync ->
        val first = added(computer.store, "First requirement"); val second = added(computer.store, "Second requirement")
        computer.receipts["task_send"] = { Triple("uncertain", JSONObject.NULL, "Unknown private outcome") }
        for (task in listOf(first, second)) {
            assertTrue(sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api") is TaskOutcome.Uncertain)
        }
        computer.modifyExchange = { refuse(it, first.uuid) }
        sync.settleSends(connection) { "orchard" }
        assertTrue("A refused task cannot release its original hold", sync.held(first.uuid))
        assertFalse("The unrelated valid task can settle", sync.held(second.uuid))
        assertEquals(2, computer.operations().count { it == "task_send" })
    }

    @Test fun anUnknownOriginalSendCannotBeRepeatedByTheCaller() = world { computer, connection, _, sync ->
        val task = added(computer.store, "Original requirement")
        computer.receipts["task_send"] = { Triple("uncertain", JSONObject.NULL, "Unknown private outcome") }
        assertTrue(sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api") is TaskOutcome.Uncertain)
        assertTrue(sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api") is TaskOutcome.Refused)
        assertEquals(1, computer.operations().count { it == "task_send" })
    }

    @Test fun cancellingAfterTheOriginalPostKeepsItsUnknownHold() = world { computer, connection, _, sync -> coroutineScope {
        val task = added(computer.store, "Original requirement")
        val entered = java.util.concurrent.CountDownLatch(1); val release = java.util.concurrent.CountDownLatch(1)
        computer.receipts["task_send"] = {
            entered.countDown()
            check(release.await(10, java.util.concurrent.TimeUnit.SECONDS)) { "The private original-result gate did not settle" }
            Triple("completed", JSONObject(), JSONObject.NULL)
        }
        val original = async { sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api") }
        try {
            assertTrue(withContext(Dispatchers.IO) { entered.await(10, java.util.concurrent.TimeUnit.SECONDS) })
            original.cancel(); release.countDown(); original.cancelAndJoin()
            assertTrue("A posted original stays held after caller cancellation", sync.held(task.uuid))
            assertTrue(sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api") is TaskOutcome.Uncertain)
            assertEquals(1, computer.operations().count { it == "task_send" })
        } finally { release.countDown(); original.cancelAndJoin() }
    } }

    @Test fun boundedUnknownSettlementAdvancesPastRefusalsWhileNewHoldsArrive() = world { computer, connection, _, sync ->
        val tasks = (1..65).map { added(computer.store, "Requirement $it") }
        computer.receipts["task_send"] = { Triple("uncertain", JSONObject.NULL, "Unknown private outcome") }
        for (task in tasks) assertTrue(sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api") is TaskOutcome.Uncertain)
        val ordered = tasks.map { it.uuid }.sorted(); val refused = ordered.take(64); val last = ordered.last()
        computer.modifyExchange = { refuse(it, *refused.toTypedArray()) }
        sync.settleSends(connection) { "orchard" }
        assertTrue("One bounded page must retain the later original", sync.held(last))
        val arrival = added(computer.store, "New requirement")
        assertTrue(sync.send(connection, key, "orchard", "computer-1", arrival.uuid, "codex/api") is TaskOutcome.Uncertain)
        sync.settleSends(connection) { "orchard" }
        assertFalse("The cursor must advance beyond the refused page", sync.held(last))
        sync.settleSends(connection) { "orchard" }
        assertFalse("An arriving original is visited without dropping older refusals", sync.held(arrival.uuid))
        assertTrue(refused.all(sync::held)); assertEquals(66, computer.operations().count { it == "task_send" })
    }

    @Test fun locallyRefusedTaskOrProjectUpdatesCannotAuthorizeSend() {
        for (project in listOf(false, true)) world { computer, connection, _, sync ->
            val task = added(computer.store, "Selected requirement")
            val injected = java.util.concurrent.atomic.AtomicBoolean()
            computer.modifyExchange = { answer -> if (injected.compareAndSet(false, true)) answer.getJSONArray("updates").put(JSONObject()
                .put("task", if (project) JSONObject.NULL else task.uuid)
                .put("bytes", java.util.Base64.getEncoder().encodeToString("invalid-private-task-snapshot".toByteArray()))) }
            computer.receipts["task_send"] = { Triple("completed", JSONObject(), JSONObject.NULL) }
            assertTrue(sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api") is TaskOutcome.Refused)
            assertFalse(computer.operations().contains("task_send"))
        }
    }
    @Test fun aForeignConnectionCannotUseTheOriginalProjectForAnAction() = world { computer, connection, _, sync ->
        val task = added(computer.store, "Selected requirement")
        val foreign = key.copy(connectionId = "workspace-b")
        assertTrue(sync.send(connection, foreign, "orchard", "computer-1", task.uuid, "codex/api") is TaskOutcome.Refused)
        assertTrue(computer.operations().isEmpty())
    }


    @Test fun aBusyProofBeforeTheActionNeverPostsInput() = world { computer, connection, _, sync ->
        val task = added(computer.store, "Original task")
        val busy = "The task history proof is busy; the saved copy is kept. Please try again."
        computer.exchangeError = busy; computer.exchangeFails = true
        val outcome = sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api")
        assertTrue(outcome.toString(), outcome is TaskOutcome.Refused)
        assertTrue((outcome as TaskOutcome.Refused).reason.contains(busy))
        assertFalse(sync.held(task.uuid))
        assertEquals(0, computer.operations().count { it == "task_send" })
        computer.exchangeFails = false
        sync.exchangeNow(connection, key, "orchard", "computer-1", listOf(task.uuid))
        assertEquals(0, computer.operations().count { it == "task_send" })
    }

    @Test fun busyReadsCannotReleaseOrRepostTheOriginalUnknownSend() = world { computer, connection, _, sync ->
        val task = added(computer.store, "Original task")
        val busy = "The task history proof is busy; the saved copy is kept. Please try again."
        computer.receipts["task_send"] = {
            computer.exchangeError = busy; computer.exchangeFails = true
            Triple("uncertain", JSONObject.NULL, "Original delivery unknown")
        }
        assertTrue(sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api") is TaskOutcome.Uncertain)
        val original = computer.envelopes.single { it.getString("operation") == "task_send" }.getString("request_id")
        repeat(2) { sync.settleSends(connection) { "orchard" } }
        assertTrue(sync.held(task.uuid))
        assertTrue(sync.send(connection, key, "orchard", "computer-1", task.uuid, "codex/api") is TaskOutcome.Refused)
        computer.receipts["task_done"] = { Triple("failed", JSONObject.NULL, busy) }
        val done = runCatching { sync.donePage(connection, key, "computer-1", null) }
        assertTrue(done.exceptionOrNull()?.message.orEmpty().contains(busy))
        val fetch = runCatching { sync.exchangeNow(connection, key, "orchard", "computer-1", listOf(task.uuid)) }
        assertTrue(fetch.exceptionOrNull()?.message.orEmpty().contains(busy))
        assertTrue(sync.held(task.uuid))
        computer.exchangeFails = false
        sync.settleSends(connection) { "orchard" }
        assertFalse(sync.held(task.uuid))
        assertEquals(listOf(original), computer.envelopes.filter { it.getString("operation") == "task_send" }.map { it.getString("request_id") })
    }

}
