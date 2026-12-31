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
import org.json.JSONArray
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
        val skipUi = args.getString("skip_ui") == "true"
        val sendFixtureBytes = args.getString("send_fixture_bytes")?.toIntOrNull() ?: 0
        val easyReceiveCode = args.getString("easy_receive_code")?.trim().orEmpty()
        val easyCrocRelay = args.getString("easy_croc_relay")?.trim().orEmpty()
        val settingsPrefs = c.getSharedPreferences("settings", 0)
        val transferPrefs = c.getSharedPreferences("transfer", 0)
        var savedSettings: PrefsBackup? = null
        var savedTransfer: String? = null
        var ownsTransfer = false
        val publishedUris = mutableListOf<Uri>()
        var receiveId: String? = null
        var sendId: String? = null
        var activity: MainActivity? = null
        val out = Bundle()
        var exit = 1

        fun main(block: () -> Unit) = r.runOnMain(block)

        try {
            check(!TransferService.isBusy()) { "TransferService is busy" }
            savedSettings = PrefsBackup(settingsPrefs)
            savedTransfer = transferPrefs.getString("state", null)
            ownsTransfer = true
            val normalized = AppSettings.validateCustomIrohRelayUrl(rawUrl).getOrThrow()
            NativeBridge.initialize(c)
            var checkText = ""

            if (!skipUi) {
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
                val parentCol = headerAdv.parent as ViewGroup
                val headerIdx = parentCol.indexOfChild(headerAdv)
                val container = parentCol.getChildAt(headerIdx + 1) as ViewGroup
                val addBtn = container.findButton("+ Add custom Iroh relay")
                    ?: error("Missing + Add custom Iroh relay button")
                main { addBtn.performClick() }
                r.waitForIdleSync()
                val addDlg = activity.mainField("customRelayDialog") as? android.app.AlertDialog
                    ?: error("Add custom Iroh relay dialog did not open")
                main {
                    val urlInput = findInputWithHint(addDlg.window!!.decorView, "https://relay.example.com")
                        ?: error("Missing URL input in dialog")
                    urlInput.setText(rawUrl)
                    addDlg.getButton(android.app.AlertDialog.BUTTON_POSITIVE).performClick()
                }
                val saveDeadline = System.currentTimeMillis() + 30_000L
                while (System.currentTimeMillis() < saveDeadline) {
                    var showing = false
                    main { showing = addDlg.isShowing }
                    if (AppSettings.activeCustomIrohRelay(c) == normalized && !showing) break
                    Thread.sleep(250)
                }
                r.waitForIdleSync()
                check(AppSettings.activeCustomIrohRelay(c) == normalized) { "Save did not verify and persist relay" }
                main { check(!addDlg.isShowing) { "Add custom Iroh relay dialog did not close after Save" } }

                // Unreachable relay via Edit dialog must fail verification without overwriting saved URL.
                val editBtn = container.findButton("Edit") ?: error("Missing Edit button after save")
                main { editBtn.performClick() }
                r.waitForIdleSync()
                val editDlg = activity.mainField("customRelayDialog") as? android.app.AlertDialog
                    ?: error("Edit custom Iroh relay dialog did not open")
                main {
                    val urlInput = findInputWithHint(editDlg.window!!.decorView, "https://relay.example.com")
                        ?: error("Missing URL input in Edit dialog")
                    urlInput.setText("https://127.0.0.1:1/")
                    editDlg.getButton(android.app.AlertDialog.BUTTON_POSITIVE).performClick()
                }
                val failSaveDeadline = System.currentTimeMillis() + 25_000L
                var failSaveText = ""
                while (System.currentTimeMillis() < failSaveDeadline) {
                    Thread.sleep(250)
                    var saveEnabled = false
                    main {
                        saveEnabled = editDlg.getButton(android.app.AlertDialog.BUTTON_POSITIVE).isEnabled
                        failSaveText = findTextView(editDlg.window!!.decorView) {
                            it.text?.toString().orEmpty().startsWith("Could not save")
                        }?.text?.toString().orEmpty()
                    }
                    if (failSaveText.isNotEmpty() && saveEnabled) break
                }
                check(failSaveText.startsWith("Could not save")) { "Unreachable Save did not report error: '$failSaveText'" }
                check(AppSettings.activeCustomIrohRelay(c) == normalized) { "Failed Save overwrote existing relay" }
                main { editDlg.getButton(android.app.AlertDialog.BUTTON_NEGATIVE).performClick() }
                r.waitForIdleSync()

                val savedRadio = findTextView(container) { it.text?.toString() == normalized } as? android.widget.RadioButton
                    ?: error("Missing saved relay radio button")
                check(savedRadio.isChecked) { "Saved relay radio should be checked" }
                val noneRadio = findTextView(container) { it.text?.toString() == "None (Default public Iroh relays)" } as? android.widget.RadioButton
                    ?: error("Missing None radio button")
                main { noneRadio.performClick() }
                r.waitForIdleSync()
                check(AppSettings.activeCustomIrohRelay(c) == "") { "None radio should disable custom relay" }
                check(AppSettings.savedCustomIrohRelay(c) == normalized) { "None radio must keep saved URL" }
                val reEnableRadio = findTextView(container) { it.text?.toString() == normalized } as? android.widget.RadioButton
                    ?: error("Saved relay radio vanished after turning off")
                main { reEnableRadio.performClick() }
                r.waitForIdleSync()
                check(AppSettings.activeCustomIrohRelay(c) == normalized) { "Clicking saved radio should re-enable" }
                val checkBtn = container.findButton("Check") ?: error("Missing Check button")
                main { checkBtn.performClick() }
                val checkDeadline = System.currentTimeMillis() + 30_000L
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
                check(checkText.matches(Regex("^Reachable · \\d+ms$"))) {
                    "UI Check did not report Reachable with latency: '$checkText'"
                }
                if (args.getString("capture_screenshot") == "true") {
                    main {
                        val scroll = activity.mainField("screenScroll") as android.widget.ScrollView
                        val loc = IntArray(2)
                        headerAdv.getLocationOnScreen(loc)
                        val sloc = IntArray(2)
                        scroll.getLocationOnScreen(sloc)
                        scroll.smoothScrollBy(0, (loc[1] - sloc[1] - 48).coerceAtLeast(0))
                    }
                    Thread.sleep(500)
                    r.waitForIdleSync()
                    r.saveScreenshot(c.cacheDir, "custom-iroh-settings.png")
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
            }

            // Restore Advanced mode for native mismatch + optional live transfers.
            AppSettings.applySettingsProfile(c, SettingsProfile.PRO)
            AppSettings.saveCustomIrohRelay(c, normalized).getOrThrow()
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

            // 4. Optional live Desktop -> Phone Sendme or EasySendMe transfer over the custom Iroh relay.
            if (receiveTicket.isNotEmpty() || easyReceiveCode.isNotEmpty()) {
                val id = "ciroh-${UUID.randomUUID().toString().take(8)}"
                receiveId = id
                val config = JSONObject()
                    .put("id", id)
                    .put("action", "receive")
                    .put("saveFolder", "")
                    .put("testTimeoutSeconds", 120)
                if (easyReceiveCode.isNotEmpty()) {
                    if (easyCrocRelay.isNotEmpty()) {
                        AppSettings.upsertCustomRelay(c, null, easyCrocRelay, "").getOrThrow()
                        config.put("relay", easyCrocRelay)
                    }
                    config.put("mode", "EasySendMe")
                        .put("code", easyReceiveCode)
                        .put("unwrapSendme", false)
                } else {
                    config.put("mode", "Sendme")
                        .put("ticket", receiveTicket)
                        .put("unwrapSendme", false)
                }
                c.startForegroundService(Intent(c, TransferService::class.java).putExtra("config", config.toString()))
                val deadline = System.currentTimeMillis() + 90_000L
                var state = JSONObject()
                while (System.currentTimeMillis() < deadline) {
                    Thread.sleep(300)
                    val snap = TransferService.state(c)
                    if (snap.optString("id") != id) continue
                    state = snap
                    val st = state.optString("status")
                    if (st in listOf("complete", "interrupted", "stopped", "error")) break
                }
                check(state.optString("id") == id) { "Timed out waiting for receive id=$id" }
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
                out.putString("transferMode", config.optString("mode"))
            }

            // 5. Optional live Phone -> Desktop Sendme send (emits ticket for relay-only PC download).
            if (sendFixtureBytes > 0) {
                val id = "ciroh-send-${UUID.randomUUID().toString().take(8)}"
                sendId = id
                val src = File(c.filesDir, "ciroh-send-fixture.bin")
                src.writeBytes(ByteArray(sendFixtureBytes) { i -> (i % 251).toByte() })
                val config = JSONObject()
                    .put("id", id)
                    .put("action", "send")
                    .put("mode", "Sendme")
                    .put("paths", JSONArray().put(src.absolutePath))
                    .put("oneShot", true)
                    .put("testTimeoutSeconds", 120)
                c.startForegroundService(Intent(c, TransferService::class.java).putExtra("config", config.toString()))
                val deadline = System.currentTimeMillis() + 120_000L
                var emitted = false
                var state = JSONObject()
                while (System.currentTimeMillis() < deadline) {
                    Thread.sleep(300)
                    val snap = TransferService.state(c)
                    if (snap.optString("id") != id) continue
                    state = snap
                    val ticket = state.optString("ticket")
                    if (!emitted && ticket.isNotEmpty()) {
                        emitted = true
                        r.sendStatus(1, Bundle().apply { putString("phone_ticket", ticket) })
                    }
                    val st = state.optString("status")
                    if (st in listOf("complete", "interrupted", "stopped", "error")) break
                }
                check(state.optString("id") == id) { "Timed out waiting for send id=$id" }
                check(emitted) { "Phone sender did not emit a ticket: $state" }
                check(state.optString("status") == "complete") { "Phone sender did not complete: $state" }
                out.putString("sendStatus", state.optString("status"))
                out.putString("sendRoute", state.optString("route"))
            }

            out.putString("status", "PASS_CUSTOM_IROH_RELAY_REGRESSION")
            out.putString("checkedUrl", normalized)
            out.putString("uiCheck", checkText)
            exit = 0
        } catch (t: Throwable) {
            out.putString("error", android.util.Log.getStackTraceString(t))
            exit = 1
        } finally {
            if (ownsTransfer) {
                val ownedIds = listOfNotNull(receiveId, sendId).toSet()
                if (ownedIds.isNotEmpty() && TransferService.isBusy() && TransferService.state(c).optString("id") in ownedIds) {
                    runCatching { c.startService(Intent(c, TransferService::class.java).setAction("stop")) }
                    val stopDeadline = System.currentTimeMillis() + 10_000L
                    while (TransferService.isBusy() && System.currentTimeMillis() < stopDeadline) {
                        Thread.sleep(150)
                    }
                }
                for (uri in publishedUris) {
                    runCatching { c.contentResolver.delete(uri, null, null) }
                }
                receiveId?.let { id ->
                    runCatching { File(c.filesDir, "received/$id").deleteRecursively() }
                    runCatching { File(c.filesDir, "blobs/$id").deleteRecursively() }
                }
                sendId?.let { id ->
                    runCatching { File(c.filesDir, "blobs/$id").deleteRecursively() }
                    runCatching { File(c.filesDir, "ciroh-send-fixture.bin").delete() }
                }
                runCatching { File(c.cacheDir, "ciroh-mismatch-cache").deleteRecursively() }
                runCatching { File(c.cacheDir, "ciroh-mismatch-out").deleteRecursively() }
                savedSettings?.restore()
                AppSettings.resetCacheForTests()
                transferPrefs.edit().apply {
                    if (savedTransfer == null) remove("state") else putString("state", savedTransfer)
                    commit()
                }
            }
            activity?.let { act -> runCatching { main { act.finish() } } }
            r.finish(exit, out)
        }
    }
}
