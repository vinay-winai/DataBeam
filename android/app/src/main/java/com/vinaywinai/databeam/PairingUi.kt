package com.vinaywinai.databeam

import android.app.AlertDialog
import android.app.Dialog
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.StatFs
import android.os.SystemClock
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.ScrollView
import android.widget.Switch
import android.widget.TextView
import android.widget.Toast
import org.json.JSONArray
import org.json.JSONObject
import java.util.UUID

private const val PENDING_TARGET_TTL_MS = 30_000L
private const val PENDING_REPLACEMENT_TTL_MS = 60_000L
private const val MAX_SENT_PAIRED_OFFERS = 4
private const val INCOMING_OFFER_TTL_MS = 180_000L
private const val ACCEPTED_OFFER_DEDUP_TTL_MS = 180_000L
private const val MAX_ACCEPTED_OFFER_KEYS = 32

internal data class SentPairedOffer(
    val offerId: String,
    val peerId: String,
    val peerName: String,
    val sessionId: String,
    val secretValue: String = "",
)

internal data class PendingReplacementOffer(
    val prevOfferId: String,
    val peerId: String,
    val peerName: String,
    val createdAtMs: Long,
)

internal data class ActivePairedOffer(
    val offerId: String,
    val peerId: String,
    val engine: String,
    val contentHash: String?,
    val summary: String,
    val totalBytes: Long,
    val sessionId: String,
)

internal enum class OfferReplaceAction {
    NOT_REPLACEMENT,
    AUTO_REPLACE_STOP,
    AUTO_REPLACE_PAUSE,
    PROMPT_ONLY,
}

internal fun JSONObject.optPresentString(key: String): String? =
    if (isNull(key)) null else optString(key).takeIf { it.isNotBlank() && it != "null" }

internal fun evaluateOfferReplacement(
    active: ActivePairedOffer?,
    incoming: JSONObject,
    transferStatus: String,
    transferSessionId: String,
    doneBytes: Long,
    totalBytes: Long,
    needsHotspotJoin: Boolean,
): OfferReplaceAction {
    val replaces = incoming.optPresentString("replaces_offer_id")
        ?: return OfferReplaceAction.NOT_REPLACEMENT
    if (!incoming.optBoolean("paired")) return OfferReplaceAction.PROMPT_ONLY
    val peerId = incoming.optString("peer_id").takeIf { it.isNotBlank() && it != "null" }
        ?: return OfferReplaceAction.PROMPT_ONLY
    if (active == null || active.peerId != peerId || active.offerId != replaces) {
        return OfferReplaceAction.PROMPT_ONLY
    }
    if (transferSessionId.isEmpty() || transferSessionId != active.sessionId) {
        return OfferReplaceAction.PROMPT_ONLY
    }
    if (transferStatus !in listOf("running", "paused", "interrupted")) {
        return OfferReplaceAction.PROMPT_ONLY
    }
    val engine = incoming.optString("engine")
    if (engine == "croc" && incoming.optBoolean("uses_custom_relay")) {
        return OfferReplaceAction.PROMPT_ONLY
    }
    if (needsHotspotJoin) return OfferReplaceAction.PROMPT_ONLY
    val incomingHash = incoming.optString("content_hash").trim().lowercase().takeIf { it.length == 64 }
    val activeHash = active.contentHash?.trim()?.lowercase()?.takeIf { it.length == 64 }
    val sameEngine = engine == active.engine
    if (activeHash != null && incomingHash != null) {
        return if (activeHash == incomingHash) {
            if (sameEngine) OfferReplaceAction.AUTO_REPLACE_PAUSE else OfferReplaceAction.AUTO_REPLACE_STOP
        } else {
            OfferReplaceAction.PROMPT_ONLY
        }
    }
    val incomingBytes = incoming.optLong("total_bytes")
    if (active.totalBytes > 0L && incomingBytes > 0L && active.totalBytes != incomingBytes) {
        return OfferReplaceAction.PROMPT_ONLY
    }
    val incomingSummary = incoming.optString("summary")
    if (active.summary.isNotEmpty() && incomingSummary.isNotEmpty() && active.summary != incomingSummary) {
        return OfferReplaceAction.PROMPT_ONLY
    }
    val effectiveTotal = if (totalBytes > 0L) totalBytes else active.totalBytes
    if (effectiveTotal > 0L && doneBytes.toDouble() / effectiveTotal.toDouble() >= SlowRelayAdvisor.MAX_PROGRESS_RATIO) {
        return OfferReplaceAction.PROMPT_ONLY
    }
    return if (sameEngine) OfferReplaceAction.AUTO_REPLACE_PAUSE else OfferReplaceAction.AUTO_REPLACE_STOP
}

internal fun incomingOfferDedupKey(ev: JSONObject): String {
    val peer = ev.optString("peer_id").takeIf { it.isNotBlank() && it != "null" }
        ?: "unpaired:${ev.optString("peer_name")}"
    val contentHash = ev.optString("content_hash").takeIf { it.isNotBlank() && it != "null" }
    val payload = if (contentHash != null) "h:$contentHash" else "s:${ev.optLong("total_bytes")}|${ev.optString("summary")}"
    val replaces = ev.optPresentString("replaces_offer_id")
    return if (ev.optBoolean("_isReplacementPrompt") || replaces != null) {
        "$peer|${ev.optString("engine")}|${ev.optString("secret_value")}|$payload|r:${ev.optString("offer_id")}"
    } else {
        "$peer|${ev.optString("engine")}|${ev.optString("secret_value")}|$payload"
    }
}

internal class PairingSessionState {
    var initialized = false
    var lanDiscovery: LanDiscovery? = null
    var lastLanRefreshMs = 0L
    var lanNotReadyBackoffMs = 1_000L
    var lastSnapshotMs = 0L
    var snapshot = JSONObject()
    var lastLanSignature = ""
    val settingsPeerStatusViews = mutableListOf<Triple<String, TextView?, View>>()
    var hostDialog: Dialog? = null
    var hostStatusView: TextView? = null
    var hostQrView: ImageView? = null
    var hostQrLoading: View? = null
    var hostCopyButton: Button? = null
    var hostQrPollRunnable: Runnable? = null
    var hostSessionId = ""
    var hostQrCode = ""
    var joinDialog: AlertDialog? = null
    var joinConfirmDialog: AlertDialog? = null
    var incomingDialog: Dialog? = null
    var displayedIncomingOffer: JSONObject? = null
    val incomingQueue = ArrayDeque<JSONObject>()
    val acceptedOfferKeys = LinkedHashMap<String, Long>()
    var incomingExpiresView: TextView? = null
    var pendingTargetKind = ""
    var pendingTargetId = ""
    var pendingTargetName = ""
    var pendingTargetAtMs = 0L
    var pendingTargetPrevSessionId = ""
    var dispatchedOfferForValue = ""
    val lastPairedOffers = LinkedHashMap<String, SentPairedOffer>()
    val pendingReplacementTargets = mutableListOf<PendingReplacementOffer>()
    var activePairedOffer: ActivePairedOffer? = null
    var pendingReplacementOffer: JSONObject? = null
    var pendingReplacementPrevSessionId = ""
    var pendingReplacementAtMs = 0L
    var pendingReplacementSameEngine = false

    fun clearPendingTarget() {
        pendingTargetKind = ""
        pendingTargetId = ""
        pendingTargetName = ""
        pendingTargetAtMs = 0L
        pendingTargetPrevSessionId = ""
    }

    fun clearSentPairedOffers() {
        lastPairedOffers.clear()
        pendingReplacementTargets.clear()
    }

    fun clearPendingReplacement() {
        pendingReplacementOffer = null
        pendingReplacementPrevSessionId = ""
        pendingReplacementAtMs = 0L
        pendingReplacementSameEngine = false
    }

    fun clearActivePairedOffer() {
        activePairedOffer = null
    }

    fun recordSentPairedOffer(offer: SentPairedOffer) {
        lastPairedOffers.remove(offer.peerId)
        lastPairedOffers[offer.peerId] = offer
        while (lastPairedOffers.size > MAX_SENT_PAIRED_OFFERS) {
            val first = lastPairedOffers.entries.iterator()
            if (!first.hasNext()) break
            first.next()
            first.remove()
        }
    }
}

private fun nativeError(rawCall: () -> String, fallback: String): Pair<JSONObject?, String?> {
    val parsed = runCatching { JSONObject(rawCall()) }.getOrNull() ?: return null to fallback
    val err = parsed.optString("error")
    return if (err.isNotEmpty()) parsed to err else parsed to null
}

internal fun MainActivity.initPairing() {
    if (pairingState.initialized) return
    val cfg = PairingStore.load(this)
    if (cfg.loadBlocked) return
    pairingState.initialized = true
    runCatching { NativeBridge.pairingConfigure(PairingStore.toNativeConfigJson(this)) }
    if (pairingState.lanDiscovery == null) {
        pairingState.lanDiscovery = LanDiscovery(applicationContext)
    }
}

internal fun MainActivity.syncPairingConfig(forceRediscover: Boolean = false) {
    if (PairingStore.load(this).loadBlocked) return
    initPairing()
    runCatching { NativeBridge.pairingConfigure(PairingStore.toNativeConfigJson(this)) }
    pairingState.lanDiscovery?.startOrRefresh(forceRediscover = forceRediscover)
    refreshPairingSnapshot(force = true)
    refreshPairingSendBar()
}

private fun snapshotLanSignature(snap: JSONObject): String {
    val arr = snap.optJSONArray("lan_peers") ?: return "${snap.optString("discovery_mode")}|${snap.optBoolean("wan_enabled")}|"
    val ids = buildString {
        for (i in 0 until arr.length()) {
            val lp = arr.optJSONObject(i) ?: continue
            append(lp.optString("key")).append(':').append(lp.optString("paired_peer_id")).append(':').append(lp.optString("display_name")).append(';')
        }
    }
    return "${snap.optString("discovery_mode")}|${snap.optBoolean("wan_enabled")}|$ids"
}

internal fun MainActivity.refreshPairingSnapshot(force: Boolean = false) {
    val now = SystemClock.elapsedRealtime()
    if (!force && now - pairingState.lastSnapshotMs < 2000L) return
    pairingState.lastSnapshotMs = now
    runCatching {
        val raw = NativeBridge.pairingSnapshot()
        if (raw.isNotBlank()) {
            val snap = JSONObject(raw)
            pairingState.snapshot = snap
            val lanPeers = snap.optJSONArray("lan_peers")
            if (lanPeers != null && lanPeers.length() > 0) {
                val pairedIps = mutableMapOf<String, String>()
                for (i in 0 until lanPeers.length()) {
                    val peer = lanPeers.optJSONObject(i) ?: continue
                    val peerId = peer.optString("paired_peer_id")
                    if (peerId.isEmpty() || peerId == "null") continue
                    val addrs = peer.optJSONArray("addrs") ?: continue
                    for (j in 0 until addrs.length()) {
                        val host = addrs.optString(j).substringBeforeLast(':')
                        if (host.count { it == '.' } == 3) {
                            pairedIps[peerId] = host
                            break
                        }
                    }
                }
                if (pairedIps.isNotEmpty()) {
                    pairingState.lanDiscovery?.recordPairedLanPeers(pairedIps)
                }
            }
        }
    }
}

internal fun MainActivity.pollPairing() {
    if (!pairingState.initialized) return
    val now = SystemClock.elapsedRealtime()
    val ready = pairingState.lanDiscovery?.isReady == true
    val lanRefreshIntervalMs = if (ready) {
        pairingState.lanNotReadyBackoffMs = 1_000L
        10_000L
    } else {
        pairingState.lanNotReadyBackoffMs
    }
    if (now - pairingState.lastLanRefreshMs >= lanRefreshIntervalMs) {
        pairingState.lastLanRefreshMs = now
        val cfg = PairingStore.load(this)
        if (cfg.discoveryMode == PairingStore.DiscoveryMode.OFF) {
            pairingState.lanDiscovery?.stop()
        } else {
            pairingState.lanDiscovery?.startOrRefresh()
            if (pairingState.lanDiscovery?.isReady == false) {
                pairingState.lanNotReadyBackoffMs = (pairingState.lanNotReadyBackoffMs * 2L).coerceAtMost(10_000L)
            }
        }
    }
    pruneExpiredIncomingOffers(now)
    val raw = runCatching { NativeBridge.pairingPollEvents() }.getOrNull().orEmpty()
    if (raw.isNotBlank() && raw != "[]") {
        val arr = runCatching { JSONArray(raw) }.getOrNull()
        if (arr != null) {
            for (i in 0 until arr.length()) {
                arr.optJSONObject(i)?.let { ev -> runCatching { handlePairingEvent(ev) } }
            }
        }
    }
    refreshPairingSnapshot(force = false)
    val sig = snapshotLanSignature(pairingState.snapshot)
    if (sig != pairingState.lastLanSignature) {
        pairingState.lastLanSignature = sig
        refreshPairingSendBar()
        refreshPairingSettingsPeerStatuses()
    }
    maybeDispatchPendingPairingOffer()
    maybeDispatchPendingReplacementOffers()
    drainPendingReplacementOffer()
    renderNextIncomingOfferIfIdle()
}

private fun MainActivity.pruneAcceptedOfferKeys(nowMs: Long) {
    val it = pairingState.acceptedOfferKeys.entries.iterator()
    while (it.hasNext()) {
        if (nowMs >= it.next().value) it.remove()
    }
    while (pairingState.acceptedOfferKeys.size > MAX_ACCEPTED_OFFER_KEYS) {
        val first = pairingState.acceptedOfferKeys.entries.iterator()
        if (!first.hasNext()) break
        first.next()
        first.remove()
    }
}

private fun MainActivity.recordAcceptedOffer(ev: JSONObject, nowMs: Long = SystemClock.elapsedRealtime()) {
    val key = incomingOfferDedupKey(ev)
    pairingState.acceptedOfferKeys.remove(key)
    pairingState.acceptedOfferKeys[key] = nowMs + ACCEPTED_OFFER_DEDUP_TTL_MS
    pruneAcceptedOfferKeys(nowMs)
}

