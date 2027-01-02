package com.vinaywinai.databeam

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiManager
import android.net.wifi.WifiNetworkSpecifier
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import org.json.JSONObject
import java.net.Inet4Address
import java.net.Inet6Address
import java.net.InetAddress
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.Executors

/**
 * Optional cross-platform direct Wi-Fi handoff helper using Android's `LocalOnlyHotspot`
 * (host) and `WifiNetworkSpecifier` (Android 13+ required for both host and client).
 *
 * Passphrases are never logged or persisted to disk.
 */
object LocalWifiHandoff {
    data class Info(
        val ssid: String,
        val password: String,
        val hostIp: String,
        val relayPass: String? = null,
    ) {
        override fun toString(): String =
            "Info(ssid=$ssid, password=<redacted>, hostIp=$hostIp, relayPass=${if (relayPass != null) "<redacted>" else "null"})"
    }

    private val lock = Any()
    private val mainHandler by lazy { Handler(Looper.getMainLooper()) }
    private var reservation: WifiManager.LocalOnlyHotspotReservation? = null
    private var activeHostInfo: Info? = null
    private var hostGeneration = 0L
    private var hostStartupSettled = false
    private var sendLocalRelaySessionId: String? = null
    private var sendLocalRelayPass: String? = null
    private var clientCallback: ConnectivityManager.NetworkCallback? = null
    private var clientConnectivityManager: ConnectivityManager? = null
    private var joined = false
    private var joinedInfo: Info? = null
    private var joinedUsesCustomRelay = false
    private var joinedRelayPass: String? = null
    private var joinGeneration = 0L
    private var lastProxyError: String? = null
    private var proxyServers: List<ServerSocket> = emptyList()
    private val activeBridgeSockets = mutableSetOf<Socket>()
    private var pendingFallbackRunnable: Runnable? = null
    private val proxyExecutor = Executors.newCachedThreadPool { r ->
        Thread(r, "databeam-wifi-proxy").apply { isDaemon = true }
    }

    private enum class ProxyStartResult { READY, STALE, FAILED }

    fun isHotspotSupported(): Boolean = Build.VERSION.SDK_INT >= 33

    fun requiredHostPermissions(): Array<String> =
        if (isHotspotSupported()) arrayOf(Manifest.permission.NEARBY_WIFI_DEVICES) else emptyArray()

