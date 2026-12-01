package com.vinaywinai.databeam

import org.json.JSONObject

/** Detects Sendme/EasySendMe transfers stuck on a slow relay path when Croc is disabled. */
class SlowRelayAdvisor(
    private val relayWindowMs: Long = DEFAULT_RELAY_WINDOW_MS,
    private val speedLimitBps: Double = DEFAULT_SPEED_LIMIT_BPS,
) {
    companion object {
        const val DEFAULT_RELAY_WINDOW_MS = 120_000L
        const val DEFAULT_SPEED_LIMIT_BPS = 500.0 * 1024.0
    }

    private var slowSinceMs: Long? = null

    fun reset() {
        slowSinceMs = null
    }

    fun update(nowMs: Long, state: JSONObject, crocEnabled: Boolean): Boolean {
        if (crocEnabled) {
            reset()
            return false
        }
        val running = state.optString("status") == "running"
        if (state.optBoolean("slowRelayCrocHint")) {
            return running
        }
        val mode = state.optString("mode")
        if (!running || mode !in listOf("Sendme", "EasySendMe") || state.optString("phase") != "Transferring") {
            reset()
            return false
        }
        if (!isRelayOnly(state)) {
            reset()
            return false
        }
        val speed = state.optDouble("speed", 0.0)
        if (!speed.isFinite() || speed < 0.0 || speed >= speedLimitBps) {
            reset()
            return false
        }
        val started = slowSinceMs
        if (started == null) {
            slowSinceMs = nowMs
            return false
        }
        if (nowMs - started >= relayWindowMs) {
            state.put("slowRelayCrocHint", true)
            return true
        }
        return false
    }

    private fun isRelayOnly(state: JSONObject): Boolean {
        if (state.optString("action") == "receive") {
            return state.optString("route") == "relay"
        }
        val routes = state.optJSONObject("senderRoutes") ?: return false
        if (routes.length() == 0) return false
        val keys = routes.keys()
        while (keys.hasNext()) {
            if (routes.optString(keys.next()) != "relay") return false
        }
        return true
    }
}
