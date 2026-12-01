package com.vinaywinai.databeam

import android.os.SystemClock
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.Inet4Address
import java.net.InetAddress
import java.net.URL
import java.net.URLEncoder
import java.util.concurrent.atomic.AtomicReference

/** Resolves Croc relay hostnames, falling back to DoH if local/hotspot DNS stalls. */
internal object RelayDns {
    private val ipv4Literal = Regex("^((25[0-5]|2[0-4]\\d|1\\d\\d|[1-9]?\\d)\\.){3}(25[0-5]|2[0-4]\\d|1\\d\\d|[1-9]?\\d)$")

    fun parseEndpoint(endpoint: String): Pair<String, String>? {
        val trimmed = endpoint.trim()
        if (trimmed.isEmpty()) return null
        if (trimmed.startsWith("[")) {
            val end = trimmed.indexOf(']')
            if (end <= 1) return null
            val host = trimmed.substring(1, end)
            val rest = trimmed.substring(end + 1)
            val port = if (rest.startsWith(":")) rest.substring(1) else return null
            return if (port.isNotEmpty()) host to port else null
        }
        val colon = trimmed.lastIndexOf(':')
        if (colon <= 0 || colon >= trimmed.length - 1) return null
        return trimmed.substring(0, colon) to trimmed.substring(colon + 1)
    }

    fun formatEndpoint(host: String, port: String): String =
        if (':' in host && !host.startsWith("[")) "[$host]:$port" else "$host:$port"

    fun isIpLiteral(host: String): Boolean {
        val clean = host.trim().removePrefix("[").removeSuffix("]")
        return ipv4Literal.matches(clean) ||
            (':' in clean && clean.all { it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F' || it == ':' || it == '.' || it == '%' })
    }

    fun needsDnsLookup(host: String): Boolean = host.isNotBlank() && !isIpLiteral(host)

    fun parseDohIpv4Answer(body: String): String? = runCatching {
        val answers = JSONObject(body).optJSONArray("Answer") ?: return null
        for (i in 0 until answers.length()) {
            val entry = answers.optJSONObject(i) ?: continue
            if (entry.optInt("type") != 1) continue
            val candidate = entry.optString("data").trim()
            if (ipv4Literal.matches(candidate)) return candidate
        }
        null
    }.getOrNull()

    fun preferIpv4(addresses: Array<InetAddress>): String? =
        addresses.firstOrNull { it is Inet4Address }?.hostAddress
            ?: addresses.firstOrNull()?.hostAddress

    fun systemLookup(host: String): String? = runCatching {
        preferIpv4(InetAddress.getAllByName(host))
    }.getOrNull()

    fun dohLookup(host: String): String? {
        val encoded = URLEncoder.encode(host, "UTF-8")
        for (url in listOf(
            "https://1.1.1.1/dns-query?name=$encoded&type=A",
            "https://8.8.8.8/resolve?name=$encoded&type=A",
        )) {
            val resolved = runCatching {
                val conn = (URL(url).openConnection() as HttpURLConnection).apply {
                    connectTimeout = 3_000
                    readTimeout = 3_000
                    setRequestProperty("Accept", "application/dns-json")
                }
                try {
                    if (conn.responseCode in 200..299) {
                        parseDohIpv4Answer(conn.inputStream.bufferedReader().use { it.readText() })
                    } else null
                } finally {
                    conn.disconnect()
                }
            }.getOrNull()
            if (!resolved.isNullOrBlank()) return resolved
        }
        return null
    }

    fun resolveHost(
        host: String,
        stopped: () -> Boolean = { false },
        systemGraceMs: Long = 2_500L,
        totalTimeoutMs: Long = 8_000L,
        nowMs: () -> Long = { SystemClock.elapsedRealtime() },
        sleepMs: (Long) -> Unit = { Thread.sleep(it) },
        systemResolver: (String) -> String? = ::systemLookup,
        dohResolver: (String) -> String? = ::dohLookup,
        onFallback: () -> Unit = {},
    ): String? {
        if (!needsDnsLookup(host)) return host
        val resolved = AtomicReference<String?>(null)
        val systemDone = java.util.concurrent.atomic.AtomicBoolean(false)
        Thread {
            try {
                systemResolver(host)?.takeIf(String::isNotBlank)?.let { resolved.compareAndSet(null, it) }
            } finally {
                systemDone.set(true)
            }
        }.apply { isDaemon = true; start() }

        val started = nowMs()
        val graceDeadline = started + systemGraceMs
        val finalDeadline = started + totalTimeoutMs
        while (!stopped() && resolved.get() == null && !systemDone.get() && nowMs() < graceDeadline) {
            sleepMs(25L)
        }
        resolved.get()?.let { return it }
        if (stopped()) return null

        onFallback()
        val dohDone = java.util.concurrent.atomic.AtomicBoolean(false)
        Thread {
            try {
                dohResolver(host)?.takeIf(String::isNotBlank)?.let { resolved.compareAndSet(null, it) }
            } finally {
                dohDone.set(true)
            }
        }.apply { isDaemon = true; start() }

        while (!stopped() && resolved.get() == null && (!systemDone.get() || !dohDone.get()) && nowMs() < finalDeadline) {
            sleepMs(25L)
        }
        return resolved.get()
    }

    fun resolveEndpoint(endpoint: String, stopped: () -> Boolean = { false }, onFallback: () -> Unit = {}): String {
        val (host, port) = parseEndpoint(endpoint) ?: return endpoint
        if (!needsDnsLookup(host)) return endpoint
        val ip = resolveHost(host, stopped = stopped, onFallback = onFallback) ?: return endpoint
        return formatEndpoint(ip, port)
    }
}