private fun MainActivity.isDuplicateOrRecentlyAcceptedOffer(ev: JSONObject, nowMs: Long = SystemClock.elapsedRealtime()): Boolean {
    pruneAcceptedOfferKeys(nowMs)
    val key = incomingOfferDedupKey(ev)
    val cur = TransferService.state(this)
    if (
        key in pairingState.acceptedOfferKeys &&
        !TransferService.isBusy() &&
        cur.optString("action") == "receive" &&
        cur.optString("status") in listOf("interrupted", "stopped", "paused") &&
        cur.optString("code") == ev.optString("secret_value")
    ) {
        pairingState.acceptedOfferKeys.remove(key)
        return false
    }
    if (key in pairingState.acceptedOfferKeys) return true
    if (pairingState.displayedIncomingOffer?.let(::incomingOfferDedupKey) == key) return true
    return pairingState.incomingQueue.any { incomingOfferDedupKey(it) == key }
}

private fun MainActivity.pruneExpiredIncomingOffers(nowMs: Long) {
    val expiredAny = pairingState.incomingQueue.removeAll { ev ->
        val receivedAt = ev.optLong("_receivedAtMs")
        receivedAt > 0L && nowMs - receivedAt >= INCOMING_OFFER_TTL_MS
    }
    val displayed = pairingState.displayedIncomingOffer
    if (displayed != null) {
        val receivedAt = displayed.optLong("_receivedAtMs")
        val remainingMs = INCOMING_OFFER_TTL_MS - (nowMs - receivedAt)
        if (receivedAt > 0L && remainingMs <= 0L) {
            pairingState.incomingDialog?.dismiss()
            pairingState.incomingDialog = null
            pairingState.displayedIncomingOffer = null
            pairingState.incomingExpiresView = null
            showTopToast("Incoming transfer offer expired.", 2_400L)
        } else if (receivedAt > 0L) {
            val secs = (remainingMs / 1000L).coerceAtLeast(0L)
            pairingState.incomingExpiresView?.text = "Expires in ${secs / 60}:%02d".format(secs % 60)
        }
    } else if (expiredAny) {
        showTopToast("Incoming transfer offer expired.", 2_400L)
    }
}

private fun MainActivity.handlePairingEvent(ev: JSONObject) {
    when (ev.optString("kind")) {
        "pairing_host_code_ready" -> {
            val sid = ev.optString("session_id")
            val qr = ev.optString("qr_code")
            if (sid == pairingState.hostSessionId && qr.isNotEmpty()) {
                pairingState.hostQrCode = qr
                pairingState.hostQrPollRunnable?.let { r -> pairingState.hostQrView?.removeCallbacks(r) }
                pairingState.hostQrPollRunnable = null
                pairingState.hostStatusView?.text = "Scan this QR on your other device, or copy the pairing code (expires in 3 min, single use)."
                pairingState.hostCopyButton?.apply {
                    isEnabled = true
                    alpha = 1f
                }
                runCatching {
                    val matrix = QrSharing.matrix(qr)
                    val pixels = IntArray(matrix.width * matrix.height) { i ->
                        if (matrix[i % matrix.width, i / matrix.width]) Color.BLACK else Color.WHITE
                    }
                    val bmp = Bitmap.createBitmap(pixels, matrix.width, matrix.height, Bitmap.Config.ARGB_8888)
                    pairingState.hostQrLoading?.visibility = View.GONE
                    pairingState.hostQrView?.setImageBitmap(bmp)
                    pairingState.hostQrView?.visibility = View.VISIBLE
                }
            }
        }
        "pairing_incoming_confirm" -> {
            val sid = ev.optString("session_id")
            val peerName = ev.optString("peer_name", "DataBeam device")
            val code = ev.optString("confirm_code")
            pairingState.hostDialog?.dismiss()
            pairingState.hostDialog = AlertDialog.Builder(this)
                .setTitle("Confirm pairing")
                .setMessage("Pair with $peerName?\n\nVerify this 6-digit code matches the other device:\n\n$code")
                .setCancelable(false)
                .setPositiveButton("Confirm pairing") { _, _ -> NativeBridge.pairingRespondConfirm(sid, true) }
                .setNegativeButton("Decline") { _, _ -> NativeBridge.pairingRespondConfirm(sid, false) }
                .show()
                .also { it.setCanceledOnTouchOutside(false) }
        }
        "pairing_join_confirm_code" -> {
            val peerName = ev.optString("peer_name", "DataBeam device")
            val code = ev.optString("confirm_code")
            pairingState.joinDialog?.dismiss()
            pairingState.joinConfirmDialog?.dismiss()
            pairingState.joinConfirmDialog = AlertDialog.Builder(this)
                .setTitle("Waiting for confirmation")
                .setMessage("Waiting for $peerName to confirm pairing.\n\nVerify this 6-digit code matches:\n\n$code")
                .setCancelable(false)
                .setNegativeButton("Cancel") { _, _ -> NativeBridge.pairingCancel() }
                .show()
                .also { it.setCanceledOnTouchOutside(false) }
        }
        "pairing_completed" -> {
            val peer = ev.optJSONObject("peer") ?: return
            pairingState.hostDialog?.dismiss()
            pairingState.joinDialog?.dismiss()
            pairingState.joinConfirmDialog?.dismiss()
            val existingPeers = PairingStore.load(this).peers
            val peerId = peer.optString("id")
            val originalName = peer.optString("name", "Device")
            val hasDuplicate = (0 until existingPeers.length()).any { i ->
                val p = existingPeers.optJSONObject(i) ?: return@any false
                p.optString("id") != peerId &&
                    PairingStore.peerDisplayName(p).trim().lowercase() == originalName.trim().lowercase()
            }
            if (!PairingStore.upsertPeer(this, peer)) {
                NativeBridge.pairingRevokePeer(peerId)
                alert("Could not save paired device because pairing storage could not be decrypted.")
                return
            }
            syncPairingConfig(forceRediscover = true)
            performHaptic(confirm = true)
            if (tab == "settings") showSettings("pairing")
            openPeerSaveAsDialog(peerId, originalName, hasDuplicate)
        }
        "pairing_cancelled" -> {
            pairingState.hostDialog?.dismiss()
            pairingState.joinConfirmDialog?.dismiss()
            showTopToast(ev.optString("reason", "Pairing cancelled."), 3_500L)
        }
        "peer_revoked" -> {
            val pid = ev.optString("peer_id")
            pairingState.incomingQueue.removeAll { it.optString("peer_id") == pid }
            val prefix = "$pid|"
            pairingState.acceptedOfferKeys.keys.removeAll { it.startsWith(prefix) }
            pairingState.lastPairedOffers.remove(pid)
            pairingState.pendingReplacementTargets.removeAll { it.peerId == pid }
            if (pairingState.activePairedOffer?.peerId == pid) {
                pairingState.clearActivePairedOffer()
            }
            if (pairingState.pendingReplacementOffer?.optString("peer_id") == pid) {
                pairingState.discardPendingReplacement()
            }
            if (pairingState.displayedIncomingOffer?.optString("peer_id") == pid) {
                pairingState.incomingDialog?.dismiss()
                pairingState.incomingDialog = null
                pairingState.displayedIncomingOffer = null
                pairingState.incomingExpiresView = null
            }
            refreshPairingSnapshot(force = true)
            refreshPairingSendBar()
        }
        "wan_peer_promoted" -> {
            PairingStore.updatePeerWanUsed(this, ev.optString("peer_id"), ev.optLong("last_wan_used_secs"))
            refreshPairingSnapshot(force = true)
        }
        "peer_rx_counter_updated" -> {
            PairingStore.updatePeerCounter(this, ev.optString("peer_id"), "last_rx_counter", ev.optLong("last_rx_counter"))
        }
        "peer_tx_counter_updated" -> {
            PairingStore.updatePeerCounter(this, ev.optString("peer_id"), "last_tx_counter", ev.optLong("last_tx_counter"))
        }
        "offer_send_result" -> {
            val label = ev.optString("target_label")
            val isBasic = AppSettings.isBasicProfile(this)
            val msg = if (ev.optBoolean("ok")) {
                if (isBasic) {
                    "Transfer request sent to $label"
                } else {
                    val via = if (ev.optBoolean("used_wan")) "Remote" else "LAN"
                    if (ev.optString("ack_status") == "auto_accepted") "Offer sent to $label ($via) · auto-accepted"
                    else "Offer sent to $label ($via)"
                }
            } else {
                ev.optString("error").ifEmpty { "Could not reach $label" }
            }
            showTopToast(msg, 3_500L)
        }
        "discovery_auto_reverted" -> {
            PairingStore.saveDiscoveryMode(this, PairingStore.DiscoveryMode.PAIRED_ONLY)
            syncPairingConfig()
            showTopToast(
                if (AppSettings.isBasicProfile(this)) "Nearby visibility reverted to My devices only."
                else "LAN discovery reverted to Paired only.",
                3_500L,
            )
        }
        "incoming_offer" -> {
            val incomingPeerId = ev.optPresentString("peer_id")
            if (incomingPeerId != null) {
                val peers = PairingStore.load(this).peers
                val matched = (0 until peers.length()).asSequence().mapNotNull { peers.optJSONObject(it) }.firstOrNull { it.optString("id") == incomingPeerId }
                if (matched != null) {
                    ev.put("peer_name", PairingStore.peerDisplayName(matched))
                }
            }
            val nowMs = SystemClock.elapsedRealtime()
            val localWifi = if (ev.optString("engine") == "croc") LocalWifiHandoff.fromOfferJson(ev.optJSONObject("local_wifi")) else null
            val needsHotspotJoin = localWifi != null && !LocalWifiHandoff.isJoinedTo(localWifi)
            val cur = TransferService.state(this)
            val curMetrics = ProgressEvents.metrics(cur)
            val curId = cur.optString("id")
            val foreignPendingStart = pendingStartId.isNotEmpty() && pendingStartId != curId
            val pending = pairingState.pendingReplacementOffer
            val replacingPending = !foreignPendingStart &&
                pending != null &&
                pending.optBoolean("paired") &&
                ev.optPresentString("replaces_offer_id") == pending.optString("offer_id")
            val effectiveActive = if (pending != null && pending.optBoolean("paired")) {
                ActivePairedOffer(
                    offerId = pending.optString("offer_id"),
                    peerId = pending.optString("peer_id"),
                    engine = pending.optString("engine"),
                    contentHash = pending.optString("content_hash").takeIf { it.length == 64 },
                    summary = pending.optString("summary"),
                    totalBytes = pending.optLong("total_bytes"),
                    sessionId = pairingState.pendingReplacementPrevSessionId,
                )
            } else {
                pairingState.activePairedOffer
            }
            val effectiveStatus = when {
                foreignPendingStart -> "complete"
                replacingPending && cur.optString("status") == "stopping" -> "paused"
                else -> cur.optString("status")
            }
            val replaceAction = evaluateOfferReplacement(
                active = effectiveActive,
                incoming = ev,
                transferStatus = effectiveStatus,
                transferSessionId = curId,
                doneBytes = if (curMetrics.preparing) 0L else curMetrics.done,
                totalBytes = if (curMetrics.preparing) 0L else curMetrics.total,
                needsHotspotJoin = needsHotspotJoin,
            )
            if (replaceAction == OfferReplaceAction.AUTO_REPLACE_PAUSE || replaceAction == OfferReplaceAction.AUTO_REPLACE_STOP) {
                val sameEngine = replaceAction == OfferReplaceAction.AUTO_REPLACE_PAUSE
                val usePause = sameEngine && ev.optString("engine") != "croc" && !cur.optBoolean("connectionRetained")
                val oldOfferId = ev.optPresentString("replaces_offer_id").orEmpty()
                val msg = if (sameEngine) "Sender restarted. Continuing…" else "Sender switched to a faster route. Restarting…"
                if (!ev.has("_receivedAtMs")) ev.put("_receivedAtMs", nowMs)
                pairingState.incomingQueue.removeAll { it.optString("offer_id") == oldOfferId }
                if (pairingState.displayedIncomingOffer?.optString("offer_id") == oldOfferId) {
                    pairingState.incomingDialog?.dismiss()
                }
                resumeDialog?.dismiss()
                reconnectDialog?.dismiss()
                if (TransferService.isBusy() || configurationLocked(cur) || cur.optBoolean("connectionRetained")) {
                    if (pairingState.pendingReplacementOffer?.optString("offer_id") != ev.optString("offer_id")) {
                        resolveDeferredAutoAccept(pairingState.pendingReplacementOffer, false)
                    }
                    pairingState.pendingReplacementOffer = ev
                    pairingState.pendingReplacementPrevSessionId = curId
                    pairingState.pendingReplacementAtMs = nowMs
                    pairingState.pendingReplacementSameEngine = sameEngine
                    if (!replacingPending) {
                        startService(Intent(this, TransferService::class.java).setAction(if (usePause) "pause" else "stop"))
                    }
                    showTopToast(msg, 3_200L)
                    return
                }
                val started = acceptIncomingOffer(ev, auto = true, replacing = true, toastOverride = msg)
                if (ev.optBoolean("auto_accept")) {
                    runCatching { NativeBridge.pairingResolveAutoAccept(ev.optString("offer_id"), started) }
                }
                if (started) {
                    pairingState.discardPendingReplacement()
                    recordAcceptedOffer(ev, nowMs)
                } else {
                    ev.put("_isReplacementPrompt", true)
                    if (pairingState.incomingQueue.size < 8 && pairingState.incomingQueue.none { it.optString("offer_id") == ev.optString("offer_id") }) {
                        pairingState.incomingQueue.addLast(ev)
                    }
                    renderNextIncomingOfferIfIdle()
                }
                return
            }
            val isReplacementPrompt = replaceAction == OfferReplaceAction.PROMPT_ONLY && ev.optPresentString("replaces_offer_id") != null
            if (isReplacementPrompt) {
                ev.put("_isReplacementPrompt", true)
            }
            val duplicate = isDuplicateOrRecentlyAcceptedOffer(ev, nowMs)
            if (duplicate) {
                if (ev.optBoolean("auto_accept")) {
                    runCatching { NativeBridge.pairingResolveAutoAccept(ev.optString("offer_id"), false) }
                }
                return
            }
            val paired = ev.optBoolean("paired")
            val autoAccept = ev.optBoolean("auto_accept")
            val customRelay = ev.optString("engine") == "croc" && ev.optBoolean("uses_custom_relay")
            val browserPublicOverride = ev.optString("engine") == "croc" &&
                AppSettings.relay(this).isNotEmpty() &&
                browserPublicRelayForLink(ev.optString("secret_value")) != null
            val totalBytes = ev.optLong("total_bytes")
            val canAuto = !isReplacementPrompt && paired && autoAccept && !customRelay && !browserPublicOverride && !needsHotspotJoin && !TransferService.isBusy() &&
                !configurationLocked() && hasEnoughFreeSpace(totalBytes)
            val didAuto = canAuto && acceptIncomingOffer(ev, auto = true)
            if (autoAccept) {
                runCatching { NativeBridge.pairingResolveAutoAccept(ev.optString("offer_id"), didAuto) }
            }
            if (didAuto) {
                recordAcceptedOffer(ev, nowMs)
                return
            }
            if (paired && autoAccept && !hasEnoughFreeSpace(totalBytes)) {
                showTopToast("Auto-accept skipped: not enough free space.", 3_500L)
            }
            ev.put("_receivedAtMs", nowMs)
            if (pairingState.incomingQueue.size < 8) pairingState.incomingQueue.addLast(ev)
            renderNextIncomingOfferIfIdle()
        }
        "error" -> {
            ev.optString("message").takeIf { it.isNotEmpty() }?.let { showTopToast(it, 3_500L) }
        }
    }
}