    fun hasHostPermission(ctx: Context): Boolean =
        isHotspotSupported() && requiredHostPermissions().all {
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

    fun isValidOfferInfo(ssid: String, password: String, hostIp: String, relayPass: String? = null): Boolean {
        val ssidBytes = ssid.toByteArray(Charsets.UTF_8)
        val passBytes = password.toByteArray(Charsets.UTF_8)
        if (ssidBytes.isEmpty() || ssidBytes.size > 32 || ssid.any { it.isISOControl() }) return false
        if (passBytes.size < 8 || passBytes.size > 63 || password.any { it.isISOControl() }) return false
        if (relayPass != null && (relayPass.length !in 8..128 || relayPass.any { it.isISOControl() || it.isWhitespace() })) return false
        return isPrivateLocalIp(hostIp)
    }

    fun toOfferJson(info: Info): JSONObject =
        JSONObject()
            .put("ssid", info.ssid)
            .put("password", info.password)
            .put("host_ip", info.hostIp.trim())
            .apply {
                if (!info.relayPass.isNullOrEmpty()) put("relay_pass", info.relayPass)
            }

    fun fromOfferJson(obj: JSONObject?): Info? {
        if (obj == null) return null
        val ssid = obj.optString("ssid")
        val password = obj.optString("password")
        val hostIp = obj.optString("host_ip").trim()
        val relayPass = if (obj.has("relay_pass") && !obj.isNull("relay_pass")) {
            obj.optString("relay_pass").takeIf { it.isNotEmpty() }
        } else null
        return if (isValidOfferInfo(ssid, password, hostIp, relayPass)) Info(ssid, password, hostIp, relayPass) else null
    }

    fun isHosting(): Boolean = synchronized(lock) { activeHostInfo != null }

    fun isHostHotspotPeerLine(line: String): Boolean {
        val hostIp = synchronized(lock) { activeHostInfo?.hostIp } ?: return false
        val hostOctets = hostIp.trim().split('.')
        if (hostOctets.size != 4) return false
        val clean = line.replace(Regex("\u001B\\[[0-?]*[ -/]*[@-~]"), "").trim().lowercase()
        if (!clean.startsWith("sending (")) return false
        val peer = clean.removePrefix("sending (").substringBefore(')').substringAfter("->", "").trim()
        val peerOctets = peer.split('.')
        return peerOctets.size == 4 &&
            peerOctets[0] == hostOctets[0] &&
            peerOctets[1] == hostOctets[1] &&
            peerOctets[2] == hostOctets[2]
    }

    fun consumeLastProxyError(): String? = synchronized(lock) {
        val err = lastProxyError
        lastProxyError = null
        err
    }

    fun isJoined(): Boolean = synchronized(lock) { joined }

    fun joinedUsesCustomRelay(): Boolean = synchronized(lock) { joined && joinedUsesCustomRelay }

    fun joinedRelayPass(): String? = synchronized(lock) { if (joined) joinedRelayPass else null }

    fun shouldUseEphemeralLocalRelayPass(isHosting: Boolean, customRelay: String): Boolean {
        val trimmed = customRelay.trim()
        val port = RelayDns.parseEndpoint(trimmed)?.second?.toIntOrNull() ?: 9009
        val isLoopbackBridgedPort = trimmed.isNotEmpty() &&
            RelayDns.isLoopbackEndpoint(trimmed) &&
            port in 9009..9013
        return !isLoopbackBridgedPort && isHosting
    }

    fun hasLocalRelayPassForSend(sessionId: String): Boolean = synchronized(lock) {
        sessionId.isNotEmpty() && sendLocalRelaySessionId == sessionId && sendLocalRelayPass != null
    }

    fun prepareLocalRelayPassForSend(sessionId: String, needsEphemeralPass: Boolean): String? = synchronized(lock) {
        if (!needsEphemeralPass || sessionId.isEmpty()) {
            sendLocalRelaySessionId = null
            sendLocalRelayPass = null
            return null
        }
        if (sendLocalRelaySessionId == sessionId && sendLocalRelayPass != null) {
            return sendLocalRelayPass
        }
        val bytes = ByteArray(16)
        java.security.SecureRandom().nextBytes(bytes)
        val generated = bytes.joinToString("") { "%02x".format(it) }
        sendLocalRelaySessionId = sessionId
        sendLocalRelayPass = generated
        generated
    }

    fun isJoinedTo(info: Info): Boolean =
        synchronized(lock) { joined && joinedInfo?.ssid == info.ssid && joinedInfo?.hostIp == info.hostIp }

    fun updateJoinedRelayMeta(info: Info, usesCustomRelay: Boolean) = synchronized(lock) {
        if (joined && joinedInfo?.ssid == info.ssid && joinedInfo?.hostIp == info.hostIp) {
            joinedInfo = info
            joinedUsesCustomRelay = usesCustomRelay
            joinedRelayPass = info.relayPass
        }
    }


    /** Loopback relay endpoint forwarded over the bound hotspot `Network` (Go children lack `fwmark`). */
    fun joinedRelayEndpoint(): String? = synchronized(lock) {
        if (joined && proxyServers.isNotEmpty()) "127.0.0.1:9009" else joinedInfo?.hostIp?.let(::formatHostPort)
    }

    internal fun formatHostPort(hostIp: String, port: Int = 9009): String {
        val trimmed = hostIp.trim().removeSurrounding("[", "]")
        return if (trimmed.contains(':')) "[$trimmed]:$port" else "$trimmed:$port"
    }

    fun currentInfoJson(sessionId: String? = null): JSONObject? = synchronized(lock) {
        activeHostInfo?.let { info ->
            val pass = if (sessionId != null && sendLocalRelaySessionId == sessionId) sendLocalRelayPass else null
            toOfferJson(info.copy(relayPass = pass))
        }
    }

    fun fromLocalLanJson(obj: JSONObject?): String? {
        val ip = obj?.optString("host_ip")?.trim().orEmpty()
        return ip.takeIf { isPrivateLocalIp(it) }
    }

    fun localLanIps(): List<String> {
        val ifaces = runCatching { NetworkInterface.getNetworkInterfaces() }.getOrNull() ?: return emptyList()
        val preferred = mutableListOf<String>()
        val fallback = mutableListOf<String>()
        while (ifaces.hasMoreElements()) {
            val nif = ifaces.nextElement()
            if (!nif.isUp || nif.isLoopback) continue
            val name = nif.name.lowercase()
            if (isExcludedHotspotInterface(name) || isHotspotInterfaceName(name)) continue
            val addrs = nif.inetAddresses
            while (addrs.hasMoreElements()) {
                val addr = addrs.nextElement()
                if (addr !is Inet4Address || addr.isLoopbackAddress || !addr.isSiteLocalAddress) continue
                val ip = addr.hostAddress ?: continue
                if (name.startsWith("wlan") || name.startsWith("eth")) {
                    if (ip !in preferred) preferred.add(ip)
                } else if (ip !in fallback) {
                    fallback.add(ip)
                }
            }
        }
        return preferred + fallback
    }

    fun localLanInfoJson(): JSONObject? =
        localLanIps().firstOrNull()?.let { JSONObject().put("host_ip", it) }

    /** Format active LAN IPv4 interfaces as `name:index:ip,...` so Go's multicast
     *  discovery can skip `net.Interfaces()` (blocked by Android 11+ SELinux netlinkrib). */
    fun localMulticastInterfaces(): String {
        val ifaces = runCatching { NetworkInterface.getNetworkInterfaces() }.getOrNull() ?: return ""
        val entries = mutableListOf<String>()
        while (ifaces.hasMoreElements()) {
            val nif = ifaces.nextElement()
            if (!nif.isUp || nif.isLoopback || !nif.supportsMulticast()) continue
            val name = nif.name.lowercase()
            if (isExcludedHotspotInterface(name)) continue
            val idx = nif.index
            if (idx <= 0) continue
            val addrs = nif.inetAddresses
            while (addrs.hasMoreElements()) {
                val addr = addrs.nextElement()
                if (addr !is Inet4Address || addr.isLoopbackAddress || !addr.isSiteLocalAddress) continue
                val ip = addr.hostAddress ?: continue
                entries.add("${nif.name}:$idx:$ip")
            }
        }
        return entries.joinToString(",")
    }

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

    private fun snapshotPrivateIpv4s(): Set<String> {
        val out = mutableSetOf<String>()
        val ifaces = runCatching { NetworkInterface.getNetworkInterfaces() }.getOrNull() ?: return out
        while (ifaces.hasMoreElements()) {
            val nif = ifaces.nextElement()
            if (!nif.isUp || nif.isLoopback) continue
            val addrs = nif.inetAddresses
            while (addrs.hasMoreElements()) {
                val addr = addrs.nextElement()
                if (addr !is Inet4Address || addr.isLoopbackAddress || !addr.isSiteLocalAddress) continue
                val ip = addr.hostAddress ?: continue
                out.add("${nif.name.lowercase()}:$ip")
            }
        }
        return out
    }

    // Match newly appeared private IPv4s (excluding VPN/cellular/client wlan0) and known SoftAP
    // interface names (Samsung `swlan*`, Qualcomm/OnePlus `wlan1`/`wlan2`/..., `ap*`, `softap*`, `p2p*`).
    internal fun isHotspotInterfaceName(rawName: String): Boolean {
        val name = rawName.lowercase()
        if (name.startsWith("ap") || name.startsWith("swlan") || name.startsWith("softap") || name.startsWith("p2p")) {
            return true
        }
        if (name.startsWith("wlan")) {
            val suffix = name.removePrefix("wlan")
            val idx = suffix.toIntOrNull()
            return idx != null && idx >= 1
        }
        return false
    }

    private fun isExcludedHotspotInterface(rawName: String): Boolean {
        val name = rawName.lowercase()
        return name.startsWith("tun") || name.startsWith("tap") ||
            name.startsWith("ppp") || name.startsWith("rmnet") || name.startsWith("ccmni")
    }

    private fun findHotspotIpv4(baseline: Set<String>): String? {
        val knownMatch = mutableListOf<String>()
        val newIfaceMatch = mutableListOf<String>()
        val ifaces = runCatching { NetworkInterface.getNetworkInterfaces() }.getOrNull() ?: return null
        while (ifaces.hasMoreElements()) {
            val nif = ifaces.nextElement()
            if (!nif.isUp || nif.isLoopback) continue
            val name = nif.name.lowercase()
            if (isExcludedHotspotInterface(name)) continue
            val isKnown = isHotspotInterfaceName(name)
            val addrs = nif.inetAddresses
            while (addrs.hasMoreElements()) {
                val addr = addrs.nextElement()
                if (addr !is Inet4Address || addr.isLoopbackAddress || !addr.isSiteLocalAddress) continue
                val ip = addr.hostAddress ?: continue
                val isNew = "$name:$ip" !in baseline
                if (isNew && (ip.startsWith("192.168.49.") || isKnown)) {
                    knownMatch.add(ip)
                } else if (isKnown && name != "wlan0") {
                    knownMatch.add(ip)
                } else if (isNew) {
                    newIfaceMatch.add(ip)
                }
            }
        }
        return knownMatch.firstOrNull() ?: newIfaceMatch.firstOrNull()
    }

    fun supportsConcurrentStaAp(ctx: Context): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return false
        val wifi = ctx.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager ?: return false
        return wifi.isStaApConcurrencySupported
    }

