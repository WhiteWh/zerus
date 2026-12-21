package app.zerus.mobile

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ActivityLineTest {
    private fun working() = JSONObject().put("session_state", "working").put("turn_started", 1000.0)

    @Test fun namesTheRunningToolAndItsTime() {
        val raw = working().put("current_tool", "Bash").put("tool_detail", "cargo test --workspace\nsecond line").put("tool_started", 1100.0)
        assertEquals(ActivityLine.Line("Running Bash: cargo test --workspace", "2m 05s"), ActivityLine.of(raw, true, 1225.0))
    }

    @Test fun aTurnWithoutAToolIsThinkingSinceItStarted() {
        assertEquals(ActivityLine.Line("Thinking", "45s"), ActivityLine.of(working(), true, 1045.0))
        assertEquals("Working with 2 subagents", ActivityLine.of(working().put("subagent_count", 2), true, 1045.0)?.text)
        assertEquals("Compacting context", ActivityLine.of(working().put("phase", "compacting"), true, 1045.0)?.text)
    }

    @Test fun waitingAndBuildingSayWhy() {
        val deps = JSONObject().put("session_state", "deps").put("state_reason", JSONObject().put("text", "Waiting for 3 subagents"))
        assertEquals("Waiting for 3 subagents", ActivityLine.of(deps, true, 1.0)?.text)
        assertEquals("", ActivityLine.of(deps, true, 1.0)?.elapsed)
    }

    @Test fun anIdleOrOfflineSessionShowsNothing() {
        assertNull(ActivityLine.of(JSONObject().put("session_state", "cooling"), true, 1.0))
        assertNull(ActivityLine.of(JSONObject().put("session_state", "user"), true, 1.0))
        assertNull(ActivityLine.of(working(), false, 1045.0))
        assertNull(ActivityLine.of(null, true, 1.0))
    }

    @Test fun longDurationsUseHours() {
        assertEquals("1h 03m", ActivityLine.duration(3780.0))
        assertEquals("0s", ActivityLine.duration(-4.0))
    }
}