private fun MainActivity.hasEnoughFreeSpace(totalBytes: Long): Boolean =
    totalBytes <= 0L || runCatching { StatFs(filesDir.absolutePath).availableBytes >= totalBytes }.getOrDefault(true)

private fun engineLabel(wire: String): String = when (wire) {
    "croc" -> "Croc"
    "sendme" -> "Sendme"
    else -> "EasySendMe"
}

internal fun MainActivity.acceptIncomingOffer(
    ev: JSONObject,
    auto: Boolean,
    replacing: Boolean = false,
    toastOverride: String? = null,
    localOnlyOverride: Boolean = false,
    bypassOfflineCheck: Boolean = false,
    onDeferredAccept: (() -> Unit)? = null,
): Boolean {
    if (configurationLocked()) {
        showTopToast("Finish or pause the active transfer first.", 3_500L)
        return false
    }
    val engine = ev.optString("engine")
    val secret = ev.optString("secret_value")
    val localWifi = if (engine == "croc") LocalWifiHandoff.fromOfferJson(ev.optJSONObject("local_wifi")) else null
    val directLanIp = if (engine == "croc" && localWifi == null) {
        LocalWifiHandoff.fromLocalLanJson(ev.optJSONObject("local_lan"))
    } else null
    val sendmeLocalOnly = engine == "sendme" && NativeBridge.isDirectLanTicket(secret)
    val effectiveLocalOnly = sendmeLocalOnly || localOnlyOverride
    val modeLabel = engineLabel(engine)
    val customRelay = if (engine == "croc") AppSettings.relay(this) else ""
    val directHotspotJoin = engine == "croc" && LocalWifiHandoff.isJoined()
    if (!effectiveLocalOnly && !directHotspotJoin && directLanIp == null && !bypassOfflineCheck &&
        !NetworkStatus.allowsOfflineLanCroc(modeLabel, false, customRelay) &&
        !NetworkStatus.isDeviceOnline(this)
    ) {
        if (auto) return false
        val lanMode = offlineLanReceiveMode(modeLabel, secret)
        confirmOfflineLan(
            onContinue = if (lanMode != null) ({
                if (acceptIncomingOffer(
                        ev,
                        auto = false,
                        replacing = replacing,
                        toastOverride = toastOverride,
                        localOnlyOverride = true,
                    )
                ) {
                    onDeferredAccept?.invoke()
                }
            }) else null,
            onTryOnline = {
                if (acceptIncomingOffer(
                        ev,
                        auto = false,
                        replacing = replacing,
                        toastOverride = toastOverride,
                        bypassOfflineCheck = true,
                    )
                ) {
                    onDeferredAccept?.invoke()
                }
            },
        )
        return false
    }
    if (engine == "croc" && localWifi != null && LocalWifiHandoff.isJoinedTo(localWifi)) {
        LocalWifiHandoff.updateJoinedRelayMeta(localWifi, ev.optBoolean("uses_custom_relay"))
    }
    val bypassEasyCache = replacing || ev.optBoolean("_isReplacementPrompt") || ev.optPresentString("replaces_offer_id") != null
    scannedPeerVpnCode = if (engine == "croc" && ev.optBoolean("peer_vpn")) secret else ""
    scannedPakeCode = ""
    scannedPakeMode = ""
    selectMode(modeLabel)
    selectTab("receive")
    code.setText(secret)
    val overrideMode = if (localOnlyOverride) offlineLanReceiveMode(modeLabel, secret) else null
    val ok = runCatching {
        launch(
            "receive",
            keepPairedReplacements = replacing,
            bypassEasyCache = bypassEasyCache,
            overrideMode = overrideMode,
            localOnly = effectiveLocalOnly,
            directLanIp = directLanIp,
            bypassOfflineCheck = bypassOfflineCheck,
        )
    }.onFailure { alert(it.message ?: "Could not start receive") }.isSuccess
    val started = ok && configurationLocked()
    if (started && ev.optBoolean("paired")) {
        val peerId = ev.optString("peer_id")
        val offerId = ev.optString("offer_id")
        val sessionId = pendingStartId.ifEmpty { TransferService.state(this).optString("id") }
        if (peerId.isNotBlank() && peerId != "null" && offerId.isNotBlank() && sessionId.isNotBlank()) {
            pairingState.activePairedOffer = ActivePairedOffer(
                offerId = offerId,
                peerId = peerId,
                engine = engine,
                contentHash = ev.optString("content_hash").takeIf { it.length == 64 },
                summary = ev.optString("summary"),
                totalBytes = ev.optLong("total_bytes"),
                sessionId = sessionId,
            )
        }
    }
    if (started) {
        if (toastOverride != null) showTopToast(toastOverride, 3_200L)
        else if (auto) showTopToast("Auto-accepted ${ev.optString("summary")} from ${ev.optString("peer_name")}", 3_500L)
    }
    return started
}

internal fun MainActivity.promotePairedOffersForReplacement(expectedSessionId: String): Pair<List<SentPairedOffer>, List<PendingReplacementOffer>> {
    val prevSent = pairingState.lastPairedOffers.values.toList()
    val prevPending = pairingState.pendingReplacementTargets.toList()
    if (expectedSessionId.isBlank()) return prevSent to prevPending
    val nowMs = SystemClock.elapsedRealtime()
    val matching = pairingState.lastPairedOffers.values.filter { it.sessionId == expectedSessionId }
    pairingState.pendingReplacementTargets.removeAll { nowMs - it.createdAtMs > PENDING_REPLACEMENT_TTL_MS }
    if (matching.isNotEmpty()) {
        val matchedPeers = matching.mapTo(mutableSetOf()) { it.peerId }
        pairingState.pendingReplacementTargets.removeAll { it.peerId in matchedPeers }
        pairingState.lastPairedOffers.clear()
        matching.forEach { sent ->
            pairingState.pendingReplacementTargets.add(
                PendingReplacementOffer(sent.offerId, sent.peerId, sent.peerName, nowMs),
            )
        }
    }
    return prevSent to prevPending
}

internal fun MainActivity.restorePairedReplacementBackup(backup: Pair<List<SentPairedOffer>, List<PendingReplacementOffer>>) {
    pairingState.lastPairedOffers.clear()
    backup.first.forEach { pairingState.recordSentPairedOffer(it) }
    pairingState.pendingReplacementTargets.clear()
    pairingState.pendingReplacementTargets.addAll(backup.second)
}

internal fun PairingSessionState.saveReplacementState(out: android.os.Bundle) {
    pendingReplacementOffer?.let { out.putString("pendingReplacementOffer", it.toString()) }
    out.putString("pendingReplacementPrevSessionId", pendingReplacementPrevSessionId)
    out.putLong("pendingReplacementAtMs", pendingReplacementAtMs)
    out.putBoolean("pendingReplacementSameEngine", pendingReplacementSameEngine)
    if (lastPairedOffers.isNotEmpty()) {
        val arr = JSONArray()
        lastPairedOffers.values.forEach {
            arr.put(JSONObject().put("offerId", it.offerId).put("peerId", it.peerId).put("peerName", it.peerName).put("sessionId", it.sessionId).put("secretValue", it.secretValue))
        }
        out.putString("lastPairedOffers", arr.toString())
    }
    if (pendingReplacementTargets.isNotEmpty()) {
        val arr = JSONArray()
        pendingReplacementTargets.forEach {
            arr.put(JSONObject().put("prevOfferId", it.prevOfferId).put("peerId", it.peerId).put("peerName", it.peerName).put("createdAtMs", it.createdAtMs))
        }
        out.putString("pendingReplacementTargets", arr.toString())
    }
    activePairedOffer?.let {
        out.putString(
            "activePairedOffer",
            JSONObject()
                .put("offerId", it.offerId)
                .put("peerId", it.peerId)
                .put("engine", it.engine)
                .put("summary", it.summary)
                .put("totalBytes", it.totalBytes)
                .put("sessionId", it.sessionId)
                .apply { if (it.contentHash != null) put("contentHash", it.contentHash) }
                .toString(),
        )
    }
}

internal fun PairingSessionState.restoreReplacementState(saved: android.os.Bundle?) {
    if (saved == null) return
    pendingReplacementOffer = saved.getString("pendingReplacementOffer")?.let { runCatching { JSONObject(it) }.getOrNull() }
    pendingReplacementPrevSessionId = saved.getString("pendingReplacementPrevSessionId").orEmpty()
    pendingReplacementAtMs = saved.getLong("pendingReplacementAtMs", 0L)
    pendingReplacementSameEngine = saved.getBoolean("pendingReplacementSameEngine", false)
    lastPairedOffers.clear()
    saved.getString("lastPairedOffers")?.let { raw ->
        runCatching { JSONArray(raw) }.getOrNull()?.let { arr ->
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                recordSentPairedOffer(
                    SentPairedOffer(o.optString("offerId"), o.optString("peerId"), o.optString("peerName"), o.optString("sessionId"), o.optString("secretValue")),
                )
            }
        }
    }
    pendingReplacementTargets.clear()
    saved.getString("pendingReplacementTargets")?.let { raw ->
        runCatching { JSONArray(raw) }.getOrNull()?.let { arr ->
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                pendingReplacementTargets.add(
                    PendingReplacementOffer(o.optString("prevOfferId"), o.optString("peerId"), o.optString("peerName"), o.optLong("createdAtMs")),
                )
            }
        }
    }
    activePairedOffer = saved.getString("activePairedOffer")?.let { raw ->
        runCatching { JSONObject(raw) }.getOrNull()?.let { o ->
            ActivePairedOffer(
                offerId = o.optString("offerId"),
                peerId = o.optString("peerId"),
                engine = o.optString("engine"),
                contentHash = o.optString("contentHash").takeIf { it.length == 64 },
                summary = o.optString("summary"),
                totalBytes = o.optLong("totalBytes"),
                sessionId = o.optString("sessionId"),
            )
        }
    }
}

internal fun MainActivity.maybeDispatchPendingReplacementOffers() {
    if (pairingState.pendingReplacementTargets.isEmpty()) return
    val nowMs = SystemClock.elapsedRealtime()
    pairingState.pendingReplacementTargets.removeAll { nowMs - it.createdAtMs > PENDING_REPLACEMENT_TTL_MS }
    if (pairingState.pendingReplacementTargets.isEmpty()) return
    val saved = TransferService.state(this)
    if (saved.optString("action") != "send" || saved.optString("status") != "running") return
    val baseDraft = currentOfferDraft(saved) ?: return
    if (baseDraft.optString("engine") == "croc" && baseDraft.optBoolean("uses_custom_relay")) {
        pairingState.pendingReplacementTargets.clear()
        return
    }
    val targets = pairingState.pendingReplacementTargets.toList()
    pairingState.pendingReplacementTargets.clear()
    val sessionId = saved.optString("id")
    for (target in targets) {
        val nextDraft = JSONObject(baseDraft.toString())
            .put("offer_id", UUID.randomUUID().toString().replace("-", ""))
            .put("replaces_offer_id", target.prevOfferId)
        val sent = dispatchPairingOffer("paired", target.peerId, target.peerName, nextDraft, sessionId = sessionId, quietOnError = true)
        if (!sent) {
            pairingState.pendingReplacementTargets.add(target)
        }
    }
}

private fun resolveDeferredAutoAccept(ev: JSONObject?, accepted: Boolean) {
    if (ev != null && ev.optBoolean("auto_accept")) {
        val id = ev.optString("offer_id")
        if (id.isNotBlank()) {
            runCatching { NativeBridge.pairingResolveAutoAccept(id, accepted) }
        }
    }
}

internal fun PairingSessionState.discardPendingReplacement() {
    resolveDeferredAutoAccept(pendingReplacementOffer, false)
    clearPendingReplacement()
}

internal fun MainActivity.drainPendingReplacementOffer() {
    val ev = pairingState.pendingReplacementOffer ?: return
    val nowMs = SystemClock.elapsedRealtime()
    val receivedAt = ev.optLong("_receivedAtMs").takeIf { it > 0L } ?: pairingState.pendingReplacementAtMs
    if (nowMs - receivedAt > INCOMING_OFFER_TTL_MS) {
        pairingState.discardPendingReplacement()
        return
    }
    val cur = TransferService.state(this)
    if (TransferService.isBusy() || configurationLocked(cur) || cur.optBoolean("connectionRetained")) return
    val prevId = pairingState.pendingReplacementPrevSessionId
    val sameSession = prevId.isEmpty() || cur.optString("id") == prevId
    val notComplete = cur.optString("status") != "complete"
    val sameEngine = pairingState.pendingReplacementSameEngine
    pairingState.clearPendingReplacement()
    if (!sameSession || !notComplete) {
        resolveDeferredAutoAccept(ev, false)
        return
    }
    val localWifi = if (ev.optString("engine") == "croc") LocalWifiHandoff.fromOfferJson(ev.optJSONObject("local_wifi")) else null
    val needsHotspot = localWifi != null && !LocalWifiHandoff.isJoinedTo(localWifi)
    val customRelay = ev.optString("engine") == "croc" && ev.optBoolean("uses_custom_relay")
    if (needsHotspot || customRelay) {
        resolveDeferredAutoAccept(ev, false)
        ev.put("_receivedAtMs", receivedAt).put("_isReplacementPrompt", true)
        if (pairingState.incomingQueue.size < 8 && pairingState.incomingQueue.none { it.optString("offer_id") == ev.optString("offer_id") }) {
            pairingState.incomingQueue.addLast(ev)
        }
        renderNextIncomingOfferIfIdle()
        return
    }
    val msg = if (sameEngine) "Sender restarted. Continuing…" else "Sender switched to a faster route. Restarting…"
    val started = acceptIncomingOffer(ev, auto = true, replacing = true, toastOverride = msg)
    resolveDeferredAutoAccept(ev, started)
    if (started) {
        recordAcceptedOffer(ev, nowMs)
    } else {
        ev.put("_receivedAtMs", receivedAt).put("_isReplacementPrompt", true)
        if (pairingState.incomingQueue.size < 8 && pairingState.incomingQueue.none { it.optString("offer_id") == ev.optString("offer_id") }) {
            pairingState.incomingQueue.addLast(ev)
        }
        renderNextIncomingOfferIfIdle()
    }
}

