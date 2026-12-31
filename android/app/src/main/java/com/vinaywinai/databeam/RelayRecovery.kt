package com.vinaywinai.databeam

import android.content.Context
import android.os.SystemClock
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.concurrent.Callable
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

/** A TCP probe reports local reachability, not a global relay outage. */
object RelayRecovery {
    const val RELAYS_MANIFEST_URL = "https://wisesloth.pages.dev/DataBeam/croc-relays.json"
    private const val PREFS_NAME = "croc-relays"
    private const val KEY_MANIFEST = "manifest"
    private const val KEY_CHECKED_AT_WALL_MS = "checked_at_wall_ms"
    private const val KEY_RETRY_AFTER_WALL_MS = "retry_after_wall_ms"
    private const val DEFAULT_REVISION = 8L
    internal const val CHECK_INTERVAL_MS = 6L * 60L * 60L * 1000L
    private const val RETRY_INTERVAL_MS = 5L * 60L * 1000L
    internal const val EARLY_REFRESH_COOLDOWN_MS = RETRY_INTERVAL_MS
    private const val MAX_RELAYS = 64
    private const val MAX_ESM_RELAYS = 8 // Desktop parity (MAX_ESM_RELAYS in croc_relays.rs): ESM is a small dedicated pool; 8 is generous headroom over the single default relay.
    private const val MAX_PROBE_THREADS = 16
    private const val MAX_MANIFEST_BYTES = 16 * 1024

    /**
     * Settings-page relay checks use their own probe policy: a dropped SYN is retried by the
     * kernel at +1s and again at +3s, so a 3s connect reported healthy relays as Unreachable.
     * Transfers keep the 3s connect timeout and no-stagger contract through [healthy]'s
     * defaults; their pool deadline scales with probe batches so relays beyond the first
     * [MAX_PROBE_THREADS] are not cut off once a manifest grows past 16 entries.
     */
    internal const val TRANSFER_CONNECT_TIMEOUT_MS = 3_000
    internal const val TRANSFER_POOL_DEADLINE_MIN_MS = 10_000L
    private const val TRANSFER_POOL_DEADLINE_MAX_MS = 60_000L
    private const val TRANSFER_BATCH_MS = 11_500L // 8s DNS fallback + 3s connect + 0.5s margin

    private fun probePoolDeadlineMs(relayCount: Int, batchMs: Long, minMs: Long, maxMs: Long): Long {
        val batches = ((relayCount.coerceAtLeast(1) + MAX_PROBE_THREADS - 1) / MAX_PROBE_THREADS).toLong()
        return (batches * batchMs).coerceIn(minMs, maxMs)
    }

    /**
     * Worst-case wall time for [relayCount] transfer probes: [MAX_PROBE_THREADS] at a time,
     * each allowed the 8s DNS fallback plus its 3s connect window.
     */
    internal fun transferPoolDeadlineMs(relayCount: Int): Long =
        probePoolDeadlineMs(relayCount, TRANSFER_BATCH_MS, TRANSFER_POOL_DEADLINE_MIN_MS, TRANSFER_POOL_DEADLINE_MAX_MS)

    internal const val CHECK_CONNECT_TIMEOUT_MS = 5_000
    internal const val CHECK_STAGGER_MS = 80L
    internal const val CHECK_STAGGER_CAP_MS = 2_000L
    // One batch's worst case: 2s stagger sleep (occupies a pool thread) + 8s DNS
    // fallback + 5s connect window. The old 7.2s budget cut slow-but-healthy
    // relays off once a manifest grew past one batch.
    private const val CHECK_BATCH_MS = 15_000L
    internal const val CHECK_POOL_DEADLINE_MIN_MS = 15_000L
    internal const val CHECK_POOL_DEADLINE_MAX_MS = 60_000L

    /**
     * Worst-case wall time for [relayCount] probes under the check policy: relays run
     * [MAX_PROBE_THREADS] at a time and each probe may spend its stagger sleep, the
     * 8s DNS fallback, and its 5s connect window. Clamped at 60s (transfer-pool
     * parity) so an oversized manifest cannot hang the Settings page indefinitely.
     */
    internal fun checkPoolDeadlineMs(relayCount: Int): Long =
        probePoolDeadlineMs(relayCount, CHECK_BATCH_MS, CHECK_POOL_DEADLINE_MIN_MS, CHECK_POOL_DEADLINE_MAX_MS)
    private val DOH_TXT_URLS = listOf(
        "https://1.1.1.1/dns-query?name=relays.getcroc.com&type=TXT",
        "https://8.8.8.8/resolve?name=relays.getcroc.com&type=TXT",
        "https://dns.google/resolve?name=relays.getcroc.com&type=TXT",
    )

    val DEFAULT_RELAYS = listOf(
        "1.getcroc.com:9009",
        "2.getcroc.com:9009",
        "3.getcroc.com:9009",
        "4.getcroc.com:9009",
        "croc.fyrastack.com:9009",
        "relay.crocapp.dev:9009",
        "croc1.neveda.com.br:9009",
        "croc.hashpwn.net:9009",
        "croc2.hashpwn.net:9009",
    )

    val DEFAULT_ESM_RELAYS = listOf(
        "129.225.84.238:9009",
    )

    data class RelayPool(
        val version: Int = 1,
        val revision: Long = DEFAULT_REVISION,
        val relays: List<String> = DEFAULT_RELAYS,
        val compatPoolSizes: List<Int> = listOf(8, 9),
        val overridePublicRelays: Boolean = false,
        val minCompatPoolSize: Int? = null,
        val prevPoolSize: Int? = null,
        val esmRelays: List<String> = DEFAULT_ESM_RELAYS,
        val esmRevision: Long = DEFAULT_REVISION,
    ) {
        // One SHA-256 digest per code, folded for every modulus (was a full
        // re-digest per pool size, and two per candidate in codegen loops).
        internal fun primaryRelayForDigest(hash: ByteArray): String =
            relays[modFromDigest(hash, relays.size)]

        internal fun isCompatIntersectionForDigest(hash: ByteArray): Boolean {
            val primary = primaryRelayForDigest(hash)
            return compatPoolSizes
                .filter { it in 1..relays.size }
                .all { n -> relays[modFromDigest(hash, n)] == primary }
        }

        fun primaryRelay(code: String): String = primaryRelayForDigest(sha256Digest(code))

        private fun receiveCandidatesForDigest(hash: ByteArray): List<String> {
            val out = ArrayList<String>(compatPoolSizes.size + 1)
            out.add(primaryRelayForDigest(hash))
            for (n in compatPoolSizes.asReversed()) {
                if (n in 1..relays.size) {
                    val candidate = relays[modFromDigest(hash, n)]
                    if (candidate !in out) out.add(candidate)
                }
            }
            return out
        }

        fun receiveCandidates(code: String): List<String> =
            receiveCandidatesForDigest(sha256Digest(code))

        private fun esmCandidatesWithFallback(hash: ByteArray, fallback: List<String>): List<String> {
            val out = ArrayList<String>(esmRelays.size + fallback.size)
            if (esmRelays.isNotEmpty()) {
                val start = modFromDigest(hash, esmRelays.size)
                for (offset in esmRelays.indices) {
                    val candidate = esmRelays[(start + offset) % esmRelays.size]
                    if (candidate !in out) out.add(candidate)
                }
            }
            for (candidate in fallback) {
                if (candidate !in out) out.add(candidate)
            }
            return out
        }

        fun easySendMeSendCandidates(code: String): List<String> {
            val hash = sha256Digest(code)
            return esmCandidatesWithFallback(hash, listOf(primaryRelayForDigest(hash)))
        }

        fun easySendMeReceiveCandidates(code: String): List<String> {
            val hash = sha256Digest(code)
            return esmCandidatesWithFallback(hash, receiveCandidatesForDigest(hash))
        }

        fun isCompatIntersectionCode(code: String): Boolean =
            isCompatIntersectionForDigest(sha256Digest(code))

        fun canSatisfyAllCompat(endpoint: String): Boolean {
            val minCompat = compatPoolSizes.filter { it in 1..relays.size }.minOrNull() ?: relays.size
            return relays.take(minCompat).any { it == endpoint }
        }
    }

