package com.vinaywinai.databeam
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class TransferLabelsTest {
    @Test fun acknowledgedSenderStaysSentWhileTheShareRemainsAvailable(){
        val s=state("send","running","Waiting for receiver").put("mode","Sendme").put("broadcast",true).put("timing",JSONObject().put("complete",true))
        assertEquals("Sent",TransferLabels.title(s))
        assertTrue(TransferLabels.message(s).contains("Files sent successfully"))
        assertTrue(TransferLabels.message(s).contains("Broadcast stays open"))
        s.put("senderRoutes",JSONObject().put("next","direct"))
        assertFalse(TransferLabels.sentAndSharing(s))
        s.put("senderRoutes",JSONObject()).put("timing",JSONObject().put("complete",false)).put("done",100).put("total",100)
        assertEquals("Waiting for a receiver",TransferLabels.title(s)) // Byte totals alone are not an acknowledgement.
    }
    @Test fun onlyExplicitSendmeBroadcastKeepsTheSenderOpenAfterAcknowledgement(){
        val s=state("send","running","Waiting for receiver").put("done",100).put("total",100)
        assertFalse(TransferLabels.autoEnd(s))
        s.put("timing",JSONObject().put("complete",true))
        assertTrue(TransferLabels.autoEnd(s)) // EasySendMe defaults to one recipient.
        s.put("mode","Sendme");assertTrue(TransferLabels.autoEnd(s))
        s.put("broadcast",true);assertFalse(TransferLabels.autoEnd(s));assertTrue(TransferLabels.broadcast(s))
        s.put("mode","EasySendMe");assertTrue(TransferLabels.autoEnd(s)) // Ignore an inapplicable saved flag.
        s.put("mode","Croc");assertFalse(TransferLabels.autoEnd(s))
        s.put("mode","Sendme").put("action","receive");assertFalse(TransferLabels.autoEnd(s))
    }
    private fun state(action:String,status:String,phase:String="")=JSONObject().put("action",action).put("status",status).put("phase",phase).put("mode","EasySendMe")
    @Test fun closedWaitingFileSenderRequiresFreshSelection(){
        val s=state("send","interrupted","Waiting for receiver").put("message","App restarted; saved data retained. Press Resume to reconnect.")
        assertEquals("Sharing stopped",TransferLabels.title(s))
        assertTrue(TransferLabels.message(s).contains("waiting for a receiver"))
        assertTrue(TransferLabels.message(s).contains("reselect the exact same files"))
        assertFalse(TransferLabels.message(s).contains("Resume"))
    }
    @Test fun receivingAndSendingHaveDifferentProgressAndRecoveryActions(){
        assertEquals("Receiving",TransferLabels.title(state("receive","running","Transferring")))
        assertEquals("Sending",TransferLabels.title(state("send","running","Transferring")))
        assertTrue(TransferLabels.message(state("receive","paused")).contains("Resume"))
        assertTrue(TransferLabels.message(state("send","stopped")).contains("reselect the exact same files"))
        assertTrue(TransferLabels.message(state("receive","interrupted").put("message","Network disconnected")).contains("Sender restarted"))
        val crocNetDrop=state("receive","interrupted").put("mode","Croc").put("message",CrocResumeTimeout.NETWORK_CHANGE_FAST_FAIL_MESSAGE).put("payloadNames",org.json.JSONArray().put("file.bin"))
        assertEquals("Receive interrupted · Network changed",TransferLabels.title(crocNetDrop))
        assertTrue(TransferLabels.message(crocNetDrop).contains("Continue") || TransferLabels.message(crocNetDrop).contains("Resume"))
        val pausedNetDrop=state("receive","interrupted").put("mode","Croc").put("message",CrocResumeTimeout.PAUSED_NETWORK_LOST_MESSAGE)
        assertEquals("Receive interrupted · Network changed",TransferLabels.title(pausedNetDrop))
    }
    @Test fun completeAndVerificationDoNotClaimTheSameThing(){
        assertEquals("Received",TransferLabels.title(state("receive","complete")))
        assertTrue(TransferLabels.message(state("receive","running","Verifying and saving")).contains("Wait for the saved location"))
        val s=state("receive","complete").put("message","Saved to Downloads / DataBeam")
        assertEquals("Saved to Downloads / DataBeam",TransferLabels.message(s))
    }
    @Test fun failedCrocFilesKeepTheirCodeWhileTextRemainsEditable(){
        val s=state("send","stopped").put("mode","Croc")
        assertTrue(TransferLabels.message(s).contains("resume from History → Incoming"))
        assertTrue(TransferLabels.message(s).contains("reselect the exact same files"))
        s.put("text","generated text")
        assertTrue(TransferLabels.message(s).contains("Tap Resend to share the same text again"))
        assertFalse(TransferLabels.message(s).contains("reselect"))
        assertTrue(TransferLabels.canResend(s))
        s.remove("text")
        s.put("uris",org.json.JSONArray().put("content://example/picked-file"))
        assertTrue(TransferLabels.canResend(s))
        s.put("status","complete")
        assertFalse(TransferLabels.canResend(s))
    }
    @Test fun invalidContentAndTicketErrorsOfferTheActionThatCanResolveThem(){
        val changed=state("receive","interrupted").put("message","This code points to different files. Clear the transfer card and start a new receive.")
        assertFalse(TransferLabels.message(changed).contains("Resume"))
        val mismatch=state("receive","interrupted").put("message","This code didn’t provide a ticket for the saved files. Ask the sender to share the original files again, then enter their current EasySendMe code.")
        assertEquals("Receive interrupted · Different files",TransferLabels.title(mismatch))
        assertTrue(TransferLabels.message(mismatch).contains("Sender restarted"))
        val invalid=state("receive","interrupted").put("message","Sender did not supply a valid Sendme ticket")
        assertTrue(TransferLabels.message(invalid).contains("tap Start download"))
        assertFalse(TransferLabels.message(invalid).contains("tap Resume"))
        val space=state("receive","interrupted").put("message","Not enough free space for Sendme (needs 200.0 MiB; 150.0 MiB available). Switch to Croc instead, which only needs 100.0 MiB.")
        assertEquals("Not enough free space for Sendme (needs 200.0 MiB; 150.0 MiB available). Switch to Croc instead, which only needs 100.0 MiB.",TransferLabels.message(space))
    }
    @Test fun interruptedReceiveTitleAndConnectingPhaseShowSpecificReason(){
        val dns=state("receive","interrupted").put("mode","Croc").put("message","Relay DNS lookup failed for 1.getcroc.com — your network or hotspot DNS did not respond.")
        assertEquals("Receive interrupted · Relay DNS failed",TransferLabels.title(dns))
        val expired=state("receive","interrupted").put("mode","Croc").put("message","Paused connection expired after 7s without response")
        assertEquals("Receive interrupted · Paused connection expired",TransferLabels.title(expired))
        val eof=state("receive","interrupted").put("mode","Croc").put("message","Connection was closed unexpectedly by the sender or relay (EOF).")
        assertEquals("Receive interrupted · Connection dropped",TransferLabels.title(eof))
        val closed=state("receive","interrupted").put("mode","Croc").put("phase","Opening transfer channels").put("message","")
        assertEquals("Receive interrupted · App closed",TransferLabels.title(closed))
        assertTrue(TransferLabels.message(closed).contains("Opening transfer channels"))
        val senderMissing=state("receive","interrupted").put("mode","Croc").put("message","Did not reach the sender via Croc relay (4.getcroc.com) within 7s")
        assertEquals("Receive interrupted · Sender not responding",TransferLabels.title(senderMissing))
        val peerMissing=state("receive","interrupted").put("mode","Croc").put("message","Other device did not rejoin within 7s after the transfer was interrupted.")
        assertEquals("Receive interrupted · Sender not responding",TransferLabels.title(peerMissing))
        val peerStop=state("receive","interrupted").put("mode","Croc").put("message","Transfer was stopped by the other device.")
        assertEquals("Receive interrupted · Stopped by peer",TransferLabels.title(peerStop))
        val connecting=state("receive","running","Connecting to relay").put("mode","Croc").put("relayHost","1.getcroc.com")
        assertEquals("Connecting to relay",TransferLabels.title(connecting))
        assertTrue(TransferLabels.message(connecting).contains("1.getcroc.com"))
        assertTrue(TransferLabels.message(connecting).contains("Keep the sender sharing"))
        val connectingSend=state("send","running","Connecting to relay").put("mode","EasySendMe").put("relayHost","2.getcroc.com")
        assertTrue(TransferLabels.message(connectingSend).contains("2.getcroc.com"))
        assertFalse(TransferLabels.message(connectingSend).contains("Keep the sender sharing"))
    }
    @Test fun easySendMeDistinguishesCrocLookupTimeoutFromNativeTicketTimeout(){
        val crocDns=TransferLabels.receiveTimeoutReason("EasySendMe","Resolving relay DNS","",false,"3.getcroc.com",crocLookup=true)
        assertTrue(crocDns.contains("3.getcroc.com"))
        assertEquals("Receive interrupted · Relay DNS failed",TransferLabels.title(state("receive","interrupted").put("message",crocDns)))
        val crocRelay=TransferLabels.receiveTimeoutReason("EasySendMe","Connecting to relay","Getting ticket through Croc · Connecting to relay",false,"3.getcroc.com",crocLookup=true)
        assertTrue(crocRelay.contains("within 7s"))
        assertTrue(crocRelay.contains("3.getcroc.com"))
        assertEquals("Receive interrupted · Connection timed out",TransferLabels.title(state("receive","interrupted").put("message",crocRelay)))
        val crocSender=TransferLabels.receiveTimeoutReason("EasySendMe","Waiting for sender","",false,"3.getcroc.com",crocLookup=true)
        assertTrue(crocSender.contains("sender did not join"))
        assertEquals("Receive interrupted · Sender not responding",TransferLabels.title(state("receive","interrupted").put("message",crocSender)))
        val nativeVerify=TransferLabels.receiveTimeoutReason("EasySendMe","Checking if ticket is valid…","Finding the sender",false,"",crocLookup=false)
        assertTrue(nativeVerify.contains("within 7s"))
        assertEquals("Receive interrupted · Sender not responding",TransferLabels.title(state("receive","interrupted").put("message",nativeVerify)))
    }
    @Test fun retainedPausedCrocBlocksDifferentTransfersUntilEnded(){
        val pausedCroc=state("receive","paused").put("mode","Croc").put("id","croc-1").put("connectionRetained",true)
        assertNull(TransferLabels.startRejectionReason(pausedCroc,JSONObject().put("id","croc-1").put("mode","Croc"),serviceBusy=true))
        val easy=JSONObject().put("id","easy-2").put("mode","EasySendMe")
        val rejection=TransferLabels.startRejectionReason(pausedCroc,easy,serviceBusy=true)
        assertNotNull(rejection)
        assertTrue(rejection!!.contains("End transfer"))
        assertFalse(TransferLabels.isPendingStartStale("easy-2",pausedCroc,serviceBusy=false,elapsedMs=1_500L))
        assertTrue(TransferLabels.isPendingStartStale("easy-2",pausedCroc,serviceBusy=false,elapsedMs=2_500L))
        assertFalse(TransferLabels.isPendingStartStale("easy-2",pausedCroc,serviceBusy=true,elapsedMs=5_000L))
    }
    @Test fun receiveTimeoutReasonReportsDynamicWaitDuration() {
        val reason = TransferLabels.receiveTimeoutReason("Croc", "Connecting to relay", "", false, "1.getcroc.com", waitSeconds = 30L)
        assertTrue(reason, reason.contains("within 30s"))
        assertFalse(reason, reason.contains("within 7s"))
    }
    @Test fun customRelayHintAppearsOnlyAfterRoomJoined(){
        val receiver=state("receive","running","Waiting for sender").put("mode","Croc")
            .put("customRelay","relay.example.com:9009").put("customRelayJoined",true)
        assertTrue(TransferLabels.message(receiver).contains("Waiting via custom relay relay.example.com:9009"))
        assertTrue(TransferLabels.message(receiver).contains("make sure the sender selected the same custom relay (and password)"))
        val notJoined=state("receive","running","Waiting for sender").put("mode","Croc")
            .put("customRelay","relay.example.com:9009").put("customRelayJoined",false)
        assertEquals("Joined the relay room; waiting for the sender to offer files.",TransferLabels.message(notJoined))
        val finding=state("receive","running","Finding sender").put("mode","Croc")
            .put("customRelay","relay.example.com:9009").put("customRelayJoined",true)
        assertFalse(TransferLabels.message(finding).contains("custom relay"))
        val sender=state("send","running","Waiting for receiver").put("mode","Croc")
            .put("customRelay","relay.example.com:9009").put("customRelayJoined",true)
        assertTrue(TransferLabels.message(sender).contains("Sending via custom relay relay.example.com:9009"))
        assertTrue(TransferLabels.message(sender).contains("make sure the receiver selected the same custom relay (and password)"))
        val senderNotJoined=state("send","running","Waiting for receiver").put("mode","Croc")
            .put("customRelay","relay.example.com:9009").put("customRelayJoined",false)
        assertFalse(TransferLabels.message(senderNotJoined).contains("custom relay"))
    }
    @Test fun publicRelayHintAppearsOnlyAfterRoomJoined(){
        val receiver=state("receive","running","Waiting for sender").put("mode","Croc")
            .put("publicRelay","1.getcroc.com:9009").put("publicRelayJoined",true)
        assertEquals("Waiting via public relay 1.getcroc.com:9009.",TransferLabels.message(receiver))
        val notJoined=state("receive","running","Waiting for sender").put("mode","Croc")
            .put("publicRelay","1.getcroc.com:9009").put("publicRelayJoined",false)
        assertEquals("Joined the relay room; waiting for the sender to offer files.",TransferLabels.message(notJoined))
        val sender=state("send","running","Waiting for receiver").put("mode","Croc")
            .put("publicRelay","1.getcroc.com:9009").put("publicRelayJoined",true)
        assertTrue(TransferLabels.message(sender).contains("Sending via public relay 1.getcroc.com:9009"))
        assertFalse(TransferLabels.message(sender).contains("custom relay"))
        val senderNotJoined=state("send","running","Waiting for receiver").put("mode","Croc")
            .put("publicRelay","1.getcroc.com:9009").put("publicRelayJoined",false)
        assertFalse(TransferLabels.message(senderNotJoined).contains("public relay"))
    }
    @Test fun pendingCrocRestartWaitsForTeardownBeforeOpeningResumePrompt() {
        val stopping = state("receive", "stopping").put("mode", "Croc").put("id", "croc-1").put("connectionRetained", true)
        assertEquals(TransferLabels.CrocRestartAction.KEEP_WAITING, TransferLabels.evaluatePendingCrocRestart("croc-1", stopping, serviceBusy = true))

        val stoppedNotIdleYet = state("receive", "paused").put("mode", "Croc").put("id", "croc-1").put("connectionRetained", false)
        assertEquals(TransferLabels.CrocRestartAction.KEEP_WAITING, TransferLabels.evaluatePendingCrocRestart("croc-1", stoppedNotIdleYet, serviceBusy = true))
        assertEquals(TransferLabels.CrocRestartAction.OPEN_PROMPT, TransferLabels.evaluatePendingCrocRestart("croc-1", stoppedNotIdleYet, serviceBusy = false))

        assertEquals(TransferLabels.CrocRestartAction.CLEAR, TransferLabels.evaluatePendingCrocRestart("croc-1", state("receive", "complete").put("id", "croc-1"), serviceBusy = false))
        assertEquals(TransferLabels.CrocRestartAction.CLEAR, TransferLabels.evaluatePendingCrocRestart("croc-1", stoppedNotIdleYet.put("id", "other"), serviceBusy = false))
    }
    @Test fun qrAutoHidesOnceBytesStartExceptBroadcast() {
        assertFalse(TransferLabels.shouldAutoHideQr(state("send", "running", "Waiting for receiver").put("mode", "Croc")))
        assertTrue(TransferLabels.shouldAutoHideQr(state("send", "running", "Transferring").put("mode", "Croc")))
        assertTrue(TransferLabels.shouldAutoHideQr(state("send", "running", "Waiting for receiver").put("mode", "EasySendMe").put("done", 128)))
        assertTrue(TransferLabels.shouldAutoHideQr(state("send", "running", "Transferring").put("mode", "Sendme").put("broadcast", false)))
        assertFalse(TransferLabels.shouldAutoHideQr(state("send", "running", "Transferring").put("mode", "Sendme").put("broadcast", true).put("done", 4096)))
    }
    @Test fun basicErrorTextCoversCrocConnectAndMissingSenderErrors() {
        assertEquals(
            "Code not found or expired. Check it and try again.",
            TransferLabels.basicErrorText(state("receive", "interrupted").put("message", "could not authenticate a sender")),
        )
        assertEquals(
            "Code not found or expired. Check it and try again.",
            TransferLabels.basicErrorText(state("receive", "interrupted").put("message", "No sender waiting on relay")),
        )
        assertEquals(
            "Couldn't connect. Make sure both devices are online and that you entered the full code exactly as shared.",
            TransferLabels.basicErrorText(state("receive", "interrupted").put("message", "could not connect to relay")),
        )
        assertEquals(
            "Couldn't connect. Make sure both devices are online and that you entered the full code exactly as shared.",
            TransferLabels.basicErrorText(state("receive", "interrupted").put("message", "Croc public relay for this code is temporarily failing")),
        )
        assertEquals(
            "Couldn't connect. Make sure both devices are online and that you entered the full code exactly as shared.",
            TransferLabels.basicErrorText(state("receive", "interrupted").put("message", "Croc public relays could not be reached")),
        )
    }

    @Test
    fun canOfferTryWithEsmRespectsPrivacyPinAndErrorGuards() {
        val failed = state("receive", "interrupted").put("mode", "Croc").put("message", "Timed out waiting for sender")
        assertTrue(TransferLabels.canOfferTryWithEsm(failed, isBasic = true, hasCustomRelay = false, enteredCode = "alpha-bravo-charlie"))
        assertTrue(TransferLabels.canOfferTryWithEsm(failed, isBasic = true, hasCustomRelay = true, enteredCode = "alpha-bravo-charlie"))
        assertTrue(TransferLabels.canOfferTryWithEsm(failed, isBasic = false, hasCustomRelay = false, enteredCode = "alpha-bravo-charlie"))
        assertFalse(TransferLabels.canOfferTryWithEsm(failed, isBasic = false, hasCustomRelay = true, enteredCode = "alpha-bravo-charlie"))

        assertFalse(TransferLabels.canOfferTryWithEsm(state("send", "interrupted").put("mode", "Croc"), false, false, "alpha-bravo-charlie"))
        assertFalse(TransferLabels.canOfferTryWithEsm(failed.put("localOnly", true), false, false, "alpha-bravo-charlie"))
        assertFalse(TransferLabels.canOfferTryWithEsm(state("receive", "interrupted").put("mode", "Croc").put("directLinkKind", "hotspot"), false, false, "alpha-bravo-charlie"))
        assertFalse(TransferLabels.canOfferTryWithEsm(state("receive", "interrupted").put("mode", "Croc").put("message", "Not enough storage space"), false, false, "alpha-bravo-charlie"))
        assertFalse(TransferLabels.canOfferTryWithEsm(state("receive", "interrupted").put("mode", "Croc").put("message", "Transfer cancelled"), false, false, "alpha-bravo-charlie"))
        assertFalse(TransferLabels.canOfferTryWithEsm(state("receive", "interrupted").put("mode", "Croc").put("message", "Sender sent different files"), false, false, "alpha-bravo-charlie"))
        assertFalse(TransferLabels.canOfferTryWithEsm(state("receive", "interrupted").put("mode", "Croc").put("message", "Another receiver already joined"), false, false, "alpha-bravo-charlie"))
        assertFalse(TransferLabels.canOfferTryWithEsm(state("receive", "interrupted").put("mode", "Croc"), false, false, "alpha-bravo-esm"))
        assertFalse(TransferLabels.canOfferTryWithEsm(state("receive", "interrupted").put("mode", "Croc"), false, false, "short"))
        assertFalse(TransferLabels.canOfferTryWithEsm(state("receive", "interrupted").put("mode", "Croc"), false, false, "https://getcroc.com/?code=alpha-bravo"))

        assertEquals(
            null,
            TransferLabels.esmFallbackNotice(state("receive", "complete")),
        )
        assertEquals(
            null,
            TransferLabels.esmFallbackNotice(state("receive", "running").put("esmFallbackWaitSeconds", 7)),
        )
        assertEquals(
            "Tip: You left out -esm, which added ~7s of waiting. Include the full code (ending in -esm) next time to connect right away.",
            TransferLabels.esmFallbackNotice(state("receive", "complete").put("esmFallbackWaitSeconds", 7)),
        )
    }
}
