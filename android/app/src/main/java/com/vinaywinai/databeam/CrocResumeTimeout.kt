package com.vinaywinai.databeam

internal object CrocResumeTimeout {
    const val TIMEOUT_MS = 7_000L
    const val RECONNECT_TIMEOUT_MS = 7_000L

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
        return if (waitingDurationMs >= TIMEOUT_MS) Action.TIMED_OUT else Action.CONTINUE_WAITING
    }
}
