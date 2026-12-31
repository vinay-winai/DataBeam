package com.vinaywinai.databeam

import android.app.AlertDialog
import android.app.Instrumentation
import android.content.DialogInterface
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.os.Bundle
import android.widget.Button
import android.widget.EditText
import android.widget.TextView
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.util.concurrent.atomic.AtomicBoolean

/** On-device UI/screenshot tests for Sendme low-space review dialogs and EasySendMe diff review. */
object SendmeReviewUiRegression {
    private fun capture(r: Instrumentation, dir: File, name: String) {
        r.waitForIdleSync()
        Thread.sleep(250)
        val bmp = r.uiAutomation.takeScreenshot() ?: error("takeScreenshot returned null for $name")
        FileOutputStream(File(dir, name)).use { out ->
            bmp.compress(Bitmap.CompressFormat.PNG, 100, out)
        }
        bmp.recycle()
    }

    fun runUiShots(r: Instrumentation) {
        val c = r.targetContext
        val shotsDir = File(c.filesDir, "review-ui-shots").apply {
            deleteRecursively()
            mkdirs()
        }
        val settingsPrefs = c.getSharedPreferences("settings", 0)
        val transferPrefs = c.getSharedPreferences("transfer", 0)
        val settingsBackup = PrefsBackup(settingsPrefs)
        val originalTransfer = transferPrefs.getString("state", null)
        var ownsTestState = false
        var activity: MainActivity? = null
        val out = Bundle()
        var exit = 1

        try {
            check(!TransferService.isBusy()) { "TransferService is busy" }
            ownsTestState = true
            AppSettings.applySettingsProfile(c, SettingsProfile.PRO)
            activity = r.launchMainActivity()
            r.waitForIdleSync()
            val gib = 1024L * 1024L * 1024L

            fun baseState(token: String, canDelete: Boolean) = JSONObject()
                .put("id", "review-ui-test")
                .put("status", "running")
                .put("mode", "Sendme")
                .put("action", "receive")
                .put(
                    "sendmeReview",
                    JSONObject()
                        .put("token", token)
                        .put("mode", "Sendme")
                        .put("unchangedCount", 1)
                        .put("unchangedBytes", 512L * 1024L * 1024L)
                        .put("oldStoreBytes", 12L * gib)
                        .put("replaced", JSONArray().put("batch/movie.mkv"))
                        .put("added", JSONArray().put("batch/notes.txt"))
                        .put("removed", JSONArray().put("batch/old.bin"))
                        .put(
                            "storageWarning",
                            "Not enough free space to receive (needs 24.00 GiB; 20.00 GiB available). Free up space and try again."
                        )
                        .put("canDeleteOldToFit", canDelete)
                )

            // 1. Delete old & start fresh dialog screenshot.
            TransferService.setBusyForTests(true)
            val deleteState = baseState("tok-delete", canDelete = true)
            TransferService.saveState(c, deleteState, sync = true)
            r.runOnMain {
                activity!!.shownCrocReview = ""
                activity!!.answeredCrocReview = ""
                activity!!.renderSendmeReview(deleteState)
                val dlg = activity.mainField("crocReviewDialog") as AlertDialog
                val pos = dlg.getButton(DialogInterface.BUTTON_POSITIVE).text.toString()
                val neg = dlg.getButton(DialogInterface.BUTTON_NEGATIVE).text.toString()
                val msg = dlg.findViewById<TextView>(android.R.id.message).text.toString()
                check(pos == "Delete old & start fresh") { "Unexpected positive label: $pos" }
                check(neg == "Keep partial files") { "Unexpected negative label: $neg" }
                check(msg.contains("12.00 GiB")) { "Missing old store size in dialog message: $msg" }
            }
            capture(r, shotsDir, "review_delete_old.png")

            // 2. Free up space dialog screenshot + openStorageCleanupWhenIdle transition.
            val freeState = baseState("tok-free", canDelete = false)
            TransferService.saveState(c, freeState, sync = true)
            r.runOnMain {
                activity!!.shownCrocReview = ""
                activity!!.answeredCrocReview = ""
                activity!!.renderSendmeReview(freeState)
                val dlg = activity.mainField("crocReviewDialog") as AlertDialog
                val pos = dlg.getButton(DialogInterface.BUTTON_POSITIVE).text.toString()
                check(pos == "Free up space") { "Unexpected positive label: $pos" }
            }
            capture(r, shotsDir, "review_free_space.png")

            // Simulate tapping "Free up space": AlertDialog dispatches its OnClickListener via Handler.
            r.runOnMain {
                val dlg = activity!!.mainField("crocReviewDialog") as? AlertDialog
                    ?: error("Free up space dialog dismissed before click")
                dlg.getButton(DialogInterface.BUTTON_POSITIVE).performClick()
            }
            r.waitForIdleSync()
            r.runOnMain {
                check(activity!!.openStorageCleanupWhenIdle) {
                    "Free up space did not arm openStorageCleanupWhenIdle"
                }
            }
            TransferService.setBusyForTests(false)
            r.runOnMain {
                val idleState = JSONObject().put("id", "review-ui-test").put("status", "paused")
                TransferService.saveState(c, idleState, sync = true)
                activity!!.previous = ""
                activity!!.renderMain()
            }
            val deadline = System.currentTimeMillis() + 10_000L
            var cleanupShown = false
            while (System.currentTimeMillis() < deadline) {
                r.runOnMain {
                    cleanupShown = (activity.mainField("cleanupDialog") as? AlertDialog)?.isShowing == true
                }
                if (cleanupShown) break
                Thread.sleep(100)
            }
            check(cleanupShown) { "showStorageCleanup(true) did not open after service returned idle" }
            check(!activity!!.openStorageCleanupWhenIdle) { "openStorageCleanupWhenIdle was not cleared" }
            capture(r, shotsDir, "review_cleanup_opened.png")

            out.putString("shots_dir", shotsDir.absolutePath)
            out.putString("result", "PASS SendmeReviewUiRegression")
            exit = 0
        } catch (e: Throwable) {
            out.putString("error", e.stackTraceToString())
        } finally {
            if (ownsTestState) {
                TransferService.setBusyForTests(false)
            }
            r.runOnMain {
                (activity?.mainField("crocReviewDialog") as? AlertDialog)?.dismiss()
                (activity?.mainField("cleanupDialog") as? AlertDialog)?.dismiss()
                activity?.openStorageCleanupWhenIdle = false
                activity?.finish()
            }
            r.waitForIdleSync()
            if (ownsTestState) {
                restoreTransferState(c, originalTransfer)
                settingsBackup.restore()
                AppSettings.resetCacheForTests()
            }
        }
        r.finish(exit, out)
    }

