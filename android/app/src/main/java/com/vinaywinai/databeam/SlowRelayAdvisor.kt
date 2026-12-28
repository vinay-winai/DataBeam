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
        const val MAX_PROGRESS_RATIO = 0.5

        fun isHighProgress(state: JSONObject): Boolean {
            if (state.optBoolean("preparing")) return false
            val total = state.optLong("total")
            val done = state.optLong("done")
            return total > 0L && done.toDouble() / total.toDouble() >= MAX_PROGRESS_RATIO
        }
    }

    private var slowSinceMs: Long? = null

    fun reset() {
        slowSinceMs = null
    }

    fun update(nowMs: Long, state: JSONObject, crocEnabled: Boolean): Boolean {
        val running = state.optString("status") == "running"
        val mode = state.optString("mode")
        val speed = state.optDouble("speed", 0.0)
        val eligible = !crocEnabled &&
            running &&
            !state.optBoolean("broadcast") &&
            mode in listOf("Sendme", "EasySendMe") &&
            state.optString("phase") == "Transferring" &&
            isRelayOnly(state) &&
            !isHighProgress(state) &&
            speed.isFinite() && speed >= 0.0 && speed < speedLimitBps
        if (!eligible) {
            reset()
            if (state.optBoolean("slowRelayCrocHint")) {
                state.put("slowRelayCrocHint", false)
            }
            return false
        }
        if (state.optBoolean("slowRelayCrocHint")) {
            return true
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
