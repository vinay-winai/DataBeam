package com.vinaywinai.databeam

import android.content.Context
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import java.net.InetAddress

object NetworkStatus {
    const val OFFLINE_TRANSFER_MESSAGE =
        "Device is offline. Currently DataBeam does not support offline transfer."
    const val OFFLINE_ACTION_MESSAGE =
        "Device is offline, please check your internet connection."

    fun hasInternetCapabilities(hasInternet: Boolean, isValidated: Boolean): Boolean =
        hasInternet && isValidated

    fun isDeviceOnline(context: Context): Boolean {
        val cm = context.getSystemService(ConnectivityManager::class.java) ?: return false
        val network = cm.activeNetwork ?: return false
        val caps = cm.getNetworkCapabilities(network) ?: return false
        return hasInternetCapabilities(
            hasInternet = caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET),
            isValidated = caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED),
        )
    }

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
        // Avoid DNS lookups on hostnames: only parse numeric IP literals.
        val isNumericIpv4 = host.all { it.isDigit() || it == '.' }
        val isNumericIpv6 = host.contains(':')
        if (!isNumericIpv4 && !isNumericIpv6) return false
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

    fun allowsOfflineLanCroc(mode: String, browserSend: Boolean, customRelay: String): Boolean =
        mode == "Croc" && !browserSend && isPrivateOrLocalRelayHost(customRelay)
}