internal fun MainActivity.showPairedSheet(
    title: String,
    cancelable: Boolean = true,
    canceledOnTouchOutside: Boolean = cancelable,
    onCancel: (() -> Unit)? = null,
    onDismiss: ((Dialog) -> Unit)? = null,
    build: (LinearLayout, Dialog) -> Unit,
): Dialog {
    val dialog = Dialog(this)
    val sheet = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(dp(20), dp(10), dp(20), dp(20))
        background = GradientDrawable().apply {
            setColor(ThemeTokens.bgCard)
            cornerRadii = floatArrayOf(
                dp(20).toFloat(), dp(20).toFloat(),
                dp(20).toFloat(), dp(20).toFloat(),
                0f, 0f, 0f, 0f,
            )
            setStroke(dp(1), ThemeTokens.borderSubtle)
        }
    }
    val handle = View(this).apply {
        background = GradientDrawable().apply {
            setColor(ThemeTokens.borderSubtle)
            cornerRadius = dp(3).toFloat()
        }
    }
    sheet.addView(handle, LinearLayout.LayoutParams(dp(38), dp(4)).apply {
        gravity = Gravity.CENTER_HORIZONTAL
        bottomMargin = dp(14)
    })
    sheet.addView(TextView(this).apply {
        text = title
        textSize = 18f
        setTextColor(ink)
        setTypeface(typeface, Typeface.BOLD)
    }, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(10) })
    val content = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
    val scroll = ScrollView(this).apply {
        isVerticalScrollBarEnabled = true
        addView(content, ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
    }
    build(content, dialog)
    sheet.addView(scroll, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
    sheet.setOnApplyWindowInsetsListener { v, insets ->
        if (android.os.Build.VERSION.SDK_INT >= 30) {
            val bars = insets.getInsets(android.view.WindowInsets.Type.systemBars() or android.view.WindowInsets.Type.displayCutout())
            v.setPadding(dp(20) + bars.left, dp(10), dp(20) + bars.right, dp(20) + bars.bottom)
        }
        insets
    }
    dialog.setContentView(sheet)
    dialog.setCancelable(cancelable)
    dialog.setCanceledOnTouchOutside(canceledOnTouchOutside)
    if (onCancel != null) dialog.setOnCancelListener { onCancel() }
    dialog.window?.apply {
        setBackgroundDrawableResource(android.R.color.transparent)
        setGravity(Gravity.BOTTOM)
        setLayout(minOf(dp(560), resources.displayMetrics.widthPixels), ViewGroup.LayoutParams.WRAP_CONTENT)
    }
    dialog.setOnDismissListener {
        if (activeToastDialog?.get() === dialog) activeToastDialog = null
        onDismiss?.invoke(dialog)
    }
    dialog.show()
    activeToastDialog = java.lang.ref.WeakReference(dialog)
    return dialog
}

private fun peerNameCounts(peers: JSONArray): Map<String, Int> {
    val counts = mutableMapOf<String, Int>()
    for (i in 0 until peers.length()) {
        val peer = peers.optJSONObject(i) ?: continue
        val name = PairingStore.peerDisplayName(peer).trim().lowercase()
        counts[name] = (counts[name] ?: 0) + 1
    }
    return counts
}

private fun disambiguatedPeerName(name: String, id: String, counts: Map<String, Int>): String {
    val key = name.trim().lowercase()
    return if ((counts[key] ?: 0) > 1 && id.length >= 4) "$name (${id.take(4)})" else name
}

private fun MainActivity.renderNextIncomingOfferIfIdle() {
    if (isFinishing || isDestroyed || pairingState.incomingDialog?.isShowing == true) return
    val ev = pairingState.incomingQueue.firstOrNull() ?: return
    val paired = ev.optBoolean("paired")
    val sizeText = ev.optLong("total_bytes").takeIf { it > 0 }?.let { "\nSize: ${ProgressEvents.size(it)}" }.orEmpty()
        val customRelayWarn = ev.optString("engine") == "croc" && ev.optBoolean("uses_custom_relay")
        val browserPublicOverride = ev.optString("engine") == "croc" &&
            !AppSettings.isBasicProfile(this) &&
            AppSettings.relay(this).isNotEmpty() &&
            browserPublicRelayForLink(ev.optString("secret_value")) != null
        val localWifi = if (ev.optString("engine") == "croc") LocalWifiHandoff.fromOfferJson(ev.optJSONObject("local_wifi")) else null
        val isBasic = AppSettings.isBasicProfile(this)
    val badge = if (paired) "Paired" else "Unpaired LAN"
    pairingState.displayedIncomingOffer = ev
    val isReplacement = ev.optBoolean("_isReplacementPrompt")
    val title = if (isReplacement) {
        if (isBasic) "Updated files" else "Updated transfer offer"
    } else if (isBasic) {
        if (paired) "Incoming files" else "Incoming files (nearby)"
    } else if (paired) "Incoming transfer" else "Incoming LAN transfer (unpaired)"
    var accepted = false
    val dialog = showPairedSheet(title, cancelable = false) { body, d ->
        body.addView(TextView(this).apply {
            text = if (isBasic) {
                "From: ${ev.optString("peer_name")}\n${ev.optString("summary")}$sizeText"
            } else {
                "From: ${ev.optString("peer_name")} ($badge)\nEngine: ${engineLabel(ev.optString("engine"))}\nPayload: ${ev.optString("summary")}$sizeText"
            }
            textSize = 14f
            setTextColor(ThemeTokens.textSecondary)
            setLineSpacing(dp(3).toFloat(), 1f)
        }, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(6) })
        val remSecs = ((INCOMING_OFFER_TTL_MS - (SystemClock.elapsedRealtime() - ev.optLong("_receivedAtMs"))) / 1000L).coerceAtLeast(0L)
        val expiresView = TextView(this).apply {
            text = "Expires in ${remSecs / 60}:%02d".format(remSecs % 60)
            textSize = 12f
            setTextColor(ThemeTokens.textMuted)
        }
        pairingState.incomingExpiresView = expiresView
        body.addView(expiresView, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(if (customRelayWarn || browserPublicOverride || localWifi != null) 10 else 16) })
        val needsHotspotJoin = localWifi != null && !LocalWifiHandoff.isJoinedTo(localWifi)
        val canUseHotspotJoin = needsHotspotJoin && LocalWifiHandoff.isHotspotSupported()
        val hasDirectRelayPass = localWifi?.relayPass != null
        if (customRelayWarn) {
            body.addView(TextView(this).apply {
                text = when {
                    canUseHotspotJoin && hasDirectRelayPass && isBasic ->
                        "Direct Wi-Fi works automatically. For regular internet, ask the sender to turn off their custom relay."
                    canUseHotspotJoin && hasDirectRelayPass ->
                        "Warning: Sender uses a custom Croc relay. For regular internet, select the matching relay in Settings → Relays first — direct Wi-Fi works with any relay."
                    canUseHotspotJoin && !isBasic ->
                        "Warning: Sender uses a custom Croc relay. Select the matching relay (same password) in Settings → Relays — even for direct Wi-Fi."
                    isBasic ->
                        "The sender is using a custom relay. Ask them to turn it off and send again, or switch to Advanced in Settings."
                    else ->
                        "Warning: Sender is using a custom Croc relay. Select the matching relay in Settings → Relays before accepting."
                }
                textSize = 12.5f
                setTextColor(ThemeTokens.warningText)
                setPadding(dp(12), dp(10), dp(12), dp(10))
                background = cardSurface(ThemeTokens.warningFill, radiusDp = 10)
            }, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(if (localWifi != null) 10 else 16) })
        }
        if (browserPublicOverride && !needsHotspotJoin) {
            body.addView(TextView(this).apply {
                text = "This browser link uses public relays only. Your custom relay will be skipped for this transfer."
                textSize = 12.5f
                setTextColor(ThemeTokens.warningText)
                setPadding(dp(12), dp(10), dp(12), dp(10))
                background = cardSurface(ThemeTokens.warningFill, radiusDp = 10)
            }, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(16) })
        }
        var joinBtnRef: Button? = null
        var acceptBtnRef: Button? = null
        if (needsHotspotJoin && !LocalWifiHandoff.isHotspotSupported()) {
            body.addView(TextView(this).apply {
                text = if (isBasic) {
                    "Direct Wi-Fi requires Android 13 or newer. Tap Use regular internet to continue."
                } else {
                    "Direct Wi-Fi auto-join requires Android 13 or newer. Tap Accept without hotspot to use regular internet."
                }
                textSize = 12.5f
                setTextColor(ThemeTokens.textMuted)
                setPadding(dp(12), dp(10), dp(12), dp(10))
                background = cardSurface(ThemeTokens.bgInput, radiusDp = 10)
            }, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(10) })
        } else if (needsHotspotJoin) {
            val joinLabel = if (isBasic) "Use fast direct Wi-Fi" else "Join direct Wi-Fi"
            body.addView(TextView(this).apply {
                val base = if (isBasic) {
                    "Faster direct Wi-Fi is available. Temporarily switches Wi-Fi for this transfer."
                } else if (paired) {
                    "Direct Wi-Fi available (${localWifi.ssid}). Joining pauses regular Wi-Fi during this transfer."
                } else {
                    "Unpaired device's direct Wi-Fi (${localWifi.ssid}). Joining pauses regular Wi-Fi during this transfer."
                }
                val showNoRelayNote = !isBasic &&
                    ev.optString("engine") == "croc" &&
                    (hasDirectRelayPass || !customRelayWarn) &&
                    (AppSettings.relay(this@renderNextIncomingOfferIfIdle).isNotEmpty() || (customRelayWarn && hasDirectRelayPass))
                text = if (showNoRelayNote) {
                    "$base Connects directly to the sender over Wi-Fi — no relay server used."
                } else {
                    base
                }
                textSize = 12.5f
                setTextColor(ThemeTokens.tone(MainActivity.ButtonTone.INFO).ink)
                setPadding(dp(12), dp(10), dp(12), dp(10))
                background = cardSurface(ThemeTokens.tone(MainActivity.ButtonTone.INFO).fill, radiusDp = 10)
            }, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(10) })
            val joinInk = ThemeTokens.tone(MainActivity.ButtonTone.PRIMARY).ink
            joinBtnRef = actionButton(body, joinLabel, MainActivity.ButtonTone.PRIMARY, MainActivity.ButtonSize.STANDARD) {
                val startJoin = {
                    joinBtnRef?.apply {
                        isEnabled = false
                        alpha = 0.6f
                        text = if (isBasic) "Connecting…" else "Joining direct Wi-Fi…"
                        contentDescription = text
                    }
                    acceptBtnRef?.apply {
                        isEnabled = false
                        alpha = 0.55f
                    }
                    showTopToast(if (isBasic) "Connecting to direct Wi-Fi…" else "Connecting to ${localWifi.ssid}…", 2_400L)
                    LocalWifiHandoff.joinHotspot(
                        this,
                        localWifi,
                        usesCustomRelay = customRelayWarn,
                        onConnected = {
                            if (pairingState.incomingDialog !== d || pairingState.incomingQueue.none { it === ev }) {
                                LocalWifiHandoff.leaveHotspot()
                                return@joinHotspot
                            }
                            if (acceptIncomingOffer(ev, auto = false)) {
                                accepted = true
                                recordAcceptedOffer(ev)
                                pairingState.incomingQueue.removeAll { it === ev }
                                d.dismiss()
                            } else {
                                LocalWifiHandoff.leaveHotspot()
                                joinBtnRef?.apply {
                                    isEnabled = true
                                    alpha = 1f
                                    setCenteredIconText(R.drawable.ic_broadcast, joinLabel, joinInk, dp(18))
                                }
                                acceptBtnRef?.apply {
                                    isEnabled = true
                                    alpha = 1f
                                }
                            }
                        },
                        onError = { err ->
                            joinBtnRef?.apply {
                                isEnabled = true
                                alpha = 1f
                                setCenteredIconText(R.drawable.ic_broadcast, joinLabel, joinInk, dp(18))
                            }
                            acceptBtnRef?.apply {
                                isEnabled = true
                                alpha = 1f
                            }
                            showTopToast(
                                if (isBasic) "Couldn't join direct Wi-Fi. Tap Use regular internet to continue."
                                else "$err You can still tap Accept without hotspot.",
                                3_500L,
                            )
                        },
                    )
                }
                if (LocalWifiHandoff.hasHostPermission(this)) {
                    startJoin()
                } else {
                    onLocalWifiPermissionGranted = startJoin
                    localWifiPermission.launch(LocalWifiHandoff.requiredHostPermissions())
                }
            }.apply {
                setCenteredIconText(R.drawable.ic_broadcast, joinLabel, joinInk, dp(18))
                (layoutParams as LinearLayout.LayoutParams).apply {
                    width = LinearLayout.LayoutParams.MATCH_PARENT
                    marginEnd = 0
                    bottomMargin = dp(10)
                }
            }
        }
        val actions = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        body.addView(actions, LinearLayout.LayoutParams(-1, -2))
        actionButton(actions, "Decline", MainActivity.ButtonTone.GHOST, MainActivity.ButtonSize.STANDARD) {
            LocalWifiHandoff.leaveHotspot()
            pairingState.incomingQueue.removeAll { it === ev }
            d.dismiss()
        }.apply {
            layoutParams = LinearLayout.LayoutParams(0, -2, 1f).apply { marginEnd = dp(8) }
        }
        val completeAccept = {
            accepted = true
            recordAcceptedOffer(ev)
            pairingState.incomingQueue.removeAll { it === ev }
            d.dismiss()
        }
        acceptBtnRef = if (needsHotspotJoin) {
            actionButton(actions, if (isBasic) "Use regular internet" else "Accept without hotspot", MainActivity.ButtonTone.SECONDARY, MainActivity.ButtonSize.STANDARD, singleLine = false) {
                if (acceptIncomingOffer(ev, auto = false, onDeferredAccept = completeAccept)) {
                    completeAccept()
                }
            }.apply {
                layoutParams = LinearLayout.LayoutParams(0, -2, 1.3f)
            }
        } else {
            actionButton(actions, "Accept", MainActivity.ButtonTone.PRIMARY, MainActivity.ButtonSize.STANDARD) {
                if (acceptIncomingOffer(ev, auto = false, onDeferredAccept = completeAccept)) {
                    completeAccept()
                }
            }.apply {
                layoutParams = LinearLayout.LayoutParams(0, -2, 1f)
            }
        }
    }
    pairingState.incomingDialog = dialog
    dialog.setOnDismissListener {
        if (activeToastDialog?.get() === dialog) activeToastDialog = null
        if (pairingState.incomingDialog === dialog) {
            if (!accepted && !TransferService.isBusy()) LocalWifiHandoff.leaveHotspot()
            pairingState.incomingDialog = null
            pairingState.displayedIncomingOffer = null
            pairingState.incomingExpiresView = null
        }
    }
}

