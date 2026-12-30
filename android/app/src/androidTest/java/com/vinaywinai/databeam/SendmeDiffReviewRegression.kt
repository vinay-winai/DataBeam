package com.vinaywinai.databeam

import android.app.AlertDialog
import android.app.Instrumentation
import android.content.DialogInterface
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.widget.Button
import android.widget.EditText
import android.widget.TextView
import org.json.JSONObject
import java.io.File

/** Live on-device regression test for Slim V1 Sendme modified-batch diff, reject-and-reopen, zero-overlap isolation, and apply-and-resume. */
object SendmeDiffReviewRegression {
    fun run(r: Instrumentation, args: Bundle) {
        val c = r.targetContext
        val oldTicket = args.getString("old_ticket")?.trim().orEmpty()
        val newTicket = args.getString("new_ticket")?.trim().orEmpty()
        val unrelatedTicket = args.getString("unrelated_ticket")?.trim().orEmpty()
        val customRelay = args.getString("custom_iroh_relay_url")?.trim().orEmpty()
        val keepSha = args.getString("expected_keep_sha256")?.trim()?.lowercase().orEmpty()
        val editSha = args.getString("expected_edit_sha256")?.trim()?.lowercase().orEmpty()
        val addedSha = args.getString("expected_added_sha256")?.trim()?.lowercase().orEmpty()
        val unrelatedSha = args.getString("expected_unrelated_sha256")?.trim()?.lowercase().orEmpty()
        val settingsPrefs = c.getSharedPreferences("settings", 0)
        val transferPrefs = c.getSharedPreferences("transfer", 0)
        var settingsBackup: PrefsBackup? = null
        var originalTransfer: String? = null
        var ownsTransfer = false
        var activity: MainActivity? = null
        val sessions = linkedSetOf<String>()
        val publishedUris = mutableListOf<Uri>()
        val out = Bundle()
        var exit = 1

        fun main(block: () -> Unit) = r.runOnMain(block)
        fun field(name: String) = activity.mainField(name)
        fun render() { main { activity?.renderMain() } }

        fun waitForState(
            seconds: Int = 60,
            predicate: (JSONObject) -> Boolean,
        ): JSONObject {
            val deadline = System.currentTimeMillis() + seconds * 1000L
            var last = JSONObject()
            while (System.currentTimeMillis() < deadline) {
                last = TransferService.state(c)
                if (predicate(last)) return last
                Thread.sleep(25)
            }
            error("Timed out waiting for state. Last=$last")
        }

        fun collectPublished(s: JSONObject) {
            val pub = s.optJSONObject("published") ?: return
            pub.keys().forEach { k ->
                runCatching { Uri.parse(pub.getString(k)) }.getOrNull()?.let { publishedUris.add(it) }
            }
        }

        try {
            check(!TransferService.isBusy()) { "TransferService is busy" }
            check(oldTicket.isNotEmpty() && newTicket.isNotEmpty() && unrelatedTicket.isNotEmpty()) {
                "Missing tickets"
            }
            val oldHash = NativeBridge.hash(oldTicket)
            val newHash = NativeBridge.hash(newTicket)
            check(oldHash.isNotEmpty() && newHash.isNotEmpty() && oldHash != newHash) {
                "Expected distinct valid Sendme tickets"
            }

            settingsBackup = PrefsBackup(settingsPrefs)
            originalTransfer = transferPrefs.getString("state", null)
            ownsTransfer = true

            AppSettings.applySettingsProfile(c, SettingsProfile.PRO)
            AppSettings.setEngineEnabled(c, "Sendme", true)
            AppSettings.setEngineEnabled(c, "Croc", false)
            AppSettings.setEngineEnabled(c, "EasySendMe", false)
            AppSettings.setFolder(c, null)
            if (customRelay.isNotEmpty()) {
                AppSettings.saveCustomIrohRelay(c, AppSettings.validateCustomIrohRelayUrl(customRelay).getOrThrow()).getOrThrow()
            } else {
                AppSettings.clearCustomIrohRelay(c)
            }

            activity = r.launchMainActivity()
            r.waitForIdleSync()

            // Phase 1: Start receiving v1 and pause partway so a real .sendme-recv-<oldHash> exists.
            val startIds = TransferCleanup.receiveHistory(c).map { it.optString("id") }.toSet()
            main {
                activity!!.selectEngineForTest("Sendme")
                navigationButton(activity, "receive").performClick()
                (field("code") as EditText).setText(oldTicket)
                (field("primary") as Button).performClick()
            }
            val oldStarted = waitForState(45) {
                it.optString("ticket") == oldTicket &&
                    it.optString("id").isNotEmpty() &&
                    it.optString("id") !in startIds
            }
            val oldId = oldStarted.getString("id")
            sessions.add(oldId)
            collectPublished(oldStarted)
            waitForState(45) {
                val matched = it.optString("id") == oldId
                if (matched) collectPublished(it)
                matched &&
                    it.optLong("done") >= 128L * 1024L &&
                    (it.optLong("total") == 0L || it.optLong("done") < it.optLong("total"))
            }
            render()
            main { (field("pause") as Button).performClick() }
            val oldPaused = waitForState(30) {
                it.optString("id") == oldId && it.optString("status") == "paused" && !TransferService.isBusy()
            }
            val oldBase = oldPaused.optString("cacheBase").ifEmpty { File(c.filesDir, "blobs/$oldId").absolutePath }
            val oldStore = File(oldBase, ".sendme-recv-$oldHash")
            val newStore = File(oldBase, ".sendme-recv-$newHash")
            check(oldStore.isDirectory) { "Missing partial store after pause: $oldStore" }
            check(oldPaused.optString("ticket") == oldTicket) { "Paused state did not keep old ticket" }
            out.putString("phase1", "paused oldId=$oldId done=${oldPaused.optLong("done")}/${oldPaused.optLong("total")}")

            // Phase 2: Paste modified v2 ticket, verify review dialog, tap "Keep partial files", relaunch & verify history.
            main {
                navigationButton(activity, "receive").performClick()
                (field("code") as EditText).setText(newTicket)
                (field("primary") as Button).performClick()
            }
            val reviewState = waitForState(45) {
                it.optString("id") == oldId && it.optJSONObject("sendmeReview") != null
            }
            val reviewJson = reviewState.getJSONObject("sendmeReview")
            check(reviewJson.optInt("unchangedCount") >= 1) { "Expected unchanged file in review: $reviewJson" }
            check(reviewJson.optJSONArray("replaced")?.toString().orEmpty().contains("edit.bin")) { "Missing replaced edit.bin: $reviewJson" }
            check(reviewJson.optJSONArray("added")?.toString().orEmpty().contains("added.bin")) { "Missing added.bin: $reviewJson" }
            check(reviewJson.optJSONArray("removed")?.toString().orEmpty().contains("gone.bin")) { "Missing removed gone.bin: $reviewJson" }
            render()
            var dialogMsg = ""
            main {
                val dialog = field("crocReviewDialog") as? AlertDialog
                    ?: error("Sendme review dialog was not shown")
                dialogMsg = dialog.findViewById<TextView>(android.R.id.message)?.text?.toString().orEmpty()
                check(dialogMsg.contains("Replace") && dialogMsg.contains("Add") && dialogMsg.contains("Remove")) {
                    "Unexpected dialog message: $dialogMsg"
                }
                dialog.getButton(DialogInterface.BUTTON_NEGATIVE).performClick()
            }
            val kept = waitForState(30) {
                it.optString("id") == oldId && it.optString("status") == "paused" && !TransferService.isBusy()
            }
            check(kept.optString("ticket") == oldTicket) { "Reject did not preserve old ticket in state: $kept" }
            check(kept.optString("message").contains("Kept your existing partial files.")) {
                "Unexpected reject message: ${kept.optString("message")}"
            }
            check(!kept.has("sendmeReview") && !kept.has("candidateTicket")) {
                "Transient review/candidate keys leaked after reject: $kept"
            }
            // Relaunch MainActivity to verify persisted state & history entry survive reopen.
            main { activity?.finish() }
            r.waitForIdleSync()
            activity = r.launchMainActivity()
            r.waitForIdleSync()
            val reopenedState = TransferService.state(c)
            check(reopenedState.optString("id") == oldId && reopenedState.optString("ticket") == oldTicket) {
                "Reopened state lost old ticket: $reopenedState"
            }
            val oldHistoryAfterReject = TransferCleanup.receiveHistory(c).firstOrNull { it.optString("id") == oldId }
                ?: error("Missing history entry for $oldId after reject")
            check(oldHistoryAfterReject.optString("status") == "paused") {
                "History entry status changed after reject: $oldHistoryAfterReject"
            }
            check(oldHistoryAfterReject.optString("ticket") == oldTicket) {
                "History entry ticket changed after reject: $oldHistoryAfterReject"
            }
            check(oldStore.isDirectory && !newStore.exists()) {
                "Reject mutated staging dirs: oldExists=${oldStore.isDirectory} newExists=${newStore.exists()}"
            }
            out.putString("phase2", "PASS reject-and-reopen")

            // Phase 3: Paste completely unrelated ticket (zero overlap) -> must skip review and start under a fresh id.
            main {
                navigationButton(activity, "receive").performClick()
                (field("code") as EditText).setText(unrelatedTicket)
                (field("primary") as Button).performClick()
            }
            val unrelatedStarted = waitForState(45) {
                if (it.has("sendmeReview")) error("Unexpected review dialog for unrelated ticket: $it")
                it.optString("ticket") == unrelatedTicket &&
                    it.optString("id").isNotEmpty() &&
                    it.optString("id") != oldId
            }
            val unrelatedId = unrelatedStarted.getString("id")
            sessions.add(unrelatedId)
            collectPublished(unrelatedStarted)
            val unrelatedDone = waitForState(60) {
                if (it.has("sendmeReview")) error("Unexpected review dialog for unrelated ticket: $it")
                val matched = it.optString("id") == unrelatedId
                if (matched) collectPublished(it)
                matched && it.optString("status") == "complete" && !TransferService.isBusy()
            }
            check(unrelatedId != oldId) { "Unrelated ticket reused paused oldId=$oldId" }
            val unrelatedPub = unrelatedDone.getJSONObject("published")
            val notesKey = unrelatedPub.keys().asSequence().firstOrNull { it.endsWith("notes.txt") }
                ?: error("Missing notes.txt in unrelated published: $unrelatedPub")
            if (unrelatedSha.isNotEmpty()) {
                check(c.sha256Uri(Uri.parse(unrelatedPub.getString(notesKey))) == unrelatedSha) {
                    "Unrelated notes.txt SHA mismatch"
                }
            }
            val oldHistoryAfterUnrelated = TransferCleanup.receiveHistory(c).firstOrNull { it.optString("id") == oldId }
                ?: error("Unrelated receive erased old paused history entry")
            check(oldHistoryAfterUnrelated.optString("status") == "paused" && oldHistoryAfterUnrelated.optString("ticket") == oldTicket) {
                "Unrelated receive mutated old paused record: $oldHistoryAfterUnrelated"
            }
            check(oldStore.isDirectory && !newStore.exists()) {
                "Unrelated receive touched old partial store"
            }
            out.putString("phase3", "PASS zero-overlap freshId=$unrelatedId")

            // Phase 4: Resume old paused entry with modified v2 ticket -> Apply changes and resume -> verify output & cleanup.
            val resumedCfg = TransferCleanup.recoverEasyReceive(c, oldHistoryAfterUnrelated)
                .put("ticket", oldTicket)
                .put("candidateTicket", newTicket)
            c.startForegroundService(Intent(c, TransferService::class.java).putExtra("config", resumedCfg.toString()))
            waitForState(45) {
                it.optString("id") == oldId && it.optJSONObject("sendmeReview") != null
            }
            render()
            main {
                val dialog = field("crocReviewDialog") as? AlertDialog
                    ?: error("Sendme review dialog missing on apply phase")
                dialog.getButton(DialogInterface.BUTTON_POSITIVE).performClick()
            }
            val appliedDone = waitForState(90) {
                it.optString("id") == oldId && it.optString("status") == "complete" && !TransferService.isBusy()
            }
            collectPublished(appliedDone)
            val pub = appliedDone.getJSONObject("published")
            val keys = pub.keys().asSequence().toList()
            val keepKey = keys.firstOrNull { it.endsWith("keep.bin") } ?: error("Missing keep.bin: $keys")
            val editKey = keys.firstOrNull { it.endsWith("edit.bin") } ?: error("Missing edit.bin: $keys")
            val addedKey = keys.firstOrNull { it.endsWith("added.bin") } ?: error("Missing added.bin: $keys")
            check(keys.none { it.endsWith("gone.bin") }) { "Removed gone.bin leaked into export: $keys" }
            if (keepSha.isNotEmpty()) check(c.sha256Uri(Uri.parse(pub.getString(keepKey))) == keepSha) { "keep.bin SHA mismatch" }
            if (editSha.isNotEmpty()) check(c.sha256Uri(Uri.parse(pub.getString(editKey))) == editSha) { "edit.bin SHA mismatch" }
            if (addedSha.isNotEmpty()) check(c.sha256Uri(Uri.parse(pub.getString(addedKey))) == addedSha) { "added.bin SHA mismatch" }
            check(!oldStore.exists() && !newStore.exists()) {
                "Staging stores were not cleaned up on completion: old=${oldStore.exists()} new=${newStore.exists()}"
            }
            out.putString("phase4", "PASS apply-and-resume-cleaned")
            out.putString("result", "PASS SendmeDiffReviewRegression")
            exit = 0
        } catch (e: Throwable) {
            out.putString("error", e.stackTraceToString())
        } finally {
            if (ownsTransfer) stopTransferIfBusy(c, 10_000L)
            publishedUris.distinct().forEach { uri -> runCatching { c.contentResolver.delete(uri, null, null) } }
            runCatching { c.cleanupTestSessions(sessions) }
            main { activity?.finish() }
            r.waitForIdleSync()
            if (ownsTransfer) restoreTransferState(c, originalTransfer)
            settingsBackup?.restore()
            AppSettings.resetCacheForTests()
        }
        r.finish(exit, out)
    }
}
