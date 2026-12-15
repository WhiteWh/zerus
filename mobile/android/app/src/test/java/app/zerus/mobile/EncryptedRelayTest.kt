package app.zerus.mobile

import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.async
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.Dispatchers
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import okhttp3.mockwebserver.SocketPolicy
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import kotlinx.coroutines.TimeoutCancellationException
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

internal class MemoryWorkspaceJournal:WorkspaceJournal {
    private val states=mutableMapOf<String,WorkspaceState>()
    private val heads=mutableMapOf<Pair<String,Long>,String>()
    private val outgoing=mutableMapOf<Pair<String,String>,Pair<String,WorkspaceEnvelope>>()
    private val settled=mutableSetOf<Pair<String,String>>()
    override fun create(connection:Connection,state:WorkspaceState) { check(states.putIfAbsent(connection.id,state)==null);state.membership?.let { heads[connection.id to it.revision]=it.head;heads[connection.id to state.pinnedRevision]=state.pinnedHead } }
    override fun load(connection:Connection)=checkNotNull(states[connection.id])
    override fun update(connection:Connection,expected:WorkspaceState,next:WorkspaceState,changes:List<WorkspaceMembershipChange>) {
        check(load(connection).json().toString()==expected.json().toString());states[connection.id]=next
        if(expected.membership==null && next.membership!=null) heads[connection.id to next.pinnedRevision]=next.pinnedHead
        changes.forEach { heads[connection.id to it.revision]=it.head() }
    }
    override fun head(connection:Connection,revision:Long)=heads[connection.id to revision]
    override fun reserve(connection:Connection,id:String,plainHash:String,envelope:WorkspaceEnvelope):WorkspaceEnvelope {
        val key=connection.id to id;check(key !in settled)
        outgoing[key]?.let { check(it.first==plainHash);return it.second }
        outgoing[key]=plainHash to envelope;return envelope
    }
    override fun recordedRequest(connection:Connection,id:String)=outgoing[connection.id to id]?.second?.header
    fun reserved(connection:Connection,id:String)=outgoing.containsKey(connection.id to id)
    override fun release(connection:Connection,id:String) { check(connection.id to id !in settled);outgoing.remove(connection.id to id) }
    override fun settle(connection:Connection,id:String) { settled+=connection.id to id }
    override fun forget(connection:Connection) { states.remove(connection.id) }
}

class EncryptedRelayTest {
    private val f=JSONObject(javaClass.classLoader!!.getResource("encrypted-workspace-v1.json")!!.readText())
    private val gateway=WorkspaceIdentity.parse(f.getJSONObject("gateway_identity"))
    private val phone=WorkspaceIdentity.parse(f.getJSONObject("phone_identity"))
    private val roster=WorkspaceMembership.parse(f.getJSONObject("final_state"))
    private fun state(pending:Boolean=false)=WorkspaceState(phone,WorkspaceCandidate.parse(f.getJSONObject("candidate")),gateway.device,0,
        f.getJSONObject("bootstrap_snapshot").getJSONObject("state").getString("head"),if(pending) null else roster,
        mapOf("machine-fixture" to WorkspaceRoute("machine-fixture",gateway.device.deviceId,"route-fixture","machine-fixture")),
        if(pending) null else WorkspaceApproval.parse(f.getJSONObject("approval")))
    private fun history()=JSONObject().put("changes",JSONArray()).put("membership_revision",roster.revision).put("membership_head",roster.head).put("next_after",JSONObject.NULL)

    private fun reserveRead(store: MemoryWorkspaceJournal, connection: Connection, id: String): JSONObject {
        val header = WorkspaceHeader(roster.workspaceId, phone.device.deviceId, gateway.device.deviceId,
            phone.device.keyGeneration, gateway.device.keyGeneration, gateway.device.deviceId, "route-fixture",
            id, "request", "read", System.currentTimeMillis() / 1000 + 300, roster.revision, roster.head)
        store.reserve(connection, id, "fixture", WorkspaceEnvelope.seal(phone, gateway.device, header, "{}".toByteArray()))
        val result = JSONObject().put("request_id", id).put("state", "completed").put("result", JSONObject().put("ok", true))
        val reply = WorkspaceEnvelope.seal(gateway, phone.device, header.copy(senderDeviceId = gateway.device.deviceId,
            recipientDeviceId = phone.device.deviceId, kind = "result"), result.toString().toByteArray())
        return JSONObject().put("request_id", id).put("state", "completed").put("envelope", reply.json())
    }

    @Test fun stalledReadDoesNotBlockAnotherReceiptAndCannotRollBackConcurrentMembership() = runBlocking {
        for (mode in listOf("unchanged", "advance", "revoke")) MockWebServer().use { server ->
            val entered = CountDownLatch(1)
            val release = CountDownLatch(1)
            val checks = AtomicInteger()
            val opened = AtomicInteger()
            val settled = AtomicInteger()
            val store = MemoryWorkspaceJournal()
            val journal = object : WorkspaceJournal by store {
                override fun open(connection: Connection, envelope: WorkspaceEnvelope, expected: WorkspaceHeader): ByteArray {
                    opened.incrementAndGet()
                    return store.open(connection, envelope, expected)
                }
                override fun settle(connection: Connection, id: String) {
                    settled.incrementAndGet()
                    store.settle(connection, id)
                }
            }
            server.start()
            val connection = encryptedConnection(server, "held-read-$mode")
            store.create(connection, state())
            val replies = listOf("older", "visible").associateWith { reserveRead(store, connection, it) }
            val unsigned = WorkspaceMembershipChange(roster.workspaceId, roster.revision + 1, roster.head,
                gateway.device.deviceId, gateway.device.keyGeneration, if (mode == "advance") "add" else "revoke",
                if (mode == "advance") WorkspaceIdentity.generate(java.util.UUID.randomUUID().toString()).device else null,
                if (mode == "advance") null else phone.device.deviceId, "")
            val change = unsigned.copy(signature = WorkspaceProtocol.encode(WorkspaceCrypto.sign(gateway.keys, unsigned.frame())))
            server.dispatcher = object : Dispatcher() {
                override fun dispatch(r: RecordedRequest): MockResponse {
                    check(r.method == "GET")
                    val path = r.path!!
                    if (path.startsWith("/v2/requests/"))
                        return MockResponse().setBody(replies.getValue(path.substringAfterLast('/')).toString())
                    val after = r.requestUrl!!.queryParameter("after")!!.toLong()
                    val page = history()
                    if (checks.incrementAndGet() == 1) {
                        entered.countDown()
                        check(release.await(5, TimeUnit.SECONDS))
                    } else if (mode != "unchanged") {
                        if (after == roster.revision) page.put("changes", JSONArray().put(change.json()))
                        page.put("membership_revision", change.revision).put("membership_head", change.head())
                    }
                    return MockResponse().setBody(page.toString())
                }
            }
            val api = RelayApi(workspace = journal)
            val older = async { runCatching { api.receipt(connection, "older") } }
            try {
                assertTrue(withContext(Dispatchers.IO) { entered.await(3, TimeUnit.SECONDS) })
                val start = System.nanoTime()
                val visible = async { runCatching { api.receipt(connection, "visible") } }
                val result = withTimeoutOrNull(1_500) { visible.await() }
                println("New receipt during held membership ($mode) " + (System.nanoTime() - start) / 1_000_000 + " ms")
                assertNotNull("A stalled read held the membership lock", result)
                if (mode == "revoke") assertTrue(result!!.isFailure)
                else assertEquals("completed", result!!.getOrThrow().string("state"))
            } finally { release.countDown() }
            val result = older.await()
            if (mode == "revoke") assertTrue(result.isFailure)
            else assertEquals("completed", result.getOrThrow().string("state"))
            assertEquals(if (mode == "revoke") 0 else 2, opened.get())
            assertEquals(opened.get(), settled.get())
            assertEquals(if (mode == "unchanged") roster.head else change.head(), store.load(connection).membership!!.head)
            assertEquals(if (mode == "advance") 3 else 2, checks.get())
        }
    }

