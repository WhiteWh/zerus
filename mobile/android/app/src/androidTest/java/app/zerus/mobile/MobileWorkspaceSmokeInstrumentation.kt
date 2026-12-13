package app.zerus.mobile

import android.app.Activity
import android.app.Instrumentation
import android.content.Intent
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.view.accessibility.AccessibilityNodeInfo
import okhttp3.OkHttpClient
import okhttp3.Protocol
import okhttp3.Response
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.ResponseBody.Companion.toResponseBody
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference

/** Intercept every request before DNS. Only eligible on a fresh isolated debug emulator. */
class MobileWorkspaceSmokeInstrumentation : Instrumentation() {
    override fun onCreate(arguments: Bundle?) { super.onCreate(arguments); start() }
    override fun onStart() {
        val result = Bundle()
        try {
            check(BuildConfig.DEBUG && Build.HARDWARE in setOf("ranchu", "goldfish"))
            val store = PrivateStore(targetContext)
            check(store.connections().isEmpty() && store.messageState() == MessageState() && store.readState() == ConversationReadState())
            smoke()
            result.putString("stream", "Mobile workspace passed. One synthetic star write, delayed reports, desktop removal, project and selection retained across rotation. No delivery.\n")
            finish(Activity.RESULT_OK, result)
        } catch (e: Throwable) {
            result.putString("stream", e.stackTraceToString())
            finish(Activity.RESULT_CANCELED, result)
        }
    }

    private fun <T> main(block: () -> T): T {
        val result = AtomicReference<Result<T>>()
        runOnMainSync { result.set(runCatching(block)) }
        return result.get().getOrThrow()
    }

    private fun await(label: String, condition: () -> Boolean) {
        val deadline = SystemClock.elapsedRealtime() + 15_000
        while (!condition()) {
            check(SystemClock.elapsedRealtime() < deadline) { "Timed out waiting for $label" }
            SystemClock.sleep(60)
        }
    }

    private fun find(label: String, root: AccessibilityNodeInfo? = uiAutomation.rootInActiveWindow): AccessibilityNodeInfo? {
        root ?: return null
        if (root.isVisibleToUser && (root.text?.toString() == label || root.contentDescription?.toString() == label)) return root
        for (i in 0 until root.childCount) find(label, root.getChild(i))?.let { return it }
        return null
    }

    private fun tap(label: String) {
        await(label) { find(label) != null }
        val node = generateSequence(find(label)) { it.parent }.first { it.isClickable }
        check(node.performAction(AccessibilityNodeInfo.ACTION_CLICK))
    }

