package com.vinaywinai.databeam

import android.app.AlertDialog
import android.app.Instrumentation
import android.content.DialogInterface
import android.content.Intent
import android.os.Bundle
import android.util.Base64
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest

/** Exercises real MainActivity History-resume + 2FA SAS dialogs end-to-end. */
object CrocSasE2eRegression {
    private fun findCheckBox(root: View, needle: String): CheckBox? {
        if (root is CheckBox && root.text.toString().contains(needle)) return root
        if (root is ViewGroup) {
            for (i in 0 until root.childCount) {
                findCheckBox(root.getChildAt(i), needle)?.let { return it }
            }
        }
        return null
    }

    private fun navButton(activity: MainActivity, tab: String): Button {
        val label = when (tab) {
            "send" -> "Send"
            "receive" -> "Receive"
            "transfer" -> "Transfer"
            "history" -> "History"
            "settings" -> "Settings"
            else -> error("Unknown tab $tab")
        }
        val map = MainActivity::class.java.getDeclaredField("navigationTabs")
            .apply { isAccessible = true }.get(activity) as Map<*, *>
        val btn = map[tab] as? Button
        if (btn != null) return btn
        val footer = MainActivity::class.java.getDeclaredField("footer")
            .apply { isAccessible = true }.get(activity) as ViewGroup
        for (i in 0 until footer.childCount) {
            val child = footer.getChildAt(i)
            if (child is Button && child.text.toString() == label) return child
        }
        error("Missing navigation button $label")
    }

