package com.vinaywinai.databeam

import org.json.JSONObject

/** Presentation depends on direction: a stopped sender starts a new session. */
object TransferLabels {
    fun hasSendPayload(s:JSONObject)=s.optString("text").isNotEmpty() || (s.optJSONArray("uris")?.length() ?: 0)>0
    fun canResend(s:JSONObject)=s.optString("action")=="send" && s.optString("status") in listOf("paused","interrupted","stopped") && hasSendPayload(s)
    private fun senderRetry(s:JSONObject,selectionRetained:Boolean=false):String {
        if(s.optString("text").isNotEmpty())return "Tap Resend to share the same text again."
        val retry=if(hasSendPayload(s))"Tap Resend to share the same files again. Select any missing items if prompted."
            else if(selectionRetained)"To resume, send the same selected files or folder again."
            else "To resume, reselect the exact same files or folder and start a new transfer."
        val receiver=if(s.optString("mode")=="Croc" && s.optBoolean("browserSend"))"Share your new browser link or QR with the receiver."
            else if(s.optString("mode")=="Croc")"Share your current Croc code so the receiver can resume from History → Incoming."
            else "Share the new code or ticket with the receiver so they can continue using saved data."
        return "$retry $receiver"
    }
    fun broadcast(s:JSONObject)=s.optString("action")=="send" && s.optString("mode")=="Sendme" && s.optBoolean("broadcast")
    fun shouldAutoHideQr(s:JSONObject)=!broadcast(s) && (s.optString("phase")=="Transferring" || s.optLong("done")>0L)
    /** Custom relay endpoint once croc has actually joined its room; null before that. */
    private fun customRelayHint(s:JSONObject):String?=
        if(s.optString("mode")=="Croc" && s.optBoolean("customRelayJoined")) s.optString("customRelay").takeIf{it.isNotEmpty()} else null
    /** Public relay endpoint once croc has actually joined its room; null before that. */
    private fun publicRelayHint(s:JSONObject):String?=
        if(s.optString("mode")=="Croc" && s.optBoolean("publicRelayJoined")) s.optString("publicRelay").takeIf{it.isNotEmpty()} else null
    fun autoEnd(s:JSONObject)=s.optString("action")=="send" && s.optString("mode") in listOf("Sendme","EasySendMe") &&
        !broadcast(s) && s.optJSONObject("timing")?.optBoolean("complete")==true
    fun senderFinished(s:JSONObject)=s.optString("action")=="send" &&
        s.optString("phase")=="Waiting for receiver" && !s.optBoolean("troubleshooting") && !s.optBoolean("preparing") &&
        s.optJSONObject("timing")?.optBoolean("complete")==true && (s.optJSONObject("senderRoutes")?.length() ?: 0)==0
    fun sentAndSharing(s:JSONObject)=broadcast(s) && s.optString("status")=="running" && senderFinished(s)
    fun interruptedMessage(s:JSONObject):String {
        if(s.optString("action")=="send")return if(s.optString("phase")=="Waiting for receiver")
            "App closed while waiting for a receiver. ${senderRetry(s)}"
        else "Sharing stopped when the app closed. ${senderRetry(s)}"
        val phase=s.optString("phase").takeIf{it.isNotBlank() && it!="Transferring"}
        val reason=if(phase!=null)"DataBeam closed or was stopped by Android during step: $phase."
            else "DataBeam closed or was stopped by Android while transferring."
        return "$reason ${receiveRetry(s)}"
    }
    private fun receiveInterruptedReason(s:JSONObject):String? {
        val raw=s.optString("message")
        val lower=raw.lowercase()
        return when {
            lower.isBlank() || lower.startsWith("app closed") || lower.startsWith("app restarted") || lower.contains("stopped by android")->"App closed"
            lower.contains("network or vpn changed") || lower.contains("network changed")->"Network changed"
            lower.contains("paused connection")->"Paused connection expired"
            lower.contains("stopped by the other device") || lower.contains("ended by the other device")->"Stopped by peer"
            lower.contains("dns") || lower.contains("lookup ")->"Relay DNS failed"
            lower.contains("did not join") || lower.contains("did not reach the sender") || lower.contains("waiting for peer to rejoin") || lower.contains("did not rejoin") || lower.contains("room not found") || lower.contains("no response from the sender") || lower.contains("no response from sender") || lower.contains("could not reach the sendme sender") || lower.contains("stopped sharing")->"Sender not responding"
            lower.contains("secure channel") || lower.contains("code mismatch") || lower.contains("wrong password") || lower.contains("incorrect password") || lower.contains("pake")->"Code or handshake failed"
            lower.contains("background transfer time limit") || lower.contains("background execution time limit")->"Background limit"
            lower.contains("not enough") && lower.contains("space")->"Not enough storage"
            lower.contains("different files") || lower.contains("for the saved files") || lower.contains("saved files")->"Different files"
            lower.contains("verification failed")->"File verification failed"
            lower.contains("timed out") || lower.contains("timeout")->"Connection timed out"
            lower.contains("eof") || lower.contains("connection dropped") || lower.contains("closed unexpectedly") || lower.contains("connection reset") || lower.contains("relay closed")->"Connection dropped"
            lower.contains("unreachable") || lower.contains("no route") || lower.contains("connection refused")->"Network unreachable"
            else->null
        }
    }
    fun title(s:JSONObject):String {
        val receiving=s.optString("action")=="receive"
        return when(s.optString("status")) {
            "running"->when {
                s.optBoolean("troubleshooting")->"Checking public relays…"
                senderFinished(s)->"Sent"
                s.optString("phase")=="Transferring"->if(receiving)"Receiving" else "Sending"
                s.optString("phase")=="Waiting for receiver"->"Waiting for a receiver"
                else->s.optString("phase").ifEmpty{"Preparing transfer"}
            }
            "paused"->if(receiving)"Receive paused" else "Sharing paused"
            "interrupted"->if(receiving) receiveInterruptedReason(s)?.let{"Receive interrupted · $it"} ?: "Receive interrupted" else "Sharing stopped"
            "stopping"->if(receiving)"Pausing receive…" else "Stopping sharing…"
            "stopped"->"Sharing stopped"
            "complete"->if(receiving)"Received" else "Sent"
            else->"Preparing transfer"
        }
    }
    fun message(s:JSONObject,selectionRetained:Boolean=false):String {
        val receiving=s.optString("action")=="receive"
        val raw=s.optString("message")
        val relayHost=s.optString("relayHost")
        return when(s.optString("status")) {
            "paused"->if(receiving)receiveRetry(s) else senderRetry(s,selectionRetained)
            "stopped"->senderRetry(s,selectionRetained)
            "interrupted"->when {
                raw.startsWith("App restarted") || raw.startsWith("App closed") || raw.contains("stopped by Android",ignoreCase=true) || raw.isBlank()->interruptedMessage(s)
                raw.startsWith("Sharing stopped when the app closed.")->interruptedMessage(s)
                raw.contains("Clear the transfer card",ignoreCase=true) || raw.startsWith("Not enough ",ignoreCase=true)->raw
                raw.contains("didn’t provide a ticket for the saved files",ignoreCase=true)->"$raw\nTap Resume → Sender restarted once they share the original files again."
                receiving && (raw.contains("invalid ticket",ignoreCase=true) || raw.contains("did not supply",ignoreCase=true))->"$raw\nConfirm both devices use ${s.optString("mode")}. Paste the correct code or ticket, then tap Start download."
                receiving->"$raw\n${receiveRetry(s)}"
                else->"$raw\n${senderRetry(s,selectionRetained)}"
            }
            "complete"->if(receiving)if(raw in listOf("Complete",""))"Received successfully." else raw else "Sent successfully."
            "running"->when {
                s.optBoolean("troubleshooting")->"Checking which public relays are reachable. Please wait for the result."
                senderFinished(s)->if(broadcast(s))"Files sent successfully. Broadcast stays open for other receivers. Tap Stop sharing when finished."
                else "Files sent successfully. Ending sharing automatically."
                s.optString("phase")=="Waiting for receiver"->{
                    val base=if(s.optString("mode")=="Croc" && s.optBoolean("browserSend"))
                        "Share the browser link below or tap Show QR for the receiving device."
                    else
                        "On the receiving device, select ${s.optString("mode")}, choose Receive and enter this ${if(s.optString("mode")=="Sendme")"ticket" else "code"}."
                    customRelayHint(s)?.let{"$base\nSending via custom relay $it — make sure the receiver selected the same custom relay (and password)."}
                        ?: publicRelayHint(s)?.let{"$base\nSending via public relay $it."} ?: base
                }
                s.optString("phase") in listOf("Resolving relay DNS","Resolving relay DNS (DoH)")->
                    if(raw.isNotBlank()) raw else "Looking up Croc relay IP${if(relayHost.isNotEmpty())" ($relayHost)" else ""}…"
                s.optString("phase") in listOf("Connecting","Connecting to relay")->
                    if(raw.isNotBlank() && raw !in listOf("Preparing…","Complete")) raw
                    else if(receiving) "Connecting to Croc relay${if(relayHost.isNotEmpty())" ($relayHost)" else ""}. Keep the sender sharing."
                    else "Connecting to Croc relay${if(relayHost.isNotEmpty())" ($relayHost)" else ""}…"
                s.optString("phase")=="Finding sender"->"Connected to the Croc relay; waiting for the sender to join this code."
                s.optString("phase")=="Waiting for sender"->
                    customRelayHint(s)?.let{"Waiting via custom relay $it — make sure the sender selected the same custom relay (and password)."}
                        ?: publicRelayHint(s)?.let{"Waiting via public relay $it."}
                        ?: "Joined the relay room; waiting for the sender to offer files."
                s.optString("phase")=="Authenticating code"->"Sender found on relay; verifying the shared code."
                s.optString("phase")=="Opening transfer channels"->"Code verified; testing direct LAN/P2P and relay channels."
                s.optString("phase")=="Reading file list"->"Connected to sender; reading file list and checking saved data."
                s.optString("phase")=="Getting sender ticket"->"Getting the file ticket through Croc. Keep the sender sharing this code."
                s.optString("phase")=="Reconnecting to sender"->"Continuing with the saved ticket and data. If sharing ended or the sender restarted, tap Pause, then Resume → Sender restarted."
                s.optString("phase") in listOf("Verifying files","Verifying and saving","Saving files")->"Finishing file checks and saving. Wait for the saved location before opening the files."
                raw in listOf("Preparing…","Complete")->""
                else->raw
            }
            "stopping"->if(receiving)"Keeping partial data so you can resume." else "Closing the sharing session."
            else->raw
        }
    }
    private fun receiveRetry(s:JSONObject)=if(s.optString("mode")=="EasySendMe")
        "Saved data is kept. Tap Resume. Choose Resume session if the sender didn’t restart, or Sender restarted if they shared the same files again."
        else if(s.optString("mode")=="Sendme")"Saved data is kept. Tap Resume. Choose Resume session while it is still sharing, or Sender restarted after they share the same files again."
        else if(s.optBoolean("connectionRetained"))"Tap Resume to continue the current connection, or choose Sender restarted to enter a new code."
        else if(s.optJSONArray("payloadNames")?.length()?.let{it>0}==true)
            "Saved partial data is kept. Open History → Incoming and tap Resume, or ask the sender to share the same files again."
        else "Confirm the Croc code and ask the sender to keep sharing, then try Start download again."

