package com.vinaywinai.databeam

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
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
        private const val MAX_RESOLVE_RETRIES = 3
        private val RESOLVE_RETRY_DELAYS_MS = longArrayOf(500L, 1_500L, 3_000L)
    }

    private val nsd = context.getSystemService(Context.NSD_SERVICE) as? NsdManager
    private val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
    private val mainHandler = Handler(Looper.getMainLooper())
    private val pendingRemovals = mutableMapOf<String, Runnable>()
    private val pendingRetries = mutableMapOf<String, Runnable>()
    private val resolveRetries = mutableMapOf<String, Int>()
    private var multicastLock: WifiManager.MulticastLock? = null
    private val instanceName = buildInstanceName()

    @Volatile private var active = false
    private var activeDiscoveryListener: NsdManager.DiscoveryListener? = null
    private var activeRegListener: NsdManager.RegistrationListener? = null
    private var registeredName: String? = null
    private var lastAdSignature = ""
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
                synchronized(resolveQueue) {
                    if (resolveQueue.size < 32 && resolveQueue.none { it.serviceName == name }) {
                        resolveQueue.addLast(serviceInfo)
                    }
                }
                drainResolveQueue()
            }

            override fun onServiceLost(serviceInfo: NsdServiceInfo) {
                val name = serviceInfo.serviceName ?: return
                if (name == instanceName) return
                schedulePendingRemoval(name)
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
        if (forceRediscover) {
            val oldDisc = activeDiscoveryListener
            activeDiscoveryListener = null
            if (oldDisc != null) {
                runCatching { manager.stopServiceDiscovery(oldDisc) }
            }
        }
        if (activeDiscoveryListener == null) {
            val listener = newDiscoveryListener()
            activeDiscoveryListener = listener
            runCatching { manager.discoverServices(SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, listener) }
                .onFailure {
                    if (activeDiscoveryListener === listener) activeDiscoveryListener = null
                }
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
        synchronized(resolveQueue) { resolveQueue.clear() }
        clearPendingRemovals()
        clearResolveRetries()
        resolving = false
        releaseMulticastLock()
        runCatching { NativeBridge.pairingClearLanPeers() }
    }

    private fun schedulePendingRemoval(name: String) {
        val task = object : Runnable {
            override fun run() {
                synchronized(pendingRemovals) {
                    if (pendingRemovals[name] !== this) return
                    pendingRemovals.remove(name)
                    if (active) {
                        NativeBridge.pairingRemoveLanPeer(name)
                    }
                }
                cancelResolveRetry(name, resetCount = true)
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
        synchronized(pendingRemovals) {
            if (!active) return
            pendingRemovals.remove(name)?.let(mainHandler::removeCallbacks)
            NativeBridge.pairingUpdateLanPeer(name, ips.toString(), port, txt.toString())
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
