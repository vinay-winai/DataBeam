package com.vinaywinai.databeam

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import org.json.JSONArray
import org.json.JSONObject
import java.nio.charset.StandardCharsets
import java.security.SecureRandom
import java.util.ArrayDeque

/**
 * Android LAN discovery and advertisement using [NsdManager] (zero Location permissions).
 *
 * Only runs while the app is in the foreground and discovery mode is not `Off`.
 * Broadcasts a fresh random instance ID, ephemeral session `EndpointId`, and 5-minute
 * rotating HMAC tags — never a persistent device ID or display name in `Paired only` mode.
 */
class LanDiscovery(private val context: Context) {
    companion object {
        private const val SERVICE_TYPE = "_databeam._udp."
    }

    private val nsd = context.getSystemService(Context.NSD_SERVICE) as? NsdManager
    private val wifi = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
    private var multicastLock: WifiManager.MulticastLock? = null
    private val instanceName = buildInstanceName()

    private var active = false
    private var discovering = false
    private var registeredName: String? = null
    private var lastAdSignature = ""
    private var resolving = false
    private val resolveQueue = ArrayDeque<NsdServiceInfo>()

    private val registrationListener = object : NsdManager.RegistrationListener {
        override fun onServiceRegistered(serviceInfo: NsdServiceInfo) {
            registeredName = serviceInfo.serviceName
        }

        override fun onRegistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
            registeredName = null
            lastAdSignature = ""
        }

        override fun onServiceUnregistered(serviceInfo: NsdServiceInfo) {
            registeredName = null
        }

        override fun onUnregistrationFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {}
    }

    private val discoveryListener = object : NsdManager.DiscoveryListener {
        override fun onDiscoveryStarted(regType: String) {
            discovering = true
        }

        override fun onDiscoveryStopped(serviceType: String) {
            discovering = false
        }

        override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {
            discovering = false
        }

        override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {
            discovering = false
        }

        override fun onServiceFound(serviceInfo: NsdServiceInfo) {
            if (!active) return
            if (serviceInfo.serviceName == instanceName || serviceInfo.serviceName == registeredName) return
            synchronized(resolveQueue) {
                if (resolveQueue.size < 32 && resolveQueue.none { it.serviceName == serviceInfo.serviceName }) {
                    resolveQueue.addLast(serviceInfo)
                }
            }
            drainResolveQueue()
        }

        override fun onServiceLost(serviceInfo: NsdServiceInfo) {
            if (serviceInfo.serviceName == instanceName) return
            NativeBridge.pairingRemoveLanPeer(serviceInfo.serviceName)
        }
    }

    @Synchronized
    fun startOrRefresh() {
        val manager = nsd ?: return
        val adRaw = runCatching { NativeBridge.pairingLanAdInfo() }.getOrNull().orEmpty()
        val ad = if (adRaw.isNotBlank() && adRaw != "null") runCatching { JSONObject(adRaw) }.getOrNull() else null
        if (ad == null) {
            stop()
            return
        }
        active = true
        acquireMulticastLock()
        if (!discovering) {
            runCatching { manager.discoverServices(SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, discoveryListener) }
        }
        val shouldAdvertise = ad.optBoolean("shouldAdvertise")
        val port = ad.optInt("port")
        val txt = ad.optJSONObject("txt") ?: JSONObject()
        if (!shouldAdvertise || port <= 0) {
            unregisterIfNeeded(manager)
            return
        }
        val sig = "$port|${txt}"
        if (sig == lastAdSignature && registeredName != null) return
        unregisterIfNeeded(manager)
        val info = NsdServiceInfo().apply {
            serviceName = instanceName
            serviceType = SERVICE_TYPE
            this.port = port
            val keys = txt.keys()
            while (keys.hasNext()) {
                val k = keys.next()
                setAttribute(k, txt.optString(k))
            }
        }
        lastAdSignature = sig
        runCatching { manager.registerService(info, NsdManager.PROTOCOL_DNS_SD, registrationListener) }
            .onFailure { lastAdSignature = "" }
    }

    @Synchronized
    fun stop() {
        active = false
        val manager = nsd
        if (manager != null) {
            if (discovering) {
                runCatching { manager.stopServiceDiscovery(discoveryListener) }
                discovering = false
            }
            unregisterIfNeeded(manager)
        }
        synchronized(resolveQueue) { resolveQueue.clear() }
        resolving = false
        releaseMulticastLock()
        runCatching { NativeBridge.pairingClearLanPeers() }
    }

    private fun unregisterIfNeeded(manager: NsdManager) {
        if (registeredName != null || lastAdSignature.isNotEmpty()) {
            runCatching { manager.unregisterService(registrationListener) }
            registeredName = null
            lastAdSignature = ""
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
        }
    }

    private fun handleResolved(serviceInfo: NsdServiceInfo) {
        if (!active) return
        val name = serviceInfo.serviceName ?: return
        if (name == instanceName || name == registeredName) return
        val port = serviceInfo.port
        if (port <= 0) return
        val ips = JSONArray()
        if (Build.VERSION.SDK_INT >= 34) {
            for (addr in serviceInfo.hostAddresses) {
                addr.hostAddress?.takeIf { it.isNotBlank() }?.let(ips::put)
            }
        } else {
            @Suppress("DEPRECATION")
            serviceInfo.host?.hostAddress?.takeIf { it.isNotBlank() }?.let(ips::put)
        }
        if (ips.length() == 0) return
        val txt = JSONObject()
        for ((k, v) in serviceInfo.attributes) {
            if (v != null) {
                txt.put(k, String(v, StandardCharsets.UTF_8))
            }
        }
        NativeBridge.pairingUpdateLanPeer(name, ips.toString(), port, txt.toString())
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
