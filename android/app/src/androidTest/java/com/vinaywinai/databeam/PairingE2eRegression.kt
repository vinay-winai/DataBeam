package com.vinaywinai.databeam

import android.app.AlertDialog
import android.app.Instrumentation
import android.net.Uri
import android.os.Bundle
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import org.json.JSONObject
import java.io.File
import java.security.MessageDigest

/**
 * Live PC <-> Android pairing and unpaired LAN discovery E2E harness.
 * Driven by android/scripts/pairing_lan_e2e.py via files/pairing-e2e-cmd.jsonl.
 */
object PairingE2eRegression {
    private fun findButton(root: View?, predicate: (String) -> Boolean): Button? {
        if (root == null) return null
        if (root is Button && root.isShown && predicate(root.text?.toString().orEmpty())) return root
        if (root is ViewGroup) {
            for (i in 0 until root.childCount) {
                findButton(root.getChildAt(i), predicate)?.let { return it }
            }
        }
        return null
    }

    private fun sha256(bytes: ByteArray): String =
        MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }

    fun run(runner: Instrumentation, config: JSONObject) {
        val c = runner.targetContext
        val settingsBackup = PrefsBackup(c.getSharedPreferences("settings", 0))
        val pairingBackup = PrefsBackup(c.getSharedPreferences("databeam_pairing", 0))
        val transferBackup = PrefsBackup(c.getSharedPreferences("transfer", 0))
        val cmdFile = File(c.filesDir, config.optString("cmdFile", "pairing-e2e-cmd.jsonl"))
        cmdFile.delete()

        var activity: MainActivity? = null
        var outcome = 1
        val out = Bundle()

        fun main(block: () -> Unit) = runner.runOnMain(block)
        fun emit(kind: String, payload: JSONObject) {
            runner.sendStatus(1, Bundle().apply {
                putString("pairing_event", kind)
                putString("payload", payload.toString())
            })
        }

        try {
            AppSettings.applySettingsProfile(c, SettingsProfile.PRO)
            PairingStore.resetAll(c)
            PairingStore.saveDeviceName(c, config.optString("deviceName", "DataBeam-Android-E2E"))
            val initialMode = PairingStore.DiscoveryMode.fromWire(config.optString("discoveryMode", "paired_only"))
            PairingStore.saveDiscoveryMode(c, initialMode)
            PairingStore.saveWanEnabled(c, false)
            TransferService.clearState(c, sync = true)

            activity = runner.launchMainActivity()
            runner.waitForIdleSync()
            Thread.sleep(500)
            main {
                (activity.mainField("cleanupDialog") as? AlertDialog)?.dismiss()
                activity!!.syncPairingConfig(forceRediscover = true)
            }
            runner.waitForIdleSync()
            emit("ready", JSONObject().put("mode", initialMode.wire))

            val deadline = System.currentTimeMillis() + 1000L * config.optInt("timeoutSeconds", 150).coerceIn(30, 300)
            var processed = 0
            var quit = false
            var lastSnap = ""
            var lastTransferKey = ""
            var lastOfferId = ""
            var lastPeersCount = -1
            var lastConfirmMsg = ""
            val publishedOut = JSONObject()

            while (!quit && System.currentTimeMillis() < deadline) {
                if (cmdFile.isFile) {
                    val lines = cmdFile.readLines(Charsets.UTF_8).filter { it.isNotBlank() }
                    while (processed < lines.size) {
                        val cmd = JSONObject(lines[processed++])
                        when (cmd.optString("cmd")) {
                            "join" -> {
                                val qr = cmd.getString("qr")
                                var joinRes = ""
                                main { joinRes = NativeBridge.pairingJoin(qr) }
                                emit("join_called", JSONObject().put("result", joinRes))
                            }
                            "set_mode" -> {
                                val mode = PairingStore.DiscoveryMode.fromWire(cmd.getString("mode"))
                                main {
                                    PairingStore.saveDiscoveryMode(c, mode)
                                    activity!!.syncPairingConfig(forceRediscover = true)
                                }
                                emit("mode_set", JSONObject().put("mode", mode.wire))
                            }
                            "reset_all" -> {
                                main {
                                    PairingStore.resetAll(c)
                                    NativeBridge.pairingResetAll()
                                    activity!!.syncPairingConfig(forceRediscover = true)
                                }
                                emit("reset_done", JSONObject())
                            }
                            "accept_offer" -> {
                                var clicked = false
                                var detail = ""
                                main {
                                    val dialog = activity!!.pairingState.incomingDialog
                                    if (dialog == null || !dialog.isShowing) {
                                        detail = "incomingDialog not showing"
                                    } else {
                                        val btn = findButton(dialog.window?.decorView) { label ->
                                            val l = label.trim().lowercase()
                                            l == "accept" || l == "receive" || l == "accept & receive"
                                        }
                                        if (btn == null) {
                                            detail = "Accept button not found"
                                        } else {
                                            clicked = btn.performClick()
                                        }
                                    }
                                }
                                emit("accept_clicked", JSONObject().put("ok", clicked).put("detail", detail))
                                if (!clicked) error("Failed to accept incoming offer: $detail")
                            }
                            "quit" -> {
                                quit = true
                                break
                            }
                        }
                    }
                }

                // Poll pairing events through the real MainActivity loop.
                var confirmText = ""
                var offerJson: JSONObject? = null
                var snapJson = ""
                var peersCount = 0
                main {
                    val act = activity!!
                    act.pollPairing()
                    act.pairingState.joinConfirmDialog?.takeIf { it.isShowing }?.let { dlg ->
                        confirmText = dlg.findViewById<android.widget.TextView>(android.R.id.message)?.text?.toString().orEmpty()
                    }
                    act.pairingState.displayedIncomingOffer?.let { offerJson = JSONObject(it.toString()) }
                    val cfg = PairingStore.load(c)
                    peersCount = cfg.peers.length()
                    snapJson = act.pairingState.snapshot?.toString().orEmpty()
                }
                if (confirmText.isNotEmpty() && confirmText != lastConfirmMsg) {
                    lastConfirmMsg = confirmText
                    emit("join_confirm", JSONObject().put("message", confirmText))
                }
                if (peersCount != lastPeersCount) {
                    lastPeersCount = peersCount
                    emit("peers_count", JSONObject().put("count", peersCount))
                }
                if (snapJson.isNotEmpty() && snapJson != lastSnap) {
                    lastSnap = snapJson
                    emit("snapshot", JSONObject(snapJson))
                }
                offerJson?.let { ev ->
                    val oid = ev.optString("offer_id")
                    if (oid.isNotEmpty() && oid != lastOfferId) {
                        lastOfferId = oid
                        emit("incoming_offer", ev)
                    }
                }

                val ts = TransferService.state(c)
                val tKey = "${ts.optString("id")}|${ts.optString("status")}|${ts.optLong("done")}|${ts.optString("message")}"
                if (tKey != lastTransferKey && ts.optString("id").isNotEmpty()) {
                    lastTransferKey = tKey
                    emit("transfer_state", ts)
                    if (ts.optString("status") == "complete") {
                        val pub = ts.optJSONObject("published")
                        if (pub != null) {
                            val keys = pub.keys()
                            while (keys.hasNext()) {
                                val name = keys.next()
                                val uriStr = pub.optString(name)
                                val uri = Uri.parse(uriStr)
                                val bytes = c.contentResolver.openInputStream(uri)?.use { it.readBytes() }
                                if (bytes != null) {
                                    publishedOut.put(name, JSONObject().put("uri", uriStr).put("sha256", sha256(bytes)).put("size", bytes.size))
                                }
                            }
                            out.putString("published_hashes", publishedOut.toString())
                            emit("published_hashes", publishedOut)
                        }
                        out.putString("transfer_state", ts.toString())
                    }
                }

                Thread.sleep(250)
            }
            if (!quit) error("Timed out waiting for pairing E2E completion")
            outcome = 0
            out.putString("status", "PASS_PAIRING_E2E")
        } catch (t: Throwable) {
            out.putString("error", t.stackTraceToString())
            emit("error", JSONObject().put("error", t.stackTraceToString()))
            outcome = 1
        } finally {
            cmdFile.delete()
            runCatching { main { activity?.pairingState?.lanDiscovery?.close() } }
            runCatching {
                val cur = TransferService.state(c)
                if (cur.optString("status") in listOf("running", "stopping")) {
                    c.startService(android.content.Intent(c, TransferService::class.java).setAction("stop"))
                }
            }
            runCatching { activity?.finish() }
            runCatching { transferBackup.restore() }
            runCatching { pairingBackup.restore() }
            runCatching { settingsBackup.restore() }
            runner.finish(outcome, out)
        }
    }
}
