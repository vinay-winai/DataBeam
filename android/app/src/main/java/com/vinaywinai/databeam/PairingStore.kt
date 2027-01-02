package com.vinaywinai.databeam

import android.content.Context
import android.os.Build
import org.json.JSONArray
import org.json.JSONObject

/**
 * Encrypted at-rest store for Paired Devices on Android.
 *
 * Uses Android Keystore-backed AES-256-GCM via [SecureStorage] in a dedicated
 * `databeam_pairing` SharedPreferences file. No global persistent `iroh`
 * SecretKey or EndpointId is ever stored here.
 */
object PairingStore {
    private const val PREFS = "databeam_pairing"
    private const val ENTRY = "__enc_pairing_v1"
    private const val AAD = "databeam:paired-devices:v1"
    const val MAX_WAN_SLOTS = 10
    const val EVERYONE_ON_LAN_TTL_SECS = 900L

    enum class DiscoveryMode(val wire: String, val label: String) {
        OFF("off", "Off"),
        PAIRED_ONLY("paired_only", "Paired only"),
        EVERYONE_ON_LAN("everyone_on_lan", "Everyone on LAN (Accept/Decline)");

        companion object {
            fun fromWire(raw: String?): DiscoveryMode =
                entries.firstOrNull { it.wire == raw?.trim()?.lowercase() } ?: PAIRED_ONLY
        }
    }

    data class Config(
        val deviceName: String,
        val discoveryMode: DiscoveryMode,
        val everyoneUntilSecs: Long,
        val wanEnabled: Boolean,
        val peers: JSONArray,
        val loadBlocked: Boolean = false,
    )

    // In-memory cache keyed by the exact ciphertext stored in SharedPreferences,
    // so 500 ms UI ticks never repeatedly call Keystore AES-256-GCM decrypt.
    private var cachedRaw: String? = null
    private var cachedJson: JSONObject? = null
    private var cachedBlocked = false

    private fun defaultDeviceName(): String {
        val raw = Build.MODEL?.trim().orEmpty()
        return sanitizeText(if (raw.isEmpty()) "Android" else raw, 48)
    }

    private fun nowSecs(): Long = System.currentTimeMillis() / 1000L

    fun sanitizeText(raw: String, maxChars: Int): String {
        val out = StringBuilder(minOf(raw.length, maxChars))
        var prevSpace = true
        var count = 0
        for (ch in raw) {
            val code = ch.code
            if (code == 0x200E || code == 0x200F || code == 0x061C || code in 0x202A..0x202E || code in 0x2066..0x2069) {
                continue
            }
            if (ch.isISOControl() || ch.isWhitespace()) {
                if (!prevSpace && count < maxChars) {
                    out.append(' ')
                    count++
                    prevSpace = true
                }
                continue
            }
            if (count >= maxChars) break
            out.append(ch)
            count++
            prevSpace = false
        }
        return out.toString().trimEnd()
    }

    @Synchronized
    private fun readState(ctx: Context): Pair<JSONObject, Boolean> {
        val raw = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString(ENTRY, null)
        if (raw.isNullOrBlank()) {
            cachedRaw = null
            cachedJson = null
            cachedBlocked = false
            return JSONObject() to false
        }
        if (raw == cachedRaw) {
            return (cachedJson?.let { JSONObject(it.toString()) } ?: JSONObject()) to cachedBlocked
        }
        val parsed = runCatching { JSONObject(SecureStorage.decryptString(ctx, AAD, raw)) }.getOrNull()
        cachedRaw = raw
        if (parsed == null) {
            cachedJson = null
            cachedBlocked = true
            return JSONObject() to true
        }
        cachedJson = parsed
        cachedBlocked = false
        return JSONObject(parsed.toString()) to false
    }

    @Synchronized
    private fun writeRaw(ctx: Context, obj: JSONObject): Boolean {
        val (_, blocked) = readState(ctx)
        if (blocked) return false
        val serialized = obj.toString()
        val encrypted = SecureStorage.encryptString(ctx, AAD, serialized)
        cachedRaw = encrypted
        cachedJson = JSONObject(serialized)
        cachedBlocked = false
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .edit()
            .putString(ENTRY, encrypted)
            .apply()
        return true
    }

