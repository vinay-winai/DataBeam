package com.vinaywinai.databeam

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CrocResumeTimeoutTest {
    @Test fun reconnectAllowanceMatchesSevenSecondLimit(){
        assertEquals(7_000L,CrocResumeTimeout.TIMEOUT_MS)
        assertEquals(7_000L,CrocResumeTimeout.RECONNECT_TIMEOUT_MS)
    }
    @Test fun timesOutAtSevenSecondsWithoutProgress() {
        assertEquals(
            CrocResumeTimeout.Action.CONTINUE_WAITING,
            CrocResumeTimeout.evaluateRetainedResume(
                initialDone = 1024L,
                initialFilesDone = 1,
                currentDone = 1024L,
                currentFilesDone = 1,
                phase = "Transferring",
                hasCrocReview = false,
                hasPartialPrompt = false,
                waitingDurationMs = 6_999L,
            ),
        )
        assertEquals(
            CrocResumeTimeout.Action.TIMED_OUT,
            CrocResumeTimeout.evaluateRetainedResume(
                initialDone = 1024L,
                initialFilesDone = 1,
                currentDone = 1024L,
                currentFilesDone = 1,
                phase = "Transferring",
                hasCrocReview = false,
                hasPartialPrompt = false,
                waitingDurationMs = 7_000L,
            ),
        )
    }

    @Test fun stopsWatchingOnceTransferAdvancesOrFinalizes() {
        assertEquals(
            CrocResumeTimeout.Action.STOP_WATCHING,
            CrocResumeTimeout.evaluateRetainedResume(
                initialDone = 1024L,
                initialFilesDone = 1,
                currentDone = 2048L,
                currentFilesDone = 1,
                phase = "Transferring",
                hasCrocReview = false,
                hasPartialPrompt = false,
                waitingDurationMs = 2_000L,
            ),
        )
        assertEquals(
            CrocResumeTimeout.Action.STOP_WATCHING,
            CrocResumeTimeout.evaluateRetainedResume(
                initialDone = 1024L,
                initialFilesDone = 1,
                currentDone = 1024L,
                currentFilesDone = 1,
                phase = "Verifying files",
                hasCrocReview = false,
                hasPartialPrompt = false,
                waitingDurationMs = 8_000L,
            ),
        )
    }

    @Test fun resetsWaitWhileSenderPreparesOrUserReviews() {
        assertEquals(
            CrocResumeTimeout.Action.RESET_AND_WAIT,
            CrocResumeTimeout.evaluateRetainedResume(
                initialDone = 0L,
                initialFilesDone = 0,
                currentDone = 0L,
                currentFilesDone = 0,
                phase = "Sender is preparing files",
                hasCrocReview = false,
                hasPartialPrompt = false,
                waitingDurationMs = 9_000L,
            ),
        )
        assertEquals(
            CrocResumeTimeout.Action.RESET_AND_WAIT,
            CrocResumeTimeout.evaluateRetainedResume(
                initialDone = 0L,
                initialFilesDone = 0,
                currentDone = 0L,
                currentFilesDone = 0,
                phase = "Review updated files",
                hasCrocReview = true,
                hasPartialPrompt = false,
                waitingDurationMs = 9_000L,
            ),
        )
    }

    @Test fun handshakeWatchdogResetsIdleTimerOnPhaseAdvanceAndStopsOnceTransferBegins() {
        assertEquals(
            CrocResumeTimeout.WatchdogAction.RESET_IDLE,
            CrocResumeTimeout.evaluateHandshakeWatchdog(
                managedReceive = true,
                isEasyCrocLookup = false,
                line = "looking for sender...",
                parsedPhase = "Finding sender",
                previousObservedPhase = "Connecting to relay",
            ),
        )
        assertEquals(
            CrocResumeTimeout.WatchdogAction.NONE,
            CrocResumeTimeout.evaluateHandshakeWatchdog(
                managedReceive = true,
                isEasyCrocLookup = false,
                line = "looking for sender...",
                parsedPhase = "Finding sender",
                previousObservedPhase = "Finding sender",
            ),
        )
        assertEquals(
            CrocResumeTimeout.WatchdogAction.RESET_IDLE,
            CrocResumeTimeout.evaluateHandshakeWatchdog(
                managedReceive = true,
                isEasyCrocLookup = false,
                line = "waiting for sender...",
                parsedPhase = "Waiting for sender",
                previousObservedPhase = "Finding sender",
            ),
        )
        assertEquals(
            CrocResumeTimeout.WatchdogAction.RESET_IDLE,
            CrocResumeTimeout.evaluateHandshakeWatchdog(
                managedReceive = true,
                isEasyCrocLookup = false,
                line = "Receiver detected a transfer interruption. Retrying securely...",
                parsedPhase = null,
                previousObservedPhase = "Transferring",
            ),
        )
        assertEquals(
            CrocResumeTimeout.WatchdogAction.STOP,
            CrocResumeTimeout.evaluateHandshakeWatchdog(
                managedReceive = true,
                isEasyCrocLookup = false,
                line = "opening transfer channels...",
                parsedPhase = "Opening transfer channels",
                previousObservedPhase = "Authenticating code",
            ),
        )
        assertEquals(
            CrocResumeTimeout.WatchdogAction.STOP,
            CrocResumeTimeout.evaluateHandshakeWatchdog(
                managedReceive = false,
                isEasyCrocLookup = true,
                line = "Receiving (1.getcroc.com)",
                parsedPhase = "Transferring",
                previousObservedPhase = "Waiting for sender",
            ),
        )
        assertEquals(
            CrocResumeTimeout.WatchdogAction.STOP,
            CrocResumeTimeout.evaluateHandshakeWatchdog(
                managedReceive = true,
                isEasyCrocLookup = false,
                line = "DATABEAM_SAS_V1 {\"words\":[\"alpha\",\"bravo\"]}",
                parsedPhase = null,
                previousObservedPhase = "Authenticating code",
            ),
        )
    }

    @Test fun waitingForSenderPhaseAndPeerJoinedMatchCrocOutput() {
        assertTrue(CrocResumeTimeout.isWaitingForSenderPhase("Finding sender"))
        assertTrue(CrocResumeTimeout.isWaitingForSenderPhase("Waiting for sender"))
        assertFalse(CrocResumeTimeout.isWaitingForSenderPhase("Connecting to relay"))
        assertFalse(CrocResumeTimeout.isWaitingForSenderPhase("Authenticating code"))
        assertTrue(CrocResumeTimeout.isPeerJoinedSignal("authenticating code...", "Authenticating code"))
        assertFalse(CrocResumeTimeout.isPeerJoinedSignal("looking for sender...", "Finding sender"))
    }
}
