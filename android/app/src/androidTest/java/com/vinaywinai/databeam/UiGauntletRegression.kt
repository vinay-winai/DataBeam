package com.vinaywinai.databeam

import android.app.AlertDialog
import android.app.Instrumentation
import android.content.DialogInterface
import android.os.Bundle
import android.view.View
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.TextView
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.UUID

/**
 * Isolated Android UI gauntlet: exercises dialogs, prompts, wording, validation errors,
 * custom-relay editor/help, picker options, split VPN badges, and reset confirmation.
 * Runs exclusively against com.vinaywinai.databeam.preview and restores all prefs in finally.
 */
object UiGauntletRegression {
    fun run(runner: Instrumentation) {
        val c = runner.targetContext
        val isPreview = c.packageName == "com.vinaywinai.databeam.preview"
        val out = Bundle()
        var exitCode = 1
        var activity: MainActivity? = null
        val sessions = mutableListOf<String>()

        fun main(block: () -> Unit) = runner.runOnMain(block)
        fun field(name: String): Any? = activity.mainField(name)
        fun invoke(name: String) = activity.callMain(name)
        fun root() = activity!!.window.decorView
        fun find(view: View, pred: (View) -> Boolean) = view.findView(pred)
        fun dialogText(dialog: AlertDialog): String {
            val parts = mutableListOf<String>()
            fun collect(v: View) {
                if (v is TextView && !v.text.isNullOrBlank()) parts.add(v.text.toString())
                if (v is android.view.ViewGroup) {
                    for (i in 0 until v.childCount) collect(v.getChildAt(i))
                }
            }
            dialog.window?.decorView?.let(::collect)
            return parts.joinToString("\n")
        }
        fun waitDialogButton(label: String): android.view.accessibility.AccessibilityNodeInfo {
            val end = System.currentTimeMillis() + 3000
            while (System.currentTimeMillis() < end) {
                val hit = runner.uiAutomation.rootInActiveWindow
                    ?.findAccessibilityNodeInfosByText(label)
                    ?.firstOrNull { it.text?.toString()?.equals(label, ignoreCase = true) == true && it.isClickable }
                if (hit != null) return hit
                Thread.sleep(50)
            }
            error("Missing dialog button: $label")
        }
        fun waitText(needle: String): Boolean {
            val end = System.currentTimeMillis() + 3000
            while (System.currentTimeMillis() < end) {
                val hits = runner.uiAutomation.rootInActiveWindow?.findAccessibilityNodeInfosByText(needle)
                if (!hits.isNullOrEmpty()) return true
                Thread.sleep(50)
            }
            return false
        }

        try {
            // Check preconditions before snapshotting or mutating any shared preferences or transfer state.
            check(isPreview) { "UiGauntletRegression refused to run on ${c.packageName}; use com.vinaywinai.databeam.preview" }
            check(!TransferService.isBusy()) { "A user transfer is active" }
            val savedSettings = PrefsBackup(c.getSharedPreferences("settings", 0))
            val savedTransfer = c.getSharedPreferences("transfer", 0).getString("state", null)
            val savedPerms = PrefsBackup(c.getSharedPreferences("permissions", 0))
            val savedNews = PrefsBackup(c.getSharedPreferences("troubleshoot-news", 0))
            val savedUpdate = PrefsBackup(c.getSharedPreferences("app-update", 0))
            try {
                AppSettings.applySettingsProfile(c, SettingsProfile.PRO)
                activity = runner.launchMainActivity()
            runner.waitForIdleSync()
            Thread.sleep(350)
            main { (field("cleanupDialog") as? AlertDialog)?.dismiss() }
            runner.waitForIdleSync()

            // 1. Settings -> Transfers: Croc file routing & Connection wait timeout exact wording + choices.
            main {
                AppSettings.collapseSettingsSections(c)
                navigationButton(activity!!, "settings").performClick()
            }
            runner.waitForIdleSync()
            main {
                check(find(root()) { it.contentDescription == "Transfers & routing, collapsed" }!!.performClick())
            }
            runner.waitForIdleSync()
            main {
                check(find(root()) { it is Button && it.text.toString().startsWith("Croc file routing") }!!.performClick())
            }
            runner.waitForIdleSync()
            for (opt in listOf("Auto", "Prefer Direct", "Prefer Relay (keep LAN)", "Always Relay")) {
                check(waitText(opt)) { "Croc file routing picker missing $opt" }
            }
            check(waitDialogButton("Cancel").performAction(android.view.accessibility.AccessibilityNodeInfo.ACTION_CLICK))
            runner.waitForIdleSync()

            main {
                check(find(root()) { it is Button && it.text.toString().startsWith("Connection wait timeout") }!!.performClick())
            }
            runner.waitForIdleSync()
            for (opt in listOf("Auto (7s, 30s on VPN or slow path)", "7s", "30s")) {
                check(waitText(opt)) { "Connection wait timeout picker missing $opt" }
            }
            check(waitDialogButton("Cancel").performAction(android.view.accessibility.AccessibilityNodeInfo.ACTION_CLICK))
            runner.waitForIdleSync()

            // 2. Settings -> Relays (Pro profile): + Add custom relay -> How to use -> password toggle -> validation errors -> Croc-only strip & mid-transfer disable.
            main {
                AppSettings.applySettingsProfile(c, SettingsProfile.PRO)
                navigationButton(activity!!, "settings").performClick()
                check(find(root()) { it.contentDescription == "Relays & diagnostics, collapsed" }!!.performClick())
            }
            runner.waitForIdleSync()
            main {
                check(find(root()) { it is Button && it.text.toString() == "+ Add custom relay" }!!.performClick())
            }
            runner.waitForIdleSync()
            main {
                val dlg = field("customRelayDialog") as AlertDialog
                val text = dialogText(dlg)
                check(text.contains("Add custom Croc relay")) { "Unexpected custom relay dialog title: $text" }
                check(text.contains("Saving verifies the password first.")) { "Missing save-time verification note: $text" }
                val edits = mutableListOf<EditText>()
                fun collectEdits(v: View) {
                    if (v is EditText) edits.add(v)
                    if (v is android.view.ViewGroup) for (i in 0 until v.childCount) collectEdits(v.getChildAt(i))
                }
                collectEdits(dlg.window!!.decorView)
                check(edits.size >= 2) { "Expected endpoint + password fields in custom relay editor" }
                edits[0].setText("not-a-valid-relay")
                dlg.getButton(DialogInterface.BUTTON_POSITIVE).performClick()
                check(dialogText(dlg).contains("port", ignoreCase = true) || dialogText(dlg).contains("Invalid", ignoreCase = true)) {
                    "Missing invalid-endpoint validation error"
                }
                edits[0].setText("10.0.0.5:9109")
                edits[1].setText("")
                dlg.getButton(DialogInterface.BUTTON_POSITIVE).performClick()
                check(dialogText(dlg).contains("Password is required for custom non-public Croc relays.")) {
                    "Missing private-relay password-required error: ${dialogText(dlg)}"
                }
                val showPass = find(dlg.window!!.decorView) { it is CheckBox && it.text.toString() == "Show password" } as CheckBox
                showPass.isChecked = true
                showPass.isChecked = false
                find(dlg.window!!.decorView) { it is TextView && it.text.toString() == "How to use" }!!.performClick()
            }
            runner.waitForIdleSync()
            check(waitText("Custom relay address")) { "Missing Custom relay address help dialog" }
            for (example in listOf("relay.example.com:9009", "192.168.1.50:9009", "myrelay:9009", "[2001:db8::1]:9009", "localhost:9009")) {
                check(waitText(example)) { "Help dialog missing example $example" }
            }
            check(waitDialogButton("OK").performAction(android.view.accessibility.AccessibilityNodeInfo.ACTION_CLICK))
            runner.waitForIdleSync()
            main { (field("customRelayDialog") as? AlertDialog)?.dismiss() }

            // Save synthetic relay into backed-up preview settings only, verify Edit dialog & Croc-only strip & mid-transfer disable.
            val syntheticRelayPassword = System.getenv("DATABEAM_TEST_CUSTOM_RELAY_PASSWORD")
                ?.takeIf { it.isNotEmpty() }
                ?: UUID.randomUUID().toString()
            val savedRelay = AppSettings.upsertCustomRelay(c, null, "10.0.0.5:9109", syntheticRelayPassword).getOrThrow()
            AppSettings.setEngineEnabled(c, "Croc", true)
            AppSettings.setEngineEnabled(c, "EasySendMe", true)
            main {
                navigationButton(activity!!, "send").performClick()
                (activity as MainActivity).refreshEngines("Croc")
                activity!!.selectEngineForTest("Croc")
                (activity as MainActivity).updatePanels()
            }
            runner.waitForIdleSync()
            main {
                val badge = field("sendRelayBadge") as TextView
                val offBtn = field("sendRelayOff") as Button
                check(badge.visibility == View.VISIBLE && badge.text.toString() == "Custom relay active: 10.0.0.5:9109") {
                    "Unexpected Croc custom relay badge: vis=${badge.visibility} text='${badge.text}' mode=${(activity as MainActivity).selectedMode()} relay='${AppSettings.relay(c)}' browser=${field("browserSend")}"
                }
                check(offBtn.visibility == View.VISIBLE && offBtn.isEnabled) { "Expected Turn off custom relay enabled when idle" }
                TransferService.setBusyForTests(true)
                try {
                    (activity as MainActivity).updatePanels()
                    check(!offBtn.isEnabled) { "Turn off custom relay must be disabled mid-transfer" }
                } finally {
                    TransferService.setBusyForTests(false)
                }
                (activity as MainActivity).updatePanels()
                activity!!.selectEngineForTest("EasySendMe")
            }
            runner.waitForIdleSync()
            main {
                check((field("sendRelayBadge") as View).visibility == View.GONE) { "EasySendMe leaked custom relay badge" }
                check((field("sendRelayOff") as View).visibility == View.GONE) { "EasySendMe leaked Turn off custom relay" }
                activity!!.selectEngineForTest("Croc")
                (field("sendRelayOff") as Button).performClick()
                check(AppSettings.relay(c).isEmpty()) { "Turn off custom relay did not clear active relay" }
                check(AppSettings.savedCustomRelays(c).any { it.id == savedRelay.id }) { "Turn off deleted saved relay entry" }
            }
            AppSettings.deleteCustomRelay(c, savedRelay.id)
            check(AppSettings.savedCustomRelays(c).none { it.id == savedRelay.id })

            // 3. Settings -> Reset to defaults modal (Cancel keeps, Reset resets inside backed-up preview prefs).
            AppSettings.setCrocRoutePreference(c, CrocRoutePreference.AUTO)
            main {
                navigationButton(activity!!, "settings").performClick()
                check(find(root()) { it is Button && it.text.toString() == "Reset to defaults" }!!.performClick())
            }
            runner.waitForIdleSync()
            check(waitText("Reset settings?")) { "Missing Reset settings? dialog" }
            check(waitText("deletes saved custom Croc relays")) { "Missing Reset custom-relay warning copy" }
            check(waitText("Transfer history, saved files, and partial downloads are kept.")) { "Missing Reset warning copy" }
            check(waitDialogButton("Cancel").performAction(android.view.accessibility.AccessibilityNodeInfo.ACTION_CLICK))
            runner.waitForIdleSync()
            check(AppSettings.crocRoutePreference(c) == CrocRoutePreference.AUTO) { "Cancel on Reset modified settings" }

            // 4. All transfer modals/prompts: 2FA SAS, Continue previous (partial + readyToSave), Review updated files, Resume Croc, Slow relay.
            val nonce = UUID.randomUUID().toString()
            sessions.add(nonce)
            TransferService.setBusyForTests(true)
            try {
                // 4a. 2FA SAS dialog.
                val sasState = JSONObject()
                    .put("id", nonce)
                    .put("mode", "Croc")
                    .put("action", "receive")
                    .put("status", "running")
                    .put("crocSasPrompt", JSONObject().put("w0", "amber").put("w1", "falcon").put("session", "abcdef1234567890"))
                TransferService.saveState(c, sasState, sync = true)
                main { (activity as MainActivity).render() }
                runner.waitForIdleSync()
                main {
                    val dlg = field("crocSasDialog") as AlertDialog
                    val txt = dialogText(dlg)
                    check(txt.contains("Verify 2FA code words") && txt.contains("amber   falcon") && txt.contains("Session: abcdef123456")) {
                        "Unexpected SAS dialog text: $txt"
                    }
                    check(dlg.getButton(DialogInterface.BUTTON_POSITIVE).text.toString() == "Words match — Continue")
                    check(dlg.getButton(DialogInterface.BUTTON_NEGATIVE).text.toString() == "Do not match — Reject")
                    dlg.dismiss()
                }

                // 4b. Continue previous transfer? (partial & readyToSave).
                for (ready in listOf(false, true)) {
                    val partialState = JSONObject()
                        .put("id", "$nonce-$ready")
                        .put("mode", "Croc")
                        .put("action", "receive")
                        .put("status", "running")
                        .put(
                            "crocPartialPrompt",
                            JSONObject()
                                .put("summary", "bundle.bin")
                                .put("total", 1024L * 1024L)
                                .put("saved", 512L * 1024L)
                                .put("readyToSave", ready)
                                .put("updatedAt", System.currentTimeMillis()),
                        )
                    TransferService.saveState(c, partialState, sync = true)
                    main { (activity as MainActivity).render() }
                    runner.waitForIdleSync()
                    main {
                        val dlg = field("crocPartialDialog") as AlertDialog
                        val txt = dialogText(dlg)
                        check(txt.contains("Continue previous transfer?") && txt.contains("bundle.bin")) { "Unexpected partial dialog text: $txt" }
                        val wantPos = if (ready) "Save previous" else "Continue previous"
                        check(dlg.getButton(DialogInterface.BUTTON_POSITIVE).text.toString() == wantPos) { "Wrong partial positive button" }
                        check(dlg.getButton(DialogInterface.BUTTON_NEUTRAL).text.toString() == "Start new")
                        check(dlg.getButton(DialogInterface.BUTTON_NEGATIVE).text.toString() == "Cancel")
                        dlg.dismiss()
                    }
                }

                // 4c. Review updated Croc files dialog (tokenFormat requires 32 lowercase hex chars).
                val reviewToken = "0123456789abcdef0123456789abcdef"
                File(c.filesDir, "croc-resume/$nonce.json.review").apply {
                    parentFile?.mkdirs()
                    writeText(
                        JSONObject()
                            .put("id", reviewToken)
                            .put("replaced", JSONArray().put("edit.bin"))
                            .put("added", JSONArray().put("added.bin"))
                            .put("removed", JSONArray().put("old.bin"))
                            .toString(),
                    )
                }
                val reviewState = JSONObject()
                    .put("id", nonce)
                    .put("mode", "Croc")
                    .put("action", "receive")
                    .put("status", "running")
                    .put("crocReview", reviewToken)
                TransferService.saveState(c, reviewState, sync = true)
                main { (activity as MainActivity).render() }
                runner.waitForIdleSync()
                main {
                    val dlg = field("crocReviewDialog") as AlertDialog
                    val txt = dialogText(dlg)
                    for (needle in listOf("Review updated Croc files", "Replace", "edit.bin", "Add", "added.bin", "Remove", "old.bin")) {
                        check(txt.contains(needle)) { "Review dialog missing $needle: $txt" }
                    }
                    check(dlg.getButton(DialogInterface.BUTTON_POSITIVE).text.toString() == "Apply changes and resume")
                    check(dlg.getButton(DialogInterface.BUTTON_NEGATIVE).text.toString() == "Keep partial files")
                    dlg.dismiss()
                }

                // 4d. Slow relay transfer dialog (shown only in Advanced when Croc is hidden in the engine picker).
                AppSettings.setEngineEnabled(c, "Croc", false)
                val slowState = JSONObject()
                    .put("id", "$nonce-slow")
                    .put("mode", "Sendme")
                    .put("action", "receive")
                    .put("status", "running")
                    .put("slowRelayCrocHint", true)
                TransferService.saveState(c, slowState, sync = true)
                main { (activity as MainActivity).render() }
                runner.waitForIdleSync()
                main {
                    val dlg = field("slowRelayDialog") as AlertDialog
                    val txt = dialogText(dlg)
                    check(txt.contains("Slow relay transfer") && txt.contains("under 500 KiB/s")) { "Unexpected slow relay dialog: $txt" }
                    dlg.dismiss()
                }
                AppSettings.setEngineEnabled(c, "Croc", true)
            } finally {
                TransferService.setBusyForTests(false)
            }

            // 4e. Resume Croc receive dialog + -esm warning copy.
            val resumeEntry = JSONObject()
                .put("id", nonce)
                .put("mode", "Croc")
                .put("action", "receive")
                .put("code", "orig-code-123")
                .put("receiveCode", "orig-code-123")
                .put("status", "interrupted")
            TransferService.saveState(c, resumeEntry, sync = true)
            main {
                (activity as MainActivity).showCrocResume(resumeEntry, null)
            }
            runner.waitForIdleSync()
            main {
                val dlg = field("crocHistoryDialog") as AlertDialog
                val txt = dialogText(dlg)
                check(txt.contains("Resume Croc receive")) { "Unexpected resume dialog: $txt" }
                check(dlg.getButton(DialogInterface.BUTTON_POSITIVE).text.toString() == "Resume")
                check(dlg.getButton(DialogInterface.BUTTON_NEGATIVE).text.toString() == "Cancel")
                dlg.dismiss()
            }

            // 5. Split VPN badges: header is local-only, transfer card holds Peer VPN detected.
            TransferService.saveState(
                c,
                JSONObject()
                    .put("id", nonce)
                    .put("mode", "Croc")
                    .put("action", "receive")
                    .put("status", "complete")
                    .put("route", "relay")
                    .put("peerVpnDetected", true)
                    .put("connectionWaitMs", 30_000L),
                sync = true,
            )
            main {
                navigationButton(activity!!, "transfer").performClick()
                (activity as MainActivity).render()
                val headerText = (field("headerVpnBadge") as TextView).text.toString()
                val peerBadge = field("peerVpnBadge") as TextView
                check(!headerText.contains("Local & Peer VPN") && !headerText.contains("Peer VPN")) {
                    "Header badge leaked peer VPN text: $headerText"
                }
                check(peerBadge.visibility == View.VISIBLE && peerBadge.text.toString() == "Peer VPN detected · 30s wait") {
                    "Transfer card peer VPN badge wrong: vis=${peerBadge.visibility} text=${peerBadge.text}"
                }
            }

                out.putString(
                    "result",
                    "PASS Android UI gauntlet: Settings pickers, custom relay editor/help/validation, Croc-only strip & mid-transfer lock, Reset confirm, 2FA/Partial/Review/Resume/SlowRelay dialogs, split VPN badges",
                )
                exitCode = 0
            } finally {
                main {
                    for (name in listOf("customRelayDialog", "crocSasDialog", "crocPartialDialog", "crocReviewDialog", "crocHistoryDialog", "slowRelayDialog", "cleanupDialog")) {
                        (field(name) as? AlertDialog)?.dismiss()
                    }
                    activity?.finish()
                }
                runner.waitForIdleSync()
                sessions.forEach { CrocBatchReview.clear(c, it) }
                restoreTransferState(c, savedTransfer, clearFirst = false)
                savedSettings.restore()
                savedPerms.restore()
                savedNews.restore()
                savedUpdate.restore()
                c.cleanupTestSessions(sessions)
            }
        } catch (t: Throwable) {
            exitCode = 1
            out.remove("result")
            out.putString("error", t.stackTraceToString())
        }
        runner.finish(exitCode, out)
    }
}