    private val random=SecureRandom()
    private val wordLock=Any()
    @Volatile private var words=emptyList<String>()
    @Volatile private var wordSet=emptySet<String>()
    @Volatile private var pendingLoad:CountDownLatch?=null
    @Volatile private var currentPool = RelayPool()
    private val refreshing = AtomicBoolean(false)
    private val earlyRefreshLock = Any()
    private val lastEarlyRefreshElapsedMs = AtomicLong(Long.MIN_VALUE)
    fun ensureInitializedAsync(context:Context) {
        val appContext=context.applicationContext ?: context
        loadCachedPool(appContext)
        refreshRelaysAsync(appContext)
        if(words.isNotEmpty())return
        synchronized(wordLock) {
            if(words.isNotEmpty() || pendingLoad!=null)return
            val latch=CountDownLatch(1)
            pendingLoad=latch
            Thread {
                try {
                    val text=appContext.assets.open("google-english-no-swears.txt").bufferedReader().use{it.readText()}
                    initializeWordList(text)
                } finally {
                    pendingLoad=null
                    latch.countDown()
                }
            }.apply { isDaemon=true; name="DataBeam-wordlist"; start() }
        }
    }
    private fun awaitWordsLoaded() {
        if(words.isEmpty())pendingLoad?.await()
    }
    fun initializeWordList(text:String) {
        if(words.isNotEmpty())return
        val parsed=ArrayList<String>(7223)
        val set=HashSet<String>(10000)
        for(raw in text.lineSequence()) {
            val trimmed=raw.trim()
            if(trimmed.isNotEmpty()) {
                parsed.add(trimmed)
                set.add(trimmed)
            }
        }
        require(parsed.size==7223 && set.size==7223){"Invalid Croc word list"}
        synchronized(wordLock) {
            if(words.isEmpty()) {
                wordSet=set
                words=parsed
            }
        }
    }
    private fun isWordPhrase(value:String,count:Int=3):Boolean {
        awaitWordsLoaded()
        val dict=wordSet
        if(dict.isEmpty())return false
        if(count==1)return value in dict
        return value.indices.any{index->
            value[index]=='-' && value.take(index) in dict && isWordPhrase(value.substring(index+1),count-1)
        }
    }
    fun isRandomCode(code:String):Boolean {
        awaitWordsLoaded()
        val clean=code.trim().lowercase()
        if(clean.isEmpty() || wordSet.isEmpty())return false
        val base=if(clean.endsWith("-esm"))clean.dropLast(4) else clean
        return isWordPhrase(base,3)
    }
    private fun rawNewCode():String {
        awaitWordsLoaded()
        val dictionary=words
        check(dictionary.isNotEmpty()){"Croc word list is not loaded"}
        return List(3){dictionary[random.nextInt(dictionary.size)]}.joinToString("-")
    }
    fun newCode():String {
        val pool = currentPool
        var fallback: String? = null
        repeat(4096) {
            val code = rawNewCode()
            if (pool.isCompatIntersectionCode(code)) return code
            fallback = code
        }
        return fallback ?: rawNewCode()
    }
    fun compatIntersectionRelays(): List<String> {
        val pool = currentPool
        val minCompat = pool.compatPoolSizes.filter { it in 1..pool.relays.size }.minOrNull() ?: pool.relays.size
        return pool.relays.take(minCompat)
    }

    fun fastestCompatRelay(
        stopped: () -> Boolean,
        slowThresholdNs: Long = NetworkStatus.SLOW_PATH_PROBE_THRESHOLD_NS,
        onSlowPath: () -> Unit = { NetworkStatus.recordSlowPath() },
        connect: (String) -> Boolean = { endpoint -> tcpProbe(endpoint, stopped, TRANSFER_CONNECT_TIMEOUT_MS, { NetworkStatus.recordSlowPath() }) },
    ): String? {
        val candidates = compatIntersectionRelays()
        if (candidates.isEmpty() || stopped()) return null
        val pool = Executors.newFixedThreadPool(candidates.size.coerceIn(1, MAX_PROBE_THREADS))
        val completion = java.util.concurrent.ExecutorCompletionService<Pair<String?, Long>>(pool)
        try {
            candidates.forEach { endpoint ->
                completion.submit {
                    val startedNs = System.nanoTime()
                    val ok = runCatching { !stopped() && connect(endpoint) }.getOrDefault(false)
                    (if (ok) endpoint else null) to (System.nanoTime() - startedNs)
                }
            }
            // Scale the deadline with queued batches when capped at MAX_PROBE_THREADS:
            // pools of at most 16 candidates retain the single-wave 11.5s budget.
            val deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(transferPoolDeadlineMs(candidates.size))
            repeat(candidates.size) {
                if (stopped()) return null
                val remainingMs = TimeUnit.NANOSECONDS.toMillis(deadline - System.nanoTime())
                if (remainingMs <= 0L) return null
                val future = completion.poll(remainingMs, TimeUnit.MILLISECONDS) ?: return null
                val (winner, elapsedNs) = runCatching { future.get() }.getOrNull() ?: (null to 0L)
                if (winner != null) {
                    if (elapsedNs >= slowThresholdNs) onSlowPath()
                    return winner
                }
            }
            return null
        } finally {
            pool.shutdownNow()
        }
    }

    internal fun shouldPickFastestCrocRelay(
        action: String,
        mode: String,
        customRelay: String,
        oldCode: String,
    ): Boolean = action == "send" && mode == "Croc" && customRelay.isEmpty() && oldCode.isEmpty()

    fun newFastestCode(
        stopped: () -> Boolean = { false },
        fastestPicker: () -> String? = { fastestCompatRelay(stopped) },
    ): String {
        val fastest = fastestPicker()
        if (fastest != null) {
            return replacement("", fastest, easySendMe = false)
        }
        return newCode()
    }

    val relays: List<String> get() = currentPool.relays
    val esmRelays: List<String> get() = currentPool.esmRelays
    fun relay(code:String):String = currentPool.primaryRelay(code)
    fun receiveCandidates(code: String): List<String> = currentPool.receiveCandidates(code)
    fun easySendMeSendCandidates(code: String): List<String> = currentPool.easySendMeSendCandidates(code)
    fun easySendMeReceiveCandidates(code: String): List<String> = currentPool.easySendMeReceiveCandidates(code)

    internal fun isKnownPublicCrocRelay(raw: String, pool: RelayPool = currentPool): Boolean {
        val candidate = normalizeRelayForMatch(raw) ?: return false
        return (pool.relays + DEFAULT_RELAYS + listOf("croc.schollz.com:9009"))
            .mapNotNull(::normalizeRelayForMatch)
            .any { it == candidate }
    }

    internal fun isKnownPublicRelay(raw: String, pool: RelayPool = currentPool): Boolean {
        if (isKnownPublicCrocRelay(raw, pool)) return true
        val candidate = normalizeRelayForMatch(raw) ?: return false
        return pool.esmRelays
            .mapNotNull(::normalizeRelayForMatch)
            .any { it == candidate }
    }

    internal fun normalizeRelayForMatch(raw: String): String? {
        val (host, port) = splitCustomHostAndOptionalPort(raw).getOrNull() ?: return null
        val effectivePort = port ?: "9009"
        return if (':' in host) "[$host]:$effectivePort" else "$host:$effectivePort"
    }

    private fun splitCustomHostAndOptionalPort(raw: String): Result<Pair<String, String?>> {
        val trimmed = raw.trim().lowercase()
        if (trimmed.isEmpty()) return Result.failure(IllegalArgumentException("Enter a custom relay endpoint as host:port."))
        if ("://" in trimmed || '/' in trimmed || '\\' in trimmed || trimmed.any { it.isWhitespace() }) {
            return Result.failure(IllegalArgumentException("Enter relay as host:port without URL schemes or paths."))
        }
        if (trimmed.startsWith("[")) {
            val end = trimmed.indexOf(']')
            if (end <= 1) return Result.failure(IllegalArgumentException("Invalid IPv6 relay endpoint."))
            val host = trimmed.substring(1, end)
            val rest = trimmed.substring(end + 1)
            val port = if (rest.isEmpty()) null else {
                if (!rest.startsWith(":")) return Result.failure(IllegalArgumentException("Invalid port syntax after IPv6 address."))
                val p = rest.substring(1)
                val parsed = p.toIntOrNull()
                if (parsed == null || parsed !in 1..65535 || parsed.toString() != p) {
                    return Result.failure(IllegalArgumentException("Invalid relay port: $p"))
                }
                p
            }
            return Result.success(host to port)
        }
        val firstColon = trimmed.indexOf(':')
        val lastColon = trimmed.lastIndexOf(':')
        if (firstColon != lastColon) {
            return Result.failure(IllegalArgumentException("Wrap IPv6 relay addresses in brackets, e.g. [::1]:9009."))
        }
        if (lastColon < 0) return Result.success(trimmed to null)
        val host = trimmed.substring(0, lastColon)
        val p = trimmed.substring(lastColon + 1)
        val parsed = p.toIntOrNull()
        if (host.isEmpty() || parsed == null || parsed !in 1..65535 || parsed.toString() != p) {
            return Result.failure(IllegalArgumentException("Invalid relay port: $p"))
        }
        return Result.success(host to p)
    }

    fun validateCustomRelayEndpoint(raw: String): Result<String> {
        val split = splitCustomHostAndOptionalPort(raw)
        if (split.isFailure) return Result.failure(split.exceptionOrNull()!!)
        val (host, port) = split.getOrThrow()
        val effectivePort = port ?: return Result.failure(IllegalArgumentException("Enter relay as host:port (for example, 1.2.3.4:9109)."))
        val cleanHost = host.trim('[', ']')
        val isIp = RelayDns.isIpLiteral(cleanHost)
        val hostOk = isIp || (cleanHost.isNotEmpty() && cleanHost.length <= 253 &&
            !cleanHost.startsWith('.') && !cleanHost.endsWith('.') &&
            !cleanHost.startsWith('-') && !cleanHost.endsWith('-') &&
            ".." !in cleanHost &&
            cleanHost.all { it in 'a'..'z' || it in '0'..'9' || it == '.' || it == '-' })
        if (!hostOk) {
            return Result.failure(IllegalArgumentException("Invalid relay host: $host"))
        }
        return Result.success(if (':' in cleanHost) "[$cleanHost]:$effectivePort" else "$cleanHost:$effectivePort")
    }

