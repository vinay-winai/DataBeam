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
import java.net.NetworkInterface
import java.nio.charset.StandardCharsets
import java.security.SecureRandom
import java.util.ArrayDeque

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
        private const val PERIODIC_REDISCOVER_MS = 45_000L
        private const val LOSS_REDISCOVER_COOLDOWN_MS = 25_000L
        private const val STATIC_PEER_REFRESH_MS = 300_000L
        private const val MAX_SERVICE_INFO_CALLBACKS = 32
        private const val MAX_RESOLVE_RETRIES = 3
        private val RESOLVE_RETRY_DELAYS_MS = longArrayOf(500L, 1_500L, 3_000L)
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
    private val pendingRetries = mutableMapOf<String, Runnable>()
    private val resolveRetries = mutableMapOf<String, Int>()
    private val serviceInfoCallbacks = mutableMapOf<String, ServiceCallbackEntry>()
    private var multicastLock: WifiManager.MulticastLock? = null
    private val instanceName = buildInstanceName()

    @Volatile private var active = false
    private var activeDiscoveryListener: NsdManager.DiscoveryListener? = null
    private var activeRegListener: NsdManager.RegistrationListener? = null
    private var registeredName: String? = null
    private var lastAdSignature = ""
    private var lastRediscoverAtMs = 0L
    private var resolving = false
    private val resolveQueue = ArrayDeque<NsdServiceInfo>()

    private fun newDiscoveryListener(): NsdManager.DiscoveryListener =
        object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(regType: String) {}

            override fun onDiscoveryStopped(serviceType: String) {
                synchronized(this@LanDiscovery) {
                    if (activeDiscoveryListener === this) {
                        activeDiscoveryListener = null
                    }
                }
            }

            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {
                synchronized(this@LanDiscovery) {
                    if (activeDiscoveryListener === this) {
                        activeDiscoveryListener = null
                    }
                }
            }

            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {
                synchronized(this@LanDiscovery) {
                    if (activeDiscoveryListener === this) {
                        activeDiscoveryListener = null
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
                        activeRegListener = null
                        registeredName = null
                        lastAdSignature = ""
                    }
                }
            }

            override fun onServiceUnregistered(serviceInfo: NsdServiceInfo) {
                synchronized(this@LanDiscovery) {
                    if (activeRegListener === this) {
                        activeRegListener = null
                        registeredName = null
                    }
                }
            }

            override fun onUnregistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                synchronized(this@LanDiscovery) {
                    if (activeRegListener === this) {
                        activeRegListener = null
                        registeredName = null
                        lastAdSignature = ""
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
            unregisterIfNeeded(manager)
            return
        }
        val sortedKeys = buildList {
            val it = txt.keys()
            while (it.hasNext()) add(it.next())
            sort()
        }
        val sig = "$port|" + sortedKeys.joinToString("&") { "$it=${txt.optString(it)}" }
        if (sig == lastAdSignature && activeRegListener != null) return
        unregisterIfNeeded(manager)
        val info = NsdServiceInfo().apply {
            serviceName = instanceName
            serviceType = SERVICE_TYPE
            this.port = port
            for (k in sortedKeys) {
                setAttribute(k, txt.optString(k))
            }
        }
        val listener = newRegistrationListener()
        activeRegListener = listener
        lastAdSignature = sig
        runCatching { manager.registerService(info, NsdManager.PROTOCOL_DNS_SD, listener) }
            .onFailure {
                if (activeRegListener === listener) {
                    activeRegListener = null
                    lastAdSignature = ""
                }
            }
    }

    @Synchronized
    fun stop() {
        active = false
        nsd?.let { manager ->
            val oldDisc = activeDiscoveryListener
            activeDiscoveryListener = null
            if (oldDisc != null) {
                runCatching { manager.stopServiceDiscovery(oldDisc) }
            }
            unregisterIfNeeded(manager)
        }
        clearServiceInfoCallbacks()
        synchronized(resolveQueue) { resolveQueue.clear() }
        clearPendingRemovals()
        clearResolveRetries()
        lastRediscoverAtMs = 0L
        resolving = false
        releaseMulticastLock()
        runCatching { NativeBridge.pairingClearLanPeers() }
    }

    private fun restartDiscoveryLocked(manager: NsdManager, nowMs: Long) {
        val oldDisc = activeDiscoveryListener
        activeDiscoveryListener = null
        if (oldDisc != null) {
            runCatching { manager.stopServiceDiscovery(oldDisc) }
        }
        lastRediscoverAtMs = nowMs
        val listener = newDiscoveryListener()
        activeDiscoveryListener = listener
        runCatching { manager.discoverServices(SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, listener) }
            .onFailure {
                if (activeDiscoveryListener === listener) activeDiscoveryListener = null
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
                        detachedCb = detachServiceInfoCallbackLocked(name)
                        if (active) {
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
        }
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
        val old = activeRegListener
        activeRegListener = null
        registeredName = null
        lastAdSignature = ""
        if (old != null) {
            runCatching { manager.unregisterService(old) }
        }
    }

    private fun drainResolveQueue() {
        val next = synchronized(resolveQueue) {
            if (!active || resolving || resolveQueue.isEmpty()) return
            resolving = true
            resolveQueue.removeFirst()
        }
        val manager = nsd ?: run {
            resolving = false
            return
        }
        val listener = object : NsdManager.ResolveListener {
            override fun onResolveFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                resolving = false
                scheduleResolveRetry(serviceInfo)
                drainResolveQueue()
            }

            override fun onServiceResolved(serviceInfo: NsdServiceInfo) {
                runCatching { handleResolved(serviceInfo) }
                resolving = false
                drainResolveQueue()
            }
        }
        @Suppress("DEPRECATION")
        runCatching { manager.resolveService(next, listener) }.onFailure {
            resolving = false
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
        val nowMs = SystemClock.elapsedRealtime()
        synchronized(pendingRemovals) {
            if (!active) return
            pendingRemovals.remove(name)?.let(mainHandler::removeCallbacks)
            synchronized(serviceInfoCallbacks) {
                serviceInfoCallbacks[name]?.let { entry ->
                    entry.lastPayload = ResolvedLanPeer(ipsJson, port, txtJson)
                    entry.lastUpdatedMs = nowMs
                }
            }
            NativeBridge.pairingUpdateLanPeer(name, ipsJson, port, txtJson)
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