    fun receiveTimeoutReason(
        mode:String,
        phase:String,
        stageDetail:String,
        retained:Boolean,
        relayHost:String="",
        crocLookup:Boolean=false,
        ticketGuidance:String="Could not verify the ticket. Ask the sender to restart sharing the same files and send their current code or ticket.",
        crocGuidance:String="Croc could not reconnect. Ask the sender to restart sharing the same files, then resume with their current code.",
        waitSeconds:Long=7L,
    ):String {
        val wait="${waitSeconds.coerceAtLeast(1L)}s"
        if(retained) {
            return "Paused connection expired after $wait without response (the relay or sender closed the paused socket). $crocGuidance"
        }
        if(mode=="Croc" || crocLookup) {
            val host=if(relayHost.isNotEmpty())" ($relayHost)" else ""
            val guidance=if(mode=="Croc") crocGuidance else ticketGuidance
            val reason=when(phase) {
                "Resolving relay DNS","Resolving relay DNS (DoH)"->
                    "Timed out resolving Croc relay DNS$host — local and fallback DNS did not respond."
                "Connecting to relay","Connecting",""->
                    if(mode=="Croc")
                        "Did not reach the sender via Croc relay$host within $wait (sender may have stopped sharing, used a different code, or still be retrying an earlier session — stop sharing on the sender and start Send again)."
                    else
                        "Did not reach Croc relay$host within $wait to fetch the Sendme ticket (network blocked relay access or relay timed out)."
                "Finding sender","Waiting for sender"->
                    if(mode=="Croc")
                        "Connected to relay$host, but the sender did not join within $wait (sender hasn't started sharing, wrong code, or sender is on a different/custom relay)."
                    else
                        "Connected to Croc relay$host, but the sender did not join this code within $wait (sender may be offline, still preparing files, or using a different code)."
                else->
                    if(mode=="Croc")
                        "Croc reconnect timed out after $wait during step: $phase."
                    else
                        "Timed out after $wait fetching the Sendme ticket through Croc during step: $phase."
            }
            return "$reason $guidance"
        }
        val reason=when(stageDetail) {
            "Sender reached. Reading the file list"->
                "Reached the sender, but timed out reading the file list."
            else->
                "No response from the sender within $wait for this ticket (sender may have stopped sharing or network blocked access)."
        }
        return "$reason $ticketGuidance"
    }