private fun MainActivity.currentOfferDraft(saved: JSONObject): JSONObject? {
    if (saved.optString("action") != "send" || saved.optString("status") != "running" || saved.optBoolean("browserSend")) return null
    val modeName = saved.optString("mode")
    val secret = if (modeName == "Sendme") saved.optString("ticket") else saved.optString("code")
    if (secret.isEmpty()) return null
    val engineWire = when (modeName) {
        "Croc" -> "croc"
        "Sendme" -> "sendme"
        "EasySendMe" -> "easy_send_me"
        else -> return null
    }
    val ticketForHash = saved.optString("ticket")
    if (modeName == "EasySendMe" && ticketForHash.isEmpty()) return null
    val contentHash = if (modeName == "Sendme" || modeName == "EasySendMe") {
        NativeBridge.hash(ticketForHash).takeIf { it.length == 64 }
    } else null
    val isText = modeName == "Croc" && saved.optString("text").isNotEmpty()
    val names = saved.optJSONArray("payloadNames")
    val summary = when {
        isText -> "Text message"
        names != null && names.length() > 1 -> "${names.optString(0)} + ${names.length() - 1} more"
        names != null && names.length() == 1 -> names.optString(0)
        else -> "Shared files"
    }
    return JSONObject()
        .put("offer_id", UUID.randomUUID().toString().replace("-", ""))
        .put("engine", engineWire)
        .put("is_text", isText)
        .put("secret_value", secret)
        .put("summary", summary)
        .put("total_bytes", saved.optLong("total"))
        .put("item_count", if (isText) 1 else (names?.length() ?: 1))
        .put("peer_vpn", saved.optBoolean("vpnDetected"))
        .put("uses_custom_relay", modeName == "Croc" && !saved.optBoolean("localOnly") && saved.optString("relay").isNotEmpty())
        .apply {
            if (contentHash != null) put("content_hash", contentHash)
            val hotspot = if (modeName == "Croc" && !saved.optBoolean("browserSend")) {
                LocalWifiHandoff.currentInfoJson(saved.optString("id").takeIf { it.isNotEmpty() })
            } else null
            if (hotspot != null) {
                put("local_wifi", hotspot)
            } else if (modeName == "Croc" && saved.optBoolean("localOnly") && !saved.optBoolean("browserSend")) {
                LocalWifiHandoff.localLanInfoJson()?.let { put("local_lan", it) }
            }
        }
}

private fun MainActivity.maybeDispatchPendingPairingOffer() {
    if (pairingState.pendingTargetId.isEmpty()) return
    if (offlineLanDialog?.isShowing == true) return
    val ageMs = SystemClock.elapsedRealtime() - pairingState.pendingTargetAtMs
    if (pairingState.pendingTargetAtMs > 0L && ageMs > PENDING_TARGET_TTL_MS) {
        pairingState.clearPendingTarget()
        pairingState.dispatchedOfferForValue = ""
        return
    }
    val saved = TransferService.state(this)
    val status = saved.optString("status")
    val sessionId = saved.optString("id")
    if (status in listOf("stopped", "interrupted", "complete", "error") && sessionId != pairingState.pendingTargetPrevSessionId) {
        pairingState.clearPendingTarget()
        pairingState.dispatchedOfferForValue = ""
        return
    }
    if (status != "running" || saved.optString("action") != "send") {
        pairingState.dispatchedOfferForValue = ""
        return
    }
    val draft = currentOfferDraft(saved) ?: return
    val secret = draft.optString("secret_value")
    if (secret == pairingState.dispatchedOfferForValue) return
    val (kind, id, name) = Triple(pairingState.pendingTargetKind, pairingState.pendingTargetId, pairingState.pendingTargetName)
    pairingState.dispatchedOfferForValue = secret
    pairingState.clearPendingTarget()
    dispatchPairingOffer(kind, id, name, draft, sessionId = saved.optString("id"))
}

private fun MainActivity.dispatchPairingOffer(
    kind: String,
    id: String,
    name: String,
    draft: JSONObject,
    sessionId: String = "",
    quietOnError: Boolean = false,
): Boolean {
    val sid = sessionId.ifBlank { TransferService.state(this).optString("id") }
    val secret = draft.optString("secret_value")
    if (kind == "paired" && draft.optPresentString("replaces_offer_id") == null) {
        val existing = pairingState.lastPairedOffers[id]
        if (existing != null && existing.sessionId == sid && existing.secretValue == secret && existing.offerId.isNotBlank()) {
            draft.put("offer_id", existing.offerId)
        }
    }
    val (res, err) = nativeError({ NativeBridge.pairingSendOffer(kind, id, draft.toString()) }, "Could not send offer to $name.")
    if (res == null || err != null) {
        if (!quietOnError) {
            showTopToast(err ?: "Could not send offer to $name.", 3_500L)
        }
        return false
    }
    if (kind == "paired") {
        val offerId = draft.optString("offer_id")
        if (offerId.isNotBlank() && sid.isNotBlank()) {
            pairingState.recordSentPairedOffer(SentPairedOffer(offerId, id, name, sid, secret))
        }
    }
    val isBasic = AppSettings.isBasicProfile(this)
    showTopToast(if (isBasic) "Sending to $name…" else "Sending offer to $name…", 2_200L)
    return true
}

private fun MainActivity.buildOfferTargetItems(cfg: PairingStore.Config): List<Triple<String, String, String>> {
    val isBasic = AppSettings.isBasicProfile(this)
    val lanPeers = pairingState.snapshot.optJSONArray("lan_peers") ?: JSONArray()
    val nameCounts = peerNameCounts(cfg.peers)
    val items = mutableListOf<Triple<String, String, String>>()
    val shown = mutableSetOf<String>()
    for (i in 0 until lanPeers.length()) {
        val lp = lanPeers.optJSONObject(i) ?: continue
        val pid = lp.optString("paired_peer_id").takeIf { it.isNotEmpty() && it != "null" }
        if (pid != null) {
            if (!shown.add(pid)) continue
            val matched = (0 until cfg.peers.length()).asSequence().mapNotNull { cfg.peers.optJSONObject(it) }.firstOrNull { it.optString("id") == pid }
            val resolved = matched?.let { PairingStore.peerDisplayName(it) } ?: lp.optString("display_name")
            val name = disambiguatedPeerName(resolved, pid, nameCounts)
            items.add(Triple("paired", pid, if (isBasic) name else "$name (LAN)"))
        } else {
            val name = lp.optString("display_name")
            items.add(Triple("lan", lp.optString("key"), if (isBasic) "$name (Not saved)" else "$name (Unpaired LAN)"))
        }
    }
    if (cfg.wanEnabled) {
        for (i in 0 until cfg.peers.length()) {
            val peer = cfg.peers.optJSONObject(i) ?: continue
            val pid = peer.optString("id")
            if (pid !in shown) {
                val name = disambiguatedPeerName(PairingStore.peerDisplayName(peer), pid, nameCounts)
                items.add(Triple("paired", pid, if (isBasic) name else "$name (WAN ready)"))
            }
        }
    }
    return items
}

private fun MainActivity.addDisambiguatedPeerName(row: LinearLayout, fullName: String, marginEndDp: Int = 8) {
    val suffixStart = fullName.lastIndexOf(" (")
    val hasSuffix = suffixStart > 0 && fullName.endsWith(")") && fullName.length - suffixStart == 7
    val baseName = if (hasSuffix) fullName.substring(0, suffixStart) else fullName
    val suffix = if (hasSuffix) fullName.substring(suffixStart) else ""
    val nameGroup = LinearLayout(this).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
    }
    nameGroup.addView(TextView(this).apply {
        text = baseName
        textSize = 14f
        setTextColor(ThemeTokens.textPrimary)
        setTypeface(typeface, Typeface.BOLD)
        maxLines = 1
        ellipsize = android.text.TextUtils.TruncateAt.END
    }, LinearLayout.LayoutParams(0, -2, 1f))
    if (hasSuffix) {
        nameGroup.addView(TextView(this).apply {
            text = suffix
            textSize = 14f
            setTextColor(ThemeTokens.textSecondary)
            setTypeface(typeface, Typeface.BOLD)
            maxLines = 1
        }, LinearLayout.LayoutParams(-2, -2))
    }
    row.addView(nameGroup, LinearLayout.LayoutParams(0, -2, 1f).apply { marginEnd = dp(marginEndDp) })
}

internal fun MainActivity.refreshPairingSendBar() {
    if (!hasPairingSendBar()) return
    val cfg = PairingStore.load(this)
    val items = if (cfg.discoveryMode == PairingStore.DiscoveryMode.OFF) emptyList() else buildOfferTargetItems(cfg)
    val everyoneListening = cfg.discoveryMode == PairingStore.DiscoveryMode.EVERYONE_ON_LAN && items.isEmpty()
    val show = tab == "send" && !browserSend && !configurationLocked() && !isInlineTransferVisible() && (items.isNotEmpty() || everyoneListening)
    pairingSendBar.visibility = if (show) View.VISIBLE else View.GONE
    if (!show) return
    pairingSendList.removeAllViews()
    val isBasic = AppSettings.isBasicProfile(this)
    if (hasPairingSendPairButton()) {
        pairingSendPairButton.visibility = if (isBasic) View.GONE else View.VISIBLE
    }
    if (everyoneListening) {
        sendBarHotspotCard?.visibility = View.GONE
        pairingSendList.addView(TextView(this).apply {
            text = if (isBasic) "Looking for nearby devices…" else "Listening for nearby devices on LAN..."
            textSize = 12f
            setTextColor(ThemeTokens.textMuted)
        }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(6) })
        return
    }
    if (!browserSend && !(selectedMode() == "Sendme" && broadcastChoice.isChecked)) {
        syncSendBarHotspotCard(isBasic)
    } else {
        sendBarHotspotCard?.visibility = View.GONE
    }
    val codeValid = sendCodeValidationError() == null
    val payloadReady = sendPayloadReady()
    val canSend = codeValid && payloadReady
    lastPairingBlockKey = "$codeValid:$payloadReady"
    for ((kind, id, label) in items) {
        val (displayName, badgeText, badgeTone) = when {
            label.endsWith(" (LAN)") -> Triple(label.removeSuffix(" (LAN)"), "LAN", MainActivity.ButtonTone.SUCCESS)
            label.endsWith(" (Unpaired LAN)") -> Triple(label.removeSuffix(" (Unpaired LAN)"), "UNPAIRED", MainActivity.ButtonTone.WARNING)
            label.endsWith(" (WAN ready)") -> Triple(label.removeSuffix(" (WAN ready)"), "WAN ready", MainActivity.ButtonTone.INFO)
            else -> Triple(label, "", MainActivity.ButtonTone.SECONDARY)
        }
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(12), dp(10), dp(12), dp(10))
            background = rippleRounded(ThemeTokens.bgCardHover, radiusDp = ThemeTokens.BUTTON_RADIUS_DP, strokeColor = ThemeTokens.borderSubtle)
            isEnabled = canSend
            isClickable = canSend
            isFocusable = canSend
            alpha = if (canSend) 1f else .45f
            if (canSend) {
                setSafeClick { queueSendToDevice(kind, id, label) }
            }
        }
        row.addView(android.widget.ImageView(this).apply {
            setImageResource(R.drawable.ic_devices)
            imageTintList = tintOf(ThemeTokens.textSecondary)
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }, LinearLayout.LayoutParams(dp(18), dp(18)).apply { marginEnd = dp(10) })
        addDisambiguatedPeerName(row, displayName)
        if (!isBasic && badgeText.isNotEmpty()) {
            val st = ThemeTokens.tone(badgeTone)
            row.addView(TextView(this).apply {
                text = badgeText
                textSize = 10.5f
                setTextColor(st.ink)
                setTypeface(typeface, android.graphics.Typeface.BOLD)
                setPadding(dp(8), dp(3), dp(8), dp(3))
                background = android.graphics.drawable.GradientDrawable().apply {
                    setColor(st.fill)
                    cornerRadius = dp(ThemeTokens.PILL_RADIUS_DP).toFloat()
                    if (st.stroke != null) setStroke(dp(1), st.stroke)
                }
            })
        }
        pairingSendList.addView(row, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(6) })
    }
    val hint = when {
        !canSend && !codeValid -> if (isBasic) "Use at least 7 characters for the custom code." else "Fix the custom code before sending to a device."
        !canSend -> if (isBasic) "Add files or text first to send to a device." else "Select files or enter text first, then tap a device to send directly."
        isBasic -> "Open DataBeam on the other device to receive."
        else -> ""
    }
    if (hint.isNotEmpty()) {
        pairingSendList.addView(TextView(this).apply {
            text = hint
            textSize = 11.5f
            setTextColor(ThemeTokens.textMuted)
        }, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(6) })
    }
}

