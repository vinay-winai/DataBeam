package com.vinaywinai.databeam

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.SystemClock
import java.io.ByteArrayOutputStream
import java.net.InetAddress
import java.net.URL
import java.nio.ByteBuffer
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference
import javax.net.ssl.HttpsURLConnection

object NetworkStatus {
    internal val SLOW_PATH_PROBE_THRESHOLD_NS = TimeUnit.SECONDS.toNanos(1)
    internal val SLOW_PATH_TTL_NS = TimeUnit.SECONDS.toNanos(180)
    private val lastSlowPathNs = AtomicReference<Long?>(null)

    fun recordSlowPath(nowNs: Long = System.nanoTime()) {
        lastSlowPathNs.set(nowNs)
    }

    fun clearSlowPath() {
        lastSlowPathNs.set(null)
    }

    internal fun isSlowPathRecentAt(
        recordedNs: Long?,
        nowNs: Long,
        ttlNs: Long = SLOW_PATH_TTL_NS,
    ): Boolean {
        val last = recordedNs ?: return false
        val ageNs = nowNs - last
        return ageNs in 0L until ttlNs
    }

    fun isSlowPathRecent(nowNs: Long = System.nanoTime()): Boolean =
        isSlowPathRecentAt(lastSlowPathNs.get(), nowNs)
    const val OFFLINE_TRANSFER_MESSAGE =
        "Device is offline, please check your internet connection."
    const val OFFLINE_TRANSFER_MESSAGE_BASIC =
        "Device is offline, please check your internet connection."
    const val OFFLINE_ACTION_MESSAGE =
        "Device is offline, please check your internet connection."

    enum class OnlineCheck {
        ONLINE,
        OFFLINE,
        UNVALIDATED_UNDER_VPN,
    }

    private val nonVpnValidatedByNetwork = ConcurrentHashMap<Network, Boolean>()
    private val nonVpnWatcherRegistered = AtomicBoolean(false)

    internal fun classifyOnlineState(
        activeHasInternet: Boolean,
        activeIsValidated: Boolean,
        activeIsVpn: Boolean,
        hasNonVpnInternetNetwork: Boolean,
        anyNonVpnValidated: Boolean,
    ): OnlineCheck = when {
        !activeHasInternet -> OnlineCheck.OFFLINE
        activeIsVpn -> when {
            !hasNonVpnInternetNetwork -> OnlineCheck.OFFLINE
            !activeIsValidated -> OnlineCheck.UNVALIDATED_UNDER_VPN
            anyNonVpnValidated -> OnlineCheck.ONLINE
            else -> OnlineCheck.UNVALIDATED_UNDER_VPN
        }
        activeIsValidated -> OnlineCheck.ONLINE
        else -> OnlineCheck.OFFLINE
    }

