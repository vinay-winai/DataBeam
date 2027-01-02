package com.vinaywinai.databeam

import android.content.Context
import android.net.Network
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import org.json.JSONArray
import org.json.JSONObject
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.Inet4Address
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.NetworkInterface
import java.net.SocketTimeoutException
import java.nio.charset.StandardCharsets
import java.security.SecureRandom
import java.util.ArrayDeque
import java.util.concurrent.Executors

/**
 * Android LAN discovery and advertisement using [NsdManager] (zero Location permissions).
 *
 * Uses a fresh [NsdManager.RegistrationListener] per registration so rotating TXT tags
 * never trip AOSP's "listener already in use" contract before `onServiceUnregistered`.
 */
class LanDiscovery(private val context: Context) {
    companion object {
        private const val SERVICE_TYPE = "_databeam._udp."
        private const val LOST_DEBOUNCE_MS = 12_000L
        private const val LOST_ECHO_GUARD_MS = 15_000L
        private const val MAX_LOST_TOMBSTONES = 64
        private const val MAX_LAST_PEER_SIGS = 128
        private const val PERIODIC_REDISCOVER_MS = 45_000L
        private const val LOSS_REDISCOVER_COOLDOWN_MS = 25_000L
        private const val STATIC_PEER_REFRESH_MS = 300_000L
        private const val UNREGISTER_FALLBACK_MS = 500L
        private const val MAX_SERVICE_INFO_CALLBACKS = 32
        private const val MAX_RESOLVE_RETRIES = 3
        private const val UDP_BEACON_PORT = 41729
        private const val UDP_BEACON_INTERVAL_MS = 5_000L
        private const val UDP_STALE_MS = 20_000L
        private const val MAX_UDP_PACKET_BYTES = 2048
        private const val MAX_UDP_PEERS = 128
        private const val MAX_PAIRED_LAN_IPS = 16
        private const val PAIRED_LAN_IPS_PREFS = "databeam_lan_ips"
        private const val PAIRED_LAN_IPS_KEY = "peer_ips"
        private val RESOLVE_RETRY_DELAYS_MS = longArrayOf(500L, 1_500L, 3_000L)
        private val UDP_ID_REGEX = Regex("^db-[0-9a-f]{8}$")
        private val IPV4_LITERAL_REGEX = Regex("^\\d{1,3}(?:\\.\\d{1,3}){3}$")
    }

    private data class ResolvedLanPeer(val ipsJson: String, val port: Int, val txtJson: String)
    private data class ServiceCallbackEntry(
        val network: Network?,
        val callback: Any,
        var lastPayload: ResolvedLanPeer? = null,
        var lastUpdatedMs: Long = 0L,
    )

    private val nsd = context.getSystemService(Context.NSD_SERVICE) as? NsdManager
    private val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
    private val mainHandler = Handler(Looper.getMainLooper())
    private val pendingRemovals = mutableMapOf<String, Runnable>()
    private val lastPeerSig = LinkedHashMap<String, ResolvedLanPeer>()
    private val lostPeerTombstones = LinkedHashMap<String, Pair<ResolvedLanPeer, Long>>()
    private val pendingRetries = mutableMapOf<String, Runnable>()
    private val resolveRetries = mutableMapOf<String, Int>()
    private val serviceInfoCallbacks = mutableMapOf<String, ServiceCallbackEntry>()
    private var multicastLock: WifiManager.MulticastLock? = null
    private val instanceName = buildInstanceName()