    internal const val ESM_QUICK_PROBE_TIMEOUT_MS = 2_000L

    /**
     * Fast, slow-path-silent TCP pre-check for leading EasySendMe relay candidates.
     * Bounds DNS and TCP connect together under [deadlineNs].
     */
    fun quickProbeEsmRelay(
        endpoint: String,
        stopped: () -> Boolean,
        deadlineNs: Long,
    ): Boolean {
        val dnsRemainingMs = TimeUnit.NANOSECONDS.toMillis(deadlineNs - System.nanoTime())
        if (dnsRemainingMs <= 0L || stopped()) return false
        val executor = Executors.newSingleThreadExecutor { runnable ->
            Thread(runnable, "esm-quick-probe").apply { isDaemon = true }
        }
        val target = try {
            executor.submit(Callable {
                RelayDns.resolveEndpoint(endpoint, stopped = stopped, onDohSuccess = {})
            }).get(dnsRemainingMs, TimeUnit.MILLISECONDS)
        } catch (_: Throwable) {
            return false
        } finally {
            executor.shutdownNow()
        }
        if (stopped()) return false
        val connectRemainingMs = TimeUnit.NANOSECONDS.toMillis(deadlineNs - System.nanoTime())
        if (connectRemainingMs <= 0L) return false
        val (host, port) = RelayDns.parseEndpoint(target) ?: return false
        val cleanHost = host.trim('[', ']')
        if (!RelayDns.isIpLiteral(cleanHost)) return false
        val portNum = port.toIntOrNull() ?: return false
        return runCatching {
            Socket().use { socket ->
                socket.connect(InetSocketAddress(cleanHost, portNum), connectRemainingMs.toInt())
            }
            true
        }.getOrDefault(false)
    }

    /**
     * Diagnostics-only TCP probe: resolves DNS first (with [onDohFallback] so a Settings click
     * can stay silent about slow links), then measures only the TCP connect handshake (1-RTT)
     * inside [connectTimeoutMs]. Returns elapsed nanoseconds or `null` when unreachable.
     */
    private fun tcpProbeTimed(
        endpoint: String,
        stopped: () -> Boolean,
        connectTimeoutMs: Int,
        onDohFallback: () -> Unit,
    ): Long? {
        val target = RelayDns.resolveEndpoint(endpoint, stopped = stopped, onDohSuccess = onDohFallback)
        val (host, port) = RelayDns.parseEndpoint(target) ?: return null
        val portNum = port.toIntOrNull() ?: return null
        return runCatching {
            val startedNs = System.nanoTime()
            Socket().use { socket ->
                socket.connect(InetSocketAddress(host, portNum), connectTimeoutMs)
            }
            System.nanoTime() - startedNs
        }.getOrNull()
    }

    private fun tcpProbe(
        endpoint: String,
        stopped: () -> Boolean,
        connectTimeoutMs: Int,
        onDohFallback: () -> Unit,
    ): Boolean = tcpProbeTimed(endpoint, stopped, connectTimeoutMs, onDohFallback) != null

    fun checkCustomRelayTimed(
        rawEndpoint: String,
        stopped: () -> Boolean = { false },
        timeoutMs: Int = 3000,
        onDohFallback: () -> Unit = { NetworkStatus.recordSlowPath() },
    ): Result<Long?> {
        val validated = validateCustomRelayEndpoint(rawEndpoint)
        if (validated.isFailure) return Result.failure(validated.exceptionOrNull()!!)
        val endpoint = validated.getOrThrow()
        val elapsedNs = tcpProbeTimed(endpoint, stopped, timeoutMs, onDohFallback)
        return Result.success(elapsedNs?.let { TimeUnit.NANOSECONDS.toMillis(it) })
    }

    fun checkCustomRelay(
        rawEndpoint: String,
        stopped: () -> Boolean = { false },
        timeoutMs: Int = 3000,
        onDohFallback: () -> Unit = { NetworkStatus.recordSlowPath() },
    ): Result<Boolean> =
        checkCustomRelayTimed(rawEndpoint, stopped = stopped, timeoutMs = timeoutMs, onDohFallback = onDohFallback)
            .map { it != null }

    /** Settings "Check" for a saved custom relay: tolerant timeout, no slow-path recording. */
    fun checkCustomRelayForSettings(rawEndpoint: String, stopped: () -> Boolean = { false }): Result<Boolean> =
        checkCustomRelayForSettingsTimed(rawEndpoint, stopped = stopped).map { it != null }

    /** Settings "Check" for a saved custom relay with connect time in ms (`null` when unreachable). */
    fun checkCustomRelayForSettingsTimed(rawEndpoint: String, stopped: () -> Boolean = { false }): Result<Long?> =
        checkCustomRelayTimed(
            rawEndpoint,
            stopped = stopped,
            timeoutMs = CHECK_CONNECT_TIMEOUT_MS,
            onDohFallback = {},
        )

    /**
     * Save-time password verification for custom Croc relays (desktop parity: see
     * `verify_custom_croc_relay_password` in backend.rs). A TCP check cannot tell a
     * wrong relay password from a right one, so this runs the bundled Croc engine
     * in receive mode against a throwaway room: a wrong password makes the relay
     * answer `bad password` and the process exits, while a correct one joins the
     * room and reaches `waiting for sender...`, which we take as the verdict and
     * stop the probe. A data port (any relay port after the first) completes the
     * same handshake but answers banner `ok` instead of the control port's
     * numeric data-port list, so it is rejected as not-a-control-port even with
     * the correct password. The 20s deadline only bounds unreachable relays.
     */
    internal const val RELAY_PASSWORD_VERIFY_TIMEOUT_MS = 20_000L

    internal enum class RelayPasswordVerification { VERIFIED, BAD_PASSWORD, NOT_CONTROL_PORT, COULD_NOT_VERIFY }

    internal fun classifyRelayPasswordProbe(output: String, exited: Boolean): RelayPasswordVerification {
        val lower = output.lowercase()
        if ("bad password" in lower) return RelayPasswordVerification.BAD_PASSWORD
        // Control-vs-data port: with DATABEAM_CROC_PROBE_BANNER=1 the engine emits
        // the control handshake banner. A control port answers with its numeric
        // data-port list (e.g. "9010,9011,9012"); a data port answers "ok" because
        // only the first relay port carries the banner. Both complete the password
        // handshake, so without this check a data port would verify and then fail
        // every transfer ("dial tcp: lookup tcp/ok: unknown port").
        val banner = output.lines()
            .lastOrNull { it.trim().startsWith("DATABEAM_RELAY_BANNER ") }
            ?.trim()?.removePrefix("DATABEAM_RELAY_BANNER ")?.trim()
        if (banner != null) {
            val isPortList = banner.isNotEmpty() && banner.split(',').all { part ->
                part.trim().toIntOrNull()?.let { it in 1..65535 } == true
            }
            if (!isPortList) return RelayPasswordVerification.NOT_CONTROL_PORT
        }
        // `waiting for sender...` is only printed after the relay control
        // connection (password handshake + room join) has succeeded, so it proves
        // acceptance immediately. The probe always passes `--no-local`, which
        // disables the LAN-discovery goroutine that prints the optimistic
        // `looking for sender...` line in parallel with dialing, before any
        // verdict exists — that line is never accepted as proof.
        if (!exited && "waiting for sender" in lower) return RelayPasswordVerification.VERIFIED
        return RelayPasswordVerification.COULD_NOT_VERIFY
    }

    internal fun relayPasswordVerifyError(
        verdict: RelayPasswordVerification,
        output: String,
        exited: Boolean,
        password: String,
        timeoutMs: Long = RELAY_PASSWORD_VERIFY_TIMEOUT_MS,
    ): String =
        when (verdict) {
            RelayPasswordVerification.VERIFIED -> ""
            RelayPasswordVerification.BAD_PASSWORD ->
                "Relay rejected this password. Check the relay password and try again."
            RelayPasswordVerification.NOT_CONTROL_PORT ->
                "This appears to be a relay data port, not the control port. Enter the relay control port (the first relay port, e.g. :9009), not a data port."
            RelayPasswordVerification.COULD_NOT_VERIFY -> {
                if (!exited) {
                    val secs = (timeoutMs / 1000L).coerceAtLeast(1L)
                    "Could not verify the relay password within $secs seconds. Check the address and network, then try again."
                } else {
                    var tail = output.lines().lastOrNull { it.isNotBlank() }?.trim().orEmpty()
                    if (password.isNotEmpty()) tail = tail.replace(password, "•••")
                    if (tail.length > 140) tail = tail.take(140)
                    if (tail.isEmpty()) {
                        "Could not verify the relay password: the relay closed the connection. Check the address and network, then try again."
                    } else {
                        "Could not verify the relay password. Last relay response: $tail"
                    }
                }
            }
        }

