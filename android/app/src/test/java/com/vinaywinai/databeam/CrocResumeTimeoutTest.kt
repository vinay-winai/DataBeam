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

    @Test fun thirtySecondVpnAllowanceExtendsRetainedResumeTimeout() {
        assertEquals(30_000L, CrocResumeTimeout.VPN_TIMEOUT_MS)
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
                waitingDurationMs = 29_999L,
                timeoutMs = CrocResumeTimeout.VPN_TIMEOUT_MS,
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
                waitingDurationMs = 30_000L,
                timeoutMs = CrocResumeTimeout.VPN_TIMEOUT_MS,
            ),
        )
    }

    @Test fun relaySwitchDelayMatchesVpnAndLeavesFinalHopTime() {
        assertEquals(3_500L, CrocResumeTimeout.relaySwitchDelayMs(7_000L, 7_000L))
        assertEquals(null, CrocResumeTimeout.relaySwitchDelayMs(7_000L, 3_500L))
        assertEquals(10_000L, CrocResumeTimeout.relaySwitchDelayMs(30_000L, 30_000L))
        assertEquals(10_000L, CrocResumeTimeout.relaySwitchDelayMs(30_000L, 20_000L))
        assertEquals(null, CrocResumeTimeout.relaySwitchDelayMs(30_000L, 10_000L))
        assertEquals(6_000L, CrocResumeTimeout.relaySwitchDelayMs(7_000L, null))
        assertEquals(10_000L, CrocResumeTimeout.relaySwitchDelayMs(30_000L, null))
    }

    @Test fun skipsDuplicateResolvedRelayEndpointsDuringRotation() {
        // Two hostnames sharing the same backend IP (e.g. croc.fyrastack.com & 4.getcroc.com) must not rotate.
        assertEquals(
            null,
            CrocResumeTimeout.nextDistinctRelayCandidate(
                candidates = listOf("croc.fyrastack.com:9009", "4.getcroc.com:9009"),
                currentIndex = 0,
                triedResolved = setOf("144.225.80.238:9009"),
                lastResolved = "144.225.80.238:9009",
                resolve = { "144.225.80.238:9009" },
            ),
        )
        // Skips duplicate-IP middle candidate to reach a genuinely distinct server.
        assertEquals(
            2 to "142.132.189.179:9009",
            CrocResumeTimeout.nextDistinctRelayCandidate(
                candidates = listOf("croc.fyrastack.com:9009", "4.getcroc.com:9009", "1.getcroc.com:9009"),
                currentIndex = 0,
                triedResolved = setOf("144.225.80.238:9009"),
                lastResolved = "144.225.80.238:9009",
                resolve = { ep -> if (ep.startsWith("1.")) "142.132.189.179:9009" else "144.225.80.238:9009" },
            ),
        )
        // Cycles back to an earlier distinct IP after visiting another server.
        assertEquals(
            0 to "144.225.80.238:9009",
            CrocResumeTimeout.nextDistinctRelayCandidate(
                candidates = listOf("croc.fyrastack.com:9009", "4.getcroc.com:9009", "1.getcroc.com:9009"),
                currentIndex = 2,
                triedResolved = setOf("144.225.80.238:9009", "142.132.189.179:9009"),
                lastResolved = "142.132.189.179:9009",
                resolve = { ep -> if (ep.startsWith("1.")) "142.132.189.179:9009" else "144.225.80.238:9009" },
            ),
        )
        assertTrue(CrocResumeTimeout.isPeerJoinedSignal("DATABEAM_PEER_VPN_V1 1", null))
        assertTrue(CrocResumeTimeout.isPeerJoinedSignal("DATABEAM_PEER_VPN_V1 0", null))
    }

    @Test fun networkChangeFastFailsOnlyStalledCrocRelayOrDirectPayloads() {
        assertFalse(
            CrocResumeTimeout.shouldFastFailCrocOnNetworkChange(
                mode = "Croc",
                payloadStarted = true,
                route = "relay",
                terminalPhase = false,
                hasActivePrompt = false,
                connectionRetained = false,
                networkChangedAtMs = null,
                lastProgressAtMs = 1_000L,
                nowMs = 60_000L,
            ),
        )
        assertFalse(
            CrocResumeTimeout.shouldFastFailCrocOnNetworkChange(
                mode = "Croc",
                payloadStarted = true,
                route = "relay",
                terminalPhase = false,
                hasActivePrompt = false,
                connectionRetained = false,
                networkChangedAtMs = 10_000L,
                lastProgressAtMs = 12_000L,
                nowMs = 16_999L,
            ),
        )
        assertTrue(
            CrocResumeTimeout.shouldFastFailCrocOnNetworkChange(
                mode = "Croc",
                payloadStarted = true,
                route = "relay",
                terminalPhase = false,
                hasActivePrompt = false,
                connectionRetained = false,
                networkChangedAtMs = 10_000L,
                lastProgressAtMs = 12_000L,
                nowMs = 17_000L,
            ),
        )
        assertTrue(
            CrocResumeTimeout.shouldFastFailCrocOnNetworkChange(
                mode = "Croc",
                payloadStarted = true,
                route = "direct",
                terminalPhase = false,
                hasActivePrompt = false,
                connectionRetained = false,
                networkChangedAtMs = 10_000L,
                lastProgressAtMs = 10_000L,
                nowMs = 15_000L,
            ),
        )
        assertFalse(
            CrocResumeTimeout.shouldFastFailCrocOnNetworkChange(
                mode = "Croc",
                payloadStarted = true,
                route = "tailcat",
                terminalPhase = false,
                hasActivePrompt = false,
                connectionRetained = false,
                networkChangedAtMs = 10_000L,
                lastProgressAtMs = 10_000L,
                nowMs = 30_000L,
            ),
        )
        assertFalse(
            CrocResumeTimeout.shouldFastFailCrocOnNetworkChange(
                mode = "EasySendMe",
                payloadStarted = true,
                route = "relay",
                terminalPhase = false,
                hasActivePrompt = false,
                connectionRetained = false,
                networkChangedAtMs = 10_000L,
                lastProgressAtMs = 10_000L,
                nowMs = 30_000L,
            ),
        )
        assertFalse(
            CrocResumeTimeout.shouldFastFailCrocOnNetworkChange(
                mode = "Croc",
                payloadStarted = true,
                route = "relay",
                terminalPhase = true,
                hasActivePrompt = false,
                connectionRetained = false,
                networkChangedAtMs = 10_000L,
                lastProgressAtMs = 10_000L,
                nowMs = 30_000L,
            ),
        )
        // Buffered progress 112ms after network change anchors the 5s fast-fail to 10_112 + 5_000 = 15_112ms.
        assertFalse(
            CrocResumeTimeout.shouldFastFailCrocOnNetworkChange(
                mode = "Croc",
                payloadStarted = true,
                route = "relay",
                terminalPhase = false,
                hasActivePrompt = false,
                connectionRetained = false,
                networkChangedAtMs = 10_000L,
                lastProgressAtMs = 10_112L,
                nowMs = 15_111L,
            ),
        )
        assertTrue(
            CrocResumeTimeout.shouldFastFailCrocOnNetworkChange(
                mode = "Croc",
                payloadStarted = true,
                route = "relay",
                terminalPhase = false,
                hasActivePrompt = false,
                connectionRetained = false,
                networkChangedAtMs = 10_000L,
                lastProgressAtMs = 10_112L,
                nowMs = 15_112L,
            ),
        )
    }
}