    @Volatile private var active = false
    @Volatile var isReady: Boolean = false
        private set
    private var activeDiscoveryListener: NsdManager.DiscoveryListener? = null
    private var pendingStopDiscoveryListener: NsdManager.DiscoveryListener? = null
    private var activeRegListener: NsdManager.RegistrationListener? = null
    private var unregisterInFlight = false
    private var pendingReg: Pair<NsdServiceInfo, String>? = null
    private var pendingUnregFallback: Runnable? = null
    private var regGen = 0L
    private var registeredName: String? = null
    private var lastAdSignature = ""
    private var lastRediscoverAtMs = 0L
    private var resolving = false
    private val resolveQueue = ArrayDeque<NsdServiceInfo>()
    private val udpLock = Any()
    private var udpGen = 0L
    private var udpSocket: DatagramSocket? = null
    private var udpAdPayload: ByteArray? = null
    private var udpLastSentMs = 0L
    private val udpLastSeenMs = mutableMapOf<String, Long>()
    private val pairedLanIpsLock = Any()
    private val pairedLanIps = LinkedHashMap<String, String>()
    private val pairedLanPrefs = context.applicationContext.getSharedPreferences(PAIRED_LAN_IPS_PREFS, Context.MODE_PRIVATE)
    private val udpSendExecutor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "databeam-lan-udp-tx").apply { isDaemon = true }
    }

    init {
        val saved = pairedLanPrefs.getStringSet(PAIRED_LAN_IPS_KEY, emptySet()).orEmpty()
        for (entry in saved) {
            val idx = entry.indexOf('=')
            if (idx <= 0 || idx >= entry.lastIndex) continue
            val peerId = entry.substring(0, idx)
            val ip = entry.substring(idx + 1)
            if (IPV4_LITERAL_REGEX.matches(ip) && pairedLanIps.size < MAX_PAIRED_LAN_IPS) {
                pairedLanIps[peerId] = ip
            }
        }
    }

    fun recordPairedLanPeers(entries: Map<String, String>) {
        if (entries.isEmpty()) return
        val snapshotToSave: Set<String>? = synchronized(pairedLanIpsLock) {
            var changed = false
            for ((peerId, rawIp) in entries) {
                val ip = rawIp.trim()
                if (peerId.isBlank() || !IPV4_LITERAL_REGEX.matches(ip)) continue
                if (pairedLanIps[peerId] == ip) continue
                pairedLanIps.remove(peerId)
                pairedLanIps[peerId] = ip
                while (pairedLanIps.size > MAX_PAIRED_LAN_IPS) {
                    val oldest = pairedLanIps.entries.iterator().next().key
                    pairedLanIps.remove(oldest)
                }
                changed = true
            }
            if (changed) pairedLanIps.entries.mapTo(mutableSetOf()) { "${it.key}=${it.value}" } else null
        }
        if (snapshotToSave != null) {
            pairedLanPrefs.edit().putStringSet(PAIRED_LAN_IPS_KEY, snapshotToSave).apply()
        }
    }

    private fun newDiscoveryListener(): NsdManager.DiscoveryListener =
        object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(regType: String) {
                val oldToStop = synchronized(this@LanDiscovery) {
                    if (activeDiscoveryListener === this) {
                        pendingStopDiscoveryListener.also { pendingStopDiscoveryListener = null }
                    } else {
                        null
                    }
                }
                if (oldToStop != null) {
                    runCatching { nsd?.stopServiceDiscovery(oldToStop) }
                }
            }

            override fun onDiscoveryStopped(serviceType: String) {
                synchronized(this@LanDiscovery) {
                    if (activeDiscoveryListener === this) {
                        activeDiscoveryListener = null
                    }
                    if (pendingStopDiscoveryListener === this) {
                        pendingStopDiscoveryListener = null
                    }
                }
            }

            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {
                synchronized(this@LanDiscovery) {
                    if (activeDiscoveryListener === this) {
                        activeDiscoveryListener = pendingStopDiscoveryListener
                        pendingStopDiscoveryListener = null
                    }
                }
            }

            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {
                synchronized(this@LanDiscovery) {
                    if (activeDiscoveryListener === this) {
                        activeDiscoveryListener = null
                    }
                    if (pendingStopDiscoveryListener === this) {
                        pendingStopDiscoveryListener = null
                    }
                }
            }

            override fun onServiceFound(serviceInfo: NsdServiceInfo) {
                if (!active) return
                val name = serviceInfo.serviceName ?: return
                if (name == instanceName || name == registeredName) return
                cancelPendingRemoval(name)
                if (Build.VERSION.SDK_INT >= 34) {
                    registerServiceInfoCallbackApi34(name, serviceInfo)
                } else {
                    enqueueResolve(serviceInfo)
                }
            }

            override fun onServiceLost(serviceInfo: NsdServiceInfo) {
                val name = serviceInfo.serviceName ?: return
                if (name == instanceName) return
                schedulePendingRemoval(name)
                mainHandler.post { maybeRediscoverOnLoss() }
            }
        }

    private fun newRegistrationListener(): NsdManager.RegistrationListener =
        object : NsdManager.RegistrationListener {
            override fun onServiceRegistered(serviceInfo: NsdServiceInfo) {
                synchronized(this@LanDiscovery) {
                    if (activeRegListener === this) {
                        registeredName = serviceInfo.serviceName
                    }
                }
            }

            override fun onRegistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                synchronized(this@LanDiscovery) {
                    if (activeRegListener === this) {
                        if (pendingReg != null) {
                            finishUnregisterAndRegisterPendingLocked()
                        } else {
                            cancelPendingUnregFallbackLocked()
                            activeRegListener = null
                            unregisterInFlight = false
                            registeredName = null
                            lastAdSignature = ""
                            isReady = false
                        }
                    }
                }
            }

            override fun onServiceUnregistered(serviceInfo: NsdServiceInfo) {
                synchronized(this@LanDiscovery) {
                    if (activeRegListener === this) {
                        finishUnregisterAndRegisterPendingLocked()
                    }
                }
            }

            override fun onUnregistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                synchronized(this@LanDiscovery) {
                    if (activeRegListener === this) {
                        finishUnregisterAndRegisterPendingLocked()
                    }
                }
            }
        }

    @Synchronized
    fun startOrRefresh(forceRediscover: Boolean = false) {
        val manager = nsd ?: return
        val adRaw = runCatching { NativeBridge.pairingLanAdInfo() }.getOrNull().orEmpty()
        val ad = if (adRaw.isNotBlank() && adRaw != "null") runCatching { JSONObject(adRaw) }.getOrNull() else null
        if (ad == null) {
            stop()
            return
        }
        active = true
        acquireMulticastLock()
        val nowMs = SystemClock.elapsedRealtime()
        // Restart discovery periodically so Android 14+ MdnsDiscoveryManager does not back off
        // to 96s query intervals against a 120s mDNS TTL and flap LAN peers to Remote.
        val periodicDue = activeDiscoveryListener != null &&
            (nowMs - lastRediscoverAtMs >= PERIODIC_REDISCOVER_MS)
        if (forceRediscover || periodicDue || activeDiscoveryListener == null) {
            restartDiscoveryLocked(manager, nowMs)
        }
        val shouldAdvertise = ad.optBoolean("shouldAdvertise")
        val port = ad.optInt("port")
        val txt = ad.optJSONObject("txt") ?: JSONObject()
        if (!shouldAdvertise || port <= 0) {
            isReady = false
            stopUdpBeacon(removePeers = true)
            unregisterIfNeeded(manager)
            return
        }
        isReady = true
        val sortedKeys = buildList {
            val it = txt.keys()
            while (it.hasNext()) add(it.next())
            sort()
        }
        val sig = "$port|" + sortedKeys.joinToString("&") { "$it=${txt.optString(it)}" }
        val payloadBytes = JSONObject().apply {
            put("v", 1)
            put("id", instanceName)
            put("port", port)
            put("txt", txt)
        }.toString().toByteArray(StandardCharsets.UTF_8)
        updateUdpBeacon(payloadBytes, sigChanged = sig != lastAdSignature)
        if (sig == lastAdSignature && activeRegListener != null) return
        val info = NsdServiceInfo().apply {
            serviceName = instanceName
            serviceType = SERVICE_TYPE
            this.port = port
            for (k in sortedKeys) {
                setAttribute(k, txt.optString(k))
            }
        }
        val old = activeRegListener
        if (old != null) {
            // Queue the replacement until onServiceUnregistered (with a short fallback) so
            // older AOSP NsdService stacks do not race same-name unregister/register calls.
            pendingReg = info to sig
            lastAdSignature = sig
            if (!unregisterInFlight) {
                unregisterInFlight = true
                registeredName = null
                scheduleUnregFallbackLocked(old)
                runCatching { manager.unregisterService(old) }
                    .onFailure {
                        if (activeRegListener === old) {
                            finishUnregisterAndRegisterPendingLocked()
                        }
                    }
            }
            return
        }
        registerServiceLocked(manager, info, sig)
    }

    @Synchronized
    fun stop() {
        active = false
        isReady = false
        stopUdpBeacon(removePeers = false)
        nsd?.let { manager ->
            val oldDisc = activeDiscoveryListener
            val oldPending = pendingStopDiscoveryListener
            activeDiscoveryListener = null
            pendingStopDiscoveryListener = null
            if (oldDisc != null) {
                runCatching { manager.stopServiceDiscovery(oldDisc) }
            }
            if (oldPending != null && oldPending !== oldDisc) {
                runCatching { manager.stopServiceDiscovery(oldPending) }
            }
            unregisterIfNeeded(manager)
        }
        clearServiceInfoCallbacks()
        synchronized(resolveQueue) {
            resolveQueue.clear()
            resolving = false
        }
        clearPendingRemovals()
        clearResolveRetries()
        lastRediscoverAtMs = 0L
        releaseMulticastLock()
        synchronized(pendingRemovals) {
            runCatching { NativeBridge.pairingClearLanPeers() }
        }
    }

    fun close() {
        stop()
        udpSendExecutor.shutdownNow()
    }

    private fun restartDiscoveryLocked(manager: NsdManager, nowMs: Long) {
        // Start the replacement listener before stopping the old one so MdnsSocketProvider's
        // refcount stays >= 1 and Android does not destroy the socket and cache every cycle.
        val oldDisc = activeDiscoveryListener
        val stalePending = pendingStopDiscoveryListener
        val listener = newDiscoveryListener()
        pendingStopDiscoveryListener = oldDisc
        activeDiscoveryListener = listener
        lastRediscoverAtMs = nowMs
        val started = runCatching {
            manager.discoverServices(SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, listener)
        }.isSuccess
        if (!started) {
            activeDiscoveryListener = oldDisc
            pendingStopDiscoveryListener = stalePending
            return
        }
        if (stalePending != null && stalePending !== oldDisc) {
            runCatching { manager.stopServiceDiscovery(stalePending) }
        }
    }

    private fun updateUdpBeacon(payload: ByteArray, sigChanged: Boolean) {
        val nowMs = SystemClock.elapsedRealtime()
        val socketToUse: DatagramSocket?
        val shouldSendNow: Boolean
        synchronized(udpLock) {
            udpAdPayload = payload
            var sock = udpSocket
            if (sock == null || sock.isClosed) {
                sock = startUdpBeaconLocked()
            }
            socketToUse = sock
            shouldSendNow = sock != null && (sigChanged || nowMs - udpLastSentMs >= UDP_BEACON_INTERVAL_MS)
            if (shouldSendNow) udpLastSentMs = nowMs
        }
        if (shouldSendNow && socketToUse != null) {
            sendUdpBeaconAsync(socketToUse, payload)
        }
    }

    private fun startUdpBeaconLocked(): DatagramSocket? {
        val sock = runCatching {
            DatagramSocket(null).apply {
                reuseAddress = true
                broadcast = true
                soTimeout = 1_000
                bind(InetSocketAddress("0.0.0.0", UDP_BEACON_PORT))
            }
        }.getOrNull() ?: return null
        val gen = ++udpGen
        udpSocket = sock
        udpLastSentMs = 0L
        udpLastSeenMs.clear()
        Thread({ runUdpBeaconLoop(gen, sock) }, "databeam-lan-udp-rx").apply {
            isDaemon = true
            start()
        }
        return sock
    }

    private fun stopUdpBeacon(removePeers: Boolean) {
        val toClose: DatagramSocket?
        val staleKeys: List<String>
        synchronized(udpLock) {
            udpGen++
            udpAdPayload = null
            udpLastSentMs = 0L
            toClose = udpSocket
            udpSocket = null
            staleKeys = if (removePeers) udpLastSeenMs.keys.toList() else emptyList()
            udpLastSeenMs.clear()
        }
        if (toClose != null) runCatching { toClose.close() }
        if (staleKeys.isNotEmpty()) {
            synchronized(pendingRemovals) {
                for (k in staleKeys) {
                    runCatching { NativeBridge.pairingRemoveLanPeer(k) }
                }
            }
        }
    }

    private fun runUdpBeaconLoop(gen: Long, sock: DatagramSocket) {
        val buf = ByteArray(MAX_UDP_PACKET_BYTES)
        try {
            while (active && synchronized(udpLock) { udpGen == gen && !sock.isClosed }) {
                val nowMs = SystemClock.elapsedRealtime()
                val sendPayload = synchronized(udpLock) {
                    val p = udpAdPayload
                    if (p != null && udpGen == gen && nowMs - udpLastSentMs >= UDP_BEACON_INTERVAL_MS) {
                        udpLastSentMs = nowMs
                        p
                    } else {
                        null
                    }
                }
                if (sendPayload != null) {
                    sendUdpBeacon(sock, sendPayload)
                }
                try {
                    val packet = DatagramPacket(buf, buf.size)
                    sock.receive(packet)
                    handleUdpBeaconPacket(gen, packet, buf)
                } catch (_: SocketTimeoutException) {
                    // Normal periodic tick to drive beacon send and stale expiry.
                } catch (_: Exception) {
                    break
                }
                pruneStaleUdpPeers(gen, SystemClock.elapsedRealtime())
            }
        } finally {
            runCatching { sock.close() }
            synchronized(udpLock) {
                if (udpGen == gen && udpSocket === sock) {
                    udpSocket = null
                }
            }
        }
    }

    @Volatile private var cachedOwnIps: Set<String> = emptySet()
    @Volatile private var cachedOwnIpsAtMs = 0L
    private fun cachedOwnNonLoopbackIps(nowMs: Long): Set<String> {
        val age = nowMs - cachedOwnIpsAtMs
        if (cachedOwnIps.isNotEmpty() && age in 0..15_000L) return cachedOwnIps
        val fresh = ownNonLoopbackIps()
        cachedOwnIps = fresh
        cachedOwnIpsAtMs = nowMs
        return fresh
    }

    private fun parseIpv4Literal(ip: String): Inet4Address? {
        val parts = ip.split('.')
        if (parts.size != 4) return null
        val bytes = ByteArray(4)
        for (i in 0 until 4) {
            val v = parts[i].toIntOrNull() ?: return null
            if (v !in 0..255) return null
            bytes[i] = v.toByte()
        }
        return runCatching { InetAddress.getByAddress(bytes) as? Inet4Address }.getOrNull()
    }

    private fun handleUdpBeaconPacket(gen: Long, packet: DatagramPacket, buf: ByteArray) {
        if (!active || packet.length <= 0 || packet.length > MAX_UDP_PACKET_BYTES) return
        val addr = packet.address as? Inet4Address ?: return
        if (addr.isLoopbackAddress || addr.isAnyLocalAddress || addr.isMulticastAddress) return
        val senderIp = addr.hostAddress?.takeIf { it.isNotBlank() } ?: return
        val json = runCatching {
            JSONObject(String(buf, packet.offset, packet.length, StandardCharsets.UTF_8))
        }.getOrNull() ?: return
        if (json.optInt("v") != 1) return
        val id = json.optString("id")
        if (id == instanceName || !UDP_ID_REGEX.matches(id)) return
        val port = json.optInt("port")
        if (port !in 1..65535) return
        val txt = json.optJSONObject("txt") ?: return
        if (txt.optString("v") != "1" || txt.optString("e").length != 64) return
        val nowMs = SystemClock.elapsedRealtime()
        val ownIps = cachedOwnNonLoopbackIps(nowMs)
        if (ownIps.isNotEmpty() && senderIp.lowercase() in ownIps) return
        val key = "udp-$id"
        var replyPayload: ByteArray? = null
        var allowed = false
        val ipsJson = JSONArray().put(senderIp).toString()
        val txtJson = txt.toString()
        synchronized(pendingRemovals) {
            if (active) {
                synchronized(udpLock) {
                    if (udpGen == gen) {
                        val isNew = key !in udpLastSeenMs
                        if (isNew && udpLastSeenMs.size >= MAX_UDP_PEERS) {
                            val evictedKey = udpLastSeenMs.minByOrNull { it.value }?.key
                            if (evictedKey != null) {
                                udpLastSeenMs.remove(evictedKey)
                                runCatching { NativeBridge.pairingRemoveLanPeer(evictedKey) }
                            }
                        }
                        udpLastSeenMs[key] = nowMs
                        if (isNew && udpAdPayload != null && nowMs - udpLastSentMs >= 1_000L) {
                            udpLastSentMs = nowMs
                            replyPayload = udpAdPayload
                        }
                        runCatching { NativeBridge.pairingUpdateLanPeer(key, ipsJson, port, txtJson) }
                        allowed = true
                    }
                }
            }
        }
        if (allowed) {
            val reply = replyPayload
            val sock = synchronized(udpLock) { if (udpGen == gen) udpSocket else null }
            if (reply != null && sock != null) {
                sendUdpBeaconAsync(sock, reply, directReplyTo = addr)
            }
        }
    }

    private fun pruneStaleUdpPeers(gen: Long, nowMs: Long) {
        synchronized(pendingRemovals) {
            synchronized(udpLock) {
                if (udpGen != gen) return
                val expired = udpLastSeenMs.entries.filter { nowMs - it.value >= UDP_STALE_MS }.map { it.key }
                for (k in expired) {
                    udpLastSeenMs.remove(k)
                    runCatching { NativeBridge.pairingRemoveLanPeer(k) }
                }
            }
        }
    }

    private fun sendUdpBeaconAsync(sock: DatagramSocket, payload: ByteArray, directReplyTo: InetAddress? = null) {
        runCatching {
            udpSendExecutor.execute { sendUdpBeacon(sock, payload, directReplyTo) }
        }
    }

    private fun ipv4ToInt(addr: Inet4Address): Int {
        val b = addr.address
        return ((b[0].toInt() and 0xff) shl 24) or
            ((b[1].toInt() and 0xff) shl 16) or
            ((b[2].toInt() and 0xff) shl 8) or
            (b[3].toInt() and 0xff)
    }

    private fun sameIpv4Subnet(local: Inet4Address, prefixLen: Int, target: Inet4Address): Boolean {
        if (prefixLen !in 1..30) return false
        val mask = (-1) shl (32 - prefixLen)
        return (ipv4ToInt(local) and mask) == (ipv4ToInt(target) and mask)
    }

    private fun sendUdpBeacon(sock: DatagramSocket, payload: ByteArray, directReplyTo: InetAddress? = null) {
        if (sock.isClosed || payload.size > MAX_UDP_PACKET_BYTES) return
        val targets = mutableSetOf<InetAddress>()
        val localSubnets = mutableListOf<Pair<Inet4Address, Int>>()
        val ownIps = mutableSetOf<String>()
        runCatching { targets.add(InetAddress.getByName("255.255.255.255")) }
        runCatching {
            val interfaces = NetworkInterface.getNetworkInterfaces() ?: return@runCatching
            for (iface in interfaces) {
                if (!iface.isUp || iface.isLoopback) continue
                for (ia in iface.interfaceAddresses) {
                    val v4 = ia.address as? Inet4Address
                    if (v4 != null && !v4.isLoopbackAddress && !v4.isAnyLocalAddress) {
                        v4.hostAddress?.let(ownIps::add)
                        localSubnets.add(v4 to ia.networkPrefixLength.toInt())
                    }
                    val bcast = ia.broadcast as? Inet4Address ?: continue
                    if (!bcast.isLoopbackAddress && !bcast.isAnyLocalAddress) {
                        targets.add(bcast)
                    }
                }
            }
        }
        // Routers/Wi-Fi power-save often drop broadcasts to phones, so also send direct
        // unicast heartbeats to paired peers last seen on the same IPv4 subnet.
        val remembered = synchronized(pairedLanIpsLock) { pairedLanIps.values.toList() }
        for (ip in remembered) {
            if (ip in ownIps) continue
            val candidate = parseIpv4Literal(ip) ?: continue
            if (candidate.isLoopbackAddress || candidate.isAnyLocalAddress || candidate.isMulticastAddress) continue
            if (localSubnets.any { (local, prefix) -> sameIpv4Subnet(local, prefix, candidate) }) {
                targets.add(candidate)
            }
        }
        if (directReplyTo is Inet4Address &&
            !directReplyTo.isLoopbackAddress &&
            !directReplyTo.isAnyLocalAddress &&
            !directReplyTo.isMulticastAddress &&
            directReplyTo.hostAddress?.let { it !in ownIps } == true
        ) {
            targets.add(directReplyTo)
        }
        for (target in targets) {
            runCatching {
                sock.send(DatagramPacket(payload, payload.size, target, UDP_BEACON_PORT))
            }
        }
    }

    @Synchronized
    private fun maybeRediscoverOnLoss() {
        if (!active) return
        val manager = nsd ?: return
        val nowMs = SystemClock.elapsedRealtime()
        if (nowMs - lastRediscoverAtMs < LOSS_REDISCOVER_COOLDOWN_MS) return
        restartDiscoveryLocked(manager, nowMs)
    }

    private fun enqueueResolve(serviceInfo: NsdServiceInfo) {
        val name = serviceInfo.serviceName ?: return
        synchronized(resolveQueue) {
            if (resolveQueue.size < 32 && resolveQueue.none { it.serviceName == name }) {
                resolveQueue.addLast(serviceInfo)
            }
        }
        drainResolveQueue()
    }

    private fun registerServiceInfoCallbackApi34(name: String, serviceInfo: NsdServiceInfo) {
        if (Build.VERSION.SDK_INT < 34) return
        val manager = nsd ?: return
        val targetNetwork = serviceInfo.network
        var replaced: Any? = null
        var fallbackToResolve = false
        synchronized(this@LanDiscovery) {
            if (!active) return
            val cb = object : NsdManager.ServiceInfoCallback {
                override fun onServiceInfoCallbackRegistrationFailed(errorCode: Int) {
                    val owns = synchronized(serviceInfoCallbacks) {
                        if (serviceInfoCallbacks[name]?.callback === this) {
                            serviceInfoCallbacks.remove(name)
                            true
                        } else {
                            false
                        }
                    }
                    if (owns && active) enqueueResolve(serviceInfo)
                }

                override fun onServiceUpdated(updated: NsdServiceInfo) {
                    val owns = synchronized(serviceInfoCallbacks) {
                        active && serviceInfoCallbacks[name]?.callback === this
                    }
                    if (!owns) return
                    runCatching { handleResolved(updated) }
                }

                override fun onServiceLost() {
                    val owns = synchronized(serviceInfoCallbacks) {
                        active && serviceInfoCallbacks[name]?.callback === this
                    }
                    if (!owns) return
                    schedulePendingRemoval(name)
                    mainHandler.post { maybeRediscoverOnLoss() }
                }

                override fun onServiceInfoCallbackUnregistered() {
                    synchronized(serviceInfoCallbacks) {
                        if (serviceInfoCallbacks[name]?.callback === this) serviceInfoCallbacks.remove(name)
                    }
                }
            }
            var refreshCallback: Any? = null
            var refreshPayload: ResolvedLanPeer? = null
            val nowMs = SystemClock.elapsedRealtime()
            val shouldRegister = synchronized(serviceInfoCallbacks) {
                val existing = serviceInfoCallbacks[name]
                when {
                    existing != null && existing.network == targetNetwork -> {
                        val payload = existing.lastPayload
                        if (payload != null && nowMs - existing.lastUpdatedMs >= STATIC_PEER_REFRESH_MS) {
                            existing.lastUpdatedMs = nowMs
                            refreshCallback = existing.callback
                            refreshPayload = payload
                        }
                        false
                    }
                    existing != null -> {
                        replaced = existing.callback
                        serviceInfoCallbacks[name] = ServiceCallbackEntry(targetNetwork, cb)
                        true
                    }
                    serviceInfoCallbacks.size >= MAX_SERVICE_INFO_CALLBACKS -> {
                        fallbackToResolve = true
                        false
                    }
                    else -> {
                        serviceInfoCallbacks[name] = ServiceCallbackEntry(targetNetwork, cb)
                        true
                    }
                }
            }
            if (!shouldRegister) {
                val payload = refreshPayload
                val expectedCb = refreshCallback
                if (fallbackToResolve) {
                    enqueueResolve(serviceInfo)
                } else if (payload != null && expectedCb != null) {
                    synchronized(pendingRemovals) {
                        val stillOwned = active && synchronized(serviceInfoCallbacks) {
                            serviceInfoCallbacks[name]?.callback === expectedCb
                        }
                        if (stillOwned) {
                            pendingRemovals.remove(name)?.let(mainHandler::removeCallbacks)
                            NativeBridge.pairingUpdateLanPeer(name, payload.ipsJson, payload.port, payload.txtJson)
                        }
                    }
                }
                return
            }
            replaced?.let { old ->
                runCatching { manager.unregisterServiceInfoCallback(old as NsdManager.ServiceInfoCallback) }
            }
            // Register while holding the lifecycle lock so stop() cannot unregister before registration.
            runCatching {
                manager.registerServiceInfoCallback(serviceInfo, { r -> mainHandler.post(r) }, cb)
            }.onFailure {
                val owns = synchronized(serviceInfoCallbacks) {
                    if (serviceInfoCallbacks[name]?.callback === cb) {
                        serviceInfoCallbacks.remove(name)
                        true
                    } else {
                        false
                    }
                }
                if (owns && active) fallbackToResolve = true
            }
        }
        if (fallbackToResolve && active) enqueueResolve(serviceInfo)
    }

    private fun detachServiceInfoCallbackLocked(name: String): Any? {
        if (Build.VERSION.SDK_INT < 34) return null
        return synchronized(serviceInfoCallbacks) { serviceInfoCallbacks.remove(name)?.callback }
    }

    private fun clearServiceInfoCallbacks() {
        if (Build.VERSION.SDK_INT < 34) return
        val callbacks = synchronized(serviceInfoCallbacks) {
            val list = serviceInfoCallbacks.values.map { it.callback }
            serviceInfoCallbacks.clear()
            list
        }
        val manager = nsd ?: return
        for (cb in callbacks) {
            runCatching { manager.unregisterServiceInfoCallback(cb as NsdManager.ServiceInfoCallback) }
        }
    }

    private fun schedulePendingRemoval(name: String) {
        val task = object : Runnable {
            override fun run() {
                var detachedCb: Any? = null
                val removed = synchronized(pendingRemovals) {
                    if (pendingRemovals[name] !== this) {
                        false
                    } else {
                        pendingRemovals.remove(name)
                        val prevPayload = synchronized(serviceInfoCallbacks) {
                            serviceInfoCallbacks[name]?.lastPayload
                        }
                        val removedSig = prevPayload ?: lastPeerSig[name]
                        lastPeerSig.remove(name)
                        detachedCb = detachServiceInfoCallbackLocked(name)
                        if (active) {
                            if (removedSig != null) {
                                recordLostTombstoneLocked(name, removedSig, SystemClock.elapsedRealtime())
                            }
                            NativeBridge.pairingRemoveLanPeer(name)
                        }
                        true
                    }
                }
                if (removed) {
                    if (Build.VERSION.SDK_INT >= 34 && detachedCb != null) {
                        runCatching { nsd?.unregisterServiceInfoCallback(detachedCb as NsdManager.ServiceInfoCallback) }
                    }
                    cancelResolveRetry(name, resetCount = true)
                }
            }
        }
        synchronized(pendingRemovals) {
            pendingRemovals.remove(name)?.let(mainHandler::removeCallbacks)
            if (active) {
                pendingRemovals[name] = task
                mainHandler.postDelayed(task, LOST_DEBOUNCE_MS)
            }
        }
    }

    private fun cancelPendingRemoval(name: String) {
        synchronized(pendingRemovals) {
            pendingRemovals.remove(name)?.let(mainHandler::removeCallbacks)
        }
    }

    private fun clearPendingRemovals() {
        synchronized(pendingRemovals) {
            pendingRemovals.values.forEach(mainHandler::removeCallbacks)
            pendingRemovals.clear()
            lastPeerSig.clear()
            lostPeerTombstones.clear()
        }
    }

    private fun pruneLostTombstonesLocked(nowMs: Long) {
        val it = lostPeerTombstones.entries.iterator()
        while (it.hasNext()) {
            if (nowMs >= it.next().value.second) {
                it.remove()
            }
        }
    }

    private fun recordLostTombstoneLocked(name: String, payload: ResolvedLanPeer, nowMs: Long) {
        pruneLostTombstonesLocked(nowMs)
        lostPeerTombstones.remove(name)
        while (lostPeerTombstones.size >= MAX_LOST_TOMBSTONES) {
            val oldest = lostPeerTombstones.entries.iterator().next().key
            lostPeerTombstones.remove(oldest)
        }
        lostPeerTombstones[name] = payload to (nowMs + LOST_ECHO_GUARD_MS)
    }

    private fun recordLastPeerSigLocked(name: String, payload: ResolvedLanPeer) {
        lastPeerSig.remove(name)
        while (lastPeerSig.size >= MAX_LAST_PEER_SIGS) {
            val oldest = lastPeerSig.entries.iterator().next().key
            lastPeerSig.remove(oldest)
        }
        lastPeerSig[name] = payload
    }

    private fun scheduleResolveRetry(serviceInfo: NsdServiceInfo) {
        val name = serviceInfo.serviceName ?: return
        val delayMs: Long
        val task: Runnable
        synchronized(pendingRetries) {
            if (!active) return
            val attempt = resolveRetries[name] ?: 0
            if (attempt >= MAX_RESOLVE_RETRIES) return
            resolveRetries[name] = attempt + 1
            delayMs = RESOLVE_RETRY_DELAYS_MS[attempt.coerceAtMost(RESOLVE_RETRY_DELAYS_MS.lastIndex)]
            pendingRetries.remove(name)?.let(mainHandler::removeCallbacks)
            task = object : Runnable {
                override fun run() {
                    synchronized(pendingRetries) {
                        if (pendingRetries[name] !== this) return
                        pendingRetries.remove(name)
                    }
                    if (!active) return
                    synchronized(resolveQueue) {
                        if (resolveQueue.size < 32 && resolveQueue.none { it.serviceName == name }) {
                            resolveQueue.addLast(serviceInfo)
                        }
                    }
                    drainResolveQueue()
                }
            }
            pendingRetries[name] = task
        }
        mainHandler.postDelayed(task, delayMs)
    }

    private fun cancelResolveRetry(name: String, resetCount: Boolean) {
        synchronized(pendingRetries) {
            pendingRetries.remove(name)?.let(mainHandler::removeCallbacks)
            if (resetCount) resolveRetries.remove(name)
        }
    }

    private fun clearResolveRetries() {
        synchronized(pendingRetries) {
            pendingRetries.values.forEach(mainHandler::removeCallbacks)
            pendingRetries.clear()
            resolveRetries.clear()
        }
    }

    private fun ownNonLoopbackIps(): Set<String> = runCatching {
        val result = mutableSetOf<String>()
        val interfaces = NetworkInterface.getNetworkInterfaces() ?: return@runCatching emptySet()
        for (iface in interfaces) {
            if (!iface.isUp || iface.isLoopback) continue
            for (addr in iface.inetAddresses) {
                if (addr.isLoopbackAddress) continue
                addr.hostAddress
                    ?.substringBefore('%')
                    ?.trim()
                    ?.lowercase()
                    ?.takeIf { it.isNotEmpty() }
                    ?.let(result::add)
            }
        }
        result
    }.getOrDefault(emptySet())

    private fun unregisterIfNeeded(manager: NsdManager) {
        regGen++
        cancelPendingUnregFallbackLocked()
        val alreadyUnregistering = unregisterInFlight
        pendingReg = null
        unregisterInFlight = false
        val old = activeRegListener
        activeRegListener = null
        registeredName = null
        lastAdSignature = ""
        if (old != null && !alreadyUnregistering) {
            runCatching { manager.unregisterService(old) }
        }
    }

    private fun registerServiceLocked(manager: NsdManager, info: NsdServiceInfo, sig: String) {
        regGen++
        val listener = newRegistrationListener()
        activeRegListener = listener
        unregisterInFlight = false
        registeredName = null
        lastAdSignature = sig
        runCatching { manager.registerService(info, NsdManager.PROTOCOL_DNS_SD, listener) }
            .onFailure {
                if (activeRegListener === listener) {
                    activeRegListener = null
                    lastAdSignature = ""
                    isReady = false
                }
            }
    }

    private fun scheduleUnregFallbackLocked(expected: NsdManager.RegistrationListener) {
        cancelPendingUnregFallbackLocked()
        val task = object : Runnable {
            override fun run() {
                synchronized(this@LanDiscovery) {
                    if (pendingUnregFallback !== this) return
                    pendingUnregFallback = null
                    if (activeRegListener === expected && unregisterInFlight) {
                        finishUnregisterAndRegisterPendingLocked()
                    }
                }
            }
        }
        pendingUnregFallback = task
        mainHandler.postDelayed(task, UNREGISTER_FALLBACK_MS)
    }

    private fun cancelPendingUnregFallbackLocked() {
        pendingUnregFallback?.let(mainHandler::removeCallbacks)
        pendingUnregFallback = null
    }

    private fun finishUnregisterAndRegisterPendingLocked() {
        cancelPendingUnregFallbackLocked()
        val next = pendingReg
        pendingReg = null
        activeRegListener = null
        unregisterInFlight = false
        registeredName = null
        val manager = nsd
        if (active && next != null && manager != null) {
            val expectedGen = ++regGen
            mainHandler.post {
                synchronized(this@LanDiscovery) {
                    if (active && activeRegListener == null && regGen == expectedGen) {
                        registerServiceLocked(manager, next.first, next.second)
                    }
                }
            }
        } else if (next != null) {
            lastAdSignature = ""
        }
    }

    private fun finishResolve() {
        synchronized(resolveQueue) { resolving = false }
    }

    private fun drainResolveQueue() {
        val next = synchronized(resolveQueue) {
            if (!active || resolving || resolveQueue.isEmpty()) return
            resolving = true
            resolveQueue.removeFirst()
        }
        val manager = nsd ?: run {
            finishResolve()
            return
        }
        val listener = object : NsdManager.ResolveListener {
            override fun onResolveFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                finishResolve()
                if (!active) return
                scheduleResolveRetry(serviceInfo)
                drainResolveQueue()
            }

            override fun onServiceResolved(serviceInfo: NsdServiceInfo) {
                if (active) runCatching { handleResolved(serviceInfo) }
                finishResolve()
                if (active) drainResolveQueue()
            }
        }
        @Suppress("DEPRECATION")
        runCatching { manager.resolveService(next, listener) }.onFailure {
            finishResolve()
            if (!active) return
            scheduleResolveRetry(next)
            drainResolveQueue()
        }
    }

    private fun handleResolved(serviceInfo: NsdServiceInfo) {
        if (!active) return
        val name = serviceInfo.serviceName ?: return
        if (name == instanceName || name == registeredName) return
        cancelResolveRetry(name, resetCount = true)
        cancelPendingRemoval(name)
        val port = serviceInfo.port
        if (port <= 0) return
        val ips = JSONArray()
        val normalizedIps = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= 34) {
            for (addr in serviceInfo.hostAddresses) {
                val raw = addr.hostAddress?.takeIf { it.isNotBlank() } ?: continue
                ips.put(raw)
                normalizedIps.add(raw.substringBefore('%').trim().lowercase())
            }
        } else {
            @Suppress("DEPRECATION")
            serviceInfo.host?.hostAddress?.takeIf { it.isNotBlank() }?.let { raw ->
                ips.put(raw)
                normalizedIps.add(raw.substringBefore('%').trim().lowercase())
            }
        }
        if (ips.length() == 0) return
        // Ignore stale cached advertisements from prior process restarts on this same device.
        val ownIps = ownNonLoopbackIps()
        if (ownIps.isNotEmpty() && normalizedIps.all { it in ownIps }) return
        val txt = JSONObject()
        for ((k, v) in serviceInfo.attributes) {
            if (v != null) txt.put(k, String(v, StandardCharsets.UTF_8))
        }
        val ipsJson = ips.toString()
        val txtJson = txt.toString()
        val payload = ResolvedLanPeer(ipsJson, port, txtJson)
        val nowMs = SystemClock.elapsedRealtime()
        var staleCbToUnregister: Any? = null
        val dropped = synchronized(pendingRemovals) {
            if (!active) return
            pruneLostTombstonesLocked(nowMs)
            val tombstone = lostPeerTombstones[name]
            if (tombstone != null) {
                if (tombstone.first == payload) {
                    staleCbToUnregister = detachServiceInfoCallbackLocked(name)
                    true
                } else {
                    lostPeerTombstones.remove(name)
                    false
                }
            } else {
                false
            }.also { isStale ->
                if (!isStale) {
                    pendingRemovals.remove(name)?.let(mainHandler::removeCallbacks)
                    recordLastPeerSigLocked(name, payload)
                    synchronized(serviceInfoCallbacks) {
                        serviceInfoCallbacks[name]?.let { entry ->
                            entry.lastPayload = payload
                            entry.lastUpdatedMs = nowMs
                        }
                    }
                    NativeBridge.pairingUpdateLanPeer(name, ipsJson, port, txtJson)
                }
            }
        }
        if (dropped && Build.VERSION.SDK_INT >= 34 && staleCbToUnregister != null) {
            runCatching { nsd?.unregisterServiceInfoCallback(staleCbToUnregister as NsdManager.ServiceInfoCallback) }
        }
    }

    private fun acquireMulticastLock() {
        if (multicastLock?.isHeld == true) return
        runCatching {
            val lock = multicastLock ?: wifi?.createMulticastLock("databeam-lan-pairing")?.apply {
                setReferenceCounted(false)
            }.also { multicastLock = it }
            lock?.acquire()
        }
    }

    private fun releaseMulticastLock() {
        runCatching {
            if (multicastLock?.isHeld == true) multicastLock?.release()
        }
    }

    private fun buildInstanceName(): String {
        val bytes = ByteArray(4)
        SecureRandom().nextBytes(bytes)
        return "db-" + bytes.joinToString("") { "%02x".format(it) }
    }
}