private fun MainActivity.queueSendToDevice(kind: String, id: String, name: String) {
    if (configurationLocked()) {
        val draft = currentOfferDraft(TransferService.state(this))
        if (draft != null) dispatchPairingOffer(kind, id, name, draft)
        else showTopToast("Preparing sharing code… try again in a moment.", 2_400L)
        return
    }
    if (!isSendReady()) return
    pairingState.pendingTargetKind = kind
    pairingState.pendingTargetId = id
    pairingState.pendingTargetName = name
    pairingState.pendingTargetAtMs = SystemClock.elapsedRealtime()
    pairingState.pendingTargetPrevSessionId = TransferService.state(this).optString("id")
    pairingState.dispatchedOfferForValue = ""
    val ok = runCatching { launch("send") }.onFailure { alert(it.message ?: "Could not start transfer") }.isSuccess
    if ((!ok || !configurationLocked()) && offlineLanDialog?.isShowing != true) {
        pairingState.clearPendingTarget()
    }
}

internal fun MainActivity.openPairHostDialog() {
    if (PairingStore.load(this).loadBlocked) {
        val msg = if (AppSettings.isBasicProfile(this)) {
            "Saved devices could not be opened. Open Settings → My devices to recover."
        } else {
            "Pairing storage could not be decrypted. Open Settings -> Paired devices to recover."
        }
        alert(msg)
        return
    }
    initPairing()
    val (res, err) = nativeError({ NativeBridge.pairingStartHost() }, "Could not start pairing.")
    val sid = res?.optString("sessionId").orEmpty()
    if (err != null || sid.isEmpty()) {
        alert(err ?: "Could not start pairing.")
        return
    }
    pairingState.hostSessionId = sid
    pairingState.hostQrCode = ""
    pairingState.hostQrPollRunnable?.let { r -> pairingState.hostQrView?.removeCallbacks(r) }
    pairingState.hostQrPollRunnable = null
    pairingState.hostDialog?.dismiss()
    var qrViewRef: ImageView? = null
    val dialog = showPairedSheet("Pair new device", canceledOnTouchOutside = false, onCancel = { NativeBridge.pairingCancel() }) { sheet, d ->
        val statusView = TextView(this).apply {
            text = "Preparing one-time pairing QR…"
            textSize = 13.5f
            minLines = 2
            setTextColor(ThemeTokens.textSecondary)
            sheet.addView(this, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(10) })
        }
        val qrFrame = FrameLayout(this).apply {
            background = cardSurface(ThemeTokens.bgInput, radiusDp = ThemeTokens.BUTTON_RADIUS_DP)
            sheet.addView(this, LinearLayout.LayoutParams(dp(250), dp(250)).apply {
                gravity = Gravity.CENTER_HORIZONTAL
                bottomMargin = dp(12)
            })
        }
        val qrLoading = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            addView(ProgressBar(this@openPairHostDialog), LinearLayout.LayoutParams(dp(36), dp(36)).apply {
                bottomMargin = dp(10)
            })
            addView(TextView(this@openPairHostDialog).apply {
                text = "Generating QR…"
                textSize = 12.5f
                gravity = Gravity.CENTER
                setTextColor(ThemeTokens.textMuted)
            }, LinearLayout.LayoutParams(-2, -2))
            qrFrame.addView(this, FrameLayout.LayoutParams(-1, -1))
        }
        val qrView = ImageView(this).apply {
            adjustViewBounds = true
            setPadding(dp(12), dp(12), dp(12), dp(12))
            setBackgroundColor(Color.WHITE)
            visibility = View.INVISIBLE
            qrFrame.addView(this, FrameLayout.LayoutParams(-1, -1))
        }
        qrViewRef = qrView
        val copyBtn = actionButton(sheet, "Copy pairing code", MainActivity.ButtonTone.INFO, MainActivity.ButtonSize.STANDARD, iconRes = R.drawable.ic_copy) {
            if (pairingState.hostQrCode.isNotEmpty()) {
                val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                cm.setPrimaryClip(ClipData.newPlainText("DataBeam pairing", pairingState.hostQrCode))
                showTopToast("Pairing code copied", 2_200L)
            }
        }.apply {
            layoutParams = LinearLayout.LayoutParams(-1, dp(48)).apply { topMargin = dp(4) }
            isEnabled = false
            alpha = 0.45f
        }
        actionButton(sheet, "Scan QR or enter code", MainActivity.ButtonTone.SECONDARY, MainActivity.ButtonSize.STANDARD, iconRes = R.drawable.ic_scan) {
            NativeBridge.pairingCancel()
            d.dismiss()
            openPairJoinDialog()
        }.apply {
            layoutParams = LinearLayout.LayoutParams(-1, dp(48)).apply { topMargin = dp(4) }
        }
        actionButton(sheet, "Cancel", MainActivity.ButtonTone.GHOST, MainActivity.ButtonSize.STANDARD, iconRes = R.drawable.ic_close) {
            NativeBridge.pairingCancel()
            d.dismiss()
        }.apply {
            layoutParams = LinearLayout.LayoutParams(-1, dp(48)).apply { topMargin = dp(4) }
        }
        pairingState.hostStatusView = statusView
        pairingState.hostQrView = qrView
        pairingState.hostQrLoading = qrLoading
        pairingState.hostCopyButton = copyBtn
    }
    pairingState.hostDialog = dialog
    dialog.setOnDismissListener {
        if (pairingState.hostDialog === dialog) {
            pairingState.hostQrPollRunnable?.let { r -> pairingState.hostQrView?.removeCallbacks(r) }
            pairingState.hostQrPollRunnable = null
            pairingState.hostStatusView = null
            pairingState.hostQrView = null
            pairingState.hostQrLoading = null
            pairingState.hostCopyButton = null
            pairingState.hostDialog = null
        }
    }
    var fastPollsLeft = 80
    val fastPoll = object : Runnable {
        override fun run() {
            if (
                isFinishing || isDestroyed ||
                pairingState.hostDialog !== dialog ||
                !dialog.isShowing ||
                pairingState.hostSessionId != sid ||
                pairingState.hostQrCode.isNotEmpty() ||
                fastPollsLeft <= 0
            ) {
                if (pairingState.hostQrPollRunnable === this) pairingState.hostQrPollRunnable = null
                return
            }
            fastPollsLeft -= 1
            runCatching { pollPairing() }
            if (pairingState.hostQrCode.isEmpty() && dialog.isShowing && pairingState.hostDialog === dialog) {
                qrViewRef?.postDelayed(this, 150L)
            } else if (pairingState.hostQrPollRunnable === this) {
                pairingState.hostQrPollRunnable = null
            }
        }
    }
    pairingState.hostQrPollRunnable = fastPoll
    qrViewRef?.postDelayed(fastPoll, 40L)
}

internal fun MainActivity.openPairJoinDialog(prefill: String? = null) {
    if (PairingStore.load(this).loadBlocked) {
        val msg = if (AppSettings.isBasicProfile(this)) {
            "Saved devices could not be opened. Open Settings → My devices to recover."
        } else {
            "Pairing storage could not be decrypted. Open Settings -> Paired devices to recover."
        }
        alert(msg)
        return
    }
    initPairing()
    val body = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(dp(20), dp(10), dp(20), dp(4))
    }
    val input = EditText(this).apply {
        hint = "dbpair1:..."
        setTextColor(ink)
        setHintTextColor(ThemeTokens.textMuted)
        setSingleLine(false)
        maxLines = 4
        background = cardSurface(ThemeTokens.bgInput, radiusDp = ThemeTokens.INPUT_RADIUS_DP)
        setPadding(dp(12), dp(10), dp(12), dp(10))
        if (!prefill.isNullOrBlank()) setText(prefill)
        body.addView(this, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(10) })
    }
    actionButton(body, "Scan pairing QR", MainActivity.ButtonTone.INFO, MainActivity.ButtonSize.STANDARD, iconRes = R.drawable.ic_scan) {
        pairingState.joinDialog?.dismiss()
        launchQrScanner(pairQrScanner)
    }.apply {
        layoutParams = LinearLayout.LayoutParams(-1, dp(48))
    }
    pairingState.joinDialog?.dismiss()
    pairingState.joinDialog = AlertDialog.Builder(this)
        .setTitle("Pair with code or QR")
        .setView(body)
        .setPositiveButton("Connect") { _, _ -> startPairingJoin(input.text.toString().trim()) }
        .setNegativeButton("Cancel", null)
        .show()
        .also { it.setCanceledOnTouchOutside(false) }
}

internal fun MainActivity.startPairingJoin(raw: String) {
    if (raw.isEmpty()) return
    initPairing()
    val (res, err) = nativeError({ NativeBridge.pairingJoin(raw) }, "Could not start pairing connection.")
    if (res == null || err != null) {
        alert(err ?: "Could not start pairing connection.")
    } else {
        showTopToast("Connecting to device…", 2_200L)
    }
}

private fun MainActivity.statusDotDrawable(color: Int) = GradientDrawable().apply {
    shape = GradientDrawable.OVAL
    setColor(color)
    setSize(dp(8), dp(8))
}

private fun MainActivity.stylePeerStatusBadge(badge: TextView, onLan: Boolean, onWan: Boolean) {
    val (labelText, tone) = when {
        onLan -> "LAN" to MainActivity.ButtonTone.SUCCESS
        onWan -> "WAN ready" to MainActivity.ButtonTone.INFO
        else -> "Paired" to MainActivity.ButtonTone.SECONDARY
    }
    val st = ThemeTokens.tone(tone)
    badge.text = labelText
    badge.setTextColor(st.ink)
    badge.background = GradientDrawable().apply {
        setColor(st.fill)
        cornerRadius = dp(ThemeTokens.PILL_RADIUS_DP).toFloat()
        if (st.stroke != null) setStroke(dp(1), st.stroke)
    }
}

internal fun MainActivity.openPeerSaveAsDialog(peerId: String, originalName: String, hasDuplicate: Boolean) {
    if (isFinishing || isDestroyed) return
    val body = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(dp(20), dp(12), dp(20), dp(4))
    }
    label(body, "Original name: $originalName", size = 12f).setTextColor(ThemeTokens.textMuted)
    if (hasDuplicate) {
        label(body, "Another paired device already uses this name — add a nickname to tell them apart.", size = 12f)
            .setTextColor(ThemeTokens.warningText)
    }
    val input = EditText(this).apply {
        setSingleLine()
        hint = originalName
        setTextColor(ink)
        setHintTextColor(ThemeTokens.textMuted)
        background = cardSurface(ThemeTokens.bgInput, radiusDp = ThemeTokens.INPUT_RADIUS_DP)
        setPadding(dp(12), dp(10), dp(12), dp(10))
        body.addView(this, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(8) })
    }
    val errView = label(body, "", size = 12f).apply {
        setTextColor(ThemeTokens.warningText)
        visibility = View.GONE
    }
    val dialog = AlertDialog.Builder(this)
        .setTitle("Paired — save as")
        .setView(body)
        .setPositiveButton("Save", null)
        .setNegativeButton("Keep original") { _, _ ->
            showTopToast("Paired with $originalName", 3_000L)
        }
        .create()
    dialog.setOnShowListener {
        val saveBtn = dialog.getButton(AlertDialog.BUTTON_POSITIVE)
        fun update() {
            val peers = PairingStore.load(this).peers
            val (_, err) = PairingStore.validateNickname(peers, peerId, input.text.toString())
            errView.text = err.orEmpty()
            errView.visibility = if (err != null) View.VISIBLE else View.GONE
            saveBtn.isEnabled = err == null
        }
        input.watchText { update() }
        update()
        saveBtn.setOnClickListener {
            val err = PairingStore.setPeerNickname(this, peerId, input.text.toString())
            if (err != null) {
                errView.text = err
                errView.visibility = View.VISIBLE
            } else {
                syncPairingConfig(forceRediscover = true)
                if (tab == "settings") showSettings("pairing")
                val saved = PairingStore.sanitizeText(input.text.toString(), 48).ifEmpty { originalName }
                showTopToast("Paired — saved as $saved", 3_000L)
                dialog.dismiss()
            }
        }
    }
    dialog.show()
}

internal fun MainActivity.openPeerRenameDialog(peerId: String, originalName: String, currentNickname: String) {
    if (isFinishing || isDestroyed) return
    val body = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(dp(20), dp(12), dp(20), dp(4))
    }
    label(body, "Original name: $originalName", size = 12f).setTextColor(ThemeTokens.textMuted)
    val input = EditText(this).apply {
        setSingleLine()
        hint = originalName
        setText(currentNickname)
        setSelection(text.length)
        setTextColor(ink)
        setHintTextColor(ThemeTokens.textMuted)
        background = cardSurface(ThemeTokens.bgInput, radiusDp = ThemeTokens.INPUT_RADIUS_DP)
        setPadding(dp(12), dp(10), dp(12), dp(10))
        body.addView(this, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(8) })
    }
    val errView = label(body, "", size = 12f).apply {
        setTextColor(ThemeTokens.warningText)
        visibility = View.GONE
    }
    val builder = AlertDialog.Builder(this)
        .setTitle("Rename device")
        .setView(body)
        .setPositiveButton("Save", null)
        .setNegativeButton("Cancel", null)
    if (currentNickname.isNotEmpty()) {
        builder.setNeutralButton("Reset", null)
    }
    val dialog = builder.create()
    dialog.setOnShowListener {
        val saveBtn = dialog.getButton(AlertDialog.BUTTON_POSITIVE)
        if (currentNickname.isNotEmpty()) {
            dialog.getButton(AlertDialog.BUTTON_NEUTRAL)?.setOnClickListener {
                val err = PairingStore.setPeerNickname(this, peerId, "")
                if (err != null) {
                    errView.text = err
                    errView.visibility = View.VISIBLE
                } else {
                    syncPairingConfig(forceRediscover = true)
                    showTopToast("Reset to $originalName", 2_500L)
                    if (tab == "settings") showSettings("pairing")
                    dialog.dismiss()
                }
            }
        }
        fun update() {
            val peers = PairingStore.load(this).peers
            val (_, err) = PairingStore.validateNickname(peers, peerId, input.text.toString())
            errView.text = err.orEmpty()
            errView.visibility = if (err != null) View.VISIBLE else View.GONE
            saveBtn.isEnabled = err == null
        }
        input.watchText { update() }
        update()
        saveBtn.setOnClickListener {
            val err = PairingStore.setPeerNickname(this, peerId, input.text.toString())
            if (err != null) {
                errView.text = err
                errView.visibility = View.VISIBLE
            } else {
                syncPairingConfig(forceRediscover = true)
                val saved = PairingStore.sanitizeText(input.text.toString(), 48).ifEmpty { originalName }
                showTopToast("Saved as $saved", 2_500L)
                if (tab == "settings") showSettings("pairing")
                dialog.dismiss()
            }
        }
    }
    dialog.show()
}

