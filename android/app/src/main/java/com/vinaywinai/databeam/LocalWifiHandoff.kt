package com.vinaywinai.databeam

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiManager
import android.net.wifi.WifiNetworkSpecifier
import android.os.Build
import android.os.Handler
import android.os.Looper
import org.json.JSONObject
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetAddress
import java.net.NetworkInterface

/**
 * Optional cross-platform direct Wi-Fi handoff helper using Android's `LocalOnlyHotspot`
 * (host) and `WifiNetworkSpecifier` (Android 10+ client).
 *
 * Passphrases are never logged or persisted to disk.
 */
object LocalWifiHandoff {
    data class Info(val ssid: String, val password: String, val hostIp: String) {
        override fun toString(): String = "Info(ssid=$ssid, password=<redacted>, hostIp=$hostIp)"
    }

    private val lock = Any()
    private val mainHandler by lazy { Handler(Looper.getMainLooper()) }
    private var reservation: WifiManager.LocalOnlyHotspotReservation? = null
    private var activeHostInfo: Info? = null
    private var clientCallback: ConnectivityManager.NetworkCallback? = null
    private var clientConnectivityManager: ConnectivityManager? = null

    fun requiredHostPermissions(): Array<String> =
        if (Build.VERSION.SDK_INT >= 33) {
            arrayOf(Manifest.permission.NEARBY_WIFI_DEVICES)
        } else {
            arrayOf(Manifest.permission.ACCESS_FINE_LOCATION)
        }

    fun hasHostPermission(ctx: Context): Boolean =
        requiredHostPermissions().all {
            ctx.checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED
        }

    fun isPrivateLocalIp(raw: String): Boolean {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return false
        // Reject hostnames without numeric IP syntax so no DNS lookup occurs.
        if (!trimmed.all { it.isDigit() || it == '.' || it == ':' || it in 'a'..'f' || it in 'A'..'F' }) {
            return false
        }
        val addr = runCatching { InetAddress.getByName(trimmed) }.getOrNull() ?: return false
        if (addr.isAnyLocalAddress || addr.isLoopbackAddress || addr.isMulticastAddress) return false
        return when (addr) {
            is Inet4Address -> addr.isSiteLocalAddress || addr.isLinkLocalAddress
            is Inet6Address -> {
                val b0 = addr.address[0].toInt() and 0xFF
                addr.isLinkLocalAddress || (b0 and 0xFE) == 0xFC
            }
            else -> false
        }
    }

    fun isValidOfferInfo(ssid: String, password: String, hostIp: String): Boolean {
        val ssidBytes = ssid.toByteArray(Charsets.UTF_8)
        val passBytes = password.toByteArray(Charsets.UTF_8)
        if (ssidBytes.isEmpty() || ssidBytes.size > 32 || ssid.any { it.isISOControl() }) return false
        if (passBytes.size < 8 || passBytes.size > 63 || password.any { it.isISOControl() }) return false
        return isPrivateLocalIp(hostIp)
    }

    fun toOfferJson(info: Info): JSONObject =
        JSONObject()
            .put("ssid", info.ssid)
            .put("password", info.password)
            .put("host_ip", info.hostIp.trim())

    fun fromOfferJson(obj: JSONObject?): Info? {
        if (obj == null) return null
        val ssid = obj.optString("ssid")
        val password = obj.optString("password")
        val hostIp = obj.optString("host_ip").trim()
        return if (isValidOfferInfo(ssid, password, hostIp)) Info(ssid, password, hostIp) else null
    }

    fun isHosting(): Boolean = synchronized(lock) { activeHostInfo != null }

    fun currentInfoJson(): JSONObject? = synchronized(lock) { activeHostInfo?.let(::toOfferJson) }

    @Suppress("DEPRECATION")
    private fun extractCredentials(res: WifiManager.LocalOnlyHotspotReservation): Pair<String, String>? {
        return if (Build.VERSION.SDK_INT >= 30) {
            val cfg = res.softApConfiguration
            val ssid = cfg.ssid?.takeIf { it.isNotEmpty() } ?: return null
            val pass = cfg.passphrase?.takeIf { it.length >= 8 } ?: return null
            ssid to pass
        } else {
            val cfg = res.wifiConfiguration ?: return null
            val ssid = cfg.SSID?.takeIf { it.isNotEmpty() } ?: return null
            val pass = cfg.preSharedKey?.takeIf { it.length >= 8 } ?: return null
            ssid to pass
        }
    }

    private fun findHotspotIpv4(): String? {
        val preferred = mutableListOf<String>()
        val fallback = mutableListOf<String>()
        val ifaces = runCatching { NetworkInterface.getNetworkInterfaces() }.getOrNull() ?: return null
        while (ifaces.hasMoreElements()) {
            val nif = ifaces.nextElement()
            if (!nif.isUp || nif.isLoopback) continue
            val name = nif.name.lowercase()
            val addrs = nif.inetAddresses
            while (addrs.hasMoreElements()) {
                val addr = addrs.nextElement()
                if (addr !is Inet4Address || addr.isLoopbackAddress) continue
                val ip = addr.hostAddress ?: continue
                if (!addr.isSiteLocalAddress) continue
                if (ip.startsWith("192.168.49.") || name.startsWith("ap") || name.startsWith("swlan") || name.startsWith("p2p")) {
                    preferred.add(ip)
                } else {
                    fallback.add(ip)
                }
            }
        }
        return preferred.firstOrNull() ?: fallback.firstOrNull()
    }