    private fun smoke() {
        val posts = AtomicInteger()
        val unexpected = AtomicInteger()
        val revision = AtomicInteger(0)
        val id = "315e7223-1d2b-4cbd-8152-908d9bf272ad"
        val name = "codex/example/star"
        val row = JSONObject().put("session_id",id).put("name",name).put("run_id","run").put("conversation_id","chat")
            .put("agent","codex").put("state","running").put("tracked",true).put("process_state","running")
            .put("activity","idle").put("phase","idle").put("tag","Fixture star").put("title","Fixture star")
        val project = JSONObject().put("id","project").put("name","Fixture project").put("sessions",JSONArray().put(name))
        val catalog = JSONObject().put("schema",1).put("swarm_id","example").put("available",true).put("projects",JSONArray().put(project))
        val capabilities = JSONObject().put("protocol_version",1).put("operations",JSONArray().put("session_favorite").put("inspect"))
        val client = OkHttpClient.Builder().addInterceptor { chain ->
            val request = chain.request()
            check(request.url.host == "relay.example.test")
            val body = when (request.url.encodedPath) {
                "/v1/capabilities" -> capabilities
                "/v1/computers" -> {
                    val snapshot = JSONObject().put("mobile_projects",catalog).put("mobile_capabilities",capabilities)
                        .put("sessions",JSONArray().put(JSONObject(row.toString()).put("favorite",false).put("favorite_revision",revision.get())))
                    val host = JSONObject().put("id","desk").put("name","Fixture desk").put("online",true).put("snapshot",snapshot)
                    JSONObject().put("computers",JSONArray().put(host))
                }
                "/v1/requests" -> {
                    val input = JSONObject(okio.Buffer().also { request.body!!.writeTo(it) }.readUtf8())
                    val output = when (input.string("operation")) {
                        "session_favorite" -> {
                            check(posts.incrementAndGet() == 1 && input.string("computer_id") == "desk" && input.string("session") == name)
                            val payload = input.getJSONObject("payload")
                            check(payload.length() == 5 && payload.string("run_id") == "run" && payload.string("conversation_id") == "chat")
                            check(payload.string("session_id") == id && payload.getBoolean("favorite") && payload.getLong("expected_revision") == 0L)
                            payload.remove("expected_revision")
                            payload.put("ok",true).put("applied",true).put("revision",1)
                        }
                        "inspect" -> JSONObject(row.toString()).put("events",JSONArray().put(JSONObject().put("type","AgentMessage")
                            .put("seq",1).put("detail","Activity after rotation")))
                        else -> { unexpected.incrementAndGet(); error("Unexpected operation") }
                    }
                    JSONObject().put("request_id",input.string("request_id")).put("state","completed").put("result",output)
                }
                else -> { unexpected.incrementAndGet(); error("Unexpected endpoint") }
            }
            Response.Builder().request(request).protocol(Protocol.HTTP_1_1).code(200).message("OK")
                .body(body.toString().toResponseBody("application/json".toMediaType())).build()
        }.build()
        val monitor = addMonitor(MainActivity::class.java.name,null,false)
        val activity = startActivitySync(Intent(targetContext,MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) as MainActivity
        val model = main { activity.javaClass.getDeclaredMethod("getModel").apply { isAccessible = true }.invoke(activity) as ZerusViewModel }
        try {
            await("storage") { main { model.storageReady } }
            main {
                model.javaClass.getDeclaredField("api").apply { isAccessible = true }.set(model,RelayApi(client))
                model.javaClass.declaredMethods.single { it.name == "setConnections" }.apply { isAccessible = true }
                    .invoke(model,listOf(Connection("fixture","Workspace","https://relay.example.test","example")))
                model.refresh()
            }
            await("catalog and project membership") { main {
                !model.catalogBusy && model.projects.singleOrNull()?.key?.id == "project" && model.sessions.singleOrNull()?.projectKey?.id == "project"
            } }
            tap("Add to favorites")
            await("confirmed star over old report") { main {
                model.selected == null && !model.catalogBusy && model.sessions.single().raw.optBoolean("favorite")
            } }
            tap("Favorites, 1 sessions")
            await("favorite filter") { main { model.favoritesOnly } }
            tap("Fixture star")
            await("inspected conversation") { main { model.activityVerified } && find("Activity after rotation") != null }
            main { activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE }
            await("landscape activity") {
                targetContext.resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE &&
                    find("Activity after rotation") != null
            }
            val configuration = targetContext.resources.configuration
            val split = catalogPaneWidth(configuration.screenWidthDp, configuration.fontScale) > 0
            if (split) {
                await("landscape list beside the conversation") { find("Remove from favorites") != null }
            } else {
                // In a 640 by 360 dp window the first row and filters must both be
                // reachable before any scrolling. Search opens on demand.
                tap("Back")
                await("first landscape card") { find("Remove from favorites") != null && find("Filter projects") != null }
                check(find("Search sessions and IDs") == null)
                tap("Search sessions")
                await("expanded search") { find("Search sessions and IDs") != null }
                tap("Search sessions")
                await("collapsed search") { find("Search sessions and IDs") == null }
                tap("Fixture star")
                await("reopened landscape activity") { main { model.activityVerified } && find("Activity after rotation") != null }
            }
            revision.set(2)
            main { model.refresh(explicit = true) }
            await("desktop removal") { main {
                !model.catalogBusy && !model.sessions.single().raw.optBoolean("favorite") && model.selected?.target?.sessionId == id
            } && (!split || find("Favorites, 0 sessions") != null) }
            main { (monitor.lastActivity ?: activity).requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_PORTRAIT }
            await("portrait activity") {
                targetContext.resources.configuration.orientation == Configuration.ORIENTATION_PORTRAIT &&
                    find("Activity after rotation") != null && find("Filter projects") == null
            }
            check(unexpected.get() == 0 && posts.get() == 1 && main { model.outgoing.isEmpty() })
        } finally {
            main { (monitor.lastActivity ?: activity).finish() }
            removeMonitor(monitor)
        }
    }
}
