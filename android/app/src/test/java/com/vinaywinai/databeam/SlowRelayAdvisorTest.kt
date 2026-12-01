package com.vinaywinai.databeam

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class SlowRelayAdvisorTest {
    private fun receiveState(
        mode: String = "EasySendMe",
        route: String = "relay",
        speed: Double = 200.0 * 1024.0,
        status: String = "running",
        phase: String = "Transferring",
    ) = JSONObject()
        .put("id", "sess-1")
        .put("action", "receive")
        .put("mode", mode)
        .put("status", status)
        .put("phase", phase)
        .put("route", route)
        .put("speed", speed)

    @Test
    fun triggersAfterTwoMinutesOnSlowRelayWhenCrocDisabled() {
        val advisor = SlowRelayAdvisor()
        val s = receiveState(mode = "Sendme", speed = 499.0 * 1024.0)
        assertFalse(advisor.update(1_000L, s, crocEnabled = false))
        assertFalse(advisor.update(120_999L, s, crocEnabled = false))
        assertFalse(s.optBoolean("slowRelayCrocHint"))

        assertTrue(advisor.update(121_000L, s, crocEnabled = false))
        assertTrue(s.optBoolean("slowRelayCrocHint"))
        // Remains reported for the rest of this active session.
        assertTrue(advisor.update(200_000L, s, crocEnabled = false))
    }

    @Test
    fun checksSendRoutesAndSkipsWhenCrocEnabledOrFastOrDirect() {
        val advisor = SlowRelayAdvisor()
        val sendState = JSONObject()
            .put("id", "sess-send")
            .put("action", "send")
            .put("mode", "EasySendMe")
            .put("status", "running")
            .put("phase", "Transferring")
            .put("senderRoutes", JSONObject().put("conn1", "relay"))
            .put("speed", 128.0 * 1024.0)

        // Ignored while Croc engine is enabled.
        assertFalse(advisor.update(1_000L, sendState, crocEnabled = true))
        assertFalse(advisor.update(300_000L, sendState, crocEnabled = true))

        // Starts timing once Croc is disabled.
        assertFalse(advisor.update(10_000L, sendState, crocEnabled = false))

        // Speed >= 500 KiB/s resets the timer.
        sendState.put("speed", 500.0 * 1024.0)
        assertFalse(advisor.update(70_000L, sendState, crocEnabled = false))
        sendState.put("speed", 128.0 * 1024.0)
        assertFalse(advisor.update(71_000L, sendState, crocEnabled = false))
        assertFalse(advisor.update(189_000L, sendState, crocEnabled = false))

        // Switching any active sender route to direct resets the timer.
        sendState.put("senderRoutes", JSONObject().put("conn1", "direct"))
        assertFalse(advisor.update(195_000L, sendState, crocEnabled = false))
        sendState.put("senderRoutes", JSONObject().put("conn1", "relay"))
        assertFalse(advisor.update(200_000L, sendState, crocEnabled = false))
        assertTrue(advisor.update(320_000L, sendState, crocEnabled = false))
        assertTrue(sendState.optBoolean("slowRelayCrocHint"))
    }
}