    fun runReplaceFreshGuards(r: Instrumentation) {
        val c = r.targetContext
        val root = File(c.filesDir, "replace-fresh-guards-test").apply {
            deleteRecursively()
            mkdirs()
        }
        val out = Bundle()
        var exit = 1
        try {
            val oldTicket = "blobacxfr74igmsbvsbnn73wcecg5vt3kbzncqwfrdiampuufwnhkublmaaaaafyju2y4tel43bymjvsdax7k5mbrotl2p2lsbdetff6ctftksqhe"
            val newTicket = "blobaatsilcmt5tqs2unein5va24gxavkmlzuwwrbdn53yjt344u55v26ajjnb2hi4dthixs6zdpm5txszdpm4xdcmrzfuzdenjnha2c2mrthaxhg43mnfyc42lpf4babqfiafajdoidadakqoabsg4qganm7afueb7cj2qe7lxv7mkixumelzjdhxt66s575txwahge63x7fa"
            val oldHash = NativeBridge.hash(oldTicket)
            check(oldHash.matches(Regex("[0-9a-f]{64}"))) { "Unexpected oldHash=$oldHash" }
            val otherHash = "f".repeat(64)
            val baseDir = File(root, "blobs").apply { mkdirs() }
            val oldStore = File(baseDir, ".sendme-recv-$oldHash")
            val siblingStore = File(baseDir, ".sendme-recv-$otherHash").apply {
                mkdirs()
                File(this, "keep.bin").writeText("must-survive")
            }
            fun resetOldStore() {
                oldStore.deleteRecursively()
                oldStore.mkdirs()
                File(oldStore, "partial.bin").writeBytes(ByteArray(4096) { 0x42 })
            }
            val warnFit = StorageSpace.ReviewStorageStatus("Not enough space", canDeleteOldToFit = true)
            val warnNoFit = StorageSpace.ReviewStorageStatus("Not enough space", canDeleteOldToFit = false)
            val noWarn = StorageSpace.ReviewStorageStatus(null, canDeleteOldToFit = false)

            // 1. Forged/stale replaceFresh when initial review said canDeleteOldToFit=false keeps oldStore.
            resetOldStore()
            val cfg1 = JSONObject().put("ticket", oldTicket).put("candidateTicket", newTicket)
            val out1 = TransferService.resolveSendmeReviewAction(
                "replaceFresh", warnNoFit, cfg1, baseDir.absolutePath, oldTicket, newTicket, isEasySendMe = false
            ) { error("recheck must not run when initial canDeleteOldToFit=false") }
            check(out1 == TransferService.SendmeReviewOutcome.KEEP_OLD && oldStore.isDirectory) {
                "Expected KEEP_OLD and intact store, got $out1"
            }

            // 2. Recheck finds enough space now -> switches to APPLY without deleting oldStore.
            resetOldStore()
            val cfg2 = JSONObject().put("ticket", oldTicket).put("candidateTicket", newTicket)
            val out2 = TransferService.resolveSendmeReviewAction(
                "replaceFresh", warnFit, cfg2, baseDir.absolutePath, oldTicket, newTicket, isEasySendMe = false
            ) { noWarn }
            check(out2 == TransferService.SendmeReviewOutcome.APPLY && oldStore.isDirectory) {
                "Expected APPLY and intact store when space freed, got $out2"
            }

            // 3. Recheck finds space shrank -> throws and preserves oldStore.
            resetOldStore()
            val cfg3 = JSONObject().put("ticket", oldTicket).put("candidateTicket", newTicket)
            val err3 = runCatching {
                TransferService.resolveSendmeReviewAction(
                    "replaceFresh", warnFit, cfg3, baseDir.absolutePath, oldTicket, newTicket, isEasySendMe = false
                ) { warnNoFit }
            }.exceptionOrNull()
            check(err3?.message?.contains("Available space changed") == true && oldStore.isDirectory) {
                "Expected space-changed error and intact store, got err=$err3"
            }

            // 4. .exporting-moved marker blocks deletion and preserves oldStore.
            resetOldStore()
            File(oldStore, ".exporting-moved").writeText("moving")
            val cfg4 = JSONObject().put("ticket", oldTicket).put("candidateTicket", newTicket)
            val err4 = runCatching {
                TransferService.resolveSendmeReviewAction(
                    "replaceFresh", warnFit, cfg4, baseDir.absolutePath, oldTicket, newTicket, isEasySendMe = false
                ) { warnFit }
            }.exceptionOrNull()
            check(err4?.message?.contains("being saved") == true && oldStore.isDirectory) {
                "Expected export-marker error and intact store, got err=$err4"
            }

            // 5. Symlink guard refuses deletion and preserves victim target.
            oldStore.deleteRecursively()
            val victim = File(root, "victim").apply {
                mkdirs()
                File(this, "secret.txt").writeText("do-not-delete")
            }
            android.system.Os.symlink(victim.absolutePath, oldStore.absolutePath)
            val cfg5 = JSONObject().put("ticket", oldTicket).put("candidateTicket", newTicket)
            val err5 = runCatching {
                TransferService.resolveSendmeReviewAction(
                    "replaceFresh", warnFit, cfg5, baseDir.absolutePath, oldTicket, newTicket, isEasySendMe = false
                ) { warnFit }
            }.exceptionOrNull()
            check(err5?.message?.contains("Could not verify saved partial folder") == true) {
                "Expected symlink rejection error, got err=$err5"
            }
            check(File(victim, "secret.txt").readText() == "do-not-delete") {
                "Symlink target was modified or deleted"
            }
            oldStore.delete()

            // 6. EasySendMe REPLACE_FRESH deletes ONLY exact oldStore, preserves sibling, updates config.
            resetOldStore()
            val cfg6 = JSONObject()
                .put("code", "newcode-esm")
                .put("ticket", oldTicket)
                .put("ticketCode", "oldcode-esm")
                .put("candidateTicket", newTicket)
                .put("refresh", true)
            val out6 = TransferService.resolveSendmeReviewAction(
                "replaceFresh", warnFit, cfg6, baseDir.absolutePath, oldTicket, newTicket, isEasySendMe = true
            ) { warnFit }
            check(out6 == TransferService.SendmeReviewOutcome.REPLACE_FRESH) { "Expected REPLACE_FRESH, got $out6" }
            check(!oldStore.exists()) { "oldStore was not deleted" }
            check(File(siblingStore, "keep.bin").readText() == "must-survive") { "Sibling store was damaged" }
            check(cfg6.getString("ticket") == newTicket) { "ticket not updated" }
            check(cfg6.getString("cacheBase") == baseDir.absolutePath) { "cacheBase not updated" }
            check(cfg6.getString("ticketCode") == "newcode-esm") { "ticketCode not updated" }
            check(!cfg6.has("refresh") && !cfg6.has("candidateTicket")) { "stale keys remained: $cfg6" }

            out.putString("result", "PASS SendmeReplaceFreshGuards")
            exit = 0
        } catch (e: Throwable) {
            out.putString("error", e.stackTraceToString())
        } finally {
            root.deleteRecursively()
        }
        r.finish(exit, out)
    }

