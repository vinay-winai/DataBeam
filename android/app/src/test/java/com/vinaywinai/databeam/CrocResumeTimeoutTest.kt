package com.vinaywinai.databeam

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class CrocResumeTimeoutTest {
    @Test fun reconnectAllowanceMatchesSevenSecondLimit(){
        assertEquals(7_000L,CrocResumeTimeout.TIMEOUT_MS)
        assertEquals(7_000L,CrocResumeTimeout.RECONNECT_TIMEOUT_MS)
    }
    private fun evalRetained(
        waitingDurationMs:Long,
        initialDone:Long=1024L,
        currentDone:Long=initialDone,
        phase:String="Transferring",
        hasCrocReview:Boolean=false,
        timeoutMs:Long=CrocResumeTimeout.TIMEOUT_MS,
    )=CrocResumeTimeout.evaluateRetainedResume(
        initialDone=initialDone,initialFilesDone=if(initialDone==0L)0 else 1,
        currentDone=currentDone,currentFilesDone=if(initialDone==0L)0 else 1,
        phase=phase,hasCrocReview=hasCrocReview,hasPartialPrompt=false,
        waitingDurationMs=waitingDurationMs,timeoutMs=timeoutMs,
    )
    private fun watchdog(
        line:String,
        parsedPhase:String?,
        previousObservedPhase:String?,
        managedReceive:Boolean=true,
        isEasyCrocLookup:Boolean=false,
    )=CrocResumeTimeout.evaluateHandshakeWatchdog(managedReceive,isEasyCrocLookup,line,parsedPhase,previousObservedPhase)
    private fun fastFail(
        networkChangedAtMs:Long?=10_000L,
        lastProgressAtMs:Long=10_000L,
        nowMs:Long=30_000L,
        route:String="relay",
        mode:String="Croc",
        terminalPhase:Boolean=false,
    )=CrocResumeTimeout.shouldFastFailCrocOnNetworkChange(
        mode=mode,payloadStarted=true,route=route,terminalPhase=terminalPhase,
        hasActivePrompt=false,connectionRetained=false,
        networkChangedAtMs=networkChangedAtMs,lastProgressAtMs=lastProgressAtMs,nowMs=nowMs,
    )
    @Test fun timesOutAtSevenSecondsWithoutProgress() {
        assertEquals(CrocResumeTimeout.Action.CONTINUE_WAITING,evalRetained(6_999L))
        assertEquals(CrocResumeTimeout.Action.TIMED_OUT,evalRetained(7_000L))
    }

    @Test fun stopsWatchingOnceTransferAdvancesOrFinalizes() {
        assertEquals(CrocResumeTimeout.Action.STOP_WATCHING,evalRetained(2_000L,currentDone=2048L))
        assertEquals(CrocResumeTimeout.Action.STOP_WATCHING,evalRetained(8_000L,phase="Verifying files"))
    }

    @Test fun resetsWaitWhileSenderPreparesOrUserReviews() {
        assertEquals(CrocResumeTimeout.Action.RESET_AND_WAIT,evalRetained(9_000L,initialDone=0L,phase="Sender is preparing files"))
        assertEquals(CrocResumeTimeout.Action.RESET_AND_WAIT,evalRetained(9_000L,initialDone=0L,phase="Review updated files",hasCrocReview=true))
    }

    @Test fun handshakeWatchdogResetsIdleTimerOnPhaseAdvanceAndStopsOnceTransferBegins() {
        assertEquals(CrocResumeTimeout.WatchdogAction.RESET_IDLE,watchdog("looking for sender...","Finding sender","Connecting to relay"))
        assertEquals(CrocResumeTimeout.WatchdogAction.NONE,watchdog("looking for sender...","Finding sender","Finding sender"))
        assertEquals(CrocResumeTimeout.WatchdogAction.RESET_IDLE,watchdog("waiting for sender...","Waiting for sender","Finding sender"))
        assertEquals(CrocResumeTimeout.WatchdogAction.RESET_IDLE,watchdog("Receiver detected a transfer interruption. Retrying securely...",null,"Transferring"))
        assertEquals(CrocResumeTimeout.WatchdogAction.STOP,watchdog("opening transfer channels...","Opening transfer channels","Authenticating code"))
        assertEquals(CrocResumeTimeout.WatchdogAction.STOP,watchdog("Receiving (1.getcroc.com)","Transferring","Waiting for sender",managedReceive=false,isEasyCrocLookup=true))
        assertEquals(CrocResumeTimeout.WatchdogAction.STOP,watchdog("DATABEAM_SAS_V1 {\"words\":[\"alpha\",\"bravo\"]}",null,"Authenticating code"))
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
        assertEquals(CrocResumeTimeout.Action.CONTINUE_WAITING,evalRetained(29_999L,timeoutMs=CrocResumeTimeout.VPN_TIMEOUT_MS))
        assertEquals(CrocResumeTimeout.Action.TIMED_OUT,evalRetained(30_000L,timeoutMs=CrocResumeTimeout.VPN_TIMEOUT_MS))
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
        assertFalse(fastFail(networkChangedAtMs=null,lastProgressAtMs=1_000L,nowMs=60_000L))
        assertFalse(fastFail(lastProgressAtMs=12_000L,nowMs=16_999L))
        assertTrue(fastFail(lastProgressAtMs=12_000L,nowMs=17_000L))
        assertTrue(fastFail(nowMs=15_000L,route="direct"))
        assertFalse(fastFail(route="derp"))
        assertFalse(fastFail(mode="EasySendMe"))
        assertFalse(fastFail(terminalPhase=true))
        // Buffered progress 112ms after network change anchors the 5s fast-fail to 10_112 + 5_000 = 15_112ms.
        assertFalse(fastFail(lastProgressAtMs=10_112L,nowMs=15_111L))
        assertTrue(fastFail(lastProgressAtMs=10_112L,nowMs=15_112L))
    }

    @Test fun failedResolvedCandidatesAreSkippedInPrimaryAndFallbackPasses() {
        val candidates = listOf("dead.esm:9009", "2.getcroc.com:9009", "3.getcroc.com:9009")
        val resolve: (String) -> String = { ep ->
            when (ep) {
                "dead.esm:9009" -> "127.0.0.1:60000"
                "2.getcroc.com:9009" -> "1.2.3.4:9009"
                else -> "5.6.7.8:9009"
            }
        }
        // When dead ESM is in failedResolved and both healthy relays were already tried,
        // rotation must wrap back to a healthy relay instead of the dead ESM endpoint.
        assertEquals(
            1 to "1.2.3.4:9009",
            CrocResumeTimeout.nextDistinctRelayCandidate(
                candidates = candidates,
                currentIndex = 2,
                triedResolved = setOf("127.0.0.1:60000", "1.2.3.4:9009", "5.6.7.8:9009"),
                lastResolved = "5.6.7.8:9009",
                resolve = resolve,
                failedResolved = setOf("127.0.0.1:60000"),
            ),
        )
        // When all distinct candidates have failed, return null.
        assertEquals(
            null,
            CrocResumeTimeout.nextDistinctRelayCandidate(
                candidates = candidates,
                currentIndex = 0,
                triedResolved = setOf("127.0.0.1:60000", "1.2.3.4:9009", "5.6.7.8:9009"),
                lastResolved = "127.0.0.1:60000",
                resolve = resolve,
                failedResolved = setOf("127.0.0.1:60000", "1.2.3.4:9009", "5.6.7.8:9009"),
            ),
        )
    }

    @Test
    fun esmFallbackProbeGuardsAndTicketExtraction() {
        val relays = listOf("129.225.84.238:9009")
        assertTrue(CrocResumeTimeout.canProbeEsmFallback("alpha-bravo-charlie", relays))
        assertFalse(CrocResumeTimeout.canProbeEsmFallback("alpha-bravo-charlie", emptyList()))
        assertFalse(CrocResumeTimeout.canProbeEsmFallback("short", relays))
        assertFalse(CrocResumeTimeout.canProbeEsmFallback("alpha bravo", relays))
        assertFalse(CrocResumeTimeout.canProbeEsmFallback("https://getcroc.com/?code=abc1234", relays))
        assertFalse(CrocResumeTimeout.canProbeEsmFallback("alpha-bravo-esm", relays))
        assertFalse(CrocResumeTimeout.canProbeEsmFallback("ALPHA-BRAVO-ESM", relays))

        val ticket = "blob" + "a1b2c3".repeat(6)
        assertFalse(CrocResumeTimeout.canProbeEsmFallback(ticket, relays))
        assertEquals(ticket, CrocResumeTimeout.extractSendmeTicketFromEsmProbe(ticket))
        assertEquals(ticket, CrocResumeTimeout.extractSendmeTicketFromEsmProbe("sendme receive \"$ticket\";"))
        assertNull(CrocResumeTimeout.extractSendmeTicketFromEsmProbe("hello plain text"))
        assertNull(CrocResumeTimeout.extractSendmeTicketFromEsmProbe("blobshort"))
        assertNull(CrocResumeTimeout.extractSendmeTicketFromEsmProbe("blob" + "ABC123".repeat(6)))
    }
}