    internal fun redactCrocPassFlag(line: String): String {
        if (!line.contains("--pass")) return line
        val out = StringBuilder(line.length)
        var i = 0
        while (i < line.length) {
            val atWordStart = i == 0 || line[i - 1].isWhitespace()
            if (atWordStart && line.startsWith("--pass", startIndex = i)) {
                val afterFlag = i + 6
                if (afterFlag < line.length && (line[afterFlag] == '=' || line[afterFlag].isWhitespace())) {
                    out.append("--pass")
                    var j = afterFlag
                    if (line[j] == '=') {
                        out.append('=')
                        j++
                    } else {
                        while (j < line.length && line[j].isWhitespace()) {
                            out.append(line[j])
                            j++
                        }
                    }
                    if (j < line.length) {
                        when (line[j]) {
                            '\'' -> {
                                j++
                                while (j < line.length && line[j] != '\'') j++
                                if (j < line.length) j++
                            }
                            '"' -> {
                                j++
                                while (j < line.length) {
                                    if (line[j] == '\\' && j + 1 < line.length) {
                                        j += 2
                                        continue
                                    }
                                    if (line[j] == '"') {
                                        j++
                                        break
                                    }
                                    j++
                                }
                            }
                            else -> while (j < line.length && !line[j].isWhitespace()) j++
                        }
                        out.append("[redacted]")
                    }
                    i = j
                    continue
                }
            }
            out.append(line[i])
            i++
        }
        return out.toString()
    }

    fun verifyCustomRelayPassword(
        rawEndpoint: String,
        passwordRaw: String,
        binaryPath: String,
        workDir: File,
        homeDir: File,
        timeoutMs: Long = RELAY_PASSWORD_VERIFY_TIMEOUT_MS,
        stopped: () -> Boolean = { false },
    ): Result<Unit> {
        val validated = validateCustomRelayEndpoint(rawEndpoint)
        if (validated.isFailure) return Result.failure(validated.exceptionOrNull()!!)
        val endpoint = validated.getOrThrow()
        val password = passwordRaw.trim()
        if (binaryPath.isBlank()) {
            return Result.failure(IllegalArgumentException("Croc engine is unavailable, so the relay password cannot be verified."))
        }
        val outDir = File(workDir, "relay-verify-" + java.util.UUID.randomUUID().toString().take(12))
        if (!outDir.mkdirs() && !outDir.isDirectory) {
            return Result.failure(IllegalArgumentException("Could not verify the relay password: cannot create a temporary folder."))
        }
        try {
            val emptyInput = File(outDir, "empty").apply { createNewFile() }
            // Shared argv/env contract only: this probe still owns its own
            // process, stdin, cwd, reader, deadline, and kill path below.
            val args = CrocCommand.baseArgs(binaryPath, endpoint, password)
            // `--no-local` (receive-side, patched engine) skips LAN discovery and
            // the local-probe stage for every endpoint form, single-label hosts
            // included, so `waiting for sender...` is reached only after the
            // password handshake and room join succeed.
            args.add("--no-local")
            args.addAll(listOf("--out", outDir.absolutePath))
            // Banner emission is probe-only env, set on the builder below.
            val command = listOf("/system/bin/sh", "-c", "exec \"$@\"", "databeam-croc-verify") + args
            val builder = ProcessBuilder(command)
                .directory(outDir)
                .redirectInput(emptyInput)
                .redirectErrorStream(true)
            CrocCommand.applyBaseEnvironment(
                builder.environment(),
                secret = "verifyprobe-" + java.util.UUID.randomUUID().toString().take(8),
                relayPassword = password,
                homeDir = homeDir,
                tmpDir = workDir,
            )
            // Ask the engine to report the handshake banner so the classifier can
            // reject data ports (banner "ok") even when the password is correct.
            builder.environment()["DATABEAM_CROC_PROBE_BANNER"] = "1"
            val process = try {
                builder.start()
            } catch (err: Exception) {
                return Result.failure(IllegalArgumentException("Could not verify the relay password: ${err.message ?: "could not start Croc"}"))
            }
            val chunks = java.util.concurrent.LinkedBlockingQueue<String>(64)
            val reader = Thread {
                try {
                    val buffer = ByteArray(4096)
                    while (true) {
                        val count = process.inputStream.read(buffer)
                        if (count <= 0) break
                        if (!chunks.offer(String(buffer, 0, count, Charsets.UTF_8))) {
                            chunks.poll()
                            chunks.offer(String(buffer, 0, count, Charsets.UTF_8))
                        }
                    }
                } catch (_: Exception) {
                }
            }
            reader.isDaemon = true
            reader.start()
            val maxOutputChars = 64 * 1024
            val output = StringBuilder()
            var seenBadPassword = false
            var seenWaiting = false
            val deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(timeoutMs)
            var exited = false
            while (System.nanoTime() < deadline && !stopped()) {
                val chunk = chunks.poll(100, TimeUnit.MILLISECONDS)
                if (chunk != null) {
                    val overlap = output.substring((output.length - 32).coerceAtLeast(0))
                    output.append(chunk)
                    if (output.length > maxOutputChars) {
                        output.delete(0, output.length - maxOutputChars)
                    }
                    val scanLower = (overlap + chunk).lowercase()
                    if ("bad password" in scanLower) seenBadPassword = true
                    if ("waiting for sender" in scanLower) seenWaiting = true
                }
                if (seenBadPassword) break
                if (seenWaiting && process.isAlive) break
                if (!process.isAlive) {
                    exited = true
                    break
                }
            }
            if (!exited) exited = !process.isAlive
            // Drain whatever the reader already produced before classifying.
            if (!seenBadPassword) Thread.sleep(100)
            while (true) {
                val chunk = chunks.poll() ?: break
                output.append(chunk)
                if (output.length > maxOutputChars) {
                    output.delete(0, output.length - maxOutputChars)
                }
            }
            val text = output.toString()
            val verdict = classifyRelayPasswordProbe(text, exited)
            if (process.isAlive) {
                process.destroy()
                if (!process.waitFor(2, TimeUnit.SECONDS)) process.destroyForcibly()
            }
            reader.join(1_000)
            if (stopped()) {
                return Result.failure(IllegalArgumentException("Relay password verification cancelled."))
            }
            return if (verdict == RelayPasswordVerification.VERIFIED) {
                Result.success(Unit)
            } else {
                Result.failure(IllegalArgumentException(relayPasswordVerifyError(verdict, text, exited, password, timeoutMs)))
            }
        } catch (err: Exception) {
            return Result.failure(IllegalArgumentException("Could not verify the relay password: ${err.message ?: "verification failed"}"))
        } finally {
            runCatching { outDir.deleteRecursively() }
        }
    }

    internal fun sha256Digest(code: String): ByteArray =
        MessageDigest.getInstance("SHA-256").digest(code.toByteArray(Charsets.UTF_8))

    internal fun modFromDigest(hash: ByteArray, modulo: Int): Int =
        hash.fold(0) { acc, b -> (acc * 256 + (b.toInt() and 0xFF)) % modulo }

    internal fun validateEndpoint(raw: String): String {
        val trimmed = raw.trim().lowercase()
        val split = trimmed.lastIndexOf(':')
        require(split > 0 && split < trimmed.length - 1) { "Relay endpoint missing port: $raw" }
        val host = trimmed.substring(0, split)
        val portStr = trimmed.substring(split + 1)
        val port = portStr.toIntOrNull() ?: error("Invalid relay port: $portStr")
        require(port in 1..65535 && port.toString() == portStr) { "Invalid relay port: $portStr" }
        require(
            host.isNotEmpty() &&
                host.length <= 253 &&
                '.' in host &&
                !host.startsWith('.') &&
                !host.endsWith('.') &&
                !host.startsWith('-') &&
                !host.endsWith('-') &&
                ".." !in host &&
                host.all { it in 'a'..'z' || it in '0'..'9' || it == '.' || it == '-' },
        ) { "Invalid relay host: $host" }
        require(
            host != "localhost" &&
                !host.endsWith(".localhost") &&
                !host.endsWith(".local") &&
                !NetworkStatus.isPrivateOrLocalRelayHost(host) &&
                !isDisallowedIpv4Literal(host),
        ) { "Local/private relay host disallowed: $host" }
        return "$host:$port"
    }

    private fun isDisallowedIpv4Literal(host: String): Boolean {
        val parts = host.split('.')
        if (parts.size != 4 || parts.any { it.isEmpty() || it.any { c -> c !in '0'..'9' } }) return false
        val octets = parts.map { it.toIntOrNull() ?: return false }
        if (octets.any { it !in 0..255 }) return false
        val a = octets[0]
        val b = octets[1]
        if (a == 0 || a == 10 || a == 127) return true
        if (a == 169 && b == 254) return true
        if (a == 172 && b in 16..31) return true
        if (a == 192 && b == 168) return true
        if (a == 100 && b in 64..127) return true
        if (a >= 224) return true
        return runCatching {
            val addr = InetAddress.getByName(host)
            addr.isAnyLocalAddress || addr.isLoopbackAddress || addr.isSiteLocalAddress || addr.isLinkLocalAddress || addr.isMulticastAddress
        }.getOrDefault(true)
    }