    @Synchronized
    fun load(ctx: Context): Config {
        val (obj, blocked) = readState(ctx)
        val name = sanitizeText(obj.optString("deviceName"), 48).ifEmpty { defaultDeviceName() }
        var mode = DiscoveryMode.fromWire(obj.optString("discoveryMode", DiscoveryMode.PAIRED_ONLY.wire))
        var until = obj.optLong("everyoneUntilSecs", 0L)
        if (mode == DiscoveryMode.EVERYONE_ON_LAN && until <= nowSecs()) {
            mode = DiscoveryMode.PAIRED_ONLY
            until = 0L
        }
        val wan = if (obj.has("wanEnabled")) obj.optBoolean("wanEnabled", true) else true
        val peers = obj.optJSONArray("peers") ?: JSONArray()
        return Config(name, mode, until, wan, peers, blocked)
    }

    @Synchronized
    fun saveDeviceName(ctx: Context, name: String) {
        val (obj, blocked) = readState(ctx)
        if (blocked) return
        obj.put("deviceName", sanitizeText(name, 48).ifEmpty { defaultDeviceName() })
        writeRaw(ctx, obj)
    }

    @Synchronized
    fun saveDiscoveryMode(ctx: Context, mode: DiscoveryMode) {
        val (obj, blocked) = readState(ctx)
        if (blocked) return
        obj.put("discoveryMode", mode.wire)
        obj.put(
            "everyoneUntilSecs",
            if (mode == DiscoveryMode.EVERYONE_ON_LAN) nowSecs() + EVERYONE_ON_LAN_TTL_SECS else 0L,
        )
        writeRaw(ctx, obj)
    }

    @Synchronized
    fun saveWanEnabled(ctx: Context, enabled: Boolean) {
        val (obj, blocked) = readState(ctx)
        if (blocked) return
        obj.put("wanEnabled", enabled)
        writeRaw(ctx, obj)
    }

    @Synchronized
    fun upsertPeer(ctx: Context, peer: JSONObject): Boolean {
        val id = peer.optString("id")
        if (id.isEmpty()) return false
        val (obj, blocked) = readState(ctx)
        if (blocked) return false
        val old = obj.optJSONArray("peers") ?: JSONArray()
        val next = JSONArray()
        for (i in 0 until old.length()) {
            val item = old.optJSONObject(i) ?: continue
            if (item.optString("id") != id) next.put(item)
        }
        next.put(peer)
        obj.put("peers", next)
        return writeRaw(ctx, obj)
    }

    @Synchronized
    fun discardBlockedStore(ctx: Context) {
        cachedRaw = null
        cachedJson = null
        cachedBlocked = false
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().remove(ENTRY).apply()
    }

    @Synchronized
    fun updatePeerPolicy(ctx: Context, peerId: String, policy: String) {
        mutatePeer(ctx, peerId) { it.put("policy", policy) }
    }

    fun peerDisplayName(peer: JSONObject): String {
        val nick = sanitizeText(peer.optString("nickname"), 48)
        if (nick.isNotEmpty()) return nick
        return sanitizeText(peer.optString("name", "Device"), 48).ifEmpty { "Device" }
    }

    fun validateNickname(peers: JSONArray, peerId: String, raw: String): Pair<String?, String?> {
        val cleaned = sanitizeText(raw, 48)
        if (cleaned.isEmpty()) return null to null
        val lower = cleaned.lowercase()
        for (i in 0 until peers.length()) {
            val p = peers.optJSONObject(i) ?: continue
            if (p.optString("id") == peerId && p.optString("name").trim().lowercase() == lower) {
                return null to null
            }
        }
        for (i in 0 until peers.length()) {
            val p = peers.optJSONObject(i) ?: continue
            if (p.optString("id") == peerId) continue
            val otherDisplay = peerDisplayName(p).trim().lowercase()
            val otherNick = p.optString("nickname").trim().lowercase()
            if (otherDisplay == lower || (otherNick.isNotEmpty() && otherNick == lower)) {
                return null to "Another paired device already uses that name."
            }
        }
        return cleaned to null
    }