    fun startHost(
        ctx: Context,
        onReady: (Info) -> Unit,
        onError: (String) -> Unit,
    ) {
        if (!isHotspotSupported()) {
            onError("Direct Wi-Fi hotspot requires Android 13 or newer.")
            return
        }
        if (!hasHostPermission(ctx)) {
            onError("Nearby Wi-Fi permission is required to start a direct hotspot.")
            return
        }
        val gen = synchronized(lock) {
            activeHostInfo?.let { existing ->
                mainHandler.post { onReady(existing) }
                return
            }
            hostStartupSettled = false
            ++hostGeneration
        }
        val wifi = ctx.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
        if (wifi == null) {
            onError("Wi-Fi is unavailable on this device.")
            return
        }
        val baseline = snapshotPrivateIpv4s()
        try {
            wifi.startLocalOnlyHotspot(object : WifiManager.LocalOnlyHotspotCallback() {
                override fun onStarted(res: WifiManager.LocalOnlyHotspotReservation) {
                    val stale = synchronized(lock) {
                        if (gen != hostGeneration) {
                            true
                        } else {
                            reservation?.let { runCatching { it.close() } }
                            reservation = res
                            false
                        }
                    }
                    if (stale) {
                        runCatching { res.close() }
                        return
                    }
                    val creds = extractCredentials(res)
                    if (creds == null) {
                        stopHost()
                        mainHandler.post { onError("Could not read temporary hotspot credentials.") }
                        return
                    }
                    resolveIpAndCommit(gen, res, creds.first, creds.second, baseline, attemptsLeft = 20, onReady, onError)
                }

                override fun onStopped() {
                    val notifyError = synchronized(lock) {
                        if (gen == hostGeneration) {
                            val pending = !hostStartupSettled
                            hostStartupSettled = true
                            hostGeneration++
                            reservation = null
                            activeHostInfo = null
                            pending
                        } else {
                            false
                        }
                    }
                    if (notifyError) {
                        mainHandler.post { onError("Direct Wi-Fi hotspot stopped before it was ready.") }
                    }
                }

                override fun onFailed(reason: Int) {
                    val stale = synchronized(lock) {
                        if (gen != hostGeneration) true else {
                            hostStartupSettled = true
                            false
                        }
                    }
                    if (stale) return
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
        gen: Long,
        res: WifiManager.LocalOnlyHotspotReservation,
        ssid: String,
        password: String,
        baseline: Set<String>,
        attemptsLeft: Int,
        onReady: (Info) -> Unit,
        onError: (String) -> Unit,
    ) {
        if (synchronized(lock) { gen != hostGeneration }) {
            runCatching { res.close() }
            return
        }
        val ip = findHotspotIpv4(baseline)
        if (ip != null && isValidOfferInfo(ssid, password, ip)) {
            val info = Info(ssid, password, ip)
            val committed = synchronized(lock) {
                if (gen != hostGeneration) {
                    false
                } else {
                    hostStartupSettled = true
                    activeHostInfo = info
                    true
                }
            }
            if (committed) onReady(info) else runCatching { res.close() }
            return
        }
        if (attemptsLeft <= 0) {
            stopHost()
            onError("Direct Wi-Fi started, but no local hotspot IP was assigned.")
            return
        }
        mainHandler.postDelayed({
            resolveIpAndCommit(gen, res, ssid, password, baseline, attemptsLeft - 1, onReady, onError)
        }, 250L)
    }

    fun stopHost() {
        val old = synchronized(lock) {
            hostStartupSettled = true
            hostGeneration++
            activeHostInfo = null
            reservation.also { reservation = null }
        }
        if (old != null) runCatching { old.close() }
    }

    fun joinHotspot(
        ctx: Context,
        info: Info,
        usesCustomRelay: Boolean = false,
        onConnected: () -> Unit,
        onError: (String) -> Unit,
    ) {
        if (!isHotspotSupported()) {
            onError("Direct Wi-Fi auto-join requires Android 13 or newer. Accept without hotspot to use regular internet.")
            return
        }
        if (!hasHostPermission(ctx)) {
            onError("Nearby Wi-Fi permission is required to join direct Wi-Fi.")
            return
        }
        if (!isValidOfferInfo(info.ssid, info.password, info.hostIp, info.relayPass)) {
            onError("Direct Wi-Fi offer contains invalid settings.")
            return
        }
        leaveHotspot()
        val cm = ctx.applicationContext.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
        if (cm == null) {
            onError("Network service unavailable.")
            return
        }
        val gen = synchronized(lock) {
            lastProxyError = null
            ++joinGeneration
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
        val readyNotified = java.util.concurrent.atomic.AtomicBoolean(false)
        val connectedDelivered = java.util.concurrent.atomic.AtomicBoolean(false)
        fun hasUsableAddress(lp: LinkProperties?): Boolean =
            lp?.linkAddresses?.any { la ->
                val a = la.address
                !a.isLoopbackAddress && !a.isAnyLocalAddress &&
                    (a is Inet4Address || (a is Inet6Address && !a.isLinkLocalAddress))
            } == true
        fun notifyReady(network: Network, lp: LinkProperties?) {
            if (!readyNotified.compareAndSet(false, true)) return
            val active = synchronized(lock) {
                if (gen != joinGeneration) {
                    false
                } else {
                    // Bind inside the lock so leaveHotspot() cannot clear and then be overwritten.
                    runCatching { cm.bindProcessToNetwork(network) }
                    true
                }
            }
            if (!active) return
            // Go subprocesses (libcroc.so) do not inherit bindProcessToNetwork fwmark, so forward
            // Croc's control and data ports (9009..9013) from loopback via this bound Network.
            val proxyResult = startLoopbackProxy(gen, network, info.hostIp)
            Log.d("LocalWifiHandoff", "hotspot ready iface=${lp?.interfaceName} addrs=${lp?.linkAddresses?.size ?: 0} host=${info.hostIp} proxy=$proxyResult")
            if (proxyResult == ProxyStartResult.STALE) return
            if (proxyResult == ProxyStartResult.FAILED) {
                if (leaveHotspotIfCurrent(gen)) {
                    mainHandler.post { onError("Could not start local direct Wi-Fi relay bridge.") }
                }
                return
            }
            val stillCurrent = synchronized(lock) {
                if (gen != joinGeneration) {
                    false
                } else {
                    joined = true
                    joinedInfo = info
                    joinedUsesCustomRelay = usesCustomRelay
                    joinedRelayPass = info.relayPass
                    true
                }
            }
            if (!stillCurrent) return
            mainHandler.post {
                if (synchronized(lock) { gen == joinGeneration }) {
                    connectedDelivered.set(true)
                    onConnected()
                }
            }
        }
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                if (!settled.compareAndSet(false, true)) return
                val lp = runCatching { cm.getLinkProperties(network) }.getOrNull()
                Log.d("LocalWifiHandoff", "onAvailable iface=${lp?.interfaceName} addrs=${lp?.linkAddresses?.size ?: 0}")
                val active = synchronized(lock) {
                    if (gen != joinGeneration) {
                        false
                    } else {
                        runCatching { cm.bindProcessToNetwork(network) }
                        true
                    }
                }
                if (!active) return
                if (hasUsableAddress(lp)) {
                    proxyExecutor.execute { notifyReady(network, lp) }
                } else {
                    // Fallback if link properties arrive slightly later or OEM omits IPv4 change event.
                    val fallback = Runnable {
                        proxyExecutor.execute {
                            val latest = runCatching { cm.getLinkProperties(network) }.getOrNull()
                            notifyReady(network, latest)
                        }
                    }
                    synchronized(lock) {
                        if (gen == joinGeneration) {
                            pendingFallbackRunnable?.let(mainHandler::removeCallbacks)
                            pendingFallbackRunnable = fallback
                            mainHandler.postDelayed(fallback, 3_500L)
                        }
                    }
                }
            }

            override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
                if (!settled.get() || readyNotified.get()) return
                if (hasUsableAddress(linkProperties)) {
                    synchronized(lock) {
                        pendingFallbackRunnable?.let(mainHandler::removeCallbacks)
                        pendingFallbackRunnable = null
                    }
                    proxyExecutor.execute { notifyReady(network, linkProperties) }
                }
            }

            override fun onUnavailable() {
                if (!settled.compareAndSet(false, true)) return
                if (leaveHotspotIfCurrent(gen)) {
                    mainHandler.post { onError("Direct Wi-Fi connection declined or timed out.") }
                }
            }

            override fun onLost(network: Network) {
                if (leaveHotspotIfCurrent(gen) && !connectedDelivered.get()) {
                    mainHandler.post { onError("Direct Wi-Fi connection dropped.") }
                }
            }
        }
        synchronized(lock) {
            clientConnectivityManager = cm
            clientCallback = callback
        }
        try {
            cm.requestNetwork(request, callback, 45_000)
        } catch (e: Exception) {
            if (leaveHotspotIfCurrent(gen)) {
                onError("Could not request direct Wi-Fi (${e.javaClass.simpleName}).")
            }
        }
    }

    private fun startLoopbackProxy(gen: Long, network: Network, hostIp: String): ProxyStartResult {
        val ports = 9009..9013
        val opened = mutableListOf<ServerSocket>()
        val loopback = InetAddress.getByName("127.0.0.1")
        try {
            for (port in ports) {
                val server = ServerSocket(port, 16, loopback)
                opened.add(server)
                proxyExecutor.execute {
                    while (!server.isClosed) {
                        val client = try {
                            server.accept()
                        } catch (_: Exception) {
                            break
                        }
                        Log.d("LocalWifiHandoff", "proxy accept 127.0.0.1:$port")
                        proxyExecutor.execute { bridgeSocket(gen, network, hostIp, port, client) }
                    }
                }
            }
        } catch (e: Exception) {
            Log.w("LocalWifiHandoff", "proxy bind failed: ${e.javaClass.simpleName}: ${e.message}")
            opened.forEach { runCatching { it.close() } }
            return if (synchronized(lock) { gen != joinGeneration }) ProxyStartResult.STALE else ProxyStartResult.FAILED
        }
        val stale = synchronized(lock) {
            if (gen != joinGeneration) {
                true
            } else {
                proxyServers.forEach { runCatching { it.close() } }
                proxyServers = opened
                false
            }
        }
        if (stale) {
            opened.forEach { runCatching { it.close() } }
            return ProxyStartResult.STALE
        }
        return ProxyStartResult.READY
    }

    private fun bridgeSocket(gen: Long, network: Network, hostIp: String, port: Int, client: Socket) {
        var remote: Socket? = null
        val registeredClient = synchronized(lock) {
            if (gen != joinGeneration) false else {
                activeBridgeSockets.add(client)
                true
            }
        }
        if (!registeredClient) {
            runCatching { client.close() }
            return
        }
        try {
            val connected = network.socketFactory.createSocket()
            try {
                connected.connect(java.net.InetSocketAddress(hostIp, port), 5_000)
            } catch (e: Exception) {
                runCatching { connected.close() }
                throw e
            }
            val registeredRemote = synchronized(lock) {
                if (gen != joinGeneration) false else {
                    remote = connected
                    activeBridgeSockets.add(connected)
                    true
                }
            }
            if (!registeredRemote) {
                runCatching { connected.close() }
                return
            }
            Log.d("LocalWifiHandoff", "proxy connected $hostIp:$port")
            val copyDown = proxyExecutor.submit {
                runCatching { connected.getInputStream().copyTo(client.getOutputStream()) }
                runCatching { client.shutdownOutput() }
            }
            runCatching { client.getInputStream().copyTo(connected.getOutputStream()) }
            runCatching { connected.shutdownOutput() }
            runCatching { copyDown.get() }
        } catch (e: Exception) {
            val msg = e.message.orEmpty()
            if (e is java.net.SocketException && (msg.contains("EPERM", ignoreCase = true) || msg.contains("Operation not permitted", ignoreCase = true))) {
                synchronized(lock) {
                    if (gen == joinGeneration) {
                        lastProxyError = "A VPN is blocking direct Wi-Fi hotspot connections. Pause your VPN or exclude DataBeam (split tunneling), or choose Accept without hotspot."
                    }
                }
            }
            Log.w("LocalWifiHandoff", "proxy dial $hostIp:$port failed: ${e.javaClass.simpleName}: $msg")
        } finally {
            synchronized(lock) {
                activeBridgeSockets.remove(client)
                remote?.let(activeBridgeSockets::remove)
            }
            runCatching { client.close() }
            runCatching { remote?.close() }
        }
    }

    private fun leaveHotspotIfCurrent(expectedGen: Long): Boolean {
        val state = synchronized(lock) {
            if (expectedGen != joinGeneration) return false
            drainHotspotStateLocked()
        }
        closeHotspotState(state)
        return true
    }

    private data class HotspotTeardown(
        val cm: ConnectivityManager?,
        val cb: ConnectivityManager.NetworkCallback?,
        val servers: List<ServerSocket>,
        val sockets: List<Socket>,
    )

    private fun drainHotspotStateLocked(): HotspotTeardown {
        joinGeneration++
        joined = false
        joinedInfo = null
        joinedUsesCustomRelay = false
        joinedRelayPass = null
        pendingFallbackRunnable?.let(mainHandler::removeCallbacks)
        pendingFallbackRunnable = null
        val prevServers = proxyServers
        proxyServers = emptyList()
        val prevSockets = activeBridgeSockets.toList()
        activeBridgeSockets.clear()
        val cm = clientConnectivityManager
        val cb = clientCallback
        clientConnectivityManager = null
        clientCallback = null
        if (cm != null) {
            runCatching { cm.bindProcessToNetwork(null) }
        }
        return HotspotTeardown(cm, cb, prevServers, prevSockets)
    }

    private fun closeHotspotState(state: HotspotTeardown) {
        state.servers.forEach { runCatching { it.close() } }
        state.sockets.forEach { runCatching { it.close() } }
        if (state.servers.isNotEmpty()) {
            Log.d("LocalWifiHandoff", "leaveHotspot closed proxy ports=${state.servers.size} sockets=${state.sockets.size}")
        }
        if (state.cm != null && state.cb != null) {
            runCatching { state.cm.unregisterNetworkCallback(state.cb) }
        }
    }

    fun leaveHotspot() {
        val state = synchronized(lock) { drainHotspotStateLocked() }
        closeHotspotState(state)
    }

    fun stopAll() {
        leaveHotspot()
        stopHost()
    }
}