    fun startRejectionReason(current:JSONObject,next:JSONObject,serviceBusy:Boolean,basic:Boolean=false):String? {
        val resumesRetained=current.optBoolean("connectionRetained") &&
            next.optString("mode")=="Croc" &&
            current.optString("id")==next.optString("id") &&
            current.optString("status")=="paused"
        if(resumesRetained)return null
        if(current.optBoolean("connectionRetained")) {
            return if(basic) {
                "End the current paused transfer first (tap Stop) before starting a new transfer."
            } else {
                "End the current paused Croc transfer first (tap End transfer on the Transfer tab) before starting a new transfer."
            }
        }
        if(serviceBusy || current.optString("status") in listOf("running","stopping")) {
            return "Finish or stop the active transfer first."
        }
        return null
    }

    fun isPendingStartStale(pendingId:String,current:JSONObject,serviceBusy:Boolean,elapsedMs:Long):Boolean =
        pendingId.isNotEmpty() &&
            !serviceBusy &&
            current.optString("status") !in listOf("running","stopping") &&
            elapsedMs>2_000L

    enum class CrocRestartAction { CLEAR, KEEP_WAITING, OPEN_PROMPT }

    fun evaluatePendingCrocRestart(pendingId:String,state:JSONObject,serviceBusy:Boolean):CrocRestartAction {
        if(pendingId.isEmpty() || state.optString("id")!=pendingId)return CrocRestartAction.CLEAR
        val status=state.optString("status")
        if(status.isEmpty() || status=="complete")return CrocRestartAction.CLEAR
        return if(!serviceBusy && !state.optBoolean("connectionRetained") && status in listOf("paused","interrupted")) {
            CrocRestartAction.OPEN_PROMPT
        } else {
            CrocRestartAction.KEEP_WAITING
        }
    }