    private fun catalogContent(computer:String,name:String="Cached computer",folder:String="/workspace/cached"):JSONObject {
        val session=JSONObject().put("name","codex/fixture/$computer")
            .put("run_id","run-$computer").put("conversation_id","conversation-$computer").put("state","running").put("activity","idle")
            .put("mobile_project_id","shared").put("cwd",folder)
        val account=JSONObject().put("id","fixture").put("provider","codex")
            .put("usage",JSONObject().put("status","ok").put("identity",JSONObject().put("name",name)))
        val project=JSONObject().put("id","shared").put("name",name)
            .put("folders",JSONArray().put(JSONObject().put("id","folder-$computer").put("path",folder)))
        val snapshot=JSONObject().put("sessions",JSONArray().put(session))
            .put("mobile_capabilities",JSONObject().put("protocol_version",1).put("operations",JSONArray(listOf("history"))).put("features",JSONArray(listOf("accounts_snapshot"))))
            .put("mobile_accounts",JSONObject().put("schema",1).put("available",true).put("checked_at",1000).put("accounts",JSONArray().put(account)))
            .put("mobile_projects",JSONObject().put("schema",1).put("available",true).put("swarm_id","swarm").put("projects",JSONArray().put(project)))
        return JSONObject().put("id",computer).put("machine_id",computer).put("name",name).put("online",true).put("via",JSONObject.NULL).put("snapshot",snapshot)
    }

    private fun snapshotRow(computer:String,expires:Long,name:String="Fresh computer",privateId:String=computer,clearOverride:String?=null,route:String="route-$computer"):JSONObject {
        val clear=catalogContent(privateId,name).put("encrypted_transport",JSONObject().put("gateway_id",gateway.device.deviceId).put("route_id",route).put("machine_id",privateId))
        val header=WorkspaceHeader(roster.workspaceId,gateway.device.deviceId,phone.device.deviceId,1,1,gateway.device.deviceId,route,
            "snapshot-$computer","snapshot","read",expires,roster.revision,roster.head)
        return JSONObject().put("computer_id",computer).put("gateway_id",gateway.device.deviceId).put("route_id",route).put("online",true)
            .put("envelope",WorkspaceEnvelope.seal(gateway,phone.device,header,(clearOverride ?: clear.toString()).toByteArray()).json())
    }

    private fun serveCatalog(server:MockWebServer,pages:List<List<JSONObject>>,onPage:(Int)->Unit={},onPost:(WorkspaceEnvelope)->Unit={}) {
        server.dispatcher=object:Dispatcher() {
            override fun dispatch(r:RecordedRequest):MockResponse {
                if(r.path!!.startsWith("/v2/membership")) return MockResponse().setBody(history().toString())
                if(r.path!!.startsWith("/v2/computers")) {
                    val index=r.requestUrl!!.queryParameter("after")?.removePrefix("page-")?.toInt() ?: 0
                    onPage(index)
                    return MockResponse().setBody(JSONObject().put("computers",JSONArray(pages[index])).put("next_after",if(index+1<pages.size) "page-${index+1}" else JSONObject.NULL).toString())
                }
                if(r.method=="POST" && r.path=="/v2/requests") {
                    val envelope=WorkspaceEnvelope.parse(JSONObject(r.body.readUtf8()).getJSONObject("envelope"));onPost(envelope)
                    return MockResponse().setBody(JSONObject().put("request_id",envelope.header.requestId).put("state","queued").put("envelope",JSONObject.NULL).toString())
                }
                return MockResponse().setResponseCode(404).setBody("{}")
            }
        }
        server.start()
    }

