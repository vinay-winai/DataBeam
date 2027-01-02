package com.vinaywinai.databeam

internal object CrocResumeTimeout {
    const val TIMEOUT_MS = 7_000L
    const val RECONNECT_TIMEOUT_MS = 7_000L
    const val VPN_TIMEOUT_MS = 30_000L
    const val NETWORK_CHANGE_STALL_MS = 5_000L
    const val NETWORK_CHANGE_FAST_FAIL_MESSAGE =
        "Network or VPN changed mid-transfer — the live Croc connection was interrupted."
    const val PAUSED_NETWORK_LOST_MESSAGE =
        "Paused connection lost when network or VPN changed."
    const val RELAY_SWITCH_DELAY_MS = 6_000L
    const val VPN_RELAY_SWITCH_DELAY_MS = 10_000L
    const val MAX_RELAY_ROTATION_HOPS = 12
    const val ESM_FALLBACK_PROBE_CONNECT_MS = 2_500L
    const val ESM_FALLBACK_PROBE_WAIT_MS = 1_200L
    const val ESM_FALLBACK_PROBE_PEER_TIMEOUT_MS = 10_000L
    const val ESM_FALLBACK_PROBE_MAX_CHARS = 65_536
    private const val MIN_FINAL_RELAY_HOP_MS = 2_000L

    fun canProbeEsmFallbackCode(raw: String): Boolean {
        val trimmed = raw.trim()
        if (trimmed.codePointCount(0, trimmed.length) < 7) return false
        if (trimmed.any { it.isWhitespace() || it == '\u0000' }) return false
        if (trimmed.contains("://")) return false
        if (trimmed.endsWith("-esm", ignoreCase = true)) return false
        if (isSendmeTicketToken(trimmed)) return false
        return true
    }

    fun canProbeEsmFallback(code: String, esmRelays: List<String>): Boolean =
        esmRelays.isNotEmpty() && canProbeEsmFallbackCode(code)

    private fun isSendmeTicketToken(candidate: String): Boolean =
        candidate.startsWith("blob") &&
            candidate.length > 20 &&
            candidate.all { (it in 'a'..'z') || (it in '0'..'9') }

    fun extractSendmeTicketFromEsmProbe(stdout: String): String? {
        for (token in stdout.split(Regex("\\s+"))) {
            val candidate = token.trim('"', '\'', ',', ';')
            if (isSendmeTicketToken(candidate)) return candidate
        }
        return null
    }

    fun relaySwitchDelayMs(connectionWaitMs: Long, remainingDeadlineMs: Long?): Long? {
        val preferred = if (connectionWaitMs >= VPN_TIMEOUT_MS) VPN_RELAY_SWITCH_DELAY_MS else RELAY_SWITCH_DELAY_MS
        if (remainingDeadlineMs == null) return preferred
        val hop = minOf(preferred, (connectionWaitMs / 2L).coerceAtLeast(1_000L))
        return if (remainingDeadlineMs >= hop + MIN_FINAL_RELAY_HOP_MS) hop else null
    }

    /** Avoids re-dialing the same resolved IP:port on consecutive relay-rotation hops. */
    fun nextDistinctRelayCandidate(
        candidates: List<String>,
        currentIndex: Int,
        triedResolved: Set<String>,
        lastResolved: String?,
        resolve: (String) -> String,
        failedResolved: Set<String> = emptySet(),
    ): Pair<Int, String>? {
        if (candidates.size <= 1) return null
        val size = candidates.size
        val last = lastResolved?.trim().orEmpty()
        var fallback: Pair<Int, String>? = null
        for (offset in 1 until size) {
            val idx = (currentIndex + offset) % size
            val resolved = resolve(candidates[idx]).trim().ifEmpty { candidates[idx] }
            if ((last.isNotEmpty() && resolved == last) || resolved in failedResolved) continue
            if (resolved !in triedResolved) return idx to resolved
            if (fallback == null) fallback = idx to resolved
        }
        return fallback
    }

    enum class Action { CONTINUE_WAITING, RESET_AND_WAIT, STOP_WATCHING, TIMED_OUT }
    enum class WatchdogAction { NONE, RESET_IDLE, STOP }

