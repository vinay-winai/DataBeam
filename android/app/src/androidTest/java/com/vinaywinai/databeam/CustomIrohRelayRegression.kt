package com.vinaywinai.databeam

import android.app.Instrumentation
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.EditText
import android.widget.TextView
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest
import java.util.UUID

/** Live on-device checks for Advanced-only custom Iroh relay support on .preview. */
object CustomIrohRelayRegression {
    private fun findTextView(root: View, predicate: (TextView) -> Boolean): TextView? =
        root.findView { it is TextView && predicate(it) } as? TextView

    private fun findInputWithHint(root: View, hint: String): EditText? =
        root.findView { it is EditText && it.hint?.toString() == hint } as? EditText

    private fun sha256(bytes: ByteArray): String =
        MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }

    fun run(r: Instrumentation, args: Bundle) {
        val c = r.targetContext
        val rawUrl = args.getString("custom_iroh_relay_url")?.trim().orEmpty()
        val receiveTicket = args.getString("receive_ticket")?.trim().orEmpty()
        val expectedSha = args.getString("expected_sha256")?.trim()?.lowercase().orEmpty()
        val settingsPrefs = c.getSharedPreferences("settings", 0)
        val transferPrefs = c.getSharedPreferences("transfer", 0)
        val savedSettings = PrefsBackup(settingsPrefs)
        val savedTransfer = transferPrefs.getString("state", null)
        val publishedUris = mutableListOf<Uri>()
        var receiveId: String? = null
        var activity: MainActivity? = null
        val out = Bundle()
        var exit = 1

        fun main(block: () -> Unit) = r.runOnMain(block)

        try {
            check(!TransferService.isBusy()) { "TransferService is busy" }
            val normalized = AppSettings.validateCustomIrohRelayUrl(rawUrl).getOrThrow()
            NativeBridge.initialize(c)

            // 1. Live JNI reachability checks (valid custom relay + unreachable loopback port).
            val okCheck = JSONObject(NativeBridge.checkCustomSendmeRelay(normalized))
            check(okCheck.optBoolean("reachable")) { "Custom relay check failed: $okCheck" }
            check(okCheck.optString("url") == normalized) { "Unexpected checked URL: $okCheck" }
            val badCheck = JSONObject(NativeBridge.checkCustomSendmeRelay("https://127.0.0.1:1/"))
            check(!badCheck.optBoolean("reachable")) { "Unreachable relay reported reachable: $badCheck" }

            // 2. Settings UI checks: visible in Advanced (Save + Check), hidden & ignored in Basic.
            AppSettings.applySettingsProfile(c, SettingsProfile.PRO)
            AppSettings.clearCustomIrohRelay(c)
            activity = r.launchMainActivity()
            r.waitForIdleSync()
            main { navigationButton(activity, "settings").performClick() }
            r.waitForIdleSync()
            val decorAdv = activity!!.window.decorView
            val headerAdv = findTextView(decorAdv) { it.text?.toString() == "Custom Iroh relay (Sendme)" }
                ?: error("Missing Custom Iroh relay header in Advanced mode")
            check(headerAdv.visibility == View.VISIBLE) { "Header not visible in Advanced mode" }
            val input = findInputWithHint(decorAdv, "https://relay.example.com")
                ?: error("Missing custom Iroh relay URL input")
            val container = input.parent as ViewGroup
            val saveBtn = container.findButton("Save") ?: error("Missing Save button")
            val checkBtn = container.findButton("Check") ?: error("Missing Check button")
            main {
                input.setText(rawUrl)
                saveBtn.performClick()
            }
            r.waitForIdleSync()
            check(AppSettings.activeCustomIrohRelay(c) == normalized) { "Saved relay mismatch" }
            val activeLabel = findTextView(container) { it.text?.toString()?.startsWith("Active: ") == true }
            check(activeLabel?.text?.toString() == "Active: $normalized") {
                "Unexpected active label: ${activeLabel?.text}"
            }
            main { checkBtn.performClick() }
            val checkDeadline = System.currentTimeMillis() + 30_000L
            var checkText = ""
            while (System.currentTimeMillis() < checkDeadline) {
                Thread.sleep(250)
                main {
                    checkText = findTextView(container) {
                        val t = it.text?.toString().orEmpty()
                        t.startsWith("Reachable") || t.startsWith("Unreachable") || t.startsWith("Check failed")
                    }?.text?.toString().orEmpty()
                }
                if (checkText.isNotEmpty()) break
            }
            check(checkText.startsWith("Reachable") && checkText.contains(normalized)) {
                "UI Check did not report Reachable: '$checkText'"
            }

            // Switch to Basic mode: section hidden, active value empty, saved value preserved.
            AppSettings.applySettingsProfile(c, SettingsProfile.CASUAL)
            main { (activity as MainActivity).showSettings() }
            r.waitForIdleSync()
            val headerBasic = findTextView(activity!!.window.decorView) {
                it.text?.toString() == "Custom Iroh relay (Sendme)"
            }
            check(headerBasic == null || headerBasic.visibility == View.GONE) {
                "Custom Iroh relay header leaked in Basic mode"
            }
            check(AppSettings.activeCustomIrohRelay(c) == "") { "Basic mode exposed custom relay" }
            check(AppSettings.savedCustomIrohRelay(c) == normalized) { "Basic mode wiped saved relay" }

            // Restore Advanced mode for native mismatch + optional live PC -> phone receive test.
            AppSettings.applySettingsProfile(c, SettingsProfile.PRO)
            check(AppSettings.activeCustomIrohRelay(c) == normalized)

            // 3. Privacy pin check: pinned receiver rejects a ticket advertising a different relay.
            val mismatchTicket = args.getString("mismatch_ticket")?.trim().orEmpty()
            if (mismatchTicket.isNotEmpty()) {
                val cfg = JSONObject()
                    .put("action", "receive")
                    .put("ticket", mismatchTicket)
                    .put("cache", File(c.cacheDir, "ciroh-mismatch-cache").apply { mkdirs() }.absolutePath)
                    .put("output", File(c.cacheDir, "ciroh-mismatch-out").apply { mkdirs() }.absolutePath)
                    .put("customIrohRelay", normalized)
                    .put("localVpn", false)
                    .put("localOnly", false)
                val res = JSONObject(NativeBridge.run(cfg.toString()))
                check(res.optString("status") == "error") { "Expected mismatch error, got: $res" }
                check(res.optString("message").contains("does not match your custom Iroh relay")) {
                    "Unexpected mismatch message: $res"
                }
                File(c.cacheDir, "ciroh-mismatch-cache").deleteRecursively()
                File(c.cacheDir, "ciroh-mismatch-out").deleteRecursively()
            }

            // 4. Optional live Desktop -> Phone Sendme transfer over the custom Iroh relay.
            if (receiveTicket.isNotEmpty()) {
                val id = "ciroh-${UUID.randomUUID().toString().take(8)}"
                receiveId = id
                val config = JSONObject()
                    .put("id", id)
                    .put("action", "receive")
                    .put("mode", "Sendme")
                    .put("ticket", receiveTicket)
                    .put("saveFolder", "")
                    .put("unwrapSendme", false)
                    .put("testTimeoutSeconds", 120)
                c.startForegroundService(Intent(c, TransferService::class.java).putExtra("config", config.toString()))
                val deadline = System.currentTimeMillis() + 90_000L
                var state = JSONObject()
                while (System.currentTimeMillis() < deadline) {
                    Thread.sleep(300)
                    state = TransferService.state(c)
                    val st = state.optString("status")
                    if (st in listOf("complete", "interrupted", "stopped", "error")) break
                }
                val fileUris = mutableListOf<Uri>()
                val pubObj = state.optJSONObject("published") ?: JSONObject()
                pubObj.keys().forEach { key ->
                    val uriStr = pubObj.optString(key)
                    if (uriStr.isNotEmpty()) {
                        val u = Uri.parse(uriStr)
                        fileUris.add(u)
                        publishedUris.add(u)
                    }
                }
                val pubDirs = state.optJSONObject("publishedDirectories") ?: JSONObject()
                pubDirs.keys().forEach { key ->
                    val uriStr = pubDirs.optString(key)
                    if (uriStr.isNotEmpty()) publishedUris.add(Uri.parse(uriStr))
                }
                check(state.optString("status") == "complete") { "Transfer did not complete: $state" }
                if (expectedSha.isNotEmpty()) {
                    check(fileUris.isNotEmpty()) { "No published URI recorded: $state" }
                    val actualSha = c.contentResolver.openInputStream(fileUris.first())!!.use {
                        sha256(it.readBytes())
                    }
                    check(actualSha == expectedSha) { "SHA-256 mismatch: $actualSha != $expectedSha" }
                }
                out.putString("transferRoute", state.optString("route"))
                out.putString("transferStatus", state.optString("status"))
            }

            out.putString("status", "PASS_CUSTOM_IROH_RELAY_REGRESSION")
            out.putString("checkedUrl", normalized)
            out.putString("uiCheck", checkText)
            exit = 0
        } catch (t: Throwable) {
            out.putString("error", android.util.Log.getStackTraceString(t))
            exit = 1
        } finally {
            for (uri in publishedUris) {
                runCatching { c.contentResolver.delete(uri, null, null) }
            }
            receiveId?.let { id ->
                runCatching { File(c.filesDir, "received/$id").deleteRecursively() }
                runCatching { File(c.filesDir, "blobs/$id").deleteRecursively() }
            }
            runCatching { File(c.cacheDir, "ciroh-mismatch-cache").deleteRecursively() }
            runCatching { File(c.cacheDir, "ciroh-mismatch-out").deleteRecursively() }
            savedSettings.restore()
            AppSettings.resetCacheForTests()
            transferPrefs.edit().apply {
                if (savedTransfer == null) remove("state") else putString("state", savedTransfer)
                commit()
            }
            activity?.let { act -> runCatching { main { act.finish() } } }
            r.finish(exit, out)
        }
    }
}