    internal fun parseManifest(raw: String): RelayPool {
        require(raw.toByteArray(Charsets.UTF_8).size <= MAX_MANIFEST_BYTES) { "Relay manifest exceeds size limit" }
        val json = JSONObject(raw)
        val version = json.getInt("version")
        require(version == 1) { "Unsupported relay manifest version: $version" }
        val revision = if (json.has("revision")) json.getLong("revision") else DEFAULT_REVISION
        val rawRelays = json.getJSONArray("relays")
        require(rawRelays.length() in 1..MAX_RELAYS) { "Relay pool size out of range" }
        val relays = ArrayList<String>(rawRelays.length())
        val seen = HashSet<String>(rawRelays.length())
        for (i in 0 until rawRelays.length()) {
            val valid = validateEndpoint(rawRelays.getString(i))
            require(seen.add(valid)) { "Duplicate relay endpoint: $valid" }
            relays.add(valid)
        }
        fun optRangedInt(key: String): Int? =
            if (json.has(key) && !json.isNull(key)) {
                json.getInt(key).also { require(it in 1..MAX_RELAYS) { "Relay $key out of range" } }
            } else null
        val minCompatPoolSize = optRangedInt("min_compat_pool_size")
        val prevPoolSize = optRangedInt("prev_pool_size")
        val minFloor = minCompatPoolSize ?: 1
        val compatRaw = json.optJSONArray("compat_pool_sizes")
        val compat = if (compatRaw != null) {
            (0 until compatRaw.length())
                .map { compatRaw.getInt(it) }
                .filter { it in minFloor..relays.size }
                .distinct()
                .sorted()
        } else {
            emptyList()
        }.ifEmpty {
            when {
                minCompatPoolSize != null -> compatPoolSizesWithMin(relays.size, minCompatPoolSize)
                prevPoolSize != null -> compatPoolSizesForPrev(relays.size, prevPoolSize)
                else -> defaultCompatPoolSizes(relays.size)
            }
        }
        val overridePublicRelays = json.optBoolean("override_public_relays", false)
        val esmRelays = ArrayList<String>()
        val rawEsm = json.optJSONArray("esm_relays")
        if (rawEsm != null) {
            require(rawEsm.length() <= MAX_ESM_RELAYS) { "ESM relay pool size out of range" }
            val seenEsm = HashSet<String>()
            for (i in 0 until rawEsm.length()) {
                val valid = validateEndpoint(rawEsm.getString(i))
                require(seenEsm.add(valid)) { "Duplicate ESM relay endpoint: $valid" }
                esmRelays.add(valid)
            }
        }
        val esmRevision = if (json.has("esm_revision")) json.optLong("esm_revision", revision) else revision
        return RelayPool(
            version = version,
            revision = revision,
            relays = relays,
            compatPoolSizes = compat,
            overridePublicRelays = overridePublicRelays,
            minCompatPoolSize = minCompatPoolSize,
            prevPoolSize = prevPoolSize,
            esmRelays = esmRelays,
            esmRevision = esmRevision,
        )
    }

    private fun defaultCompatPoolSizes(poolLen: Int): List<Int> =
        if (poolLen <= 8) compatPoolSizesWithMin(poolLen, null) else listOf(poolLen - 1, poolLen)

    private fun compatPoolSizesForPrev(poolLen: Int, prev: Int): List<Int> =
        if (prev in 1 until poolLen) listOf(prev, poolLen) else listOf(poolLen)

    private fun resolveDohCompat(
        current: RelayPool?,
        dns: RelayPool,
        freshMinCompat: Int?,
        freshPrevPool: Int?,
        leavingOverride: Boolean,
    ): Pair<List<Int>, Int?> {
        val dnsLen = dns.relays.size
        if (freshMinCompat != null) {
            return compatPoolSizesWithMin(dnsLen, freshMinCompat) to (freshPrevPool ?: current?.prevPoolSize)
        }
        val prev = when {
            freshPrevPool != null -> freshPrevPool
            !leavingOverride && current != null && current.relays.size != dnsLen -> current.relays.size
            leavingOverride -> null
            else -> current?.prevPoolSize
        }
        val compat = if (prev != null) compatPoolSizesForPrev(dnsLen, prev) else dns.compatPoolSizes
        return compat to prev
    }

    private fun compatPoolSizesWithMin(poolLen: Int, minCompat: Int?): List<Int> {
        val floor = (minCompat ?: 4).coerceAtLeast(1)
        return if (poolLen >= floor) (floor..poolLen).toList() else listOf(poolLen)
    }

    internal fun unquoteDnsTxt(raw: String): String {
        val trimmed = raw.trim()
        if (!trimmed.startsWith('"')) return trimmed
        val out = StringBuilder(trimmed.length)
        var inQuotes = false
        var escaped = false
        for (ch in trimmed) {
            when {
                escaped -> { out.append(ch); escaped = false }
                ch == '\\' && inQuotes -> escaped = true
                ch == '"' -> inQuotes = !inQuotes
                inQuotes -> out.append(ch)
            }
        }
        return out.toString()
    }

    internal fun parseDnsTxtPool(txtRecord: String, minRevision: Long = DEFAULT_REVISION): RelayPool {
        val clean = unquoteDnsTxt(txtRecord)
        var version: String? = null
        var rawRelays: String? = null
        for (part in clean.split(';')) {
            val trimmed = part.trim()
            if (trimmed.isEmpty()) continue
            val idx = trimmed.indexOf('=')
            if (idx <= 0) continue
            val key = trimmed.substring(0, idx).trim().lowercase()
            val value = trimmed.substring(idx + 1).trim()
            when (key) {
                "v" -> version = value
                "relays" -> rawRelays = value
            }
        }
        require(version == "croc1") { "Unsupported Croc DNS directory version: $version" }
        val relaysText = requireNotNull(rawRelays) { "Croc DNS directory missing relays" }
        val relays = ArrayList<String>()
        val seen = HashSet<String>()
        for (entry in relaysText.split(',')) {
            val trimmed = entry.trim()
            if (trimmed.isEmpty()) continue
            require(relays.size < MAX_RELAYS) { "Relay pool size out of range" }
            val valid = validateEndpoint(trimmed)
            require(seen.add(valid)) { "Duplicate relay endpoint: $valid" }
            relays.add(valid)
        }
        require(relays.isNotEmpty()) { "Relay pool is empty" }
        return RelayPool(
            version = 1,
            revision = maxOf(minRevision, DEFAULT_REVISION),
            relays = relays,
            compatPoolSizes = defaultCompatPoolSizes(relays.size),
        )
    }

    internal fun parseDohTxtResponse(rawJson: String, minRevision: Long = DEFAULT_REVISION): RelayPool {
        require(rawJson.toByteArray(Charsets.UTF_8).size <= MAX_MANIFEST_BYTES) { "DoH DNS response exceeds size limit" }
        val answers = JSONObject(rawJson).optJSONArray("Answer") ?: error("DoH response missing Answer")
        var lastError: Throwable? = null
        for (i in 0 until answers.length()) {
            val entry = answers.optJSONObject(i) ?: continue
            if (entry.optInt("type") != 16) continue
            val parsed = runCatching { parseDnsTxtPool(entry.optString("data"), minRevision) }
            if (parsed.isSuccess) return parsed.getOrThrow()
            lastError = parsed.exceptionOrNull()
        }
        throw lastError ?: IllegalArgumentException("DoH response contained no valid Croc relay TXT record")
    }

    private fun serializeManifest(pool: RelayPool): String = JSONObject()
        .put("version", pool.version)
        .put("revision", pool.revision)
        .put("override_public_relays", pool.overridePublicRelays)
        .apply { pool.minCompatPoolSize?.let { put("min_compat_pool_size", it) } }
        .apply { pool.prevPoolSize?.let { put("prev_pool_size", it) } }
        .put("relays", org.json.JSONArray(pool.relays))
        .put("compat_pool_sizes", org.json.JSONArray(pool.compatPoolSizes))
        .put("esm_relays", org.json.JSONArray(pool.esmRelays))
        .put("esm_revision", pool.esmRevision)
        .toString()

    internal fun shouldFetchManifest(checkedAtWallMs: Long, retryAfterElapsedMs: Long, nowWallMs: Long, nowElapsedMs: Long): Boolean {
        if (retryAfterElapsedMs > nowElapsedMs) return false
        if (checkedAtWallMs <= 0L || nowWallMs < checkedAtWallMs) return true
        return nowWallMs - checkedAtWallMs >= CHECK_INTERVAL_MS
    }

    internal fun shouldFetchManifestWall(checkedAtWallMs: Long, retryAfterWallMs: Long, nowWallMs: Long): Boolean {
        if (retryAfterWallMs > nowWallMs && retryAfterWallMs - nowWallMs <= RETRY_INTERVAL_MS * 2) return false
        if (checkedAtWallMs <= 0L || nowWallMs < checkedAtWallMs) return true
        return nowWallMs - checkedAtWallMs >= CHECK_INTERVAL_MS
    }

    private val poolLock = Any()