    /** Plain, jargon-free status titles for Basic mode. */
    fun basicTitle(s:JSONObject):String {
        val receiving=s.optString("action")=="receive"
        return when(s.optString("status")) {
            "running"->when {
                s.optBoolean("troubleshooting")->"Connecting…"
                senderFinished(s)->"Sent"
                s.optString("phase")=="Transferring"->if(receiving)"Receiving…" else "Sending…"
                s.optString("phase")=="Waiting for receiver"->"Waiting for the other device…"
                s.optString("phase") in listOf("Verifying files","Verifying and saving","Saving files")->"Saving files…"
                else->"Connecting…"
            }
            "paused"->if(receiving)"Transfer paused" else "Sharing stopped"
            "interrupted"->if(receiving) {
                if(isResumableBasicError(s))"Transfer paused" else "Couldn't finish"
            } else "Sharing stopped"
            "stopping"->if(receiving)"Pausing…" else "Stopping…"
            "stopped"->"Sharing stopped"
            "complete"->if(receiving)"Received" else "Sent"
            else->"Connecting…"
        }
    }

    /** Plain, jargon-free messages and ~7 core error texts for Basic mode. */
    fun basicMessage(s:JSONObject):String {
        val receiving=s.optString("action")=="receive"
        return when(s.optString("status")) {
            "complete"->if(receiving)"Download saved." else "Sent successfully."
            "paused"->if(receiving)"Transfer paused. Tap Continue to finish." else "Sharing stopped. Tap Send again to restart."
            "stopped"->if(receiving)"Transfer paused. Tap Continue to finish." else "Sharing stopped. Tap Send again to restart."
            "interrupted"->basicErrorText(s)
            "stopping"->if(receiving)"Saving progress so you can continue later." else "Stopping…"
            "running"->when {
                s.optBoolean("troubleshooting")->"Finding the best connection…"
                senderFinished(s)->if(broadcast(s))"Sent. Still sharing until you tap Cancel." else "Sent successfully."
                s.optString("phase")=="Waiting for receiver"->
                    if(s.optString("mode")=="Croc" && s.optBoolean("browserSend"))
                        "Share this link or QR code with the other device."
                    else if(broadcast(s))
                        "Anyone with this code can download until you tap Cancel."
                    else
                        "Read this code aloud, tap Copy, or show the QR. On the other device, open DataBeam → Receive."
                s.optString("phase") in listOf("Verifying files","Verifying and saving","Saving files")->"Almost done — saving your files."
                s.optString("phase")=="Transferring"->""
                else->"Connecting…"
            }
            else->""
        }
    }