    @Synchronized
    fun setPeerNickname(ctx: Context, peerId: String, rawNickname: String): String? {
        val (obj, blocked) = readState(ctx)
        if (blocked) return "Paired devices storage could not be decrypted."
        val arr = obj.optJSONArray("peers") ?: return "Device not found."
        val (normalized, err) = validateNickname(arr, peerId, rawNickname)
        if (err != null) return err
        for (i in 0 until arr.length()) {
            val item = arr.optJSONObject(i) ?: continue
            if (item.optString("id") == peerId) {
                if (normalized == null) item.remove("nickname") else item.put("nickname", normalized)
                obj.put("peers", arr)
                return if (writeRaw(ctx, obj)) null else "Could not save nickname."
            }
        }
        return "Device not found."
    }

    @Synchronized
    fun setPeerPinned(ctx: Context, peerId: String, pinned: Boolean): Boolean {
        val (obj, blocked) = readState(ctx)
        if (blocked) return false
        val arr = obj.optJSONArray("peers") ?: JSONArray()
        if (pinned) {
            var count = 0
            for (i in 0 until arr.length()) {
                val p = arr.optJSONObject(i) ?: continue
                if (p.optBoolean("pinned") && p.optString("id") != peerId) count++
            }
            if (count >= MAX_WAN_SLOTS) return false
        }
        for (i in 0 until arr.length()) {
            val p = arr.optJSONObject(i) ?: continue
            if (p.optString("id") == peerId) {
                p.put("pinned", pinned)
                obj.put("peers", arr)
                return writeRaw(ctx, obj)
            }
        }
        return false
    }

    @Synchronized
    fun updatePeerWanUsed(ctx: Context, peerId: String, secs: Long) {
        mutatePeer(ctx, peerId) { p ->
            if (secs > p.optLong("last_wan_used_secs")) p.put("last_wan_used_secs", secs)
        }
    }

    @Synchronized
    fun updatePeerCounter(ctx: Context, peerId: String, field: String, value: Long) {
        mutatePeer(ctx, peerId) { p ->
            if (value > p.optLong(field)) p.put(field, value)
        }
    }

    @Synchronized
    fun removePeer(ctx: Context, peerId: String) {
        val (obj, blocked) = readState(ctx)
        if (blocked) return
        val old = obj.optJSONArray("peers") ?: JSONArray()
        val next = JSONArray()
        for (i in 0 until old.length()) {
            val item = old.optJSONObject(i) ?: continue
            if (item.optString("id") != peerId) next.put(item)
        }
        obj.put("peers", next)
        writeRaw(ctx, obj)
    }

    @Synchronized
    fun resetAll(ctx: Context) {
        val (obj, blocked) = readState(ctx)
        if (blocked) return
        obj.put("peers", JSONArray())
        writeRaw(ctx, obj)
    }

    private fun mutatePeer(ctx: Context, peerId: String, block: (JSONObject) -> Unit) {
        val (obj, blocked) = readState(ctx)
        if (blocked) return
        val arr = obj.optJSONArray("peers") ?: return
        for (i in 0 until arr.length()) {
            val item = arr.optJSONObject(i) ?: continue
            if (item.optString("id") == peerId) {
                block(item)
                obj.put("peers", arr)
                writeRaw(ctx, obj)
                return
            }
        }
    }

    fun toNativeConfigJson(ctx: Context): String {
        val cfg = load(ctx)
        return JSONObject()
            .put("deviceName", cfg.deviceName)
            .put("discoveryMode", cfg.discoveryMode.wire)
            .put("everyoneUntilSecs", if (cfg.everyoneUntilSecs > 0L) cfg.everyoneUntilSecs else JSONObject.NULL)
            .put("wanEnabled", cfg.wanEnabled)
            .put("peers", cfg.peers)
            .toString()
    }

    /** Computes the active WAN listener IDs matching Rust's Pin + MRU selection (cap 10). */
    fun activeWanSlotIds(peers: JSONArray, maxSlots: Int = MAX_WAN_SLOTS): Set<String> {
        val list = mutableListOf<JSONObject>()
        for (i in 0 until peers.length()) {
            peers.optJSONObject(i)?.let(list::add)
        }
        return list.sortedWith(
            compareByDescending<JSONObject> { it.optBoolean("pinned") }
                .thenByDescending { maxOf(it.optLong("last_wan_used_secs"), it.optLong("paired_at_secs")) }
                .thenBy { it.optString("id") }
        ).take(maxSlots).map { it.optString("id") }.toSet()
    }
}