    private fun loadCachedPool(context: Context) {
        val prefs = context.getSharedPreferences(PREFS_NAME, 0)
        val raw = prefs.getString(KEY_MANIFEST, null) ?: return
        val pool = runCatching { parseManifest(raw) }.getOrNull() ?: return
        synchronized(poolLock) {
            if (pool.revision < DEFAULT_REVISION) return
            val current = currentPool
            val nextPublic = pool.revision >= current.revision
            val nextEsm = pool.esmRevision >= current.esmRevision
            if (!nextPublic && !nextEsm) return
            currentPool = if (nextPublic && nextEsm) pool else current.copy(
                version = if (nextPublic) pool.version else current.version,
                revision = if (nextPublic) pool.revision else current.revision,
                relays = if (nextPublic) pool.relays else current.relays,
                compatPoolSizes = if (nextPublic) pool.compatPoolSizes else current.compatPoolSizes,
                overridePublicRelays = if (nextPublic) pool.overridePublicRelays else current.overridePublicRelays,
                minCompatPoolSize = if (nextPublic) pool.minCompatPoolSize else current.minCompatPoolSize,
                prevPoolSize = if (nextPublic) pool.prevPoolSize else current.prevPoolSize,
                esmRelays = if (nextEsm) pool.esmRelays else current.esmRelays,
                esmRevision = if (nextEsm) pool.esmRevision else current.esmRevision,
            )
        }
    }

    internal fun shouldRunEarlyRefresh(
        lastAttemptElapsedMs: Long,
        nowElapsedMs: Long,
        cooldownMs: Long = EARLY_REFRESH_COOLDOWN_MS,
    ): Boolean = lastAttemptElapsedMs == Long.MIN_VALUE || nowElapsedMs - lastAttemptElapsedMs >= cooldownMs

    internal fun mergePoolSources(
        dnsPool: RelayPool,
        manifestPool: RelayPool,
        current: RelayPool? = null,
    ): RelayPool {
        val currentRev = current?.revision ?: 0L
        val freshManifest = manifestPool.revision >= currentRev
        val (overridePublic, minCompat, prevSize, publicRelays, publicCompat) = when {
            freshManifest && manifestPool.overridePublicRelays ->
                Quint(true, manifestPool.minCompatPoolSize, manifestPool.prevPoolSize, manifestPool.relays, manifestPool.compatPoolSizes)
            !freshManifest && current?.overridePublicRelays == true ->
                Quint(true, current.minCompatPoolSize, current.prevPoolSize, current.relays, current.compatPoolSizes)
            else -> {
                val minC = if (freshManifest) manifestPool.minCompatPoolSize else current?.minCompatPoolSize
                val manifestPrev = if (freshManifest) manifestPool.prevPoolSize else null
                val (compat, prev) = resolveDohCompat(current, dnsPool, minC, manifestPrev, current?.overridePublicRelays == true)
                Quint(false, minC, prev, dnsPool.relays, compat)
            }
        }
        // Desktop parity (merge_pool_sources in croc_relays.rs): the manifest ESM
        // pool wins iff its revision is at least the current ESM revision. The DNS
        // pool carries no ESM relays (its esmRevision is a synthetic default), so
        // it must not veto a newer manifest ESM pool or bump esmRevision while
        // retaining stale relays. With no current pool, fall back to the DNS
        // pool's ESM fields as the baseline.
        val currentEsmRev = current?.esmRevision ?: dnsPool.esmRevision
        val useManifestEsm = manifestPool.esmRevision >= currentEsmRev
        val chosenEsmRev = if (useManifestEsm) manifestPool.esmRevision else currentEsmRev
        // Keep public revision strictly independent from esmRevision (A4).
        val nextRev = if (freshManifest) {
            maxOf(dnsPool.revision, manifestPool.revision)
        } else {
            maxOf(dnsPool.revision, currentRev)
        }
        return RelayPool(
            version = dnsPool.version,
            revision = nextRev,
            relays = publicRelays,
            compatPoolSizes = publicCompat,
            overridePublicRelays = overridePublic,
            minCompatPoolSize = minCompat,
            prevPoolSize = prevSize,
            esmRelays = if (useManifestEsm) manifestPool.esmRelays else (current?.esmRelays ?: dnsPool.esmRelays),
            esmRevision = chosenEsmRev,
        )
    }

    private data class Quint<A, B, C, D, E>(val a: A, val b: B, val c: C, val d: D, val e: E)

    private fun fetchAndParsePool(minRevision: Long): Pair<RelayPool, String> {
        val dnsResult = java.util.concurrent.atomic.AtomicReference<Result<RelayPool>?>(null)
        val manifestResult = java.util.concurrent.atomic.AtomicReference<Result<RelayPool>?>(null)
        val latch = CountDownLatch(2)
        Thread {
            dnsResult.set(runCatching { fetchDnsTxtPool(minRevision) })
            latch.countDown()
        }.apply { isDaemon = true; start() }
        Thread {
            manifestResult.set(runCatching { parseManifest(fetchManifestRaw()) })
            latch.countDown()
        }.apply { isDaemon = true; start() }
        latch.await(16, TimeUnit.SECONDS)
        val dnsRes = dnsResult.get()
        val manifestRes = manifestResult.get()
        val dns = dnsRes?.getOrNull()
        val manifest = manifestRes?.getOrNull()
        val current = currentPool
        return when {
            dns != null && manifest != null -> {
                val merged = mergePoolSources(dns, manifest, current)
                merged to serializeManifest(merged)
            }
            dns != null -> {
                // Keep cached/default esmRelays and any active emergency public override when manifest fails.
                val (relays, compat, prevSize) = if (current.overridePublicRelays) {
                    Triple(current.relays, current.compatPoolSizes, current.prevPoolSize)
                } else {
                    val (resolvedCompat, resolvedPrev) = resolveDohCompat(current, dns, current.minCompatPoolSize, null, false)
                    Triple(dns.relays, resolvedCompat, resolvedPrev)
                }
                val merged = dns.copy(
                    revision = maxOf(dns.revision, current.revision),
                    relays = relays,
                    compatPoolSizes = compat,
                    overridePublicRelays = current.overridePublicRelays,
                    minCompatPoolSize = current.minCompatPoolSize,
                    prevPoolSize = prevSize,
                    esmRelays = current.esmRelays,
                    esmRevision = current.esmRevision,
                )
                merged to serializeManifest(merged)
            }
            manifest != null -> {
                val useManifestPublic = manifest.revision >= current.revision
                val useManifestEsm = manifest.esmRevision >= current.esmRevision
                // Keep public revision strictly independent from esmRevision (A4).
                val merged = RelayPool(
                    version = manifest.version,
                    revision = maxOf(manifest.revision, current.revision),
                    relays = if (useManifestPublic) manifest.relays else current.relays,
                    compatPoolSizes = if (useManifestPublic) manifest.compatPoolSizes else current.compatPoolSizes,
                    overridePublicRelays = if (useManifestPublic) manifest.overridePublicRelays else current.overridePublicRelays,
                    minCompatPoolSize = if (useManifestPublic) manifest.minCompatPoolSize else current.minCompatPoolSize,
                    prevPoolSize = if (useManifestPublic) manifest.prevPoolSize else current.prevPoolSize,
                    esmRelays = if (useManifestEsm) manifest.esmRelays else current.esmRelays,
                    esmRevision = if (useManifestEsm) manifest.esmRevision else current.esmRevision,
                )
                merged to serializeManifest(merged)
            }
            else -> {
                val err = dnsRes?.exceptionOrNull() ?: manifestRes?.exceptionOrNull()
                throw (err ?: IllegalStateException("Croc relay directory fetch failed"))
            }
        }
    }

    private fun applyAndPersistPool(
        prefs: android.content.SharedPreferences,
        pool: RelayPool,
        rawToPersist: String,
        nowWallMs: Long,
    ): Boolean = synchronized(poolLock) {
        if (pool.revision < DEFAULT_REVISION ||
            pool.revision < currentPool.revision ||
            (pool.revision == currentPool.revision && pool.esmRevision < currentPool.esmRevision)
        ) {
            return@synchronized false
        }
        val changed = currentPool != pool
        currentPool = pool
        prefs.edit()
            .putString(KEY_MANIFEST, rawToPersist)
            .putLong(KEY_CHECKED_AT_WALL_MS, nowWallMs)
            .putLong(KEY_RETRY_AFTER_WALL_MS, 0L)
            .apply()
        changed
    }

    fun refreshRelaysAsync(context: Context) {
        val appContext = context.applicationContext ?: context
        val prefs = appContext.getSharedPreferences(PREFS_NAME, 0)
        val checkedAt = prefs.getLong(KEY_CHECKED_AT_WALL_MS, 0L)
        val retryAfterWall = prefs.getLong(KEY_RETRY_AFTER_WALL_MS, 0L)
        val nowWall = System.currentTimeMillis()
        if (!shouldFetchManifestWall(checkedAt, retryAfterWall, nowWall)) return
        if (!refreshing.compareAndSet(false, true)) return
        Thread {
            try {
                val minRev = maxOf(currentPool.revision, DEFAULT_REVISION)
                val (pool, rawToPersist) = fetchAndParsePool(minRev)
                applyAndPersistPool(prefs, pool, rawToPersist, System.currentTimeMillis())
            } catch (_: Exception) {
                prefs.edit()
                    .putLong(KEY_RETRY_AFTER_WALL_MS, System.currentTimeMillis() + RETRY_INTERVAL_MS)
                    .apply()
            } finally {
                refreshing.set(false)
            }
        }.apply { isDaemon = true; name = "DataBeam-croc-relays"; start() }
    }