    fun isResumableBasicError(s:JSONObject):Boolean {
        val lower=s.optString("message").lowercase()
        val nonResumable=(lower.contains("not enough") && lower.contains("space")) ||
            lower.contains("requires a relay password") ||
            lower.contains("different files") ||
            (lower.contains("verification failed") && !lower.contains("encryption verification") && !lower.contains("relay password")) ||
            lower.contains("another receiver") ||
            lower.contains("wrong password") || lower.contains("incorrect password") ||
            lower.contains("code mismatch") || lower.contains("encryption verification") ||
            lower.contains("invalid ticket") || lower.contains("room not found") ||
            lower.contains("not found") || lower.contains("expired") ||
            lower.contains("did not supply") ||
            lower.contains("dns") || lower.contains("lookup ") || lower.contains("offline") ||
            lower.contains("unreachable") || lower.contains("no route")
        return !nonResumable
    }

    fun basicErrorText(s:JSONObject):String {
        val receiving=s.optString("action")=="receive"
        val lower=s.optString("message").lowercase()
        return when {
            lower.contains("not enough") && lower.contains("space")->
                "Not enough storage space on this device."
            lower.contains("requires a relay password")->
                if(receiving)"This transfer uses a custom relay. Ask the sender to turn it off and send again, or switch to Advanced in Settings."
                else "This send uses a custom relay. Switch to Advanced in Settings."
            lower.contains("different files") || (lower.contains("verification failed") && !lower.contains("encryption verification") && !lower.contains("relay password"))->
                "Files didn't match. Ask the sender to start a new transfer."
            lower.contains("another receiver")->
                "This code is already being used by another device. Ask for a new code."
            lower.contains("dns") || lower.contains("lookup ") || lower.contains("offline") ||
                lower.contains("unreachable") || lower.contains("no route")->
                "No internet connection. Connect and try again."
            lower.contains("wrong password") || lower.contains("incorrect password") ||
                lower.contains("code mismatch") || lower.contains("encryption verification") ||
                lower.contains("invalid ticket") || lower.contains("room not found") ||
                lower.contains("not found") || lower.contains("expired") ||
                lower.contains("did not supply") || lower.contains("could not authenticate a sender") ||
                lower.contains("no sender")->
                "Code not found or expired. Check it and try again."
            lower.contains("app closed") || lower.contains("app restarted") ||
                lower.contains("stopped by android") || lower.contains("network changed") ||
                lower.contains("background") || lower.contains("dropped") ||
                lower.contains("eof") || lower.contains("connection reset") ||
                lower.contains("stopped by the other")->
                if(receiving)"Transfer paused. Tap Continue to finish." else "Sharing stopped. Tap Send again to restart."
            lower.contains("timed out") || lower.contains("timeout") ||
                lower.contains("did not join") || lower.contains("no response") ||
                lower.contains("could not reach") || lower.contains("could not be reached") ||
                lower.contains("could not connect") || lower.contains("connection refused") ||
                lower.contains("temporarily failing") || lower.contains("stopped sharing")->
                if(receiving)"Couldn't connect. Make sure both devices are online and that you entered the full code exactly as shared."
                else "Couldn't connect. Make sure both devices are online and try again."
            else->if(receiving)"Something went wrong. Please try again." else "Something went wrong. Tap Send again to retry."
        }
    }