    private fun ensureNonVpnWatcher(context: Context, cm: ConnectivityManager) {
        if (!nonVpnWatcherRegistered.compareAndSet(false, true)) return
        val appCm = context.applicationContext.getSystemService(ConnectivityManager::class.java) ?: cm
        val req = NetworkRequest.Builder()
            .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
            .build()
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                val validated = runCatching {
                    appCm.getNetworkCapabilities(network)?.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED) == true
                }.getOrDefault(false)
                nonVpnValidatedByNetwork.putIfAbsent(network, validated)
            }

            override fun onCapabilitiesChanged(network: Network, networkCapabilities: NetworkCapabilities) {
                nonVpnValidatedByNetwork[network] =
                    networkCapabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)
            }

            override fun onLost(network: Network) {
                nonVpnValidatedByNetwork.remove(network)
            }
        }
        runCatching {
            appCm.registerNetworkCallback(req, cb)
        }.onFailure {
            nonVpnWatcherRegistered.set(false)
        }
    }

    @Suppress("DEPRECATION")
    private fun readNonVpnValidatedSnapshot(cm: ConnectivityManager): List<Boolean> =
        runCatching {
            cm.allNetworks.mapNotNull { net ->
                val caps = cm.getNetworkCapabilities(net) ?: return@mapNotNull null
                if (caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) return@mapNotNull null
                if (!caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)) return@mapNotNull null
                caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)
            }
        }.getOrDefault(emptyList())

    fun hasInternetCapabilities(hasInternet: Boolean, isValidated: Boolean): Boolean =
        hasInternet && isValidated

    fun onlineCheck(context: Context): OnlineCheck {
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return OnlineCheck.OFFLINE
        ensureNonVpnWatcher(context, cm)
        val network = cm.activeNetwork ?: return OnlineCheck.OFFLINE
        val caps = cm.getNetworkCapabilities(network) ?: return OnlineCheck.OFFLINE
        val activeHasInternet = caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
        val activeIsValidated = caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)
        val activeIsVpn = caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
        if (!activeIsVpn || !activeHasInternet) {
            return classifyOnlineState(
                activeHasInternet = activeHasInternet,
                activeIsValidated = activeIsValidated,
                activeIsVpn = activeIsVpn,
                hasNonVpnInternetNetwork = false,
                anyNonVpnValidated = false,
            )
        }
        // Android can keep VALIDATED stamped on a VPN even when its underlying
        // Wi-Fi/mobile network is unvalidated (e.g., router has no internet).
        val nonVpnStates: Collection<Boolean> = nonVpnValidatedByNetwork.values.ifEmpty {
            readNonVpnValidatedSnapshot(cm)
        }
        return classifyOnlineState(
            activeHasInternet = true,
            activeIsValidated = activeIsValidated,
            activeIsVpn = true,
            hasNonVpnInternetNetwork = nonVpnStates.isNotEmpty(),
            anyNonVpnValidated = nonVpnStates.any { it },
        )
    }

    fun isDeviceOnline(context: Context): Boolean =
        onlineCheck(context) == OnlineCheck.ONLINE

    fun isPrivateOrLocalRelayHost(endpoint: String): Boolean {
        val trimmed = endpoint.trim()
        if (trimmed.isEmpty()) return false
        val host = when {
            trimmed.startsWith("[") -> trimmed.removePrefix("[").substringBefore("]")
            trimmed.count { it == ':' } == 1 -> trimmed.substringBefore(":")
            else -> trimmed
        }.trim().lowercase()
        if (host.isEmpty()) return false
        if (host == "localhost" || host.endsWith(".local")) return true
        // Avoid DNS lookups on hostnames or malformed numeric strings.
        if (!RelayDns.isIpLiteral(host)) return false
        return runCatching {
            val addr = InetAddress.getByName(host)
            if (addr.isAnyLocalAddress || addr.isLoopbackAddress || addr.isSiteLocalAddress || addr.isLinkLocalAddress) {
                true
            } else {
                val bytes = addr.address
                // IPv6 Unique Local Address (fc00::/7)
                bytes.size == 16 && (bytes[0].toInt() and 0xfe) == 0xfc
            }
        }.getOrDefault(false)
    }

    fun isVpnTransport(hasVpnTransport: Boolean): Boolean = hasVpnTransport

    fun isVpnActive(context: Context): Boolean {
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return false
        val network = cm.activeNetwork ?: return false
        val caps = cm.getNetworkCapabilities(network) ?: return false
        return isVpnTransport(caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN))
    }

    fun vpnBadgeText(vpnDetected: Boolean, delayMode: ConnectionDelayMode): String? =
        vpnBadgeText(localVpnDetected = vpnDetected, delayMode = delayMode)

    fun vpnBadgeText(
        localVpnDetected: Boolean,
        delayMode: ConnectionDelayMode,
        effectiveWaitSeconds: Int = delayMode.waitSeconds(localVpnDetected),
        extendedActive: Boolean = false,
        extendedRemainingCount: Int = 0,
    ): String? {
        val waitTag = if (effectiveWaitSeconds >= 30) "30s wait" else "7s wait"
        return when {
            localVpnDetected -> "VPN detected · $waitTag"
            delayMode == ConnectionDelayMode.THIRTY_SEC -> null
            extendedActive -> "30s timeout active (auto-extended)"
            extendedRemainingCount > 0 -> {
                val unit = if (extendedRemainingCount == 1) "transfer" else "transfers"
                "30s timeout active ($extendedRemainingCount $unit left)"
            }
            else -> null
        }
    }

    fun peerVpnBadgeText(
        peerVpnDetected: Boolean,
        delayMode: ConnectionDelayMode,
        effectiveWaitSeconds: Int = delayMode.waitSeconds(
            peerVpnDetected && delayMode != ConnectionDelayMode.SEVEN_SEC,
        ),
    ): String? {
        if (!peerVpnDetected) return null
        val waitTag = if (effectiveWaitSeconds >= 30) "30s wait" else "7s wait"
        return "Peer VPN detected · $waitTag"
    }

    fun isSevenSecTimeoutFailure(
        message: String?,
        waitMsUsed: Long,
        delayMode: ConnectionDelayMode,
    ): Boolean {
        if (delayMode == ConnectionDelayMode.THIRTY_SEC || waitMsUsed >= 30_000L) return false
        val lower = message.orEmpty().lowercase()
        if (lower.isBlank()) return false
        if (lower.contains("within 30s") || lower.contains("after 30s")) return false
        if (lower.contains("network or vpn changed") || lower.contains("paused connection lost")) {
            return false
        }
        if (lower.contains("sas ") || lower.contains("code word") || lower.contains("2fa") ||
            lower.contains("stopped by the other device") || lower.contains("cancelled") ||
            lower.contains("room not found") || lower.contains("another receiver") ||
            lower.contains("different files")
        ) {
            return false
        }
        return lower.contains("could not verify the ticket") ||
            lower.contains("did not reach the sender") ||
            lower.contains("croc could not reconnect") ||
            lower.contains("paused connection expired") ||
            lower.contains("waiting for peer to rejoin") ||
            lower.contains("did not rejoin") ||
            lower.contains("timed out") ||
            lower.contains("i/o timeout") ||
            lower.contains("deadline exceeded") ||
            lower.contains("within 7s")
    }

    fun allowsOfflineLanCroc(mode: String, browserSend: Boolean, customRelay: String): Boolean =
        mode == "Croc" && !browserSend && isPrivateOrLocalRelayHost(customRelay)

    fun fetchHttpsText(
        url: String,
        maxBytes: Int,
        accept: String? = null,
        bufferSize: Int = 16384,
        httpError: (Int) -> String,
        timeoutError: String,
        sizeError: String,
    ): String {
        val start = SystemClock.elapsedRealtime()
        val connection = URL(url).openConnection() as HttpsURLConnection
        try {
            connection.useCaches = false
            connection.setRequestProperty("Cache-Control", "no-cache")
            if (accept != null) connection.setRequestProperty("Accept", accept)
            connection.setRequestProperty("User-Agent", "DataBeam-Android")
            connection.connectTimeout = 5000
            connection.readTimeout = 10000
            connection.instanceFollowRedirects = false
            if (connection.responseCode != 200) {
                runCatching { connection.errorStream?.close() }
                error(httpError(connection.responseCode))
            }
            check(connection.contentLengthLong <= maxBytes) { sizeError }
            val bytes = ByteArrayOutputStream()
            connection.inputStream.use { input ->
                val buffer = ByteArray(bufferSize)
                while (true) {
                    val remaining = 15000 - (SystemClock.elapsedRealtime() - start)
                    check(remaining > 0) { timeoutError }
                    connection.readTimeout = minOf(10000, remaining.toInt())
                    val n = input.read(buffer)
                    if (n < 0) break
                    check(bytes.size() + n <= maxBytes) { sizeError }
                    bytes.write(buffer, 0, n)
                }
            }
            return Charsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(bytes.toByteArray())).toString()
        } finally {
            connection.disconnect()
        }
    }
}