internal fun MainActivity.renderPairingSettingsSection(container: LinearLayout) {
    initPairing()
    val cfg = PairingStore.load(this)
    val isPro = AppSettings.isProProfile(this)
    val isBasic = !isPro
    if (cfg.loadBlocked) {
        label(
            container,
            if (isBasic) "Saved devices could not be opened. Existing file kept."
            else "Paired devices storage could not be decrypted. Existing file preserved.",
            size = 12f,
        )
            .setTextColor(ThemeTokens.warningText)
        button(container, if (isBasic) "Reset saved devices" else "Discard unreadable pairing data", styled = false) {
            AlertDialog.Builder(this)
                .setTitle(if (isBasic) "Reset saved devices?" else "Discard unreadable pairing data?")
                .setMessage(if (isBasic) "Deletes the unreadable saved devices list so you can pair devices again." else "Deletes the unreadable encrypted pairing store so you can pair devices again.")
                .setPositiveButton("Discard") { _, _ ->
                    PairingStore.discardBlockedStore(this)
                    runCatching { NativeBridge.pairingResetAll() }
                    pairingState.initialized = false
                    initPairing()
                    showSettings("pairing")
                }
                .setNegativeButton("Cancel", null)
                .show()
        }
        return
    }
    if (isPro) {
        label(container, "Device name", size = 12f)
        val nameRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            container.addView(this, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(8) })
        }
        val nameInput = EditText(this).apply {
            setSingleLine()
            setText(cfg.deviceName)
            setTextColor(ink)
            textSize = 14f
            background = cardSurface(ThemeTokens.bgInput, radiusDp = ThemeTokens.INPUT_RADIUS_DP)
            setPadding(dp(12), dp(10), dp(12), dp(10))
            nameRow.addView(this, LinearLayout.LayoutParams(0, -2, 1f).apply { marginEnd = dp(8) })
        }
        actionButton(nameRow, "Save", MainActivity.ButtonTone.SECONDARY, MainActivity.ButtonSize.SMALL, iconRes = R.drawable.ic_check) {
            PairingStore.saveDeviceName(this, nameInput.text.toString())
            syncPairingConfig()
            showTopToast("Device name saved", 2_200L)
        }.apply {
            (layoutParams as LinearLayout.LayoutParams).marginEnd = 0
        }
        val isEveryone = cfg.discoveryMode == PairingStore.DiscoveryMode.EVERYONE_ON_LAN
        actionButton(
            container,
            "Discovery · ${cfg.discoveryMode.label}",
            if (isEveryone) MainActivity.ButtonTone.WARNING else MainActivity.ButtonTone.SECONDARY,
            MainActivity.ButtonSize.STANDARD,
            iconRes = if (isEveryone) R.drawable.ic_radar else R.drawable.ic_devices,
            singleLine = false,
        ) {
            showDiscoveryModePicker { showSettings("pairing") }
        }.apply {
            layoutParams = LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(4) }
        }
        if (isEveryone) {
            label(container, everyoneOnLanWarningText(), size = 12f)
                .setTextColor(ThemeTokens.warningText)
        }
        container.addView(Switch(this).apply {
            text = "Allow remote discovery (rotating daily keys, max 10 active slots)"
            isChecked = cfg.wanEnabled
            minHeight = dp(48)
            switchPadding = dp(12)
            setTextColor(ink)
            setPadding(0, dp(10), 0, dp(4))
            setOnCheckedChangeListener { _, checked ->
                PairingStore.saveWanEnabled(this@renderPairingSettingsSection, checked)
                syncPairingConfig()
                showSettings("pairing")
            }
        })
        label(
            container,
            "No global device ID is stored. LAN uses 5-minute rotating HMAC tags; remote uses per-pair daily rotating keys (pinned + most recently used).",
            size = 12f,
        ).setTextColor(ThemeTokens.textMuted)
    }
    if (isBasic) {
        val isEveryone = cfg.discoveryMode == PairingStore.DiscoveryMode.EVERYONE_ON_LAN
        actionButton(
            container,
            "Visible to nearby · ${cfg.discoveryMode.label}",
            if (isEveryone) MainActivity.ButtonTone.WARNING else MainActivity.ButtonTone.SECONDARY,
            MainActivity.ButtonSize.STANDARD,
            iconRes = if (isEveryone) R.drawable.ic_radar else R.drawable.ic_devices,
            singleLine = false,
        ) {
            showDiscoveryModePicker { showSettings("pairing") }
        }.apply {
            layoutParams = LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(4); bottomMargin = dp(4) }
        }
    }
    actionButton(container, if (isBasic) "Add a device (show QR)" else "Pair new device (show QR)", MainActivity.ButtonTone.INFO, MainActivity.ButtonSize.STANDARD, iconRes = R.drawable.ic_qr, singleLine = false) { openPairHostDialog() }.apply {
        layoutParams = LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(6) }
    }
    actionButton(container, if (isBasic) "Scan QR or enter code" else "Scan QR or paste pairing code", MainActivity.ButtonTone.SECONDARY, MainActivity.ButtonSize.STANDARD, iconRes = R.drawable.ic_scan, singleLine = false) { openPairJoinDialog() }.apply {
        layoutParams = LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(4); bottomMargin = dp(6) }
    }
    if (cfg.peers.length() == 0) {
        label(container, if (isBasic) "No devices added yet." else "No paired devices yet.", size = 13f).setTextColor(ThemeTokens.textMuted)
        return
    }
    val lanPeers = pairingState.snapshot.optJSONArray("lan_peers") ?: JSONArray()
    val wanSlotIds = PairingStore.activeWanSlotIds(cfg.peers)
    pairingState.settingsPeerStatusViews.clear()
    val nameCounts = peerNameCounts(cfg.peers)
    val peerCount = cfg.peers.length()
    if (isPro && cfg.wanEnabled && peerCount > 0) {
        label(container, "Pin keeps a device in the 10 active remote slots.", size = 11.5f)
            .setTextColor(ThemeTokens.textMuted)
    }
    val (autoThumbTint, autoTrackTint) = successSwitchTints()
    for (i in 0 until peerCount) {
        val peer = cfg.peers.optJSONObject(i) ?: continue
        val pid = peer.optString("id")
        val origName = peer.optString("name", "Device")
        val rawNick = PairingStore.sanitizeText(peer.optString("nickname"), 48)
        val hasNickname = rawNick.isNotEmpty() && rawNick != origName
        val displayName = disambiguatedPeerName(PairingStore.peerDisplayName(peer), pid, nameCounts)
        val policy = peer.optString("policy", "ask")
        val isAuto = policy == "auto_accept"
        val pinned = peer.optBoolean("pinned")
        val onLan = (0 until lanPeers.length()).any { lanPeers.optJSONObject(it)?.optString("paired_peer_id") == pid }
        val onWan = cfg.wanEnabled && pid in wanSlotIds
        val cardBox = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(12), dp(8), dp(12), dp(8))
            background = cardSurface(ThemeTokens.bgCard, radiusDp = 12)
            container.addView(this, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(6) })
        }
        val titleRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            cardBox.addView(this, LinearLayout.LayoutParams(-1, -2))
        }
        val dotColor = if (isBasic) {
            if (onLan || onWan) ThemeTokens.successText else ThemeTokens.textMuted
        } else {
            when {
                onLan -> ThemeTokens.successText
                onWan -> ThemeTokens.sendmeAccent
                else -> ThemeTokens.textMuted
            }
        }
        val dotView = View(this).apply { background = statusDotDrawable(dotColor) }
        titleRow.addView(dotView, LinearLayout.LayoutParams(dp(8), dp(8)).apply { marginEnd = dp(8) })
        addDisambiguatedPeerName(titleRow, displayName)
        var statusBadge: TextView? = null
        if (!isBasic) {
            statusBadge = TextView(this).apply {
                textSize = 10.5f
                setTypeface(typeface, Typeface.BOLD)
                setPadding(dp(8), dp(3), dp(8), dp(3))
                stylePeerStatusBadge(this, onLan, onWan)
            }
            titleRow.addView(statusBadge, LinearLayout.LayoutParams(-2, -2).apply { marginEnd = dp(8) })
        }
        pairingState.settingsPeerStatusViews.add(Triple(pid, statusBadge, dotView))
        actionButton(titleRow, if (isBasic) "Remove" else "Unpair", MainActivity.ButtonTone.DESTRUCTIVE, MainActivity.ButtonSize.SMALL, iconRes = R.drawable.ic_trash) {
            PairingStore.removePeer(this, pid)
            NativeBridge.pairingRevokePeer(pid)
            syncPairingConfig(); showSettings("pairing")
        }.apply {
            (layoutParams as LinearLayout.LayoutParams).marginEnd = 0
        }
        if (hasNickname) {
            label(cardBox, "Original: $origName", size = 11.5f).apply {
                setTextColor(ThemeTokens.textMuted)
                setPadding(dp(16), 0, 0, dp(2))
            }
        }
        val controlsRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            cardBox.addView(this, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(2) })
        }
        controlsRow.addView(TextView(this).apply {
            text = if (isBasic) "Always accept" else "Auto-accept"
            textSize = 13f
            setTextColor(if (isAuto) ThemeTokens.successText else ThemeTokens.textSecondary)
        }, LinearLayout.LayoutParams(-2, -2).apply { marginEnd = dp(8) })
        controlsRow.addView(Switch(this).apply {
            isChecked = isAuto
            thumbTintList = autoThumbTint
            trackTintList = autoTrackTint
            contentDescription = "Auto-accept incoming files from $displayName"
            setOnCheckedChangeListener { _, checked ->
                PairingStore.updatePeerPolicy(this@renderPairingSettingsSection, pid, if (checked) "auto_accept" else "ask")
                syncPairingConfig()
                showSettings("pairing")
            }
        }, LinearLayout.LayoutParams(-2, -2))
        controlsRow.addView(View(this), LinearLayout.LayoutParams(0, 0, 1f))
        actionButton(controlsRow, "Rename", MainActivity.ButtonTone.GHOST, MainActivity.ButtonSize.SMALL) {
            openPeerRenameDialog(pid, origName, rawNick)
        }
        if (!isBasic && cfg.wanEnabled) {
            actionButton(
                controlsRow,
                if (pinned) "Pinned" else "Pin",
                if (pinned) MainActivity.ButtonTone.INFO else MainActivity.ButtonTone.GHOST,
                MainActivity.ButtonSize.SMALL,
                iconRes = R.drawable.ic_pin,
            ) {
                if (!PairingStore.setPeerPinned(this, pid, !pinned)) {
                    showTopToast("Maximum 10 pinned remote devices reached.", 3_500L)
                } else {
                    syncPairingConfig(); showSettings("pairing")
                }
            }.apply {
                (layoutParams as LinearLayout.LayoutParams).marginEnd = 0
            }
        }
    }
    if (!isBasic) {
        actionButton(container, "Reset all pairings", MainActivity.ButtonTone.DESTRUCTIVE, MainActivity.ButtonSize.SMALL, iconRes = R.drawable.ic_trash) {
            AlertDialog.Builder(this)
                .setTitle("Reset all pairings?")
                .setMessage("Deletes every paired device secret immediately and closes all pairing listeners.")
                .setPositiveButton("Reset all") { _, _ ->
                    PairingStore.resetAll(this)
                    NativeBridge.pairingResetAll()
                    syncPairingConfig(); showSettings("pairing")
                }
                .setNegativeButton("Cancel", null)
                .show()
        }.apply {
            (layoutParams as LinearLayout.LayoutParams).topMargin = dp(10)
        }
    }
}

internal fun successSwitchTints(): Pair<android.content.res.ColorStateList, android.content.res.ColorStateList> =
    android.content.res.ColorStateList(
        arrayOf(intArrayOf(android.R.attr.state_checked), intArrayOf()),
        intArrayOf(ThemeTokens.successText, ThemeTokens.textMuted),
    ) to android.content.res.ColorStateList(
        arrayOf(intArrayOf(android.R.attr.state_checked), intArrayOf()),
        intArrayOf(ThemeTokens.tone(MainActivity.ButtonTone.SUCCESS).stroke ?: ThemeTokens.successText, ThemeTokens.borderSubtle),
    )

internal data class HotspotCardControls(
    val card: LinearLayout,
    val title: TextView,
    val subtitle: TextView,
    val toggle: Switch,
    val staApConcurrent: Boolean,
    val supported: Boolean = LocalWifiHandoff.isHotspotSupported(),
    var updating: Boolean = false,
) {
    fun applyUi(
        isBasic: Boolean,
        checked: Boolean,
        starting: Boolean,
        viaCrocNote: Boolean = false,
        customRelayNote: Boolean = false,
    ) {
        updating = true
        val effectiveChecked = supported && checked
        val effectiveStarting = supported && starting
        toggle.isChecked = effectiveChecked
        toggle.isEnabled = supported && !effectiveStarting
        card.alpha = if (!supported) 0.6f else if (effectiveStarting) 0.72f else 1f
        title.text = if (isBasic) "Fast direct Wi-Fi" else "Direct Wi-Fi hotspot"
        toggle.contentDescription = title.text
        title.setTextColor(if (effectiveChecked && !effectiveStarting) ThemeTokens.successText else ThemeTokens.textPrimary)
        val base = when {
            !supported -> "Requires Android 13 or newer"
            effectiveStarting -> if (isBasic) "Starting direct Wi-Fi…" else if (viaCrocNote) "Starting hotspot (via Croc)…" else "Starting hotspot…"
            effectiveChecked -> if (isBasic) "Ready — pick a nearby device below to send" else if (viaCrocNote) "Ready (via Croc) — pick a proximate device below to send" else "Ready — pick a proximate device below to send"
            !staApConcurrent -> if (isBasic) "May briefly pause Wi-Fi for nearby devices" else if (viaCrocNote) "Via Croc · may drop Wi-Fi before sending to unpaired devices" else "May drop Wi-Fi before sending to unpaired devices"
            else -> if (isBasic) "Optional faster link for nearby devices" else if (viaCrocNote) "Via Croc · optional faster link for proximate devices" else "Optional faster link for proximate devices"
        }
        subtitle.text = if (supported && !isBasic && customRelayNote) {
            "$base\nReceiver must match your custom relay. To share with any device, turn hotspot on before sending."
        } else {
            base
        }
        updating = false
    }
}