    /** True when a failed Croc receive can safely offer a 1-click retry with `-esm`. */
    fun canOfferTryWithEsm(
        s: JSONObject,
        isBasic: Boolean,
        hasCustomRelay: Boolean,
        enteredCode: String,
    ): Boolean {
        if (s.optString("mode") != "Croc" ||
            s.optString("action") != "receive" ||
            s.optString("status") != "interrupted" ||
            s.optBoolean("localOnly") ||
            s.optString("directLinkKind").isNotEmpty()
        ) {
            return false
        }
        val lower = s.optString("message").lowercase()
        if ((lower.contains("not enough") && lower.contains("space")) ||
            lower.contains("cancelled") ||
            lower.contains("canceled") ||
            lower.contains("different files") ||
            lower.contains("another receiver")
        ) {
            return false
        }
        if (!isBasic && hasCustomRelay) return false
        return CrocResumeTimeout.canProbeEsmFallbackCode(enteredCode)
    }

    /** Post-transfer notice shown only when sequential `-esm` auto-fallback rescued a receive. */
    fun esmFallbackNotice(s: JSONObject): String? {
        if (s.optString("status") != "complete" || s.optString("action") != "receive") return null
        val secs = s.optInt("esmFallbackWaitSeconds", 0)
        if (secs <= 0) return null
        return "Tip: You left out -esm, which added ~${secs}s of waiting. Include the full code (ending in -esm) next time to connect right away."
    }

    /** True when a Sendme/EasySendMe failure indicates unreachable or down public relays. */
    fun isSendmeRelayDownError(raw:String):Boolean {
        val lower=raw.lowercase()
        val dnsFailure=lower.contains("no such host") ||
            lower.contains("could not resolve") ||
            lower.contains("cannot resolve") ||
            lower.contains("temporary failure in name resolution") ||
            lower.contains("server misbehaving") ||
            lower.contains("dns error") ||
            lower.contains("dns lookup failed") ||
            (lower.contains("lookup") && (lower.contains("getcroc") || lower.contains("i/o timeout")))
        if(dnsFailure)return true
        val relayFailure=lower.contains("iroh relay") ||
            lower.contains("relay server") ||
            lower.contains("relay connection") ||
            lower.contains("relay unavailable") ||
            lower.contains("relay error") ||
            lower.contains("could not connect to relay") ||
            lower.contains("failed to connect to relay") ||
            lower.contains("no relay") ||
            (lower.contains("relay") && (
                lower.contains("timed out") ||
                    lower.contains("timeout") ||
                    lower.contains("unreachable") ||
                    lower.contains("refused") ||
                    lower.contains("failed")
            ))
        return relayFailure ||
            lower.contains("derp") ||
            lower.contains("no route to host") ||
            lower.contains("network is down") ||
            lower.contains("network is unreachable") ||
            lower.contains("connection refused") ||
            lower.contains("failed to establish") ||
            lower.contains("could not connect to the other device")
    }
}