    fun run(runner: Instrumentation, config: JSONObject) {
        val c = runner.targetContext
        var activity: MainActivity? = null
        var outcome = 1
        val out = Bundle()
        var sasAnswered = 0
        var lastSasKey = ""
        var reviewed = false
        var lastStreamedState = ""

        fun main(block: () -> Unit) {
            var err: Throwable? = null
            runner.runOnMainSync {
                try {
                    block()
                } catch (t: Throwable) {
                    err = t
                }
            }
            err?.let { throw it }
        }

        fun field(name: String): Any? =
            MainActivity::class.java.getDeclaredField(name).apply { isAccessible = true }.get(activity)

        fun render() {
            MainActivity::class.java.getDeclaredMethod("render").apply { isAccessible = true }.invoke(activity)
        }

        try {
            val targetId = config.getString("id")
            if (config.has("setVerifyReceive")) {
                AppSettings.setVerifySas(c, "receive", config.getBoolean("setVerifyReceive"))
            }
            if (config.has("setVerifySend")) {
                AppSettings.setVerifySas(c, "send", config.getBoolean("setVerifySend"))
            }

            activity = runner.startActivitySync(
                Intent(c, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            ) as MainActivity
            runner.waitForIdleSync()
            Thread.sleep(600)
            main { (field("cleanupDialog") as? AlertDialog)?.dismiss() }
            runner.waitForIdleSync()

            if (config.optBoolean("uncheckAndAbort")) {
                val entry = TransferCleanup.crocReceiveHistory(c).firstOrNull { it.optString("id") == targetId }
                    ?: error("Missing history entry $targetId")
                check(entry.optString("crocSasResumeToken").isNotBlank()) {
                    "Expected crocSasResumeToken on saved history entry before unchecking 2FA"
                }
                main {
                    navButton(activity!!, "history").performClick()
                    MainActivity::class.java.getDeclaredMethod(
                        "showCrocResume", JSONObject::class.java, String::class.java
                    ).apply { isAccessible = true }.invoke(activity, entry, null)
                }
                runner.waitForIdleSync()
                main {
                    val dialog = field("crocHistoryDialog") as AlertDialog
                    val decor = dialog.window!!.decorView
                    val cb = findCheckBox(decor, "Verify 2 code words before transfer")
                        ?: error("Missing 2FA checkbox in Croc history resume dialog")
                    check(cb.isChecked) { "Expected 2FA checkbox checked in Croc history resume dialog" }
                    cb.isChecked = false
                    dialog.getButton(DialogInterface.BUTTON_NEGATIVE).performClick()
                }
                runner.waitForIdleSync()
                TransferCleanup.awaitBackgroundTasksForTest()
                val updated = TransferCleanup.crocReceiveHistory(c).firstOrNull { it.optString("id") == targetId }
                    ?: error("Missing history entry after uncheck")
                check(!updated.has("crocSasResumeToken")) { "Unchecking 2FA left crocSasResumeToken in history" }
                check(!TransferService.state(c).has("crocSasResumeToken")) { "Unchecking 2FA left crocSasResumeToken in state" }
                check(!AppSettings.verifySas(c, "receive")) { "Unchecking 2FA did not persist verifySasReceive=false" }
                out.putString("result", "PASS unchecking 2FA in showCrocResume cleared stored SAS resume tokens")
                outcome = 0
            } else {
                val entry = TransferCleanup.crocReceiveHistory(c).firstOrNull { it.optString("id") == targetId }
                    ?: error("Missing history entry $targetId")
                if (config.optBoolean("requireSavedToken")) {
                    check(entry.optString("crocSasResumeToken").isNotBlank()) {
                        "Expected saved crocSasResumeToken before history resume"
                    }
                }

                main {
                    navButton(activity!!, "history").performClick()
                    val historyList = field("historyList") as ViewGroup
                    check(historyList.childCount > 0) { "History UI list did not render saved Croc entry" }
                    MainActivity::class.java.getDeclaredMethod(
                        "showCrocResume", JSONObject::class.java, String::class.java
                    ).apply { isAccessible = true }.invoke(activity, entry, null)
                }
                runner.waitForIdleSync()
                main {
                    val dialog = field("crocHistoryDialog") as AlertDialog
                    val decor = dialog.window!!.decorView
                    val cb = findCheckBox(decor, "Verify 2 code words before transfer")
                        ?: error("Missing 2FA checkbox in showCrocResume")
                    val wantSas = config.optBoolean("confirmSas", true)
                    if (cb.isChecked != wantSas) cb.isChecked = wantSas
                    val input = field("crocHistoryInput") as EditText
                    if (config.has("code")) input.setText(config.getString("code"))
                    dialog.getButton(DialogInterface.BUTTON_POSITIVE).performClick()
                }

                var sawActive = false
                val deadline = System.currentTimeMillis() + 1000L * config.optInt("testTimeoutSeconds", 120).coerceIn(30, 300)
                while (System.currentTimeMillis() < deadline) {
                    Thread.sleep(250)
                    val s = TransferService.state(c)
                    if (config.optBoolean("streamState")) {
                        val json = s.toString()
                        if (json != lastStreamedState) {
                            lastStreamedState = json
                            runner.sendStatus(1, Bundle().apply {
                                putString("live_state_b64", Base64.encodeToString(json.toByteArray(Charsets.UTF_8), Base64.NO_WRAP))
                            })
                        }
                    }
                    if (s.optString("id") != targetId) continue
                    val busy = TransferService.isBusy()
                    val status = s.optString("status")
                    if (!sawActive) {
                        if (status == "running" || busy) {
                            sawActive = true
                        } else {
                            continue
                        }
                    }

                    if (s.has("crocSasPrompt") && config.optString("sasDecision").isNotEmpty()) {
                        val prompt = s.getJSONObject("crocSasPrompt")
                        val key = "${prompt.optString("session")}:${prompt.optString("w0")}:${prompt.optString("w1")}"
                        if (key != lastSasKey) {
                            sasAnswered++
                            lastSasKey = key
                            runner.sendStatus(1, Bundle().apply {
                                putString("sas_prompt", prompt.toString())
                                putInt("sas_count", sasAnswered)
                            })
                            main {
                                render()
                                val dialog = field("crocSasDialog") as AlertDialog
                                val button = if (config.getString("sasDecision") == "confirm") {
                                    DialogInterface.BUTTON_POSITIVE
                                } else {
                                    DialogInterface.BUTTON_NEGATIVE
                                }
                                check(dialog.getButton(button).performClick())
                            }
                            continue
                        }
                    }

                    if (!reviewed && s.has("crocReview") && config.optString("reviewDecision").isNotEmpty()) {
                        val review = CrocBatchReview.read(c, targetId, s.getString("crocReview"))
                            ?: error("Missing Croc review")
                        runner.sendStatus(1, Bundle().apply { putString("revision_review", review.toString()) })
                        main {
                            render()
                            val dialog = field("crocReviewDialog") as AlertDialog
                            val button = if (config.getString("reviewDecision") == "apply") {
                                DialogInterface.BUTTON_POSITIVE
                            } else {
                                DialogInterface.BUTTON_NEGATIVE
                            }
                            check(dialog.getButton(button).performClick())
                        }
                        reviewed = true
                        continue
                    }

                    if (!busy && status in listOf("complete", "interrupted")) {
                        if (config.optBoolean("requireSasPrompt")) {
                            check(sasAnswered > 0) { "Expected 2FA SAS prompt on history resume, saw none" }
                        }
                        if (config.has("maxSasPrompts")) {
                            val maxPrompts = config.getInt("maxSasPrompts")
                            check(sasAnswered <= maxPrompts) {
                                "Expected at most $maxPrompts SAS prompts, saw $sasAnswered"
                            }
                        }
                        val stateJson = s.toString()
                        out.putString("state", stateJson)
                        out.putString("state_b64", Base64.encodeToString(stateJson.toByteArray(Charsets.UTF_8), Base64.NO_WRAP))
                        out.putInt("sas_count", sasAnswered)
                        if (status == "complete") {
                            val saved = s.optJSONObject("published") ?: error("Downloads publication missing")
                            val keys = saved.keys()
                            while (keys.hasNext()) {
                                val name = keys.next()
                                val digest = MessageDigest.getInstance("SHA-256")
                                c.contentResolver.openInputStream(android.net.Uri.parse(saved.getString(name)))!!.use { input ->
                                    val buf = ByteArray(65536)
                                    while (true) {
                                        val n = input.read(buf)
                                        if (n < 0) break
                                        digest.update(buf, 0, n)
                                    }
                                }
                                out.putString(
                                    "download_hash_${name.substringAfterLast('/')}",
                                    digest.digest().joinToString("") { "%02x".format(it) }
                                )
                            }
                            check(!s.has("crocSasResumeToken")) { "Completed history resume kept crocSasResumeToken" }
                            outcome = 0
                        }
                        break
                    }
                }
                if (outcome != 0 && !out.containsKey("state")) {
                    c.startService(Intent(c, TransferService::class.java).setAction("stop"))
                    val finalState = TransferService.state(c).toString()
                    out.putString("error", "Timeout")
                    out.putString("state", finalState)
                    out.putString("state_b64", Base64.encodeToString(finalState.toByteArray(Charsets.UTF_8), Base64.NO_WRAP))
                    outcome = 2
                }
            }
        } catch (t: Throwable) {
            out.putString("error", t.stackTraceToString())
            outcome = 3
        } finally {
            main {
                (field("crocHistoryDialog") as? AlertDialog)?.dismiss()
                (field("crocSasDialog") as? AlertDialog)?.dismiss()
                (field("crocReviewDialog") as? AlertDialog)?.dismiss()
                activity?.finish()
            }
            runner.waitForIdleSync()
        }
        runner.finish(outcome, out)
    }
}