    fun runEasyDiffReview(r: Instrumentation, args: Bundle) {
        val c = r.targetContext
        val v1Code = args.getString("v1_code")?.trim().orEmpty()
        val v2Code = args.getString("v2_code")?.trim().orEmpty()
        val v2Code2 = args.getString("v2_code2")?.trim().orEmpty()
        val customRelay = args.getString("custom_iroh_relay_url")?.trim().orEmpty()
        val keepSha = args.getString("expected_keep_sha256")?.trim()?.lowercase().orEmpty()
        val editSha = args.getString("expected_edit_sha256")?.trim()?.lowercase().orEmpty()
        val addedSha = args.getString("expected_added_sha256")?.trim()?.lowercase().orEmpty()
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
        fun collectPublished(s: JSONObject) {
            val pub = s.optJSONObject("published") ?: return
            pub.keys().forEach { k ->
                runCatching { Uri.parse(pub.getString(k)) }.getOrNull()?.let { publishedUris.add(it) }
            }
        }
        fun waitForState(seconds: Int = 60, predicate: (JSONObject) -> Boolean): JSONObject {
            val deadline = System.currentTimeMillis() + seconds * 1000L
            var last = JSONObject()
            while (System.currentTimeMillis() < deadline) {
                last = TransferService.state(c)
                if (predicate(last)) return last
                Thread.sleep(30)
            }
            error("Timed out waiting for state. Last=$last")
        }

        try {
            check(!TransferService.isBusy()) { "TransferService is busy" }
            check(v1Code.isNotEmpty() && v2Code.isNotEmpty() && v2Code2.isNotEmpty()) { "Missing EasySendMe codes" }
            check(keepSha.isNotEmpty() && editSha.isNotEmpty() && addedSha.isNotEmpty()) { "Missing expected SHA-256 hashes" }
            settingsBackup = PrefsBackup(settingsPrefs)
            originalTransfer = transferPrefs.getString("state", null)
            ownsTransfer = true

            AppSettings.applySettingsProfile(c, SettingsProfile.PRO)
            AppSettings.setEngineEnabled(c, "EasySendMe", true)
            AppSettings.setEngineEnabled(c, "Sendme", false)
            AppSettings.setEngineEnabled(c, "Croc", false)
            AppSettings.setFolder(c, null)
            if (customRelay.isNotEmpty()) {
                AppSettings.saveCustomIrohRelay(c, AppSettings.validateCustomIrohRelayUrl(customRelay).getOrThrow()).getOrThrow()
            } else {
                AppSettings.clearCustomIrohRelay(c)
            }

            activity = r.launchMainActivity()
            r.waitForIdleSync()

            // Phase 1: Receive EasySendMe v1 and pause partway.
            val startIds = TransferCleanup.receiveHistory(c).map { it.optString("id") }.toSet()
            main {
                activity!!.selectEngineForTest("EasySendMe")
                navigationButton(activity, "receive").performClick()
                (field("code") as EditText).setText(v1Code)
                (field("primary") as Button).performClick()
            }
            val started = waitForState(60) {
                it.optString("mode") == "EasySendMe" &&
                    it.optString("id").isNotEmpty() &&
                    it.optString("id") !in startIds
            }
            val sessionId = started.getString("id")
            sessions.add(sessionId)
            waitForState(60) {
                val matched = it.optString("id") == sessionId
                if (matched) collectPublished(it)
                matched && it.optLong("done") >= 128L * 1024L &&
                    (it.optLong("total") == 0L || it.optLong("done") < it.optLong("total"))
            }
            render()
            main { (field("pause") as Button).performClick() }
            val paused = waitForState(30) {
                it.optString("id") == sessionId && it.optString("status") == "paused" && !TransferService.isBusy()
            }
            val oldTicket = paused.getString("ticket")
            check(oldTicket.isNotEmpty()) { "Paused EasySendMe missing ticket" }
            out.putString("phase1", "paused id=$sessionId done=${paused.optLong("done")}/${paused.optLong("total")}")

            // Phase 2: Enter v2 EasySendMe code via Resume -> Use new code -> verify review JSON has size fields -> Keep.
            main {
                (field("resumeButton") as Button).performClick()
                (field("resumeDialog") as AlertDialog).getButton(DialogInterface.BUTTON_POSITIVE).performClick()
            }
            r.waitForIdleSync()
            main {
                val dlg = field("reconnectDialog") as AlertDialog
                (dlg.window!!.decorView.findView { it is EditText } as EditText).setText(v2Code)
                dlg.getButton(DialogInterface.BUTTON_POSITIVE).performClick()
            }
            val reviewState = waitForState(60) {
                it.optString("id") == sessionId && it.optJSONObject("sendmeReview") != null
            }
            val reviewJson = reviewState.getJSONObject("sendmeReview")
            check(reviewJson.optString("mode") == "EasySendMe") { "Expected EasySendMe mode: $reviewJson" }
            check(reviewJson.has("newPayloadBytes") && reviewJson.optLong("newPayloadBytes") > 0L) {
                "Missing newPayloadBytes in EasySendMe review: $reviewJson"
            }
            check(reviewJson.optLong("oldStoreBytes") > 0L) {
                "Missing oldStoreBytes in EasySendMe review: $reviewJson"
            }
            render()
            main {
                val dlg = field("crocReviewDialog") as AlertDialog
                dlg.getButton(DialogInterface.BUTTON_NEGATIVE).performClick()
            }
            val kept = waitForState(30) {
                it.optString("id") == sessionId && it.optString("status") == "paused" && !TransferService.isBusy()
            }
            check(kept.optString("ticket") == oldTicket) { "EasySendMe Keep mutated old ticket" }
            out.putString("phase2", "PASS esm-keep payload=${reviewJson.optLong("newPayloadBytes")} oldStore=${reviewJson.optLong("oldStoreBytes")}")

            // Phase 3: Enter v2Code2 via Resume -> Use new code -> Apply -> verify output SHA-256.
            render()
            main {
                (field("resumeButton") as Button).performClick()
                (field("resumeDialog") as AlertDialog).getButton(DialogInterface.BUTTON_POSITIVE).performClick()
            }
            r.waitForIdleSync()
            main {
                val dlg = field("reconnectDialog") as AlertDialog
                (dlg.window!!.decorView.findView { it is EditText } as EditText).setText(v2Code2)
                dlg.getButton(DialogInterface.BUTTON_POSITIVE).performClick()
            }
            waitForState(60) {
                it.optString("id") == sessionId && it.optJSONObject("sendmeReview") != null
            }
            render()
            main {
                val dlg = field("crocReviewDialog") as AlertDialog
                dlg.getButton(DialogInterface.BUTTON_POSITIVE).performClick()
            }
            val done = waitForState(90) {
                it.optString("id") == sessionId && it.optString("status") == "complete" && !TransferService.isBusy()
            }
            collectPublished(done)
            val pub = done.getJSONObject("published")
            val keys = pub.keys().asSequence().toList()
            val keepKey = keys.firstOrNull { it.endsWith("keep.bin") } ?: error("Missing keep.bin: $keys")
            val editKey = keys.firstOrNull { it.endsWith("edit.bin") } ?: error("Missing edit.bin: $keys")
            val addedKey = keys.firstOrNull { it.endsWith("added.bin") } ?: error("Missing added.bin: $keys")
            check(keys.none { it.endsWith("gone.bin") }) { "Removed gone.bin leaked into export: $keys" }
            check(c.sha256Uri(Uri.parse(pub.getString(keepKey))) == keepSha) { "keep.bin SHA mismatch" }
            check(c.sha256Uri(Uri.parse(pub.getString(editKey))) == editSha) { "edit.bin SHA mismatch" }
            check(c.sha256Uri(Uri.parse(pub.getString(addedKey))) == addedSha) { "added.bin SHA mismatch" }
            out.putString("phase3", "PASS esm-apply")
            out.putString("result", "PASS EasySendMeDiffReview")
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