    fun evaluateHandshakeWatchdog(
        managedReceive: Boolean,
        isEasyCrocLookup: Boolean,
        line: String,
        parsedPhase: String?,
        previousObservedPhase: String?,
    ): WatchdogAction {
        if (!managedReceive && !isEasyCrocLookup) return WatchdogAction.NONE
        val transferStarted = ProgressEvents.croc(line)?.transfer != null || parsedPhase == "Transferring"
        val advanced = parsedPhase in listOf(
            "Opening transfer channels",
            "Reading file list",
            "Sender is preparing files",
        )
        if ((managedReceive || isEasyCrocLookup) && line.startsWith("DATABEAM_SAS_V1 ")) {
            return WatchdogAction.STOP
        }
        if (managedReceive && (line.startsWith("DATABEAM_OFFER_V1 ") || line.startsWith("DATABEAM_REVIEW_V1 ") ||
                line.startsWith("Receiving (") || advanced || transferStarted)
        ) {
            return WatchdogAction.STOP
        }
        if (isEasyCrocLookup && (parsedPhase in listOf("Opening transfer channels", "Reading file list", "Receiving") || transferStarted)) {
            return WatchdogAction.STOP
        }
        if (managedReceive && line.contains("Retrying securely", ignoreCase = true)) {
            return WatchdogAction.RESET_IDLE
        }
        if (parsedPhase in listOf("Connecting to relay", "Connecting", "Finding sender", "Waiting for sender", "Authenticating code") &&
            parsedPhase != previousObservedPhase
        ) {
            return WatchdogAction.RESET_IDLE
        }
        return WatchdogAction.NONE
    }

    fun isWaitingForSenderPhase(parsedPhase: String?): Boolean =
        parsedPhase == "Finding sender" || parsedPhase == "Waiting for sender"

    fun isPeerJoinedSignal(line: String, parsedPhase: String?): Boolean {
        if (line.startsWith("DATABEAM_SAS_") ||
            line.startsWith("DATABEAM_OFFER_") ||
            line.startsWith("DATABEAM_REVIEW_") ||
            line.startsWith("DATABEAM_TRANSFER_") ||
            line.startsWith("DATABEAM_PEER_VPN_") ||
            line == "DATABEAM_VERIFY_V1" ||
            line.startsWith("Receiving (") ||
            line.startsWith("Sending (") ||
            line.contains("Retrying securely", ignoreCase = true)
        ) {
            return true
        }
        return parsedPhase in listOf(
            "Authenticating code",
            "Opening transfer channels",
            "Reading file list",
            "Sender is preparing files",
            "Transferring",
            "Verifying files",
            "Verify 2FA code words",
        )
    }

    fun evaluateRetainedResume(
        initialDone: Long,
        initialFilesDone: Int,
        currentDone: Long,
        currentFilesDone: Int,
        phase: String,
        hasCrocReview: Boolean,
        hasPartialPrompt: Boolean,
        waitingDurationMs: Long,
        timeoutMs: Long = TIMEOUT_MS,
    ): Action {
        if (currentDone != initialDone ||
            currentFilesDone != initialFilesDone ||
            phase in listOf("Verifying files", "Saving files")
        ) {
            return Action.STOP_WATCHING
        }
        if (phase == "Sender is preparing files" || hasCrocReview || hasPartialPrompt) {
            return Action.RESET_AND_WAIT
        }
        return if (waitingDurationMs >= timeoutMs) Action.TIMED_OUT else Action.CONTINUE_WAITING
    }

    fun shouldFastFailCrocOnNetworkChange(
        mode: String,
        payloadStarted: Boolean,
        route: String?,
        terminalPhase: Boolean,
        hasActivePrompt: Boolean,
        connectionRetained: Boolean,
        networkChangedAtMs: Long?,
        lastProgressAtMs: Long,
        nowMs: Long,
    ): Boolean {
        if (mode != "Croc" || !payloadStarted || terminalPhase || hasActivePrompt || connectionRetained) {
            return false
        }
        if (route == "derp") {
            return false
        }
        val changedAt = networkChangedAtMs ?: return false
        val anchor = maxOf(changedAt, lastProgressAtMs)
        return nowMs - anchor >= NETWORK_CHANGE_STALL_MS
    }
}
