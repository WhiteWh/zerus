package app.zerus.mobile

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class ModelServersTest {
    @Test fun overviewRowsKeepStatesActionsAndFailures() {
        val rows = ModelServersProtocol.parse(JSONObject("""
            {"servers":[
              {"name":"lab","kind":"openai","up":true,"down":true,"memory":{"free":11.4,"total":121.6,"unit":"GiB"},
               "models":[{"name":"coder:q4","display_name":"Coder","state":"Running","tok_s":53.2,"tok_s_kind":"last",
                          "actions":{"up":false,"down":true}},
                         {"name":"small","state":"stopped","needs_gib":9.0,"fit":"fits"}]},
              {"name":"other","kind":"anthropic","up":false,"down":false,
               "error":{"status":"error","ok":false,"error":"unreachable","detail":"no route"},"models":[]}]}
        """.trimIndent()))
        assertEquals(listOf("lab", "other"), rows.map { it.name })
        assertEquals("11 of 122 GiB free", rows[0].memory)
        val coder = rows[0].models[0]
        assertTrue(coder.running)
        assertTrue(coder.canDown)
        assertFalse(coder.canUp)
        assertEquals("53.2 tok/s (last answer)", ModelServersProtocol.speed(coder))
        val small = rows[0].models[1]
        assertFalse(small.running)
        assertTrue("server commands apply when the model names none", small.canUp)
        assertEquals("needs 9.0 GiB", ModelServersProtocol.details(small))
        assertEquals("unreachable: no route", rows[1].error)
    }

    @Test fun onlyNamesTheComputerAcceptsAreSent() {
        val args = ModelServersProtocol.arguments("id", "lab", "coder-a:q4")
        assertEquals("coder-a:q4", args.getString("model"))
        listOf("-lab" to "m", "la b" to "m", "lab" to "-m", "lab" to "a b").forEach { (server, model) ->
            assertThrows(IllegalArgumentException::class.java) { ModelServersProtocol.arguments("id", server, model) }
        }
    }

    @Test fun aStartReportsItsOutcome() {
        assertEquals("running" to "Starting…", ModelServersProtocol.startMessage(JSONObject("""{"status":"running"}""")))
        assertEquals("ran" to "Started.", ModelServersProtocol.startMessage(JSONObject("""{"status":"ran","exit":0}""")))
        assertEquals("failed" to "The start failed (exit 3): out of memory",
            ModelServersProtocol.startMessage(JSONObject("""{"status":"ran","exit":3,"tail":"loading\nout of memory\n"}""")))
    }
}