private fun MainActivity.buildDirectWifiHotspotControls(
    parent: LinearLayout,
    isBasic: Boolean,
    isActive: () -> Boolean,
    viaCrocNote: () -> Boolean = { false },
    customRelayNote: () -> Boolean = { false },
    onReady: () -> Unit = {},
): HotspotCardControls {
    val (thumbTint, trackTint) = successSwitchTints()
    val card = LinearLayout(this).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        setPadding(dp(12), dp(10), dp(12), dp(10))
        background = cardSurface(ThemeTokens.bgCard, radiusDp = 12)
        parent.addView(this, LinearLayout.LayoutParams(-1, -2).apply {
            topMargin = dp(6)
            bottomMargin = dp(6)
        })
    }
    val textCol = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        card.addView(this, LinearLayout.LayoutParams(0, -2, 1f).apply { marginEnd = dp(10) })
    }
    val title = TextView(this).apply {
        textSize = 14f
        setTypeface(typeface, Typeface.BOLD)
        textCol.addView(this, LinearLayout.LayoutParams(-1, -2))
    }
    val subtitle = TextView(this).apply {
        textSize = 12f
        setTextColor(ThemeTokens.textMuted)
        textCol.addView(this, LinearLayout.LayoutParams(-1, -2).apply { topMargin = dp(2) })
    }
    val toggle = Switch(this).apply {
        thumbTintList = thumbTint
        trackTintList = trackTint
        card.addView(this, LinearLayout.LayoutParams(-2, -2))
    }
    val controls = HotspotCardControls(
        card = card,
        title = title,
        subtitle = subtitle,
        toggle = toggle,
        staApConcurrent = LocalWifiHandoff.supportsConcurrentStaAp(this),
    )
    controls.applyUi(
        isBasic,
        checked = LocalWifiHandoff.isHosting(),
        starting = false,
        viaCrocNote = viaCrocNote(),
        customRelayNote = customRelayNote(),
    )
    val syncUi = { checked: Boolean, starting: Boolean ->
        val curBasic = AppSettings.isBasicProfile(this)
        if (isActive()) controls.applyUi(
            curBasic,
            checked = checked,
            starting = starting,
            viaCrocNote = viaCrocNote(),
            customRelayNote = customRelayNote(),
        )
        sendBarHotspotControls?.takeIf { it !== controls }?.applyUi(
            curBasic,
            checked = checked,
            starting = starting,
            viaCrocNote = !curBasic && selectedMode() != "Croc",
        )
    }
    toggle.setOnCheckedChangeListener { _, checked ->
        if (controls.updating || !controls.supported) return@setOnCheckedChangeListener
        val curBasic = AppSettings.isBasicProfile(this)
        if (!checked) {
            LocalWifiHandoff.stopHost()
            sendBarHotspotStarting = false
            syncUi(false, false)
            showTopToast(if (curBasic) "Direct Wi-Fi stopped." else "Direct Wi-Fi hotspot stopped.", 2_200L)
            return@setOnCheckedChangeListener
        }
        val startHotspot = {
            sendBarHotspotStarting = true
            syncUi(true, true)
            showTopToast(if (curBasic) "Starting direct Wi-Fi…" else "Starting direct Wi-Fi hotspot…", 2_400L)
            LocalWifiHandoff.startHost(
                this,
                onReady = {
                    sendBarHotspotStarting = false
                    if (isActive()) {
                        onReady()
                    }
                    syncUi(true, false)
                    showTopToast(if (curBasic) "Direct Wi-Fi ready. Pick a nearby device." else "Direct Wi-Fi ready. Pick a proximate device.", 2_800L)
                },
                onError = { err ->
                    sendBarHotspotStarting = false
                    syncUi(false, false)
                    showTopToast(err, 3_500L)
                },
            )
        }
        if (LocalWifiHandoff.hasHostPermission(this)) {
            startHotspot()
        } else {
            sendBarHotspotStarting = true
            syncUi(true, true)
            onLocalWifiPermissionGranted = startHotspot
            onLocalWifiPermissionDenied = {
                sendBarHotspotStarting = false
                syncUi(false, false)
            }
            localWifiPermission.launch(LocalWifiHandoff.requiredHostPermissions())
        }
    }
    return controls
}

internal fun MainActivity.syncSendBarHotspotCard(isBasic: Boolean) {
    if (!hasPairingSendBar()) return
    val controls = sendBarHotspotControls ?: buildDirectWifiHotspotControls(
        parent = pairingSendBar,
        isBasic = isBasic,
        isActive = { hasPairingSendBar() && pairingSendBar.visibility == View.VISIBLE },
        viaCrocNote = { !AppSettings.isBasicProfile(this) && selectedMode() != "Croc" },
    ).also {
        // Insert between header and pairingSendList so targets appear below the toggle.
        pairingSendBar.removeView(it.card)
        val insertAt = pairingSendBar.indexOfChild(pairingSendList).coerceAtLeast(1)
        pairingSendBar.addView(it.card, insertAt)
        sendBarHotspotControls = it
        sendBarHotspotCard = it.card
    }
    controls.card.visibility = View.VISIBLE
    controls.applyUi(
        isBasic = isBasic,
        checked = sendBarHotspotStarting || LocalWifiHandoff.isHosting(),
        starting = sendBarHotspotStarting,
        viaCrocNote = !isBasic && selectedMode() != "Croc",
    )
}

internal fun MainActivity.openActiveOfferPeerPicker() {
    initPairing()
    val isBasic = AppSettings.isBasicProfile(this)
    if (currentOfferDraft(TransferService.state(this)) == null) {
        showTopToast(if (isBasic) "Start sharing first so your code is ready." else "Start sharing first so the code or ticket is ready.", 2_400L)
        return
    }
    val initialItems = buildOfferTargetItems(PairingStore.load(this))
    if (initialItems.isEmpty()) {
        showPairedSheet("Send to device") { sheet, d ->
            sheet.addView(TextView(this).apply {
                text = if (isBasic) "No saved or nearby devices found yet." else "No paired or nearby devices found yet."
                textSize = 14f
                setTextColor(ThemeTokens.textSecondary)
            }, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(14) })
            button(sheet, if (isBasic) "Add device" else "Pair now", emphasized = true) { d.dismiss(); openPairHostDialog() }
            button(sheet, "Close") { d.dismiss() }.apply { applyTone(MainActivity.ButtonTone.GHOST) }
        }
        return
    }
    showPairedSheet("Send to device") { sheet, d ->
        lateinit var targetsBox: LinearLayout
        fun rebuildTargets() {
            targetsBox.removeAllViews()
            val items = buildOfferTargetItems(PairingStore.load(this))
            if (items.isEmpty()) {
                targetsBox.addView(TextView(this).apply {
                    text = if (isBasic) "No saved or nearby devices found yet." else "No paired or nearby devices found yet."
                    textSize = 13f
                    setTextColor(ThemeTokens.textMuted)
                }, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(8) })
                return
            }
            for ((kind, id, label) in items) {
                button(targetsBox, label) {
                    d.dismiss()
                    val activeState = TransferService.state(this)
                    val activeDraft = currentOfferDraft(activeState) ?: run {
                        showTopToast(if (isBasic) "Start sharing first so your code is ready." else "Start sharing first so the code or ticket is ready.", 2_400L)
                        return@button
                    }
                    dispatchPairingOffer(kind, id, label, activeDraft, sessionId = activeState.optString("id"))
                }
            }
        }
        val activeOfferState = TransferService.state(this)
        if (activeOfferState.optString("mode") == "Croc" && !activeOfferState.optBoolean("browserSend")) {
            buildDirectWifiHotspotControls(
                parent = sheet,
                isBasic = isBasic,
                isActive = { d.isShowing },
                customRelayNote = {
                    val activeRelay = activeOfferState.optString("relay").trim()
                    !AppSettings.isBasicProfile(this) &&
                        activeRelay.isNotEmpty() &&
                        !RelayRecovery.isKnownPublicCrocRelay(activeRelay) &&
                        !RelayDns.isLoopbackEndpoint(activeRelay) &&
                        !LocalWifiHandoff.hasLocalRelayPassForSend(activeOfferState.optString("id"))
                },
                onReady = { rebuildTargets() },
            )
        }
        sheet.addView(TextView(this).apply {
            text = "Choose a device"
            textSize = 12f
            setTextColor(ThemeTokens.textMuted)
        }, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(6) })
        targetsBox = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            sheet.addView(this, LinearLayout.LayoutParams(-1, -2))
        }
        rebuildTargets()
        button(sheet, "Cancel") { d.dismiss() }.apply { applyTone(MainActivity.ButtonTone.GHOST) }
    }
}

internal fun MainActivity.refreshPairingSettingsPeerStatuses() {
    if (tab != "settings" || pairingState.settingsPeerStatusViews.isEmpty()) return
    val cfg = PairingStore.load(this)
    val lanPeers = pairingState.snapshot.optJSONArray("lan_peers") ?: JSONArray()
    val wanSlotIds = PairingStore.activeWanSlotIds(cfg.peers)
    val nameCounts = peerNameCounts(cfg.peers)
    val names = mutableMapOf<String, String>()
    for (i in 0 until cfg.peers.length()) {
        val p = cfg.peers.optJSONObject(i) ?: continue
        val pid = p.optString("id")
        names[pid] = disambiguatedPeerName(PairingStore.peerDisplayName(p), pid, nameCounts)
    }
    val isBasic = AppSettings.isBasicProfile(this)
    for ((pid, badgeView, dotView) in pairingState.settingsPeerStatusViews) {
        if (pid !in names) continue
        val onLan = (0 until lanPeers.length()).any { lanPeers.optJSONObject(it)?.optString("paired_peer_id") == pid }
        val onWan = cfg.wanEnabled && pid in wanSlotIds
        val dotColor = if (isBasic) {
            if (onLan || onWan) ThemeTokens.successText else ThemeTokens.textMuted
        } else {
            when {
                onLan -> ThemeTokens.successText
                onWan -> ThemeTokens.sendmeAccent
                else -> ThemeTokens.textMuted
            }
        }
        dotView.background = statusDotDrawable(dotColor)
        if (badgeView != null) stylePeerStatusBadge(badgeView, onLan, onWan)
    }
}

internal fun MainActivity.everyoneOnLanWarningText(): String {
    val rem = pairingState.snapshot.optLong("everyone_remaining_secs")
    return if (AppSettings.isBasicProfile(this)) {
        "Only use around people you trust. Returns to My devices only in ${rem / 60}:%02d.".format(rem % 60)
    } else {
        "Unsafe on public Wi-Fi — use only around trusted people. Unpaired devices always require Accept/Decline. Auto-reverts in ${rem / 60}:%02d.".format(rem % 60)
    }
}

internal fun MainActivity.showDiscoveryModePicker(onChanged: (() -> Unit)? = null) {
    val cfg = PairingStore.load(this)
    val modes = PairingStore.DiscoveryMode.entries
    val isBasic = AppSettings.isBasicProfile(this)
    val labels = modes.map { mode ->
        if (isBasic) when (mode) {
            PairingStore.DiscoveryMode.OFF -> "Off"
            PairingStore.DiscoveryMode.PAIRED_ONLY -> "My devices only"
            PairingStore.DiscoveryMode.EVERYONE_ON_LAN -> "Everyone nearby (15 min)"
        } else mode.label
    }.toTypedArray()
    AlertDialog.Builder(this)
        .setTitle(if (isBasic) "Visible to nearby" else "Discovery mode")
        .setSingleChoiceItems(labels, modes.indexOf(cfg.discoveryMode)) { d, idx ->
            val prevMode = PairingStore.load(this).discoveryMode
            val nextMode = modes[idx]
            PairingStore.saveDiscoveryMode(this, nextMode)
            val enteredEveryone = nextMode == PairingStore.DiscoveryMode.EVERYONE_ON_LAN &&
                prevMode != PairingStore.DiscoveryMode.EVERYONE_ON_LAN
            syncPairingConfig(forceRediscover = enteredEveryone)
            d.dismiss()
            onChanged?.invoke()
        }
        .setNegativeButton("Cancel", null)
        .show()
}

private fun Button.setCenteredIconText(iconRes: Int, label: String, color: Int, sizePx: Int) {
    val d = context.getDrawable(iconRes)?.mutate()
    if (d == null) {
        text = label
        return
    }
    d.setTint(color)
    d.setBounds(0, 0, sizePx, sizePx)
    val span = object : android.text.style.ImageSpan(d) {
        override fun draw(
            canvas: android.graphics.Canvas,
            text: CharSequence,
            start: Int,
            end: Int,
            x: Float,
            top: Int,
            y: Int,
            bottom: Int,
            paint: android.graphics.Paint,
        ) {
            val fm = paint.fontMetricsInt
            val transY = y + (fm.descent + fm.ascent - d.bounds.height()) / 2
            canvas.save()
            canvas.translate(x, transY.toFloat())
            d.draw(canvas)
            canvas.restore()
        }
    }
    text = android.text.SpannableString("  $label").apply {
        setSpan(span, 0, 1, android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
    }
    contentDescription = label
}

internal fun MainActivity.clearPairingDialogs() {
    pairingState.hostQrPollRunnable?.let { r -> pairingState.hostQrView?.removeCallbacks(r) }
    pairingState.hostQrPollRunnable = null
    pairingState.hostDialog?.dismiss(); pairingState.hostDialog = null
    pairingState.hostStatusView = null
    pairingState.hostQrView = null
    pairingState.hostQrLoading = null
    pairingState.hostCopyButton = null
    pairingState.joinDialog?.dismiss(); pairingState.joinDialog = null
    pairingState.joinConfirmDialog?.dismiss(); pairingState.joinConfirmDialog = null
    pairingState.incomingDialog?.dismiss(); pairingState.incomingDialog = null
    pairingState.displayedIncomingOffer = null
}