    /**
     * Forces an early DoH/manifest relay-pool refresh when a public-relay receive hits a mismatch
     * or not-found failure, subject to a 5-minute cooldown; returns true when the pool changed.
     */
    fun refreshRelaysOnReceiveFailure(context: Context): Boolean =
        refreshRelaysOnReceiveFailureWith(
            context = context,
            elapsedNow = { SystemClock.elapsedRealtime() },
            wallNow = { System.currentTimeMillis() },
            fetcher = ::fetchAndParsePool,
        )

    fun refreshRelaysOnReceiveFailureAsync(context: Context) {
        val appContext = context.applicationContext ?: context
        Thread {
            refreshRelaysOnReceiveFailure(appContext)
        }.apply { isDaemon = true; name = "DataBeam-croc-relays-early"; start() }
    }

    internal fun refreshRelaysOnReceiveFailureWith(
        context: Context,
        elapsedNow: () -> Long,
        wallNow: () -> Long,
        fetcher: (Long) -> Pair<RelayPool, String>,
    ): Boolean {
        val appContext = context.applicationContext ?: context
        synchronized(earlyRefreshLock) {
            val nowElapsed = elapsedNow()
            if (!shouldRunEarlyRefresh(lastEarlyRefreshElapsedMs.get(), nowElapsed)) {
                return false
            }
            if (!refreshing.compareAndSet(false, true)) {
                return false
            }
            lastEarlyRefreshElapsedMs.set(nowElapsed)
        }
        val prefs = appContext.getSharedPreferences(PREFS_NAME, 0)
        return try {
            val minRev = maxOf(currentPool.revision, DEFAULT_REVISION)
            val (pool, rawToPersist) = fetcher(minRev)
            applyAndPersistPool(prefs, pool, rawToPersist, wallNow())
        } catch (_: Exception) {
            false
        } finally {
            refreshing.set(false)
        }
    }

    private fun fetchDnsTxtPool(minRevision: Long): RelayPool {
        var lastError: Exception? = null
        for (url in DOH_TXT_URLS) {
            try {
                val body = fetchUrlText(url, accept = "application/dns-json")
                return parseDohTxtResponse(body, minRevision)
            } catch (e: Exception) {
                lastError = e
            }
        }
        throw lastError ?: IllegalStateException("Croc DNS TXT lookup failed")
    }

    private fun fetchManifestRaw(): String = fetchUrlText(RELAYS_MANIFEST_URL)

    private fun fetchUrlText(url: String, accept: String? = null): String =
        NetworkStatus.fetchHttpsText(
            url = url,
            maxBytes = MAX_MANIFEST_BYTES,
            accept = accept,
            bufferSize = 4096,
            httpError = { "Relay directory unavailable" },
            timeoutError = "Relay directory check timed out",
            sizeError = "Relay directory exceeds size limit",
        )
    fun isSasFailure(error:String):Boolean {
        val text=error.lowercase()
        return listOf(
            "sas verification refused",
            "peer refused sas verification",
            "sas initialization/reveal timed out",
            "sas commitment mismatch",
            "sas verification requires",
            "--confirm requires sas support",
        ).any{text.contains(it)}
    }
    fun isDnsFailure(error:String):Boolean {
        val lower=error.lowercase()
        return lower.contains("lookup ") && listOf("i/o timeout","no such host","server misbehaving","temporary failure in name resolution").any{lower.contains(it)}
    }
    internal fun isReceiveMismatchOrNotFoundFailure(error: String): Boolean {
        val lower = error.trim().lowercase()
        if (lower.isEmpty() ||
            isSasFailure(lower) ||
            lower.contains("waiting for peer to rejoin") ||
            lower.contains("did not rejoin")
        ) {
            return false
        }
        return listOf(
            "room not found",
            "not found on the relay",
            "wrong password",
            "incorrect password",
            "wrong passphrase",
            "incorrect passphrase",
            "could not secure channel",
            "pake",
            "code mismatch",
            "encryption check failed",
            "encryption verification failed",
            "sender did not join",
            "did not reach the sender",
            "sender was not found",
            "no sender waiting",
            "no sender found",
            "context deadline exceeded",
        ).any { lower.contains(it) }
    }
    fun transportError(error:String):Boolean {
        val text=error.lowercase()
        if(localChannelFailure(text) || isSasFailure(text))return false
        if(listOf("password","passphrase","pake","room ","lookup ","permission denied","decompress","corrupt input","sas ").any{text.contains(it)})return false
        return text.contains("relay admission rejected") ||
            text.contains("relay connection failed") ||
            (text.contains("could not connect to ") &&
            listOf("i/o timeout","timed out","connection refused","connection reset","network is unreachable","no route to host","relay closed","lookup ").any{text.contains(it)})
    }
    fun localChannelFailure(error:String):Boolean {
        if(!error.contains("could not connect transfer ports",ignoreCase=true))return false
        return Regex("dial tcp ([0-9]+\\.[0-9]+\\.[0-9]+\\.[0-9]+):").findAll(error).any{match->
            val p=match.groupValues[1].split('.').mapNotNull{it.toIntOrNull()}
            p.size==4 && p.all{it in 0..255} && (p[0]==10 || p[0]==127 || (p[0]==192 && p[1]==168) || (p[0]==172 && p[1] in 16..31) || (p[0]==169 && p[1]==254) || (p[0]==100 && p[1] in 64..127))
        } || Regex("dial tcp \\[(?:fe[89ab]|f[cd]|::1)[^]]*]",RegexOption.IGNORE_CASE).containsMatchIn(error)
    }
    fun explainFailure(line:String,directHotspot:Boolean=false,basicProfile:Boolean=false):String {
        val clean=line.trim()
        val lower=clean.lowercase()
        if(isDnsFailure(lower)){
            val host=Regex("lookup\\s+([^:\\s]+)",RegexOption.IGNORE_CASE).find(clean)?.groupValues?.get(1).orEmpty()
            return "Relay DNS lookup failed${if(host.isNotEmpty())" for $host" else ""} — your network or hotspot DNS did not respond."
        }
        if(lower.contains("relay admission rejected")){
            return "Public Croc relay is busy or rate-limiting connections (relay admission rejected). Retry shortly, set a custom relay, or use Sendme."
        }
        if(lower.contains("could not secure channel")){
            return "Could not establish a secure channel with the sender (wrong code, or the connection dropped during security handshake)."
        }
        if(lower.contains("waiting for peer to rejoin")){
            val wait=Regex("after\\s+(\\S+)\\s+waiting for peer to rejoin").find(lower)?.groupValues?.get(1)
            return if(wait!=null)"Other device did not rejoin within $wait (transfer interrupted, wrong code, or different/custom relay)."
            else "Other device did not rejoin before the reconnect timeout expired (the connection, network, or relay may have changed)."
        }
        if(lower=="eof" || lower.endsWith(": eof") || lower.contains("unexpected eof")){
            return "Connection was closed unexpectedly by the sender or relay (EOF)."
        }
        if(lower.contains("room not found")){
            return "Transfer code was not found on the relay (the sender hasn't started sharing, you entered a different code, or the sender is on a different/custom relay)."
        }
        if(lower.contains("room is full")){
            return "Another receiver is already using this Croc code."
        }
        if(lower.contains("bad password")){
            return if(directHotspot){
                if(basicProfile)"Sender's direct Wi-Fi rejected the relay password. Ask them to turn off their custom relay and send again, or switch to Advanced in Settings."
                else "Sender's direct Wi-Fi rejected the relay password. Select the sender's matching custom relay in Settings -> Relays and retry."
            } else {
                "Custom relay rejected the relay password. Check Settings -> Relays on both devices and retry."
            }
        }
        if(lower.contains("sas verification refused") || lower.contains("peer refused sas verification") || lower.contains("sas commitment mismatch")){
            return "2FA code-word verification did not match or was declined."
        }
        if(lower.contains("sas initialization/reveal timed out")){
            return "2FA code-word verification timed out before both devices confirmed."
        }
        if(lower.contains("--confirm requires sas support")){
            return "The other device’s Croc client is older and does not support 2FA word verification."
        }
        if(lower.contains("wrong password") || lower.contains("incorrect password") || lower.contains("pake")){
            return "Transfer code mismatch or encryption check failed ($clean). Check that both devices have the exact same code."
        }
        if(localChannelFailure(clean)){
            return "Direct local transfer ports timed out (the firewall or Wi-Fi/hotspot isolation blocked local ports)."
        }
        if(lower.contains("could not connect") && (lower.contains("i/o timeout") || lower.contains("timed out"))){
            val target=Regex("could not connect to\\s+([^\\s]+)",RegexOption.IGNORE_CASE).find(clean)?.groupValues?.get(1)?.trimEnd(':').orEmpty()
            return "Timed out connecting to Croc relay${if(target.isNotEmpty())" ($target)" else ""}. Check internet access or try another network."
        }
        if(lower.contains("relay closed")){
            return "Croc relay closed the connection unexpectedly."
        }
        if(lower.contains("connection refused")){
            return "Connection was refused by the relay or sender."
        }
        if(lower.contains("connection reset") || lower.contains("broken pipe") || lower.contains("use of closed network connection") || lower.contains("software caused connection abort") || lower.contains("connection aborted")){
            return "Network connection dropped mid-transfer."
        }
        if(lower.contains("network is unreachable") || lower.contains("no route to host") || lower.contains("network is down")){
            return "Network is unreachable. Check Wi-Fi or mobile data."
        }
        if(lower.contains("peer error:") && lower.contains("refusing files")){
            return "Transfer was stopped by the other device."
        }
        if(lower.contains("context deadline exceeded")){
            return "Timed out waiting for the relay or sender to respond."
        }
        return clean.take(600)
    }
    fun failureMessage(output:String,exit:Int,directHotspot:Boolean=false,basicProfile:Boolean=false):String {
        val ansi=Regex("\u001B\\[[0-?]*[ -/]*[@-~]")
        val error=output.lineSequence().map{it.replace(ansi,"").trim()}.filter{it.isNotEmpty()}.toList().asReversed().firstOrNull{line->
            val lower=line.lowercase()
            !lower.startsWith("databeam_") && (
                lower=="eof" || lower.endsWith(": eof") || lower.contains("unexpected eof") ||
                listOf(
                    "could not", "relay connection failed", "error:", "peer error:", "failed:", "password", "passphrase", "pake",
                    "permission denied", "room not found", "room is full", "connection reset", "connection refused", "software caused connection abort", "connection aborted",
                    "timed out", "i/o timeout", "context deadline exceeded", "use of closed network connection",
                    "broken pipe", "network is unreachable", "no route to host", "network is down", "relay closed", "lookup ",
                    "decompress", "corrupt input", "no such file", "no public relay", "sharing different files", "text was sent",
                    "cannot verify this sender", "no saved file list", "verification failed for", "the saved partial transfer was kept",
                    "waiting for peer to rejoin", "sas verification refused", "peer refused sas verification", "sas initialization/reveal timed out", "sas commitment mismatch", "sas verification requires", "--confirm requires sas support"
                ).any{lower.contains(it)}
            )
        }
        return error?.let{explainFailure(it,directHotspot,basicProfile)}
            ?: "Croc exited with error (code $exit) without a specific reason. Check the code, network connection, and that the sender is still sharing."
    }
    fun healthyTimed(
        stopped: () -> Boolean,
        slowThresholdNs: Long = NetworkStatus.SLOW_PATH_PROBE_THRESHOLD_NS,
        onSlowPath: () -> Unit = { NetworkStatus.recordSlowPath() },
        connectTimed: (String) -> Long? = { endpoint ->
            tcpProbeTimed(endpoint, stopped, TRANSFER_CONNECT_TIMEOUT_MS, { NetworkStatus.recordSlowPath() })
        },
        targets: List<String> = relays,
        poolDeadlineMs: Long = transferPoolDeadlineMs(targets.size),
        staggerMs: Long = 0L,
    ): List<Pair<String, Long>> {
        val poolSize = targets.size.coerceIn(1, MAX_PROBE_THREADS)
        val pool = Executors.newFixedThreadPool(poolSize)
        try {
            val tasks = targets.mapIndexed { index, endpoint ->
                pool.submit(Callable {
                    // Relays sharing one IP drop their own simultaneous SYNs, so the check
                    // path spaces probe starts; transfers pass 0 and behave as before.
                    var remaining = (index * staggerMs).coerceAtMost(CHECK_STAGGER_CAP_MS)
                    while (remaining > 0L && !stopped()) {
                        val step = minOf(remaining, 10L)
                        Thread.sleep(step)
                        remaining -= step
                    }
                    if (stopped()) return@Callable null
                    val elapsedNs = runCatching { connectTimed(endpoint) }.getOrNull()
                    if (elapsedNs != null) endpoint to elapsedNs else null
                })
            }
            val deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(poolDeadlineMs)
            while (!stopped() && System.nanoTime() < deadline && tasks.any { !it.isDone }) Thread.sleep(50)
            val results = tasks.filter { it.isDone && !it.isCancelled }.mapNotNull { runCatching { it.get() }.getOrNull() }
            if (results.isNotEmpty() && results.minOf { it.second } >= slowThresholdNs) {
                onSlowPath()
            }
            return results.sortedBy { it.first }
        } finally {
            pool.shutdownNow()
        }
    }