    @Test fun expiredComputerKeepsFreshComputerUsableAcrossRowsPagesAndRepeatedRefresh()=runBlocking {
        val old="22222222-2222-4222-8222-222222222222";val fresh="33333333-3333-4333-8333-333333333333"
        val now=2_000_000_000L
        val expired=snapshotRow(old,now-60,"Expired private content")
        val current=snapshotRow(fresh,now+300)
        for(pages in listOf(listOf(listOf(expired,current)),listOf(listOf(current,expired)),listOf(listOf(expired),listOf(current)),listOf(listOf(current),listOf(expired)))) {
            MockWebServer().use { server ->
                val posted=java.util.Collections.synchronizedList(mutableListOf<String>())
                serveCatalog(server,pages) { posted+=it.header.routeId }
                val connection=Connection("mixed-catalog","Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)
                val store=MemoryWorkspaceJournal();store.create(connection,state().withRoutes(mapOf(old to WorkspaceRoute(old,gateway.device.deviceId,"route-$old",old))))
                val api=RelayApi(workspace=store,catalogNowSeconds={ now })
                repeat(2) {
                    val outcome=runCatching { api.computers(connection) }
                    assertTrue("Expired A must not block fresh B",outcome.isSuccess)
                    val result=outcome.getOrThrow()
                    assertEquals(listOf(fresh),result.getJSONArray("computers").objects().map { row -> row.string("id") })
                    assertEquals(old,result.getJSONArray("unavailable_computers").getString(0))
                    assertFalse(result.toString().contains("Expired private content"))
                    assertEquals(setOf(fresh),store.load(connection).routes.keys)
                }
                assertTrue(runCatching { api.post(connection,old,operation="inspect",payload=JSONObject(),id="expired-action",attempt=SendAttempt()) }.isFailure)
                api.post(connection,fresh,operation="inspect",payload=JSONObject(),id="fresh-action",attempt=SendAttempt())
                assertEquals(listOf("route-$fresh"),posted.toList())
            }
        }
    }

    @Test fun catalogAdmissionRechecksExpiryAfterHeldPageAcrossRowAndPageOrders()=runBlocking {
        val now=2_000_000_000L;val expiring=snapshotRow("old",now+1,"Expiring private content")
        val fresh=snapshotRow("fresh",now+300)
        for(pages in listOf(listOf(listOf(expiring,fresh),emptyList()),listOf(listOf(fresh,expiring),emptyList()),listOf(listOf(expiring),listOf(fresh)),listOf(listOf(fresh),listOf(expiring),emptyList()))) {
            MockWebServer().use { server ->
                val clock=java.util.concurrent.atomic.AtomicLong(now)
                val entered=java.util.concurrent.CountDownLatch(1);val release=java.util.concurrent.CountDownLatch(1)
                serveCatalog(server,pages,onPage={ index -> if(index==pages.lastIndex) {
                    entered.countDown();check(release.await(5,java.util.concurrent.TimeUnit.SECONDS))
                } })
                val connection=Connection("held-page","Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)
                val store=MemoryWorkspaceJournal();store.create(connection,state())
                val api=RelayApi(workspace=store,catalogNowSeconds=clock::get)
                val pending=async(Dispatchers.Default) { runCatching { api.computers(connection) } }
                try {
                    assertTrue(withContext(Dispatchers.IO) { entered.await(5,java.util.concurrent.TimeUnit.SECONDS) })
                    clock.set(now+2);release.countDown()
                    val outcome=pending.await();assertTrue("Fresh B must remain usable",outcome.isSuccess)
                    val result=outcome.getOrThrow()
                    assertEquals(listOf("fresh"),result.getJSONArray("computers").objects().map { it.string("id") })
                    assertEquals(listOf("old"),result.getJSONArray("unavailable_computers").let { (0 until it.length()).map(it::getString) })
                    assertFalse(result.toString().contains("Expiring private content"))
                    assertEquals(setOf("fresh"),store.load(connection).routes.keys)
                    assertTrue(runCatching { api.post(connection,"old",operation="inspect",payload=JSONObject(),id="expired-after-page",attempt=SendAttempt()) }.isFailure)
                } finally { release.countDown();pending.cancelAndJoin() }
            }
        }
    }

    @Test fun finalAdmissionKeepsFreshAlternativeWhenPreferredRouteExpiresDuringHeldPage()=runBlocking {
        val now=2_000_000_000L;val computer="same"
        val preferred=snapshotRow(computer,now+1,"Expiring preferred",route="preferred-route")
        val alternative=snapshotRow(computer,now+300,"Usable alternative",route="alternative-route")
        for(pages in listOf(listOf(listOf(preferred,alternative),emptyList()),listOf(listOf(alternative,preferred),emptyList()),listOf(listOf(preferred),listOf(alternative)),listOf(listOf(alternative),listOf(preferred),emptyList()))) {
            MockWebServer().use { server ->
                val clock=java.util.concurrent.atomic.AtomicLong(now)
                val entered=java.util.concurrent.CountDownLatch(1);val release=java.util.concurrent.CountDownLatch(1)
                val posted=java.util.Collections.synchronizedList(mutableListOf<String>())
                serveCatalog(server,pages,onPage={ index -> if(index==pages.lastIndex) {
                    entered.countDown();check(release.await(5,java.util.concurrent.TimeUnit.SECONDS))
                } },onPost={ posted+=it.header.routeId })
                val connection=Connection("held-alternative","Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)
                val store=MemoryWorkspaceJournal();store.create(connection,state().withRoutes(mapOf(computer to WorkspaceRoute(computer,gateway.device.deviceId,"preferred-route",computer))))
                val api=RelayApi(workspace=store,catalogNowSeconds=clock::get)
                val pending=async(Dispatchers.Default) { runCatching { api.computers(connection) } }
                try {
                    assertTrue(withContext(Dispatchers.IO) { entered.await(5,java.util.concurrent.TimeUnit.SECONDS) })
                    clock.set(now+2);release.countDown()
                    val outcome=pending.await();assertTrue("A fresh same-machine alternative must survive",outcome.isSuccess)
                    val result=outcome.getOrThrow()
                    assertEquals("Usable alternative",result.getJSONArray("computers").getJSONObject(0).string("name"))
                    assertEquals(0,result.getJSONArray("unavailable_computers").length())
                    assertEquals("alternative-route",store.load(connection).routes[computer]?.routeId)
                    api.post(connection,computer,operation="inspect",payload=JSONObject(),id="admitted-alternative",attempt=SendAttempt())
                    assertEquals(listOf("alternative-route"),posted.toList())
                } finally { release.countDown();pending.cancelAndJoin() }
            }
        }
    }

    @Test fun catalogAdmissionClockRunsAfterFinalJournalLoad()=runBlocking {
        val now=2_000_000_000L;val clock=java.util.concurrent.atomic.AtomicLong(now)
        MockWebServer().use { server ->
            serveCatalog(server,listOf(listOf(snapshotRow("old",now+1,"Expiring private content"),snapshotRow("fresh",now+300))))
            val connection=Connection("load-admission","Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)
            val store=MemoryWorkspaceJournal();store.create(connection,state())
            val opened=java.util.concurrent.atomic.AtomicInteger()
            val guarded=object:WorkspaceJournal by store {
                override fun open(connection:Connection,envelope:WorkspaceEnvelope,expected:WorkspaceHeader):ByteArray {
                    val clear=store.open(connection,envelope,expected);opened.incrementAndGet();return clear
                }
                override fun load(connection:Connection):WorkspaceState {
                    val loaded=store.load(connection)
                    if(opened.get()==2) clock.set(now+2)
                    return loaded
                }
            }
            val result=RelayApi(workspace=guarded,catalogNowSeconds=clock::get).computers(connection)
            assertEquals(listOf("fresh"),result.getJSONArray("computers").objects().map { it.string("id") })
            assertEquals(setOf("fresh"),store.load(connection).routes.keys)
        }
    }

    @Test fun freshSameComputerWinsOverExpiredRouteInBothPageOrders()=runBlocking {
        val computer="22222222-2222-4222-8222-222222222222"
        val expired=snapshotRow(computer,System.currentTimeMillis()/1000-60,"Expired private content")
        val fresh=snapshotRow(computer,System.currentTimeMillis()/1000+300,"Current private content")
        for(pages in listOf(listOf(listOf(expired,fresh)),listOf(listOf(fresh,expired)),listOf(listOf(expired),listOf(fresh)),listOf(listOf(fresh),listOf(expired)))) {
            MockWebServer().use { server ->
                serveCatalog(server,pages)
                val connection=Connection("same-computer","Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)
                val store=MemoryWorkspaceJournal();store.create(connection,state());val result=RelayApi(workspace=store).computers(connection)
                assertEquals("Current private content",result.getJSONArray("computers").getJSONObject(0).string("name"))
                assertEquals(0,result.getJSONArray("unavailable_computers").length())
                assertEquals(setOf(computer),store.load(connection).routes.keys)
            }
        }
    }

    @Test fun expiredMalformedOrUnauthenticatedSnapshotStillRefusesWholeCatalog()=runBlocking {
        val computer="22222222-2222-4222-8222-222222222222";val now=System.currentTimeMillis()/1000
        val invalidSignature=snapshotRow(computer,now-60).also { it.getJSONObject("envelope").put("signature",WorkspaceProtocol.encode(ByteArray(64))) }
        val invalidHead=snapshotRow(computer,now-60).also { it.getJSONObject("envelope").getJSONObject("header").put("membership_head",WorkspaceProtocol.encode(ByteArray(32))) }
        for(bad in listOf(invalidSignature,invalidHead,snapshotRow(computer,now-60,privateId="substituted-native"),snapshotRow(computer,now-60,clearOverride="not JSON"))) {
            MockWebServer().use { server ->
                serveCatalog(server,listOf(listOf(snapshotRow("fresh-computer",now+300),bad)))
                val connection=Connection("bad-catalog","Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)
                val store=MemoryWorkspaceJournal();store.create(connection,state());val previous=store.load(connection).routes
                assertTrue(runCatching { RelayApi(workspace=store).computers(connection) }.isFailure)
                assertEquals(previous,store.load(connection).routes)
            }
        }
    }

    @Test fun unavailableCachePreservesOnlyPriorScopedDisplayDataWithoutCapabilities() {
        val connection=Connection("cache","Fixture","https://relay.example","fixture-token",2)
        val previous=SessionCatalogParser.parse(connection,listOf(catalogContent("old","Cached A"),catalogContent("fresh","Cached B"),catalogContent("removed","Removed C")))
        val incoming=SessionCatalogParser.parse(connection,listOf(catalogContent("fresh","Current B","/workspace/current")))
        val response=JSONObject().put("unavailable_computers",JSONArray(listOf("old","fresh","unknown")))
        val first=WorkspaceCatalogCache.preserve(connection,response,incoming,previous.projects.sessions,previous.machines,previous.projects.projects,previous.accounts)
        val repeated=WorkspaceCatalogCache.preserve(connection,response,incoming,first.projects.sessions,first.machines,first.projects.projects,first.accounts)
        for(result in listOf(first,repeated)) {
            assertEquals(setOf("old","fresh"),result.machines.map { it.id }.toSet())
            assertTrue(result.machines.single { it.id=="old" }.let { !it.online && it.lastKnown })
            assertEquals("Current B",result.machines.single { it.id=="fresh" }.name)
            assertTrue(result.projects.sessions.single { it.target.computerId=="old" }.raw.getBoolean("last_known"))
            assertTrue(result.accounts.single { it.key.computerId=="old" }.let { it.stale && !it.online && !it.available && it.accounts.single().identity.name=="Cached A" })
            val project=result.projects.projects.single()
            assertTrue(project.stale);assertEquals(setOf("old","fresh"),project.computers.keys)
            assertEquals("/workspace/current",project.folders.single { it.computerId=="fresh" }.path)
            assertEquals(setOf(MachineKey(connection.id,"fresh")),result.operations.keys)
            assertEquals(setOf(MachineKey(connection.id,"fresh")),result.features.keys)
        }
        val foreign=Connection("foreign","Fixture",connection.url,connection.token,2)
        val foreignPrior=SessionCatalogParser.parse(foreign,listOf(catalogContent("old")))
        assertEquals(incoming.machines,WorkspaceCatalogCache.preserve(connection,response,incoming,foreignPrior.projects.sessions,foreignPrior.machines,foreignPrior.projects.projects,foreignPrior.accounts).machines)
    }

    @Test fun catalogJournalWorkLeavesCallerDispatcherAndMembershipChangePreventsCommit()=runBlocking {
        MockWebServer().use { server ->
            serveCatalog(server,listOf(listOf(snapshotRow("fresh-computer",System.currentTimeMillis()/1000+300))))
            val connection=Connection("worker-catalog","Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)
            val store=MemoryWorkspaceJournal();store.create(connection,state())
            val updates=java.util.concurrent.atomic.AtomicInteger();val revoke=java.util.concurrent.atomic.AtomicBoolean(false)
            fun worker()=assertFalse("Synchronous journal work ran on the caller dispatcher",Thread.currentThread().name.startsWith("synthetic-ui-caller"))
            val guarded=object:WorkspaceJournal by store {
                override fun load(connection:Connection):WorkspaceState { worker();return store.load(connection) }
                override fun head(connection:Connection,revision:Long):String? { worker();return store.head(connection,revision) }
                override fun update(connection:Connection,expected:WorkspaceState,next:WorkspaceState,changes:List<WorkspaceMembershipChange>) { worker();updates.incrementAndGet();store.update(connection,expected,next,changes) }
                override fun open(connection:Connection,envelope:WorkspaceEnvelope,expected:WorkspaceHeader):ByteArray {
                    worker();val clear=store.open(connection,envelope,expected)
                    if(revoke.get()) {
                        val current=store.load(connection);val membership=checkNotNull(current.membership)
                        val unsigned=WorkspaceMembershipChange(membership.workspaceId,membership.revision+1,membership.head,gateway.device.deviceId,1,"revoke",null,phone.device.deviceId,"")
                        val change=unsigned.copy(signature=WorkspaceProtocol.encode(WorkspaceCrypto.sign(gateway.keys,unsigned.frame())))
                        store.update(connection,current,current.withMembership(membership.apply(change)),listOf(change))
                    }
                    return clear
                }
            }
            java.util.concurrent.Executors.newSingleThreadExecutor { Thread(it,"synthetic-ui-caller") }.asCoroutineDispatcher().use { caller ->
                val api=RelayApi(workspace=guarded)
                withContext(caller) { assertEquals(1,api.computers(connection).getJSONArray("computers").length()) }
                assertEquals(1,updates.get());updates.set(0);revoke.set(true)
                val routes=store.load(connection).routes
                assertTrue(withContext(caller) { runCatching { api.computers(connection) }.isFailure })
                assertEquals(0,updates.get());assertEquals(routes,store.load(connection).routes)
            }
        }
    }

    @Test fun cancelledCatalogDoesNotCommitOrPublishDecodedRows()=runBlocking {
        MockWebServer().use { server ->
            serveCatalog(server,listOf(listOf(snapshotRow("fresh-computer",System.currentTimeMillis()/1000+300))))
            val connection=Connection("cancel-catalog","Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)
            val store=MemoryWorkspaceJournal();store.create(connection,state());val routes=store.load(connection).routes
            val entered=java.util.concurrent.CountDownLatch(1);val release=java.util.concurrent.CountDownLatch(1)
            val updates=java.util.concurrent.atomic.AtomicInteger();val published=java.util.concurrent.atomic.AtomicBoolean(false)
            val guarded=object:WorkspaceJournal by store {
                override fun update(connection:Connection,expected:WorkspaceState,next:WorkspaceState,changes:List<WorkspaceMembershipChange>) { updates.incrementAndGet();store.update(connection,expected,next,changes) }
                override fun open(connection:Connection,envelope:WorkspaceEnvelope,expected:WorkspaceHeader):ByteArray {
                    val clear=store.open(connection,envelope,expected);entered.countDown()
                    check(release.await(5,java.util.concurrent.TimeUnit.SECONDS));return clear
                }
            }
            val pending=launch { RelayApi(workspace=guarded).computers(connection);published.set(true) }
            try {
                assertTrue(withContext(Dispatchers.IO) { entered.await(5,java.util.concurrent.TimeUnit.SECONDS) })
                pending.cancel();release.countDown();pending.join()
                assertFalse(published.get());assertEquals(0,updates.get());assertEquals(routes,store.load(connection).routes)
            } finally { release.countDown();pending.cancelAndJoin() }
        }
    }

    @Test fun onlineCatalogRouteWinsForNewRequestsWhilePendingCiphertextKeepsOriginalRoute()=runBlocking {
        MockWebServer().use { server ->
            val computer="22222222-2222-4222-8222-222222222222"
            val pendingId="11111111-1111-4111-8111-111111111111";val newId="33333333-3333-4333-8333-333333333333"
            fun snapshot(route:String):JSONObject {
                val binding=JSONObject().put("gateway_id",gateway.device.deviceId).put("route_id",route).put("machine_id",computer)
                val clear=JSONObject().put("id",computer).put("machine_id",computer).put("name","Private computer").put("via",JSONObject.NULL)
                    .put("snapshot",JSONObject().put("sessions",JSONArray())).put("encrypted_transport",binding)
                val header=WorkspaceHeader(roster.workspaceId,gateway.device.deviceId,phone.device.deviceId,1,1,gateway.device.deviceId,route,
                    "snapshot-$route","snapshot","read",System.currentTimeMillis()/1000+300,roster.revision,roster.head)
                return JSONObject().put("computer_id",computer).put("gateway_id",gateway.device.deviceId).put("route_id",route)
                    .put("envelope",WorkspaceEnvelope.seal(gateway,phone.device,header,clear.toString().toByteArray()).json())
            }
            val preferred=snapshot("preferred-route");val alternative=snapshot("online-route")
            val mode=java.util.concurrent.atomic.AtomicInteger(0)
            val saved=java.util.Collections.synchronizedList(mutableListOf<String>())
            server.dispatcher=object:Dispatcher() {
                override fun dispatch(r:RecordedRequest):MockResponse {
                    if(r.path!!.startsWith("/v2/membership")) return MockResponse().setBody(history().toString())
                    if(r.path!!.startsWith("/v2/computers")) {
                        fun row(value:JSONObject,online:Boolean)=JSONObject(value.toString()).put("online",online)
                        val rows=when(mode.get()) {
                            0 -> listOf(row(alternative,true),row(preferred,false))
                            1 -> listOf(row(alternative,true),row(preferred,true))
                            2 -> listOf(row(preferred,false),row(alternative,false))
                            else -> listOf(row(preferred,false),row(alternative,true))
                        }
                        return MockResponse().setBody(JSONObject().put("computers",JSONArray(rows)).put("next_after",JSONObject.NULL).toString())
                    }
                    check(r.method=="POST" && r.path=="/v2/requests")
                    val wire=r.body.readUtf8();saved+=wire
                    val request=WorkspaceEnvelope.parse(JSONObject(wire).getJSONObject("envelope"))
                    val clear=JSONObject(String(request.open(gateway,phone.device,request.header)))
                    assertEquals(request.header.routeId,clear.getJSONObject("encrypted_transport").string("route_id"))
                    return MockResponse().setBody(JSONObject().put("request_id",request.header.requestId).put("state","queued").put("envelope",JSONObject.NULL).toString())
                }
            }
            server.start();val connection=Connection("route-choice","Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)
            val store=MemoryWorkspaceJournal();store.create(connection,state().withRoutes(mapOf(computer to WorkspaceRoute(computer,gateway.device.deviceId,"preferred-route",computer))))
            val api=RelayApi(workspace=store);val target=Target(computer,"native-session","run","conversation",connection.id);val payload=target.json().put("text","Private message")
            api.submit(connection,target,"send",payload,pendingId,SendAttempt())
            val computers=api.computers(connection).getJSONArray("computers")
            assertEquals(1,computers.length());assertTrue(computers.getJSONObject(0).getBoolean("online"))
            assertEquals("online-route",store.load(connection).routes.getValue(computer).routeId)
            api.submit(connection,target,"send",payload,newId,SendAttempt())
            api.submit(connection,target,"send",payload,pendingId,SendAttempt())
            assertEquals("preferred-route",WorkspaceEnvelope.parse(JSONObject(saved[0]).getJSONObject("envelope")).header.routeId)
            assertEquals("online-route",WorkspaceEnvelope.parse(JSONObject(saved[1]).getJSONObject("envelope")).header.routeId)
            assertEquals(saved[0],saved[2])
            for(choice in 1..3) {
                val current=store.load(connection)
                store.update(connection,current,current.withRoutes(mapOf(computer to WorkspaceRoute(computer,gateway.device.deviceId,"preferred-route",computer))))
                mode.set(choice);api.computers(connection)
                assertEquals(if(choice==3) "online-route" else "preferred-route",store.load(connection).routes.getValue(computer).routeId)
            }
        }
    }

    @Test fun receiptFetchOverlapsFreshMembershipButOnlyVerifiedActiveMembershipCanOpenIt()=runBlocking {
        for(mode in listOf("active","revoked","forked","cancelled")) MockWebServer().use { server ->
            val membershipEntered=java.util.concurrent.CountDownLatch(1)
            val receiptFetched=java.util.concurrent.CountDownLatch(1)
            val release=java.util.concurrent.CountDownLatch(1)
            val now=System.currentTimeMillis()/1000
            val header=WorkspaceHeader(roster.workspaceId,phone.device.deviceId,gateway.device.deviceId,
                phone.device.keyGeneration,gateway.device.keyGeneration,gateway.device.deviceId,"route-fixture",
                "receipt-fixture","request","read",now+300,roster.revision,roster.head)
            val request=WorkspaceEnvelope.seal(phone,gateway.device,header,"{}".toByteArray())
            val replyHeader=header.copy(senderDeviceId=gateway.device.deviceId,recipientDeviceId=phone.device.deviceId,
                senderKeyGeneration=gateway.device.keyGeneration,recipientKeyGeneration=phone.device.keyGeneration,kind="result")
            val reply=WorkspaceEnvelope.seal(gateway,phone.device,replyHeader,
                """{"request_id":"receipt-fixture","state":"completed","result":{"ok":true}}""".toByteArray())
            server.dispatcher=object:Dispatcher() {
                override fun dispatch(r:RecordedRequest):MockResponse {
                    assertEquals("GET",r.method)
                    if(r.path!!.startsWith("/v2/membership")) {
                        membershipEntered.countDown();check(release.await(5,java.util.concurrent.TimeUnit.SECONDS))
                        val page=history()
                        if(mode=="revoked") {
                            val unsigned=WorkspaceMembershipChange(roster.workspaceId,roster.revision+1,roster.head,
                                gateway.device.deviceId,gateway.device.keyGeneration,"revoke",null,phone.device.deviceId,"")
                            val change=unsigned.copy(signature=WorkspaceProtocol.encode(WorkspaceCrypto.sign(gateway.keys,unsigned.frame())))
                            page.put("changes",JSONArray().put(change.json())).put("membership_revision",change.revision).put("membership_head",change.head())
                        }
                        if(mode=="forked") page.put("membership_head",WorkspaceProtocol.encode(ByteArray(32)))
                        return MockResponse().setBody(page.toString())
                    }
                    assertEquals("/v2/requests/receipt-fixture",r.path);receiptFetched.countDown()
                    return MockResponse().setBody(JSONObject().put("request_id","receipt-fixture").put("state","completed").put("envelope",reply.json()).toString())
                }
            }
            server.start();val connection=Connection("receipt-$mode","Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)
            val store=MemoryWorkspaceJournal();store.create(connection,state());store.reserve(connection,"receipt-fixture","fixture-hash",request)
            val opened=java.util.concurrent.atomic.AtomicInteger();val settled=java.util.concurrent.atomic.AtomicInteger()
            val guarded=object:WorkspaceJournal by store {
                override fun open(connection:Connection,envelope:WorkspaceEnvelope,expected:WorkspaceHeader):ByteArray {
                    opened.incrementAndGet();return store.open(connection,envelope,expected)
                }
                override fun settle(connection:Connection,id:String) { settled.incrementAndGet();store.settle(connection,id) }
            }
            val pending=async { runCatching { RelayApi(workspace=guarded).receipt(connection,"receipt-fixture") } }
            try {
                assertTrue(withContext(Dispatchers.IO) { membershipEntered.await(3,java.util.concurrent.TimeUnit.SECONDS) })
                assertTrue("Receipt HTTP must overlap the held fresh membership check",withContext(Dispatchers.IO) { receiptFetched.await(3,java.util.concurrent.TimeUnit.SECONDS) })
                assertEquals(0,opened.get());assertEquals(0,settled.get())
                if(mode=="cancelled") pending.cancelAndJoin()
            } finally { release.countDown() }
            if(mode=="cancelled") {
                assertTrue(pending.isCancelled);assertEquals(0,opened.get());assertEquals(0,settled.get());assertEquals(header,store.request(connection,"receipt-fixture"))
            } else {
                val result=pending.await()
                if(mode=="active") { assertEquals("completed",result.getOrThrow().string("state"));assertEquals(1,opened.get());assertEquals(1,settled.get()) }
                else { assertTrue(result.isFailure);assertEquals(0,opened.get());assertEquals(0,settled.get());assertEquals(header,store.request(connection,"receipt-fixture")) }
            }
            assertEquals(2,server.requestCount)
        }
    }
    @Test fun resultStreamsNeverDelayReceiptRecoveryAndStillRequireFreshActiveMembership()=runBlocking {
        for (silent in listOf(false, true)) for (revoked in listOf(false, true)) MockWebServer().use { server ->
            val id=java.util.UUID.randomUUID().toString();val now=System.currentTimeMillis()/1000
            val header=WorkspaceHeader(roster.workspaceId,phone.device.deviceId,gateway.device.deviceId,
                phone.device.keyGeneration,gateway.device.keyGeneration,gateway.device.deviceId,"route-fixture",
                id,"request","read",now+300,roster.revision,roster.head)
            val request=WorkspaceEnvelope.seal(phone,gateway.device,header,"{}".toByteArray())
            val reply=WorkspaceEnvelope.seal(gateway,phone.device,header.copy(senderDeviceId=gateway.device.deviceId,
                recipientDeviceId=phone.device.deviceId,kind="result"),
                JSONObject().put("request_id",id).put("state","completed").put("result",JSONObject().put("ok",true)).toString().toByteArray())
            val watchRegistered=java.util.concurrent.CountDownLatch(1);val watchRemoved=java.util.concurrent.CountDownLatch(1)
            val receiptEntered=java.util.concurrent.CountDownLatch(1)
            val release=java.util.concurrent.CountDownLatch(1);val posts=java.util.concurrent.atomic.AtomicInteger()
            server.dispatcher=object:Dispatcher() {
                override fun dispatch(r:RecordedRequest):MockResponse {
                    if(r.method!="GET") { posts.incrementAndGet();return MockResponse().setResponseCode(500) }
                    if(r.path=="/v2/capabilities") return MockResponse().setBody("""{"encrypted_transport":{"result_stream":{"version":1,"path":"/v2/stream","max_requests":16}}}""")
                    if(r.path=="/v2/stream") return MockResponse().withWebSocketUpgrade(object:okhttp3.WebSocketListener() {
                        override fun onMessage(socket:okhttp3.WebSocket,text:String) {
                            if(JSONObject(text).getJSONArray("request_ids").length()==0) { watchRemoved.countDown();return }
                            if (!silent) socket.send(JSONObject().put("type","ready").put("request_id",id).put("state","completed").toString())
                            watchRegistered.countDown()
                        }
                    })
                    if(r.path=="/v2/requests/$id") {
                        receiptEntered.countDown()
                        return MockResponse().setBody(JSONObject().put("request_id",id).put("state","completed").put("envelope",reply.json()).toString())
                    }
                    check(r.path!!.startsWith("/v2/membership"));check(release.await(5,java.util.concurrent.TimeUnit.SECONDS))
                    val page=history()
                    if(revoked) {
                        val unsigned=WorkspaceMembershipChange(roster.workspaceId,roster.revision+1,roster.head,
                            gateway.device.deviceId,gateway.device.keyGeneration,"revoke",null,phone.device.deviceId,"")
                        val change=unsigned.copy(signature=WorkspaceProtocol.encode(WorkspaceCrypto.sign(gateway.keys,unsigned.frame())))
                        page.put("changes",JSONArray().put(change.json())).put("membership_revision",change.revision).put("membership_head",change.head())
                    }
                    return MockResponse().setBody(page.toString())
                }
            }
            server.start();val connection=Connection("stream-$silent-$revoked","Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)
            val journal=MemoryWorkspaceJournal();journal.create(connection,state());journal.reserve(connection,id,"fixture-hash",request)
            val opened=java.util.concurrent.atomic.AtomicInteger()
            val guarded=object:WorkspaceJournal by journal {
                override fun open(connection:Connection,envelope:WorkspaceEnvelope,expected:WorkspaceHeader):ByteArray {
                    opened.incrementAndGet();return journal.open(connection,envelope,expected)
                }
            }
            val client=okhttp3.OkHttpClient();val api=RelayApi(client,guarded)
            api.capabilities(connection)
            val outcome=async { runCatching { api.await(connection,JSONObject().put("request_id",id).put("state","queued"),3,1000,firstPollDelayMs=100) } }
            try {
                assertTrue(withContext(Dispatchers.IO) { watchRegistered.await(3,java.util.concurrent.TimeUnit.SECONDS) })
                assertTrue("A connected ${if (silent) "silent" else "ready"} stream must not delay receipt recovery",
                    withContext(Dispatchers.IO) { receiptEntered.await(700,java.util.concurrent.TimeUnit.MILLISECONDS) })
                assertEquals(0,opened.get());release.countDown()
                val result=outcome.await()
                if(revoked) { assertTrue(result.isFailure);assertEquals(0,opened.get()) }
                else { assertEquals("completed",result.getOrThrow().string("state"));assertEquals(1,opened.get()) }
                assertTrue("Settled receipt must remove its readiness watch",
                    withContext(Dispatchers.IO) { watchRemoved.await(700,java.util.concurrent.TimeUnit.MILLISECONDS) })
                assertEquals(0,posts.get());assertEquals(4,server.requestCount)
            } finally { release.countDown();api.closeResultStreams();client.connectionPool.evictAll();client.dispatcher.executorService.shutdown() }
        }
    }
    @Test fun watchPreparationUsesTheFirstPollBudgetAndFailureDoesNotWakeEarly() = runBlocking {
        for (slow in listOf(false, true)) MockWebServer().use { server ->
            server.start()
            val id = "stream-read"
            val connection = encryptedConnection(server, "stream-preparation-$slow")
            val store = MemoryWorkspaceJournal()
            store.create(connection, state())
            val reply = reserveRead(store, connection, id)
            val lookups = AtomicInteger()
            val guarded = object : WorkspaceJournal by store {
                override fun recordedRequest(connection: Connection, id: String): WorkspaceHeader? {
                    if (lookups.incrementAndGet() == 1 && slow) Thread.sleep(800)
                    return store.recordedRequest(connection, id)
                }
                override fun request(connection: Connection, id: String) = checkNotNull(recordedRequest(connection, id))
            }
            val received = java.util.concurrent.atomic.AtomicLong()
            server.dispatcher = object : Dispatcher() {
                override fun dispatch(r: RecordedRequest): MockResponse {
                    check(r.method == "GET")
                    return when (r.requestUrl!!.encodedPath) {
                        "/v2/capabilities" -> MockResponse().setBody("""{"encrypted_transport":{"result_stream":{"version":1,"path":"/v2/stream","max_requests":16}}}""")
                        "/v2/stream" -> if (!slow) MockResponse().setResponseCode(404)
                            else MockResponse().withWebSocketUpgrade(object : okhttp3.WebSocketListener() {})
                        "/v2/membership" -> MockResponse().setBody(history().toString())
                        "/v2/requests/$id" -> {
                            received.set(System.nanoTime())
                            MockResponse().setBody(reply.toString())
                        }
                        else -> error("unexpected request")
                    }
                }
            }
            val api = RelayApi(workspace = guarded)
            try {
                api.capabilities(connection)
                val start = System.nanoTime()
                val result = api.await(connection, JSONObject().put("request_id", id).put("state", "queued"), 1, 800)
                val elapsed = TimeUnit.NANOSECONDS.toMillis(received.get() - start)
                println("Receipt GET after watch setup (slow=$slow) $elapsed ms")
                assertEquals("completed", result.string("state"))
                assertTrue("No ready hint should keep the original 800 ms poll deadline ($elapsed ms)", elapsed in 750..1350)
                assertEquals(2, lookups.get())
            } finally { api.closeResultStreams() }
        }
    }

    @Test fun advertisedStreamStillRequiresProtectedStateBeforeOpeningASocket()=runBlocking {
        MockWebServer().use { server ->
            server.enqueue(MockResponse().setBody("""{"encrypted_transport":{"result_stream":{"version":1,"path":"/v2/stream","max_requests":16}}}"""))
            server.start();val connection=Connection("missing-stream","Fixture",server.url("/").toString().trimEnd('/'),"synthetic",2)
            val api=RelayApi();api.capabilities(connection)
            assertTrue(runCatching { api.await(connection,JSONObject().put("request_id","retained").put("state","queued"),1,50) }.isFailure)
            assertEquals(1,server.requestCount) // public capabilities only
        }
    }
    @Test fun missingReceiptStateOrOriginalRequestRefusesBeforeNetwork()=runBlocking {
        MockWebServer().use { server ->
            server.start();val connection=Connection("missing-receipt","Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)
            assertTrue(runCatching { RelayApi().receipt(connection,"receipt-fixture") }.isFailure)
            val store=MemoryWorkspaceJournal();store.create(connection,state())
            assertTrue(runCatching { RelayApi(workspace=store).receipt(connection,"receipt-fixture") }.isFailure)
            assertEquals(0,server.requestCount)
        }
    }
    @Test fun ciphertextRetryKeepsExactEnvelopeAndReceiptRecoveryNeverPosts()=runBlocking {
        MockWebServer().use { server ->
            val saved=mutableListOf<String>();var outerOnly=true;var wrongRoute=false;var header:WorkspaceHeader?=null
            server.dispatcher=object:Dispatcher() {
                override fun dispatch(r:RecordedRequest):MockResponse {
                    if(r.path!!.startsWith("/v2/membership")) return MockResponse().setBody(history().toString())
                    if(r.method=="POST") {
                        val wire=r.body.readUtf8();saved+=wire
                        assertFalse(wire.contains("private message"));assertFalse(wire.contains("native-session"));assertFalse(wire.contains("expected_run_id"))
                        val envelope=WorkspaceEnvelope.parse(JSONObject(wire).getJSONObject("envelope"));header=envelope.header
                        val clear=JSONObject(String(envelope.open(gateway,phone.device,envelope.header)))
                        assertEquals("private message",clear.getJSONObject("payload").getString("text"))
                        assertEquals("native-session",clear.getString("session"))
                        assertEquals("machine-fixture",clear.getJSONObject("encrypted_transport").getString("machine_id"))
                        return MockResponse().setBody("""{"request_id":"request-one","state":"queued","envelope":null}""")
                    }
                    if(outerOnly) return MockResponse().setBody("""{"request_id":"request-one","state":"completed","envelope":null}""")
                    val request=checkNotNull(header)
                    val resultHeader=request.copy(senderDeviceId=gateway.device.deviceId,recipientDeviceId=phone.device.deviceId,
                        kind="result",routeId=if(wrongRoute) "substituted-route" else request.routeId)
                    val result=WorkspaceEnvelope.seal(gateway,phone.device,resultHeader,"""{"request_id":"request-one","state":"completed","result":{"status":"submitted"},"error":null}""".toByteArray())
                    return MockResponse().setBody(JSONObject().put("request_id","request-one").put("state","completed").put("envelope",result.json()).toString())
                }
            }
            server.start();val connection=Connection("connection-fixture","Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)
            val store=MemoryWorkspaceJournal();store.create(connection,state());val api=RelayApi(workspace=store)
            val target=Target("machine-fixture","native-session","exact-run","exact-conversation",connection.id)
            val payload=target.json().put("text","private message")
            assertEquals("queued",api.submit(connection,target,"send",payload,"request-one",SendAttempt()).string("state"))
            val first=store.load(connection)
            store.update(connection,first,first.withRoutes(mapOf("machine-fixture" to WorkspaceRoute("machine-fixture",gateway.device.deviceId,"changed-catalog-route","machine-fixture"))))
            assertEquals("queued",api.submit(connection,target,"send",payload,"request-one",SendAttempt()).string("state"))
            assertEquals(saved[0],saved[1]);val restarted=RelayApi(workspace=store)
            assertEquals("uncertain",restarted.receipt(connection,"request-one").string("state"));assertEquals(2,saved.size)
            outerOnly=false;wrongRoute=true
            assertTrue(runCatching { restarted.receipt(connection,"request-one") }.isFailure);assertEquals(2,saved.size)
            wrongRoute=false
            assertEquals("completed",restarted.receipt(connection,"request-one").string("state"));assertEquals(2,saved.size)
            assertTrue(runCatching { restarted.submit(connection,target,"send",payload,"request-one",SendAttempt()) }.isFailure);assertEquals(2,saved.size)
        }
    }
    @Test fun missingProtectedStateRefusesBeforeAnyNetworkAndCannotUseV1()=runBlocking {
        MockWebServer().use { server ->
            server.start();val connection=Connection("missing","Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)
            assertTrue(runCatching { RelayApi().submit(connection,Target("machine","private-session","run","conversation",connection.id),"send",JSONObject(),"request-one",SendAttempt()) }.isFailure)
            assertEquals(0,server.requestCount)
        }
    }
    @Test fun candidateAndBearerRemainStableAcrossExplicitEnrollmentResume()=runBlocking {
        MockWebServer().use { server ->
            server.enqueue(MockResponse().setResponseCode(503).setBody("{}"));server.enqueue(MockResponse().setBody("""{"state":"pending"}"""));server.start()
            val connection=Connection("pending","Fixture",server.url("/").toString().trimEnd('/'),"saved-service-bearer",2)
            val journal=MemoryWorkspaceJournal();journal.create(connection,state(true));val api=RelayApi(workspace=journal)
            assertTrue(runCatching { api.enrollPrepared(connection) }.isFailure)
            api.enrollPrepared(connection)
            val first=server.takeRequest();val second=server.takeRequest()
            assertEquals(first.body.readUtf8(),second.body.readUtf8());assertEquals("/v2/enrollments",second.path)
            val state=journal.load(connection)
            assertEquals(phone.device,state.identity.device);assertNull(state.membership)
            assertFalse(state.candidate.json().toString().contains(f.getJSONObject("invitation").getString("secret")))
        }
    }

    private fun serveMembership(server:MockWebServer,onPost:(RecordedRequest)->MockResponse):AtomicInteger {
        val posts=AtomicInteger()
        server.dispatcher=object:Dispatcher() {
            override fun dispatch(r:RecordedRequest):MockResponse {
                if(r.method=="POST" && r.path=="/v2/requests") { posts.incrementAndGet();return onPost(r) }
                if(r.path!!.startsWith("/v2/membership")) return MockResponse().setBody(history().toString())
                return MockResponse().setResponseCode(500)
            }
        }
        return posts
    }
    private fun sendTarget(connection:Connection,computer:String="machine-fixture")=
        Target(computer,"native-session","exact-run","exact-conversation",connection.id)
    private fun sendPayload()=JSONObject().put("text","private message")
    private fun encryptedConnection(server:MockWebServer,id:String)=
        Connection(id,"Fixture",server.url("/").toString().trimEnd('/'),"fixture-token",2)

    @Test fun aMissingRouteNeverPostsAndStaysLocal()=runBlocking {
        MockWebServer().use { server ->
            val posts=serveMembership(server) { MockResponse().setBody("""{"request_id":"request-one","state":"queued","envelope":null}""") }
            server.start();val connection=encryptedConnection(server,"no-route")
            val store=MemoryWorkspaceJournal();store.create(connection,state().withRoutes(emptyMap()))
            val attempt=SendAttempt()
            val failure=runCatching { RelayApi(workspace=store).submit(connection,sendTarget(connection,"unknown-machine"),"send",sendPayload(),"request-one",attempt) }.exceptionOrNull()
            assertNotNull(failure);assertTrue(failure!!.message!!.contains("encrypted route"))
            assertEquals(0,posts.get());assertEquals(TransportStage.Local,attempt.stage)
            assertEquals("failed",SendSettlement.status(attempt.stage,null))
        }
    }

    @Test fun aSealFailureNeverPostsAndStaysLocal()=runBlocking {
        MockWebServer().use { server ->
            val posts=serveMembership(server) { error("a mutation POST is refused by this test") }
            server.start();val connection=encryptedConnection(server,"seal-failure")
            val store=MemoryWorkspaceJournal();store.create(connection,state())
            val attempt=SendAttempt()
            val api=RelayApi(workspace=store,sealEnvelope={ _,_,_,_ -> error("seal unavailable") })
            val failure=runCatching { api.submit(connection,sendTarget(connection),"send",sendPayload(),"request-one",attempt) }.exceptionOrNull()
            assertNotNull(failure);assertTrue(failure!!.message!!.contains("seal unavailable"))
            assertEquals(0,posts.get());assertEquals(TransportStage.Local,attempt.stage)
            assertEquals("failed",SendSettlement.status(attempt.stage,null))
        }
    }

    private class FailingReserve(private val inner:WorkspaceJournal):WorkspaceJournal by inner {
        override fun reserve(connection:Connection,id:String,plainHash:String,envelope:WorkspaceEnvelope):WorkspaceEnvelope=
            error("reserve unavailable")
    }

    @Test fun aReservationFailureNeverPostsAndStaysLocal()=runBlocking {
        MockWebServer().use { server ->
            val posts=serveMembership(server) { error("a mutation POST is refused by this test") }
            server.start();val connection=encryptedConnection(server,"reserve-failure")
            val store=MemoryWorkspaceJournal();store.create(connection,state())
            val attempt=SendAttempt()
            val failure=runCatching { RelayApi(workspace=FailingReserve(store)).submit(connection,sendTarget(connection),"send",sendPayload(),"request-one",attempt) }.exceptionOrNull()
            assertNotNull(failure);assertTrue(failure!!.message!!.contains("reserve unavailable"))
            assertEquals(0,posts.get());assertEquals(TransportStage.Local,attempt.stage)
            assertEquals("failed",SendSettlement.status(attempt.stage,null))
        }
    }

    @Test fun aStartedPostIsEnqueuedEvenWhenItsResponseIsLost()=runBlocking {
        MockWebServer().use { server ->
            val posts=serveMembership(server) { MockResponse().setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST) }
            server.start();val connection=encryptedConnection(server,"lost-response")
            val store=MemoryWorkspaceJournal();store.create(connection,state())
            val attempt=SendAttempt()
            val failure=runCatching { RelayApi(workspace=store).submit(connection,sendTarget(connection),"send",sendPayload(),"request-one",attempt) }.exceptionOrNull()
            assertNotNull(failure);assertEquals(1,posts.get())
            assertEquals(TransportStage.Enqueued,attempt.stage)
            assertEquals("uncertain",SendSettlement.status(attempt.stage,null))
        }
    }

    @Test fun aCancelDuringMembershipNeverPostsAndStaysLocal()=runBlocking {
        MockWebServer().use { server ->
            val posts=AtomicInteger()
            val entered=CountDownLatch(1)
            val release=CountDownLatch(1)
            server.dispatcher=object:Dispatcher() {
                override fun dispatch(r:RecordedRequest):MockResponse {
                    if(r.method=="POST" && r.path=="/v2/requests") { posts.incrementAndGet();return MockResponse().setBody("{}") }
                    if(r.method=="GET" && r.path!!.startsWith("/v2/membership")) {
                        val response=MockResponse().setBody(history().toString())
                        entered.countDown()
                        check(release.await(5,TimeUnit.SECONDS))
                        return response
                    }
                    return MockResponse().setResponseCode(500)
                }
            }
            server.start();val connection=encryptedConnection(server,"cancel-local")
            val store=MemoryWorkspaceJournal();store.create(connection,state());val api=RelayApi(workspace=store)
            val attempt=SendAttempt()
            val job=launch(Dispatchers.IO) { runCatching { api.submit(connection,sendTarget(connection),"send",sendPayload(),"request-one",attempt) } }
            // Cancel during the membership GET and let the server finish
            // immediately afterwards, even when a test assertion fails.
            try {
                assertTrue(entered.await(2,TimeUnit.SECONDS))
                assertTrue(job.isActive)
                job.cancelAndJoin()
            } finally {
                release.countDown()
            }
            assertEquals(0,posts.get());assertEquals(TransportStage.Local,attempt.stage)
            assertEquals("failed",SendSettlement.status(attempt.stage,null))
        }
    }

    @Test fun aCancelAfterTheMutationPostStaysUnknown()=runBlocking {
        MockWebServer().use { server ->
            val posts=AtomicInteger();val queued=CountDownLatch(1)
            server.dispatcher=object:Dispatcher() {
                override fun dispatch(r:RecordedRequest):MockResponse {
                    if(r.method=="POST" && r.path=="/v2/requests") {
                        posts.incrementAndGet();queued.countDown()
                        return MockResponse().setSocketPolicy(SocketPolicy.NO_RESPONSE)
                    }
                    if(r.path!!.startsWith("/v2/membership")) return MockResponse().setBody(history().toString())
                    return MockResponse().setResponseCode(500)
                }
            }
            server.start();val connection=encryptedConnection(server,"cancel-sent")
            val store=MemoryWorkspaceJournal();store.create(connection,state());val api=RelayApi(workspace=store)
            val attempt=SendAttempt()
            val job=launch(Dispatchers.IO) { runCatching { api.submit(connection,sendTarget(connection),"send",sendPayload(),"request-one",attempt) } }
            assertTrue(queued.await(2,TimeUnit.SECONDS))
            job.cancelAndJoin()
            assertEquals(1,posts.get());assertEquals(TransportStage.Enqueued,attempt.stage)
            assertEquals("uncertain",SendSettlement.status(attempt.stage,null))
        }
    }

    @Test fun aStartedSendThroughTheOutboxEntrySettlesUnknown()=runBlocking {
        // zerus-a4mub.21: the ViewModel's send entry (OutgoingSend + the
        // required evidence) settles Unknown when the mutation POST started and
        // its response was lost. submitOutgoing requires the attempt by type, so
        // dropping the evidence does not compile.
        MockWebServer().use { server ->
            val posts=serveMembership(server) { MockResponse().setSocketPolicy(SocketPolicy.DISCONNECT_AFTER_REQUEST) }
            server.start();val connection=encryptedConnection(server,"outbox-entry")
            val store=MemoryWorkspaceJournal();store.create(connection,state())
            val api=RelayApi(workspace=store);val attempt=SendAttempt()
            var status:String?=null;var message:String?=null;var settled:JSONObject?=null
            var releases=0
            OutgoingSend(attempt,
                submit={ evidence -> submitOutgoing(api,connection,sendTarget(connection),sendPayload(),"request-one",evidence) },
                await={ initial -> api.await(connection,initial) },
                settle={ receipt -> settled=receipt },
                failed={ s,m -> status=s;message=m },
                release={ releases+=1;api.releaseReservedOutgoing(connection,"request-one") }).run()
            assertEquals(1,posts.get());assertEquals(TransportStage.Enqueued,attempt.stage)
            assertNull(settled);assertEquals("uncertain",status)
            assertEquals("Delivery is unconfirmed. Check its receipt or dismiss the warning to continue.",message)
            // zerus-a4mub.22: a marked request is the unknown/no-replay evidence,
            // so its sealed reservation must survive the settlement.
            assertEquals(0,releases)
            assertTrue(store.reserved(connection,"request-one"))
        }
    }

    @Test fun aLocalFailureThroughTheOutboxEntrySettlesNotSent()=runBlocking {
        MockWebServer().use { server ->
            val posts=serveMembership(server) { error("a mutation POST is refused by this test") }
            server.start();val connection=encryptedConnection(server,"outbox-local")
            val store=MemoryWorkspaceJournal();store.create(connection,state().withRoutes(emptyMap()))
            val api=RelayApi(workspace=store);val attempt=SendAttempt()
            var status:String?=null;var message:String?=null
            var releases=0
            OutgoingSend(attempt,
                submit={ evidence -> submitOutgoing(api,connection,sendTarget(connection,"unknown-machine"),sendPayload(),"request-one",evidence) },
                await={ initial -> api.await(connection,initial) },
                settle={ error("a local failure cannot settle") },
                failed={ s,m -> status=s;message=m },
                release={ releases+=1;api.releaseReservedOutgoing(connection,"request-one") }).run()
            assertEquals(0,posts.get());assertEquals(TransportStage.Local,attempt.stage)
            assertEquals("failed",status)
            // zerus-a4mub.23: the actionable local route reason is carried.
            assertEquals("Refresh this computer's encrypted route before sending.",message)
            assertEquals(1,releases);assertFalse(store.reserved(connection,"request-one"))
        }
    }

    @Test fun aCancelBetweenTheReservationAndThePostReleasesIt()=runBlocking {
        // zerus-a4mub.22: the sealed request is reserved before the mutation
        // POST. Everything a local failure does in between (a cancellation or a
        // timeout in the call's dispatcher hop) must release that reservation;
        // the next Prepare again then reserves one fresh copy, not another leak.
        MockWebServer().use { server ->
            val posts=serveMembership(server) { MockResponse().setResponseCode(500) }
            server.start();val connection=encryptedConnection(server,"cancel-after-reserve")
            val store=MemoryWorkspaceJournal();store.create(connection,state())
            val reserved=CountDownLatch(1);val go=CountDownLatch(1)
            val blocking=object:WorkspaceJournal by store {
                override fun reserve(connection:Connection,id:String,plainHash:String,envelope:WorkspaceEnvelope):WorkspaceEnvelope {
                    val retained=store.reserve(connection,id,plainHash,envelope)
                    reserved.countDown();go.await(2,TimeUnit.SECONDS);return retained
                }
            }
            val api=RelayApi(workspace=blocking);val attempt=SendAttempt()
            val job=launch(Dispatchers.IO) {
                runCatching { OutgoingSend(attempt,
                    submit={ evidence -> submitOutgoing(api,connection,sendTarget(connection),sendPayload(),"request-one",evidence) },
                    await={ initial -> api.await(connection,initial) },
                    settle={ error("a canceled send cannot settle") },
                    failed={ _, _ -> },
                    release={ api.releaseReservedOutgoing(connection,"request-one") }).run() }
            }
            assertTrue(reserved.await(2,TimeUnit.SECONDS))
            assertTrue(store.reserved(connection,"request-one"))
            job.cancel();go.countDown();job.join()
            assertTrue(job.isCancelled)
            assertEquals(0,posts.get());assertEquals(TransportStage.Local,attempt.stage)
            assertFalse("a reservation that never reached the transport is released",store.reserved(connection,"request-one"))
        }
    }

    @Test fun aTimeoutAfterTheMutationPostStaysUnknown()=runBlocking {
        MockWebServer().use { server ->
            val posts=serveMembership(server) { MockResponse().setSocketPolicy(SocketPolicy.NO_RESPONSE) }
            server.start();val connection=encryptedConnection(server,"timeout-sent")
            val store=MemoryWorkspaceJournal();store.create(connection,state())
            val attempt=SendAttempt()
            val failure=runCatching { withTimeout(2_000) { RelayApi(workspace=store).submit(connection,sendTarget(connection),"send",sendPayload(),"request-one",attempt) } }.exceptionOrNull()
            assertTrue(failure is TimeoutCancellationException)
            assertEquals(1,posts.get());assertEquals(TransportStage.Enqueued,attempt.stage)
            assertEquals("uncertain",SendSettlement.status(attempt.stage,null))
        }
    }
}
