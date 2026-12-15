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

    fun parseDohAnswer(body: String, recordType: Int): String? = runCatching {
        val answers = JSONObject(body).optJSONArray("Answer") ?: return null
        for (i in 0 until answers.length()) {
            val entry = answers.optJSONObject(i) ?: continue
            if (entry.optInt("type") != recordType) continue
            val candidate = entry.optString("data").trim()
            if (recordType == 1 && ipv4Literal.matches(candidate)) return candidate
            if (recordType == 28 && isIpLiteral(candidate) && ':' in candidate) return candidate.removePrefix("[").removeSuffix("]")
        }
        null
    }.getOrNull()

    fun parseDohIpv4Answer(body: String): String? = parseDohAnswer(body, 1)

    fun parseDohIpv6Answer(body: String): String? = parseDohAnswer(body, 28)

    fun preferIpv4(addresses: Array<InetAddress>): String? =
        addresses.firstOrNull { it is Inet4Address }?.hostAddress
            ?: addresses.firstOrNull()?.hostAddress

    fun systemLookup(host: String): String? = runCatching {
        preferIpv4(InetAddress.getAllByName(host))
    }.getOrNull()

    private fun queryDohUrl(url: String, recordType: Int): String? = runCatching {
        val conn = (URL(url).openConnection() as HttpURLConnection).apply {
            connectTimeout = 2_500
            readTimeout = 2_500
            setRequestProperty("Accept", "application/dns-json")
        }
        try {
            if (conn.responseCode in 200..299) {
                parseDohAnswer(conn.inputStream.bufferedReader().use { it.readText() }, recordType)
            } else null
        } finally {
            conn.disconnect()
        }
    }.getOrNull()

    fun dohLookup(host: String): String? = dohRace(
        host = host,
        query = ::queryDohUrl,
    )

    internal fun dohRace(
        host: String,
        query: (String, Int) -> String?,
        budgetMs: Long = 4_500L,
    ): String? {
        val encoded = URLEncoder.encode(host, "UTF-8")
        val endpoints = listOf(
            "https://1.1.1.1/dns-query",
            "https://8.8.8.8/resolve",
            "https://dns.google/resolve",
        )
        val queries = endpoints.flatMap { base ->
            listOf(
                1 to "$base?name=$encoded&type=A",
                28 to "$base?name=$encoded&type=AAAA",
            )
        }
        val pool = java.util.concurrent.Executors.newFixedThreadPool(queries.size)
        val completion = java.util.concurrent.ExecutorCompletionService<Pair<Int, String?>>(pool)
        try {
            queries.forEach { (recordType, url) ->
                completion.submit { recordType to runCatching { query(url, recordType) }.getOrNull() }
            }
            val deadlineNs = System.nanoTime() + java.util.concurrent.TimeUnit.MILLISECONDS.toNanos(budgetMs)
            var firstIpv6: String? = null
            var ipv6GraceDeadlineNs = Long.MAX_VALUE
            repeat(queries.size) {
                val nowNs = System.nanoTime()
                val waitLimitNs = minOf(deadlineNs, ipv6GraceDeadlineNs) - nowNs
                if (waitLimitNs <= 0L) return firstIpv6
                val future = completion.poll(waitLimitNs, java.util.concurrent.TimeUnit.NANOSECONDS)
                    ?: return firstIpv6
                val (recordType, ip) = runCatching { future.get() }.getOrNull() ?: (0 to null)
                if (!ip.isNullOrBlank()) {
                    if (recordType == 1) return ip
                    if (firstIpv6 == null) {
                        firstIpv6 = ip
                        ipv6GraceDeadlineNs = minOf(
                            deadlineNs,
                            System.nanoTime() + java.util.concurrent.TimeUnit.MILLISECONDS.toNanos(250L),
                        )
                    }
                }
            }
            return firstIpv6
        } finally {
            pool.shutdownNow()
        }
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
        onDohSuccess: () -> Unit = {},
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
        val dohResolved = java.util.concurrent.atomic.AtomicBoolean(false)
        Thread {
            try {
                dohResolver(host)?.takeIf(String::isNotBlank)?.let {
                    if (resolved.compareAndSet(null, it)) {
                        dohResolved.set(true)
                    }
                }
            } finally {
                dohDone.set(true)
            }
        }.apply { isDaemon = true; start() }

        while (!stopped() && resolved.get() == null && (!systemDone.get() || !dohDone.get()) && nowMs() < finalDeadline) {
            sleepMs(25L)
        }
        if (dohResolved.get()) {
            onDohSuccess()
        }
        return resolved.get()
    }

    fun resolveEndpoint(
        endpoint: String,
        stopped: () -> Boolean = { false },
        onDohSuccess: () -> Unit = { NetworkStatus.recordSlowPath() },
        onFallback: () -> Unit = {},
    ): String {
        val parsed = parseEndpoint(endpoint)
        if (parsed == null) {
            val host = endpoint.trim()
            return if (needsDnsLookup(host)) {
                resolveHost(host, stopped = stopped, onFallback = onFallback, onDohSuccess = onDohSuccess) ?: endpoint
            } else endpoint
        }
        val (host, port) = parsed
        if (!needsDnsLookup(host)) return endpoint
        val ip = resolveHost(host, stopped = stopped, onFallback = onFallback, onDohSuccess = onDohSuccess) ?: return endpoint
        return formatEndpoint(ip, port)
    }

    fun isLoopbackEndpoint(endpoint: String): Boolean {
        val trimmed = endpoint.trim().lowercase()
        if (trimmed.isEmpty()) return false
        val host = parseEndpoint(trimmed)?.first ?: trimmed.trim('[', ']')
        val clean = host.trim('[', ']')
        return clean == "localhost" || clean == "::1" || clean == "127.0.0.1" || clean.startsWith("127.")
    }
}