    fun healthy(
        stopped: () -> Boolean,
        slowThresholdNs: Long = NetworkStatus.SLOW_PATH_PROBE_THRESHOLD_NS,
        onSlowPath: () -> Unit = { NetworkStatus.recordSlowPath() },
        connect: (String) -> Boolean = { endpoint ->
            tcpProbe(endpoint, stopped, TRANSFER_CONNECT_TIMEOUT_MS, { NetworkStatus.recordSlowPath() })
        },
        targets: List<String> = relays,
        poolDeadlineMs: Long = transferPoolDeadlineMs(targets.size),
        staggerMs: Long = 0L,
    ): List<String> = healthyTimed(
        stopped = stopped,
        slowThresholdNs = slowThresholdNs,
        onSlowPath = onSlowPath,
        connectTimed = { endpoint ->
            val startedNs = System.nanoTime()
            if (connect(endpoint)) System.nanoTime() - startedNs else null
        },
        targets = targets,
        poolDeadlineMs = poolDeadlineMs,
        staggerMs = staggerMs,
    ).map { it.first }

    /**
     * Settings-page "Check Croc public relays": tolerant of one dropped SYN, staggered, and
     * silent on the slow-link marker so a diagnostic never steers later transfers.
     */
    fun healthyForCheck(
        stopped: () -> Boolean,
        connect: (String) -> Boolean = { endpoint -> tcpProbe(endpoint, stopped, CHECK_CONNECT_TIMEOUT_MS, {}) },
    ): List<String> = healthyForCheckTargetsTimed(relays, stopped) { endpoint ->
        val startedNs = System.nanoTime()
        if (connect(endpoint)) System.nanoTime() - startedNs else null
    }.keys.sorted()

    fun healthyForCheckTimed(
        stopped: () -> Boolean,
    ): Map<String, Long> = healthyForCheckTargetsTimed(relays, stopped) { endpoint ->
        tcpProbeTimed(endpoint, stopped, CHECK_CONNECT_TIMEOUT_MS, {})
    }

    /**
     * Settings-page ESM leg of the same check: probed through the shared check pool
     * (parallel, staggered, slow-link-silent) instead of one relay at a time, so the
     * ESM results land inside the same deadline budget as the public relays.
     */
    fun healthyEsmForCheck(
        esmRelays: List<String>,
        stopped: () -> Boolean,
        connect: (String) -> Boolean = { endpoint -> tcpProbe(endpoint, stopped, CHECK_CONNECT_TIMEOUT_MS, {}) },
    ): List<String> = healthyForCheckTargetsTimed(esmRelays, stopped) { endpoint ->
        val startedNs = System.nanoTime()
        if (connect(endpoint)) System.nanoTime() - startedNs else null
    }.keys.sorted()

    fun healthyEsmForCheckTimed(
        esmRelays: List<String>,
        stopped: () -> Boolean,
    ): Map<String, Long> = healthyForCheckTargetsTimed(esmRelays, stopped) { endpoint ->
        tcpProbeTimed(endpoint, stopped, CHECK_CONNECT_TIMEOUT_MS, {})
    }

    private fun healthyForCheckTargetsTimed(
        targets: List<String>,
        stopped: () -> Boolean,
        connectTimed: (String) -> Long?,
    ): Map<String, Long> = healthyTimed(
        stopped = stopped,
        onSlowPath = {},
        connectTimed = connectTimed,
        targets = targets,
        poolDeadlineMs = checkPoolDeadlineMs(targets.size),
        staggerMs = CHECK_STAGGER_MS,
    ).associate { (endpoint, elapsedNs) -> endpoint to TimeUnit.NANOSECONDS.toMillis(elapsedNs) }
    fun replacement(old:String,endpoint:String,easySendMe:Boolean=false):String {
        val pool = currentPool
        if (pool.canSatisfyAllCompat(endpoint)) {
            repeat(4096) {
                val base = rawNewCode()
                val code = if (easySendMe) QrSharing.newEasySendMeCode(base) else base
                val hash = sha256Digest(code)
                if (code != old && pool.primaryRelayForDigest(hash) == endpoint && pool.isCompatIntersectionForDigest(hash)) {
                    return code
                }
            }
        }
        repeat(1024){
            val base=rawNewCode()
            val code=if(easySendMe)QrSharing.newEasySendMeCode(base) else base
            if(code!=old && pool.primaryRelayForDigest(sha256Digest(code))==endpoint)return code
        }
        error("Could not generate a replacement code. Retry or use Sendme.")
    }
}
