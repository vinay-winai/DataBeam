package com.vinaywinai.databeam

import android.app.AlertDialog
import android.app.Instrumentation
import android.content.DialogInterface
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.util.Base64
import android.view.ViewGroup
import android.widget.CheckBox
import android.widget.EditText
import org.json.JSONObject

/** Exercises real MainActivity History-resume + 2FA SAS dialogs end-to-end. */
object CrocSasE2eRegression {
    fun run(runner: Instrumentation, config: JSONObject) {
        val c = runner.targetContext
        val settingsBackup = PrefsBackup(c.getSharedPreferences("settings", 0))
        var activity: MainActivity? = null
        var outcome = 1
        val out = Bundle()
        var sasAnswered = 0
        var lastSasKey = ""
        var reviewed = false
        var lastStreamedState = ""

        fun main(block: () -> Unit) = runner.runOnMain(block)
        fun field(name: String): Any? = activity.mainField(name)
        fun render() = activity.renderMain()

        try {
            AppSettings.applySettingsProfile(c, SettingsProfile.PRO)
            val targetId = config.getString("id")
            if (config.has("setVerifyReceive")) {
                AppSettings.setVerifySas(c, "receive", config.getBoolean("setVerifyReceive"))
            }
            if (config.has("setVerifySend")) {
                AppSettings.setVerifySas(c, "send", config.getBoolean("setVerifySend"))
            }

            activity = runner.launchMainActivity()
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
                    navigationButton(activity!!, "history").performClick()
                    (activity as MainActivity).showCrocResume(entry, null)
                }
                runner.waitForIdleSync()
                main {
                    val dialog = field("crocHistoryDialog") as AlertDialog
                    val cb = dialog.window!!.decorView.findView {
                        it is CheckBox && it.text.toString().contains("Verify 2 code words before transfer")
                    } as? CheckBox ?: error("Missing 2FA checkbox in Croc history resume dialog")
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
                val entryRelay = entry.optString("relay").trim()
                val entryRelayNorm = RelayRecovery.normalizeRelayForMatch(entryRelay)
                if (entryRelay.isNotEmpty() && RelayRecovery.normalizeRelayForMatch(AppSettings.relay(c)) != entryRelayNorm) {
                    val existing = AppSettings.savedCustomRelays(c).firstOrNull {
                        RelayRecovery.normalizeRelayForMatch(it.endpoint) == entryRelayNorm
                    }
                    val target = existing ?: AppSettings.upsertCustomRelay(c, null, entryRelay, "").getOrThrow()
                    AppSettings.selectCustomRelay(c, target.id)
                }
                if (config.optBoolean("requireSavedToken")) {
                    check(entry.optString("crocSasResumeToken").isNotBlank()) {
                        "Expected saved crocSasResumeToken before history resume"
                    }
                }

                main {
                    navigationButton(activity!!, "history").performClick()
                    val historyList = field("historyList") as ViewGroup
                    check(historyList.childCount > 0) { "History UI list did not render saved Croc entry" }
                    (activity as MainActivity).showCrocResume(entry, null)
                }
                runner.waitForIdleSync()
                main {
                    val dialog = field("crocHistoryDialog") as AlertDialog
                    val cb = dialog.window!!.decorView.findView {
                        it is CheckBox && it.text.toString().contains("Verify 2 code words before transfer")
                    } as? CheckBox ?: error("Missing 2FA checkbox in showCrocResume")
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
                                out.putString(
                                    "download_hash_${name.substringAfterLast('/')}",
                                    c.sha256Uri(Uri.parse(saved.getString(name)))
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
            settingsBackup.restore()
            AppSettings.resetCacheForTests()
            runner.waitForIdleSync()
        }
        runner.finish(outcome, out)
    }
}
