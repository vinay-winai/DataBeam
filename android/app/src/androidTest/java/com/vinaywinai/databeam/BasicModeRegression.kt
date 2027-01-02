package com.vinaywinai.databeam

import android.app.Activity
import android.app.AlertDialog
import android.app.Dialog
import android.app.Instrumentation
import android.content.DialogInterface
import android.net.Uri
import android.os.Bundle
import android.view.View
import android.view.ViewGroup
import android.view.accessibility.AccessibilityNodeInfo
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

/**
 * End-to-end UI, copy, dialog, quick-action, and failover-guard checks running
 * strictly inside Basic mode (SettingsProfile.CASUAL) on the .preview package.
 */
object BasicModeRegression {
    private val BANNED_JARGON = listOf(
        "croc", "sendme", "easysendme", "derp", "2fa", "sas", "ticket", "broadcast", "pake",
    )

    fun run(runner: Instrumentation) {
        val c = runner.targetContext
        val settingsPrefs = c.getSharedPreferences("settings", 0)
        val transferPrefs = c.getSharedPreferences("transfer", 0)
        val pairingPrefs = c.getSharedPreferences("databeam_pairing", 0)
        val savedSettings = PrefsBackup(settingsPrefs)
        val savedTransfer = transferPrefs.getString("state", null)
        val savedPairing = PrefsBackup(pairingPrefs)
        val created = mutableListOf<Uri>()
        val sessions = mutableListOf<String>()
        val nonce = UUID.randomUUID().toString().replace("-", "").replace('f', 'x').take(8)
        var activity: MainActivity? = null
        var code = 0
        val result = Bundle()

        fun main(block: () -> Unit) = runner.runOnMain(block)
        fun field(name: String) = activity.mainField(name)
        fun find(view: View, test: (View) -> Boolean) = view.findView(test)
        fun screenshot(name: String) {
            runner.waitForIdleSync()
            Thread.sleep(300)
            runner.saveScreenshot(c.cacheDir, name)
        }

        fun collectVisibleText(root: View, out: MutableList<String>) {
            if (root.visibility != View.VISIBLE) return
            if (root is TextView) {
                val t = root.text?.toString()?.trim().orEmpty()
                if (t.isNotEmpty()) out.add(t)
            }
            if (root is ViewGroup) {
                for (i in 0 until root.childCount) {
                    collectVisibleText(root.getChildAt(i), out)
                }
            }
        }

        fun assertNoJargon(surface: String, texts: List<String>, allowWords: Set<String> = emptySet()) {
            val joined = texts.joinToString(" | ")
            val lower = joined.lowercase()
            for (term in BANNED_JARGON) {
                if (term in allowWords) continue
                check(!lower.contains(term)) {
                    "Basic $surface leaked '$term' in: $joined"
                }
            }
        }

        fun waitWindowText(expected: String, timeoutMs: Long = 5_000L): List<String> {
            val deadline = System.currentTimeMillis() + timeoutMs
            var seen = emptyList<String>()
            while (System.currentTimeMillis() < deadline) {
                val root = runner.uiAutomation.rootInActiveWindow
                if (root != null) {
                    val buf = mutableListOf<String>()
                    fun walk(node: AccessibilityNodeInfo) {
                        node.text?.toString()?.trim()?.takeIf(String::isNotEmpty)?.let(buf::add)
                        for (i in 0 until node.childCount) {
                            node.getChild(i)?.let(::walk)
                        }
                    }
                    walk(root)
                    seen = buf
                    if (buf.any { it.contains(expected, ignoreCase = true) }) return buf
                }
                Thread.sleep(60)
            }
            error("Timed out waiting for dialog text '$expected' (seen=$seen)")
        }

        fun clickDialogButton(label: String, timeoutMs: Long = 5_000L) {
            val deadline = System.currentTimeMillis() + timeoutMs
            var seen = emptyList<String>()
            while (System.currentTimeMillis() < deadline) {
                val root = runner.uiAutomation.rootInActiveWindow
                if (root != null) {
                    val hits = root.findAccessibilityNodeInfosByText(label).orEmpty()
                    seen = hits.mapNotNull { it.text?.toString() }
                    val hit = hits.firstOrNull {
                        it.text?.toString()?.equals(label, ignoreCase = true) == true && it.isClickable
                    }
                    if (hit != null && hit.performAction(AccessibilityNodeInfo.ACTION_CLICK)) {
                        runner.waitForIdleSync()
                        return
                    }
                }
                Thread.sleep(60)
            }
            error("Missing dialog button '$label' (seen=$seen)")
        }

        if (TransferService.isBusy() || TransferService.state(c).optString("status") in listOf("running", "stopping")) {
            result.putString("error", "A user transfer is active")
            runner.finish(1, result)
            return
        }
        try {
            // 1. Fresh install onboarding chooser -> choose Basic.
            settingsPrefs.edit().clear().commit()
            TransferService.clearState(c, sync = true)
            AppSettings.resetCacheForTests()
            activity = runner.launchMainActivity()
            runner.waitForIdleSync()
            main {
                val gate = field("onboardingGate") as View
                check(gate.visibility == View.VISIBLE) { "Fresh install should show onboarding chooser" }
                val texts = mutableListOf<String>()
                collectVisibleText(gate, texts)
                check(texts.any { it.contains("Choose how DataBeam looks") }) { "Missing onboarding title: $texts" }
                check(texts.any { it.contains("switch anytime in Settings", ignoreCase = true) }) {
                    "Onboarding chooser should mention switching later in Settings: $texts"
                }
                check(texts.contains("Basic") && texts.contains("Recommended default") && texts.contains("Advanced")) {
                    "Onboarding cards missing expected labels: $texts"
                }
                val basicCard = find(gate) { v ->
                    v.isClickable && v is ViewGroup && v.findView { it is TextView && it.text.toString() == "Basic" } != null
                } ?: error("Basic onboarding card not found")
                val basicCardTexts = mutableListOf<String>()
                collectVisibleText(basicCard, basicCardTexts)
                assertNoJargon("Onboarding Basic card", basicCardTexts)
            }
            screenshot("basic-onboarding.png")
            main {
                val gate = field("onboardingGate") as View
                val basicCard = find(gate) { v ->
                    v.isClickable && v is ViewGroup && v.findView { it is TextView && it.text.toString() == "Basic" } != null
                } ?: error("Basic onboarding card not found")
                basicCard.performClick()
                check(AppSettings.hasChosenProfile(c)) { "Choosing Basic should persist profile choice" }
                check(AppSettings.isBasicProfile(c)) { "Expected Basic profile active" }
                check((field("onboardingGate") as View).visibility == View.GONE) {
                    "Onboarding gate should hide after choosing Basic"
                }
                check(navigationButton(activity, "transfer").visibility == View.GONE) {
                    "Transfer tab should stay hidden in Basic"
                }
            }
            runner.waitForIdleSync()

            // 2. Clean copy sweep across Send, Receive, Settings, and Quick actions.
            val sendTexts = mutableListOf<String>()
            val receiveTexts = mutableListOf<String>()
            val settingsTexts = mutableListOf<String>()
            val quickTexts = mutableListOf<String>()
            main {
                navigationButton(activity, "send").performClick()
                collectVisibleText(activity!!.window.decorView, sendTexts)
                assertNoJargon("Send", sendTexts)
                check((field("basicCustomCodeToggle") as Button).visibility == View.VISIBLE) {
                    "Basic Send should show Use a custom code toggle"
                }
                check((field("sendCodeRow") as View).visibility == View.GONE) {
                    "Custom code row should start collapsed in Basic"
                }
                (field("sendCode") as EditText).setText("keep-this-code")
                (field("basicCustomCodeToggle") as Button).performClick()
                check((field("sendCodeRow") as View).visibility == View.VISIBLE) {
                    "Expanding custom code toggle should reveal input"
                }
                check((field("sendCode") as EditText).text.toString() == "keep-this-code") {
                    "Expanding custom code toggle overwrote saved custom code"
                }
                check((field("verifySasSendChoice") as View).visibility == View.GONE) {
                    "SAS/2FA checkbox must stay hidden in Basic"
                }
                (field("basicCustomCodeToggle") as Button).performClick()

                navigationButton(activity, "receive").performClick()
                collectVisibleText(activity!!.window.decorView, receiveTexts)
                assertNoJargon("Receive", receiveTexts)
                check((field("verifySasReceiveChoice") as View).visibility == View.GONE) {
                    "Receive SAS/2FA checkbox must stay hidden in Basic"
                }

                navigationButton(activity, "settings").performClick()
                collectVisibleText(activity!!.window.decorView, settingsTexts)
                assertNoJargon("Settings", settingsTexts)
                check(settingsTexts.any { it.contains("App mode") }) { "Settings missing App mode" }
                check(settingsTexts.none { it.contains("Transfers & routing") }) {
                    "Basic Settings should hide Transfers & routing"
                }
                check(settingsTexts.none { it.contains("Relays & diagnostics") }) {
                    "Basic Settings should hide Relays & diagnostics"
                }

                navigationButton(activity, "send").performClick()
                (field("quickEdgeHandle") as View).performClick()
                val drawer = field("quickPanel") as Dialog
                collectVisibleText(drawer.window!!.decorView, quickTexts)
                assertNoJargon("Quick actions", quickTexts)
                check(quickTexts.any { it.contains("Send to web browser") }) { "Missing Basic web browser quick action" }
                check(quickTexts.any { it.contains("Send to multiple people") }) { "Missing Basic group share quick action" }
            }
            screenshot("basic-qa.png")
            main {
                val drawer = field("quickPanel") as Dialog
                // Tap group share -> verify internal mode switches to Sendme broadcast while copy stays clean.
                val groupRow = find(drawer.window!!.decorView) {
                    it is TextView && it.text.toString() == "Send to multiple people"
                }?.let { ((it.parent as? View)?.parent as? View) ?: it } ?: error("Missing group share row")
                groupRow.performClick()
                check((activity as MainActivity).selectedMode() == "Sendme") {
                    "Group share quick action should select Sendme internally"
                }
                val afterGroupTexts = mutableListOf<String>()
                collectVisibleText(activity!!.window.decorView, afterGroupTexts)
                assertNoJargon("Send (group share)", afterGroupTexts)

                // Re-open Quick actions -> Send to web browser -> quickBack returns cleanly to EasySendMe.
                (field("quickEdgeHandle") as View).performClick()
                val drawer2 = field("quickPanel") as Dialog
                val browserRow = find(drawer2.window!!.decorView) {
                    it is TextView && it.text.toString() == "Send to web browser"
                }?.let { ((it.parent as? View)?.parent as? View) ?: it } ?: error("Missing web browser row")
                browserRow.performClick()
                check((activity as MainActivity).selectedMode() == "Croc") {
                    "Web browser quick action should select Croc internally"
                }
                val afterBrowserTexts = mutableListOf<String>()
                collectVisibleText(activity!!.window.decorView, afterBrowserTexts)
                assertNoJargon("Send (web browser)", afterBrowserTexts)

                val quickBack = field("quickBack") as View
                check(quickBack.visibility == View.VISIBLE) {
                    "Back button should be visible to exit Basic quick actions"
                }
                quickBack.performClick()
                check((activity as MainActivity).selectedMode() == "EasySendMe") {
                    "Back from Basic quick action should restore EasySendMe"
                }
                check(!(field("browserSend") as Boolean)) {
                    "Back from web browser quick action should clear browserSend"
                }

                // Leftover non-default engine with no active quick action resets on Send tab tap.
                (activity as MainActivity).selectMode("Croc")
                navigationButton(activity, "send").performClick()
                check((activity as MainActivity).selectedMode() == "EasySendMe") {
                    "Tapping Send tab in Basic should reset leftover tool back to EasySendMe"
                }
            }

            // 3. Basic History cards and detail dialogs.
            val recvDoneId = UUID.randomUUID().toString()
            val recvPausedId = UUID.randomUUID().toString()
            val sendTextId = UUID.randomUUID().toString()
            val sendFailId = UUID.randomUUID().toString()
            sessions.addAll(listOf(recvDoneId, recvPausedId, sendTextId, sendFailId))
            val now = System.currentTimeMillis()
            val fixtureUri = c.insertDownloadsTextFixture("basic-src-$nonce.txt", "basic fixture", created = created)
            TransferCleanup.record(
                c,
                JSONObject().put("id", recvDoneId).put("action", "receive").put("mode", "Croc")
                    .put("crocWrapper", "basic-wrap-$nonce").put("saveFolder", "")
                    .put("workingCleaned", true).put("updatedAt", now),
                "complete",
            )
            TransferCleanup.record(
                c,
                JSONObject().put("id", recvPausedId).put("action", "receive").put("mode", "Croc")
                    .put("payloadNames", JSONArray().put("basic-paused-$nonce.bin"))
                    .put("message", "wrong password").put("updatedAt", now - 1000),
                "interrupted",
            )
            TransferCleanup.record(
                c,
                JSONObject().put("id", sendTextId).put("action", "send").put("mode", "Croc")
                    .put("isText", true).put("text", "Basic test note $nonce")
                    .put("textPreview", "Basic test note $nonce").put("updatedAt", now - 2000),
                "complete",
            )
            TransferCleanup.record(
                c,
                JSONObject().put("id", sendFailId).put("action", "send").put("mode", "EasySendMe")
                    .put("uris", JSONArray().put(fixtureUri.toString()))
                    .put("payloadNames", JSONArray().put("basic-src-$nonce.txt"))
                    .put("message", "network changed").put("updatedAt", now - 3000),
                "interrupted",
            )

            main {
                navigationButton(activity, "history").performClick()
                (field("historyReceiveTab") as Button).performClick()
                val list = field("historyList") as LinearLayout
                val recvHistoryTexts = mutableListOf<String>()
                collectVisibleText(list, recvHistoryTexts)
                // Route labels intentionally match Advanced mode (including "DERP relay").
                assertNoJargon("History (incoming)", recvHistoryTexts, allowWords = setOf("derp"))
                check(find(list) { it is Button && it.text.toString() == "Unwrap" } == null) {
                    "Basic History should hide Unwrap button"
                }
                check(find(list) { it is Button && it.text.toString() == "Clear" } == null) {
                    "Basic History should use Remove instead of Clear"
                }
                check(find(list) { it is Button && it.text.toString() == "Remove" } != null) {
                    "Basic History missing Remove button"
                }
                check(recvHistoryTexts.any { it.contains("Code not found or expired") }) {
                    "Expected plain Basic error on incoming card: $recvHistoryTexts"
                }
                // Click interrupted incoming card -> verify Basic dialog labels.
                val pausedCard = find(list) { v ->
                    v.isClickable && v is ViewGroup &&
                        v.findView { it is TextView && it.text.toString().contains("basic-paused-$nonce.bin") } != null
                } ?: error("Paused incoming card not found")
                pausedCard.performClick()
            }
            val recvDialogTexts = waitWindowText("Continue")
            assertNoJargon("History receive dialog", recvDialogTexts, allowWords = setOf("derp"))
            check(recvDialogTexts.any { it.equals("Remove", ignoreCase = true) }) { "Receive dialog should say Remove: $recvDialogTexts" }
            check(recvDialogTexts.none { it.equals("Resume", ignoreCase = true) || it.contains("Discard partial") }) {
                "Receive dialog leaked Advanced actions: $recvDialogTexts"
            }
            screenshot("basic-history-receive.png")
            clickDialogButton("Close")

            main {
                (field("historySendTab") as Button).performClick()
                val list = field("historyList") as LinearLayout
                val sendHistoryTexts = mutableListOf<String>()
                collectVisibleText(list, sendHistoryTexts)
                assertNoJargon("History (outgoing)", sendHistoryTexts, allowWords = setOf("derp"))
                check(sendHistoryTexts.any { it.contains("Sharing stopped") }) {
                    "Expected plain Basic error on outgoing card: $sendHistoryTexts"
                }
                val textCard = find(list) { v ->
                    v.isClickable && v is ViewGroup &&
                        v.findView { it is TextView && it.text.toString().contains("Basic test note $nonce") } != null
                } ?: error("Completed text send card not found")
                textCard.performClick()
            }
            val sendDialogTexts = waitWindowText("Basic test note $nonce")
            assertNoJargon("History send dialog", sendDialogTexts, allowWords = setOf("derp"))
            check(sendDialogTexts.none { it.equals("Resend", ignoreCase = true) || it.equals("Clear", ignoreCase = true) }) {
                "Send dialog leaked Advanced labels: $sendDialogTexts"
            }
            clickDialogButton("Close")

            // 4. Secondary dialogs: showQr, showResume (Croc retained & EasySendMe no-ticket), discovery picker, peer picker, fallback guard.
            val busyField = TransferService::class.java.getDeclaredField("busy").apply { isAccessible = true }
            val busyFlag = busyField.get(null) as java.util.concurrent.atomic.AtomicBoolean
            main {
                busyFlag.set(true)
                try {
                    val qrState = JSONObject().put("id", UUID.randomUUID().toString())
                        .put("action", "send").put("mode", "Croc").put("code", "1234-test-basic")
                        .put("browserSend", true).put("status", "running")
                    TransferService.saveState(c, qrState, sync = true)
                    (activity as MainActivity).showQr()
                    val qrDialog = field("qrDialog") as AlertDialog
                    val qrTexts = mutableListOf<String>()
                    collectVisibleText(qrDialog.window!!.decorView, qrTexts)
                    check(qrTexts.any { it == "Share QR" }) { "Basic QR title should be Share QR: $qrTexts" }
                    assertNoJargon("QR dialog", qrTexts)
                    qrDialog.dismiss()

                    val retainedState = JSONObject().put("id", UUID.randomUUID().toString())
                        .put("action", "receive").put("mode", "Croc").put("code", "1234-test-basic")
                        .put("connectionRetained", true).put("status", "paused")
                    TransferService.saveState(c, retainedState, sync = true)
                    (activity as MainActivity).showResume()
                    val resDialog = field("resumeDialog") as AlertDialog
                    val resTexts = mutableListOf<String>()
                    collectVisibleText(resDialog.window!!.decorView, resTexts)
                    check(resTexts.any { it == "Continue download" }) { "Basic resume title mismatch: $resTexts" }
                    check(resDialog.getButton(DialogInterface.BUTTON_NEUTRAL).text.toString() == "Continue") {
                        "Basic resume neutral button should be Continue"
                    }
                    assertNoJargon("Resume dialog (retained)", resTexts)
                } finally {
                    busyFlag.set(false)
                }
            }
            screenshot("basic-resume-dialog.png")
            main {
                (field("resumeDialog") as? AlertDialog)?.dismiss()

                val noTicketState = JSONObject().put("id", UUID.randomUUID().toString())
                    .put("action", "receive").put("mode", "EasySendMe").put("code", "1234-test-esm")
                    .put("connectionRetained", false).put("status", "interrupted")
                TransferService.saveState(c, noTicketState, sync = true)
                (activity as MainActivity).showResume()
                val resDialog = field("resumeDialog") as AlertDialog
                val resTexts = mutableListOf<String>()
                collectVisibleText(resDialog.window!!.decorView, resTexts)
                check(resTexts.any { it == "Continue download" }) { "Basic EasySendMe resume title mismatch: $resTexts" }
                assertNoJargon("Resume dialog (no ticket)", resTexts)
                resDialog.dismiss()

                // Discovery mode picker in Basic.
                (activity as MainActivity).showDiscoveryModePicker()
            }
            val discTexts = waitWindowText("Visible to nearby")
            assertNoJargon("Discovery picker", discTexts)
            check(discTexts.any { it == "My devices only" } && discTexts.any { it == "Everyone nearby (15 min)" }) {
                "Basic discovery picker labels missing: $discTexts"
            }
            clickDialogButton("Cancel")

            var savedSnapshot: JSONObject? = null
            var savedLastSnapshotMs = 0L
            main {
                // Active offer peer picker empty-device sheet in Basic.
                busyFlag.set(true)
                val offerState = JSONObject().put("id", UUID.randomUUID().toString())
                    .put("action", "send").put("mode", "Croc").put("code", "1234-offer-basic")
                    .put("status", "running")
                TransferService.saveState(c, offerState, sync = true)
                pairingPrefs.edit().clear().commit()
                val ps = (activity as MainActivity).pairingState
                savedSnapshot = ps.snapshot
                savedLastSnapshotMs = ps.lastSnapshotMs
                ps.snapshot = JSONObject()
                ps.lastSnapshotMs = android.os.SystemClock.elapsedRealtime() + 60_000L
                (activity as MainActivity).openActiveOfferPeerPicker()
            }
            val peerTexts = try {
                waitWindowText("No saved or nearby devices found yet.")
            } finally {
                main {
                    val ps = (activity as MainActivity).pairingState
                    savedSnapshot?.let { ps.snapshot = it }
                    ps.lastSnapshotMs = savedLastSnapshotMs
                }
                busyFlag.set(false)
            }
            assertNoJargon("Peer picker", peerTexts)
            check(peerTexts.any { it.equals("Add device", ignoreCase = true) }) { "Basic peer picker should say Add device: $peerTexts" }
            clickDialogButton("Close")

            // Missing-source fallback guard returns false cleanly without starting a transfer.
            main {
                val missing = JSONObject().put("id", UUID.randomUUID().toString())
                    .put("mode", "Sendme").put("action", "send")
                    .put("uris", JSONArray().put("content://com.vinaywinai.databeam.missing/file.bin"))
                    .put("sourceNames", JSONArray().put("missing.bin"))
                val method = MainActivity::class.java
                    .getDeclaredMethod("launchBasicCrocFallback", JSONObject::class.java, String::class.java)
                    .apply { isAccessible = true }
                val started = method.invoke(activity, missing, "Trying backup route…") as Boolean
                check(!started) { "launchBasicCrocFallback should refuse missing source URIs" }
                check(!TransferService.isBusy()) { "Fallback refusal must not start TransferService" }
            }

            // Guardrail 0: Basic transfer action buttons sit outside the status card.
            main {
                val doneSendId = UUID.randomUUID().toString()
                sessions.add(doneSendId)
                navigationButton(activity, "send").performClick()
                val doneSend = JSONObject().put("id", doneSendId)
                    .put("action", "send").put("mode", "EasySendMe").put("status", "complete")
                    .put("payloadNames", JSONArray().put("photo.jpg"))
                TransferService.saveState(c, doneSend, sync = true)
                activity.renderMain()
                val outside = field("basicTransferActions") as LinearLayout
                val card = field("transferCard") as LinearLayout
                val newBtn = field("newTransfer") as Button
                val openBtn = field("openReceived") as Button
                check(outside.visibility == View.VISIBLE && newBtn.parent === outside && newBtn.parent !== card) {
                    "Basic New transfer button must sit outside transferCard"
                }
                check(newBtn.text.toString() == "New transfer" && newBtn.visibility == View.VISIBLE) {
                    "Expected Basic 'New transfer' button, got '${newBtn.text}' vis=${newBtn.visibility}"
                }
                check(openBtn.visibility == View.GONE && (field("clearTransferNote") as View).visibility == View.GONE) {
                    "Completed send should show only New transfer without note"
                }
            }
            screenshot("basic-complete-send.png")
            main {
                val doneRecvId = UUID.randomUUID().toString()
                sessions.add(doneRecvId)
                navigationButton(activity, "receive").performClick()
                val doneRecv = JSONObject().put("id", doneRecvId)
                    .put("action", "receive").put("mode", "EasySendMe").put("status", "complete")
                    .put("payloadNames", JSONArray().put("report.pdf"))
                    .put("published", JSONObject().put("report.pdf", "content://media/external/downloads/1"))
                TransferService.saveState(c, doneRecv, sync = true)
                activity.renderMain()
                val outside = field("basicTransferActions") as LinearLayout
                val openBtn = field("openReceived") as Button
                val newBtn = field("newTransfer") as Button
                check(openBtn.parent === outside && openBtn.visibility == View.VISIBLE && openBtn.text.toString() == "Open folder") {
                    "Completed receive Open folder button must sit outside transferCard (got '${openBtn.text}' vis=${openBtn.visibility})"
                }
                check(newBtn.parent === outside && newBtn.visibility == View.VISIBLE && newBtn.text.toString() == "New transfer") {
                    "Completed receive New transfer button must sit outside transferCard"
                }
            }
            screenshot("basic-complete-receive.png")
            main {
                val pausedId = UUID.randomUUID().toString()
                sessions.add(pausedId)
                val pausedRecv = JSONObject().put("id", pausedId)
                    .put("action", "receive").put("mode", "EasySendMe").put("status", "paused")
                    .put("payloadNames", JSONArray().put("video.mp4"))
                    .put("done", 5_242_880L).put("total", 20_971_520L)
                TransferService.saveState(c, pausedRecv, sync = true)
                activity.renderMain()
                val outside = field("basicTransferActions") as LinearLayout
                val resumeBtn = field("resumeButton") as Button
                val newBtn = field("newTransfer") as Button
                check(resumeBtn.parent === outside && resumeBtn.visibility == View.VISIBLE && resumeBtn.text.toString() == "Continue") {
                    "Paused receive Continue button must sit outside transferCard"
                }
                check(newBtn.parent === outside && newBtn.visibility == View.VISIBLE && newBtn.text.toString() == "New transfer") {
                    "Paused receive New transfer button must sit outside transferCard"
                }
            }
            screenshot("basic-paused-receive.png")
            busyFlag.set(true)
            try {
                main {
                    val activeSendId = UUID.randomUUID().toString()
                    sessions.add(activeSendId)
                    navigationButton(activity, "send").performClick()
                    val activeSend = JSONObject().put("id", activeSendId)
                        .put("action", "send").put("mode", "EasySendMe").put("status", "running")
                        .put("phase", "Waiting for receiver").put("code", "blue-river-oak-esm")
                        .put("payloadNames", JSONArray().put("photo.jpg"))
                    TransferService.saveState(c, activeSend, sync = true)
                    activity.renderMain()
                    val outside = field("basicTransferActions") as LinearLayout
                    val pauseBtn = field("pause") as Button
                    check(pauseBtn.parent === outside && pauseBtn.visibility == View.VISIBLE && pauseBtn.text.toString() == "Cancel") {
                        "Active Basic send Cancel button must sit outside transferCard"
                    }
                }
                screenshot("basic-active-send.png")
                main {
                    val activeRecvId = UUID.randomUUID().toString()
                    sessions.add(activeRecvId)
                    navigationButton(activity, "receive").performClick()
                    val activeRecv = JSONObject().put("id", activeRecvId)
                        .put("action", "receive").put("mode", "EasySendMe").put("status", "running")
                        .put("phase", "Transferring").put("payloadNames", JSONArray().put("video.mp4"))
                        .put("done", 10_485_760L).put("total", 20_971_520L).put("speed", 2_097_152.0)
                    TransferService.saveState(c, activeRecv, sync = true)
                    activity.renderMain()
                    val outside = field("basicTransferActions") as LinearLayout
                    val pauseBtn = field("pause") as Button
                    check(pauseBtn.parent === outside && pauseBtn.visibility == View.VISIBLE && pauseBtn.text.toString() == "Pause") {
                        "Active Basic receive Pause button must sit outside transferCard"
                    }
                }
                screenshot("basic-active-receive.png")
            } finally {
                busyFlag.set(false)
            }
            main {
                // Guardrail 0b: slow-relay hint hides at >= 50% progress, warns & confirms when done > 0.
                navigationButton(activity, "send").performClick()
                val slowId = UUID.randomUUID().toString()
                sessions.add(slowId)
                val highProgSlow = JSONObject().put("id", slowId)
                    .put("action", "send").put("mode", "EasySendMe").put("status", "running")
                    .put("phase", "Transferring").put("done", 60L).put("total", 100L)
                    .put("slowRelayCrocHint", true)
                TransferService.saveState(c, highProgSlow, sync = true)
                busyFlag.set(true)
                try {
                    activity.renderMain()
                    check((field("slowRelayCard") as View).visibility == View.GONE) {
                        "Slow-relay card must stay hidden at >= 50% progress"
                    }
                    val lowProgSlow = JSONObject(highProgSlow.toString()).put("done", 20L)
                    TransferService.saveState(c, lowProgSlow, sync = true)
                    activity.renderMain()
                    check((field("slowRelayCard") as View).visibility == View.VISIBLE) {
                        "Slow-relay card should show below 50% progress"
                    }
                    val cardText = (field("slowRelayText") as TextView).text.toString()
                    check(cardText.contains("restarts from the beginning")) {
                        "Expected restart warning when done > 0, got: $cardText"
                    }
                    (activity as MainActivity).triggerBasicCrocSwitch(lowProgSlow)
                    val dlg = field("slowRelaySwitchDialog") as AlertDialog
                    check(dlg.isShowing) { "Expected confirmation dialog when switching with done > 0" }
                    check(dlg.getButton(DialogInterface.BUTTON_POSITIVE).text.toString() == "Start over")
                    check(dlg.getButton(DialogInterface.BUTTON_NEGATIVE).text.toString() == "Keep current")
                    TransferService.saveState(c, highProgSlow, sync = true)
                    activity.renderMain()
                    check(field("slowRelaySwitchDialog") == null) {
                        "Confirmation dialog should auto-dismiss once progress reaches 50%"
                    }
                } finally {
                    busyFlag.set(false)
                }

                // Guardrail 1: broadcast send never silently fails over or exposes Try faster route.
                navigationButton(activity, "send").performClick()
                val broadcastSlow = JSONObject().put("id", UUID.randomUUID().toString())
                    .put("action", "send").put("mode", "Sendme").put("broadcast", true)
                    .put("status", "running").put("slowRelayCrocHint", true)
                TransferService.saveState(c, broadcastSlow, sync = true)
                busyFlag.set(true)
                try {
                    activity.renderMain()
                    check((field("slowRelayCard") as View).visibility == View.GONE) {
                        "Broadcast send must hide Try faster route card"
                    }
                    (activity as MainActivity).triggerBasicCrocSwitch(broadcastSlow)
                    check(field("pendingBasicCrocSwitch") == null) {
                        "Broadcast send must refuse triggerBasicCrocSwitch"
                    }
                } finally {
                    busyFlag.set(false)
                }
                val broadcastFail = JSONObject().put("id", UUID.randomUUID().toString())
                    .put("action", "send").put("mode", "Sendme").put("broadcast", true)
                    .put("status", "interrupted").put("suggestCroc", true)
                    .put("uris", JSONArray().put(fixtureUri.toString()))
                    .put("sourceNames", JSONArray().put("basic-src-$nonce.txt"))
                TransferService.saveState(c, broadcastFail, sync = true)
                activity.renderMain()
                check((field("pendingStartId") as String).isEmpty()) {
                    "Broadcast send must not enqueue TransferService start"
                }
            }
            runner.waitForIdleSync()
            check(!TransferService.isBusy()) { "Broadcast send must not silently fail over to Croc" }

            main {
                // Guardrail 2: advertised EasySendMe send never silently fails over to Croc.
                val advertisedFail = JSONObject().put("id", UUID.randomUUID().toString())
                    .put("action", "send").put("mode", "EasySendMe").put("ticketAdvertised", true)
                    .put("code", "1234-custom-esm").put("status", "interrupted").put("suggestCroc", true)
                    .put("uris", JSONArray().put(fixtureUri.toString()))
                    .put("sourceNames", JSONArray().put("basic-src-$nonce.txt"))
                TransferService.saveState(c, advertisedFail, sync = true)
                activity.renderMain()
                check((field("pendingStartId") as String).isEmpty()) {
                    "Advertised EasySendMe send must not enqueue TransferService start"
                }
            }
            runner.waitForIdleSync()
            check(!TransferService.isBusy()) { "Advertised EasySendMe send must not silently fail over to Croc" }

            var expectedFallbackSession = ""
            main {
                // Real Basic failover: EasySendMe send (even with a custom code) before ticketAdvertised
                // automatically switches to Croc and starts TransferService with Basic defaults.
                val autoFailId = UUID.randomUUID().toString()
                sessions.add(autoFailId)
                val autoFail = JSONObject().put("id", autoFailId)
                    .put("action", "send").put("mode", "EasySendMe").put("ticketAdvertised", false)
                    .put("code", "1234-custom-esm").put("status", "interrupted").put("suggestCroc", true)
                    .put("uris", JSONArray().put(fixtureUri.toString()))
                    .put("sourceNames", JSONArray().put("basic-src-$nonce.txt"))
                TransferService.saveState(c, autoFail, sync = true)
                activity.renderMain()
                expectedFallbackSession = field("pendingStartId") as String
                check(expectedFallbackSession.isNotEmpty() && expectedFallbackSession != autoFailId) {
                    "Expected a new fallback Croc session start, got '$expectedFallbackSession'"
                }
                check((activity as MainActivity).selectedMode() == "Croc") {
                    "Basic EasySendMe relay-down should automatically switch to Croc"
                }
            }
            val startedDeadline = System.currentTimeMillis() + 8_000L
            var switchedState = TransferService.state(c)
            while (System.currentTimeMillis() < startedDeadline && switchedState.optString("id") != expectedFallbackSession) {
                Thread.sleep(100)
                switchedState = TransferService.state(c)
            }
            check(switchedState.optString("id") == expectedFallbackSession && switchedState.optString("mode") == "Croc" && switchedState.optString("action") == "send") {
                "Auto-failover did not start expected Croc session $expectedFallbackSession: $switchedState"
            }
            check(!switchedState.optString("code").endsWith("-esm")) {
                "Auto-failover Croc send must not inherit EasySendMe -esm code: ${switchedState.optString("code")}"
            }
            check(switchedState.optString("crocRoutePreference") == CrocRoutePreference.PREFER_RELAY_KEEP_LAN.name) {
                "Auto-failover Croc send must keep PREFER_RELAY_KEEP_LAN: $switchedState"
            }
            check(!switchedState.optBoolean("confirmSas")) {
                "Auto-failover Croc send must keep SAS off in Basic"
            }
            assertNoJargon("Auto-failover live card", listOf(TransferLabels.basicTitle(switchedState), TransferLabels.basicMessage(switchedState)))
            sessions.add(expectedFallbackSession)
            stopTransferIfBusy(c)

            result.putString("status", "PASS_BASIC_MODE_REGRESSION")
        } catch (e: Throwable) {
            code = 1
            result.putString("error", e.stackTraceToString())
        } finally {
            stopTransferIfBusy(c)
            created.forEach { runCatching { c.contentResolver.delete(it, null, null) } }
            c.cleanupTestSessions(sessions)
            restoreTransferState(c, savedTransfer)
            savedPairing.restore()
            savedSettings.restore()
            AppSettings.resetCacheForTests()
            activity?.finish()
        }
        runner.finish(code, result)
    }
}