    fun startHost(
        ctx: Context,
        onReady: (Info) -> Unit,
        onError: (String) -> Unit,
    ) {
        if (!hasHostPermission(ctx)) {
            onError("Nearby Wi-Fi permission is required to start a direct hotspot.")
            return
        }
        synchronized(lock) {
            activeHostInfo?.let { existing ->
                mainHandler.post { onReady(existing) }
                return
            }
        }
        val wifi = ctx.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
        if (wifi == null) {
            onError("Wi-Fi is unavailable on this device.")
            return
        }
        try {
            wifi.startLocalOnlyHotspot(object : WifiManager.LocalOnlyHotspotCallback() {
                override fun onStarted(res: WifiManager.LocalOnlyHotspotReservation) {
                    val creds = extractCredentials(res)
                    if (creds == null) {
                        runCatching { res.close() }
                        mainHandler.post { onError("Could not read temporary hotspot credentials.") }
                        return
                    }
                    // Give the SoftAP interface a moment to acquire its local IPv4 address.
                    resolveIpAndCommit(res, creds.first, creds.second, attemptsLeft = 10, onReady, onError)
                }

                override fun onStopped() {
                    synchronized(lock) {
                        reservation = null
                        activeHostInfo = null
                    }
                }

                override fun onFailed(reason: Int) {
                    val msg = when (reason) {
                        ERROR_TETHERING_DISALLOWED -> "Direct hotspot is disallowed by device policy."
                        ERROR_INCOMPATIBLE_MODE -> "Turn off mobile hotspot / Wi-Fi Direct and try again."
                        else -> "Could not start direct Wi-Fi hotspot (error $reason)."
                    }
                    mainHandler.post { onError(msg) }
                }
            }, mainHandler)
        } catch (_: SecurityException) {
            onError("Nearby Wi-Fi permission was denied.")
        } catch (e: Exception) {
            onError("Could not start direct Wi-Fi hotspot (${e.javaClass.simpleName}).")
        }
    }

    private fun resolveIpAndCommit(
        res: WifiManager.LocalOnlyHotspotReservation,
        ssid: String,
        password: String,
        attemptsLeft: Int,
        onReady: (Info) -> Unit,
        onError: (String) -> Unit,
    ) {
        val ip = findHotspotIpv4()
        if (ip != null && isValidOfferInfo(ssid, password, ip)) {
            val info = Info(ssid, password, ip)
            synchronized(lock) {
                reservation?.let { runCatching { it.close() } }
                reservation = res
                activeHostInfo = info
            }
            onReady(info)
            return
        }
        if (attemptsLeft <= 0) {
            runCatching { res.close() }
            onError("Direct Wi-Fi started, but no local hotspot IP was assigned.")
            return
        }
        mainHandler.postDelayed({
            resolveIpAndCommit(res, ssid, password, attemptsLeft - 1, onReady, onError)
        }, 250L)
    }

    fun stopHost() {
        val old = synchronized(lock) {
            activeHostInfo = null
            reservation.also { reservation = null }
        }
        if (old != null) runCatching { old.close() }
    }

    fun joinHotspot(
        ctx: Context,
        info: Info,
        onConnected: () -> Unit,
        onError: (String) -> Unit,
    ) {
        if (Build.VERSION.SDK_INT < 29) {
            onError("Direct Wi-Fi auto-join requires Android 10 or newer. Connect to ${info.ssid} manually.")
            return
        }
        if (!isValidOfferInfo(info.ssid, info.password, info.hostIp)) {
            onError("Direct Wi-Fi offer contains invalid settings.")
            return
        }
        leaveHotspot()
        val cm = ctx.applicationContext.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
        if (cm == null) {
            onError("Network service unavailable.")
            return
        }
        val spec = WifiNetworkSpecifier.Builder()
            .setSsid(info.ssid)
            .setWpa2Passphrase(info.password)
            .build()
        val request = NetworkRequest.Builder()
            .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
            .removeCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .setNetworkSpecifier(spec)
            .build()
        val settled = java.util.concurrent.atomic.AtomicBoolean(false)
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                if (settled.compareAndSet(false, true)) {
                    mainHandler.post(onConnected)
                }
            }

            override fun onUnavailable() {
                if (settled.compareAndSet(false, true)) {
                    leaveHotspot()
                    mainHandler.post { onError("Direct Wi-Fi connection declined or timed out.") }
                }
            }
        }
        synchronized(lock) {
            clientConnectivityManager = cm
            clientCallback = callback
        }
        try {
            cm.requestNetwork(request, callback, 20_000)
        } catch (e: Exception) {
            leaveHotspot()
            onError("Could not request direct Wi-Fi (${e.javaClass.simpleName}).")
        }
    }

    fun leaveHotspot() {
        val (cm, cb) = synchronized(lock) {
            val pair = clientConnectivityManager to clientCallback
            clientConnectivityManager = null
            clientCallback = null
            pair
        }
        if (cm != null && cb != null) {
            runCatching { cm.unregisterNetworkCallback(cb) }
        }
    }

    fun stopAll() {
        leaveHotspot()
        stopHost()
    }
}
