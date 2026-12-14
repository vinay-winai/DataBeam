package com.vinaywinai.databeam

import android.content.Context
import android.os.SystemClock
import org.json.JSONArray
import org.json.JSONObject
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.net.URL
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.concurrent.Callable
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import javax.net.ssl.HttpsURLConnection

/** A TCP probe reports local reachability, not a global relay outage. */
object RelayRecovery {
    const val RELAYS_MANIFEST_URL = "https://wisesloth.pages.dev/DataBeam/croc-relays.json"
    private const val PREFS_NAME = "croc-relays"
    private const val KEY_MANIFEST = "manifest"
    private const val KEY_CHECKED_AT_WALL_MS = "checked_at_wall_ms"
    private const val KEY_RETRY_AFTER_MS = "retry_after_ms"
    private const val KEY_RETRY_AFTER_WALL_MS = "retry_after_wall_ms"
    private const val DEFAULT_REVISION = 2L
    internal const val CHECK_INTERVAL_MS = 6L * 60L * 60L * 1000L
    private const val RETRY_INTERVAL_MS = 5L * 60L * 1000L
    internal const val EARLY_REFRESH_COOLDOWN_MS = RETRY_INTERVAL_MS
    private const val MAX_RELAYS = 16
    private const val MAX_MANIFEST_BYTES = 16 * 1024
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
    )

    data class RelayPool(
        val version: Int = 1,
        val revision: Long = DEFAULT_REVISION,
        val relays: List<String> = DEFAULT_RELAYS,
        val compatPoolSizes: List<Int> = listOf(4, 5, 6),
    ) {
        fun primaryRelay(code: String): String = relays[sha256Mod(code, relays.size)]

        fun receiveCandidates(code: String): List<String> {
            val out = ArrayList<String>(compatPoolSizes.size + 1)
            out.add(primaryRelay(code))
            for (n in compatPoolSizes.asReversed()) {
                if (n in 1..relays.size) {
                    val candidate = relays[sha256Mod(code, n)]
                    if (candidate !in out) out.add(candidate)
                }
            }
            return out
        }

        fun isCompatIntersectionCode(code: String): Boolean {
            val primary = primaryRelay(code)
            return compatPoolSizes
                .filter { it in 1..relays.size }
                .all { n -> relays[sha256Mod(code, n)] == primary }
        }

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
    fun ensureInitialized(context:Context) {
        if(words.isNotEmpty())return
        ensureInitializedAsync(context)
        pendingLoad?.await()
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
        connect: (String) -> Boolean = { endpoint ->
            val target = RelayDns.resolveEndpoint(endpoint, stopped = stopped)
            val (host, port) = RelayDns.parseEndpoint(target) ?: (endpoint.substringBefore(':') to "9009")
            Socket().use { socket -> socket.connect(InetSocketAddress(host, port.toIntOrNull() ?: 9009), 3000) }
            true
        },
    ): String? {
        val candidates = compatIntersectionRelays()
        if (candidates.isEmpty() || stopped()) return null
        val pool = Executors.newFixedThreadPool(candidates.size)
        val completion = java.util.concurrent.ExecutorCompletionService<Pair<String?, Long>>(pool)
        try {
            candidates.forEach { endpoint ->
                completion.submit {
                    val startedNs = System.nanoTime()
                    val ok = runCatching { !stopped() && connect(endpoint) }.getOrDefault(false)
                    (if (ok) endpoint else null) to (System.nanoTime() - startedNs)
                }
            }
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(9)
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
    fun relay(code:String):String = currentPool.primaryRelay(code)
    fun receiveCandidates(code: String): List<String> = currentPool.receiveCandidates(code)

    internal fun sha256Mod(code: String, modulo: Int): Int {
        val hash = MessageDigest.getInstance("SHA-256").digest(code.toByteArray(Charsets.UTF_8))
        return hash.fold(0) { acc, b -> (acc * 256 + (b.toInt() and 0xFF)) % modulo }
    }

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
        val compatRaw = json.optJSONArray("compat_pool_sizes")
        val compat = if (compatRaw != null) {
            (0 until compatRaw.length())
                .map { compatRaw.getInt(it) }
                .filter { it in 1..relays.size }
                .distinct()
                .sorted()
        } else {
            emptyList()
        }.ifEmpty {
            defaultCompatPoolSizes(relays.size)
        }
        return RelayPool(version = version, revision = revision, relays = relays, compatPoolSizes = compat)
    }

    private fun defaultCompatPoolSizes(poolLen: Int): List<Int> =
        if (poolLen >= 4) (4..poolLen).toList() else listOf(poolLen)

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
        .put("relays", org.json.JSONArray(pool.relays))
        .put("compat_pool_sizes", org.json.JSONArray(pool.compatPoolSizes))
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

    private fun loadCachedPool(context: Context) {
        val prefs = context.getSharedPreferences(PREFS_NAME, 0)
        val raw = prefs.getString(KEY_MANIFEST, null) ?: return
        val pool = runCatching { parseManifest(raw) }.getOrNull() ?: return
        if (pool.revision >= DEFAULT_REVISION && pool.revision >= currentPool.revision) {
            currentPool = pool
        }
    }

    internal fun shouldRunEarlyRefresh(
        lastAttemptElapsedMs: Long,
        nowElapsedMs: Long,
        cooldownMs: Long = EARLY_REFRESH_COOLDOWN_MS,
    ): Boolean = lastAttemptElapsedMs == Long.MIN_VALUE || nowElapsedMs - lastAttemptElapsedMs >= cooldownMs

    private fun fetchAndParsePool(minRevision: Long): Pair<RelayPool, String> =
        runCatching {
            val dnsPool = fetchDnsTxtPool(minRevision)
            dnsPool to serializeManifest(dnsPool)
        }.getOrElse {
            val backupRaw = fetchManifestRaw()
            parseManifest(backupRaw) to backupRaw
        }

    private fun applyAndPersistPool(
        prefs: android.content.SharedPreferences,
        pool: RelayPool,
        rawToPersist: String,
        nowWallMs: Long,
    ): Boolean {
        if (pool.revision < DEFAULT_REVISION || pool.revision < currentPool.revision) {
            return false
        }
        val changed = currentPool != pool
        currentPool = pool
        prefs.edit()
            .putString(KEY_MANIFEST, rawToPersist)
            .putLong(KEY_CHECKED_AT_WALL_MS, nowWallMs)
            .putLong(KEY_RETRY_AFTER_WALL_MS, 0L)
            .putLong(KEY_RETRY_AFTER_MS, 0L)
            .apply()
        return changed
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

    private fun fetchUrlText(url: String, accept: String? = null): String {
        val start = SystemClock.elapsedRealtime()
        val connection = URL(url).openConnection() as HttpsURLConnection
        try {
            connection.useCaches = false
            connection.setRequestProperty("Cache-Control", "no-cache")
            if (accept != null) connection.setRequestProperty("Accept", accept)
            connection.connectTimeout = 5000
            connection.readTimeout = 10000
            connection.instanceFollowRedirects = false
            connection.setRequestProperty("User-Agent", "DataBeam-Android")
            check(connection.responseCode == 200) { "Relay directory unavailable" }
            val bytes = java.io.ByteArrayOutputStream()
            connection.inputStream.use { input ->
                val buffer = ByteArray(4096)
                while (true) {
                    val remaining = 15000 - (SystemClock.elapsedRealtime() - start)
                    check(remaining > 0) { "Relay directory check timed out" }
                    connection.readTimeout = minOf(10000, remaining.toInt())
                    val n = input.read(buffer)
                    if (n < 0) break
                    check(bytes.size() + n <= MAX_MANIFEST_BYTES) { "Relay directory exceeds size limit" }
                    bytes.write(buffer, 0, n)
                }
            }
            return Charsets.UTF_8.newDecoder().decode(java.nio.ByteBuffer.wrap(bytes.toByteArray())).toString()
        } finally {
            connection.disconnect()
        }
    }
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
    fun explainFailure(line:String):String {
        val clean=line.trim()
        val lower=clean.lowercase()
        if(lower.contains("lookup ") && listOf("i/o timeout","no such host","server misbehaving","temporary failure in name resolution").any{lower.contains(it)}){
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
            return if(wait!=null)"Other device did not rejoin within $wait after the transfer was interrupted."
            else "Other device did not rejoin before the reconnect timeout expired (the connection or network may have changed)."
        }
        if(lower=="eof" || lower.endsWith(": eof") || lower.contains("unexpected eof")){
            return "Connection was closed unexpectedly by the sender or relay (EOF)."
        }
        if(lower.contains("room not found")){
            return "Transfer code was not found on the relay (the sender may have stopped sharing or used a different code)."
        }
        if(lower.contains("room is full")){
            return "Another receiver is already using this Croc code."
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
        if(lower.contains("connection reset") || lower.contains("broken pipe") || lower.contains("use of closed network connection")){
            return "Network connection dropped mid-transfer."
        }
        if(lower.contains("network is unreachable") || lower.contains("no route to host")){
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
    fun failureMessage(output:String,exit:Int):String {
        val ansi=Regex("\u001B\\[[0-?]*[ -/]*[@-~]")
        val error=output.lineSequence().map{it.replace(ansi,"").trim()}.filter{it.isNotEmpty()}.toList().asReversed().firstOrNull{line->
            val lower=line.lowercase()
            !lower.startsWith("databeam_") && (
                lower=="eof" || lower.endsWith(": eof") || lower.contains("unexpected eof") ||
                listOf(
                    "could not", "relay connection failed", "error:", "peer error:", "failed:", "password", "passphrase", "pake",
                    "permission denied", "room not found", "room is full", "connection reset", "connection refused",
                    "timed out", "i/o timeout", "context deadline exceeded", "use of closed network connection",
                    "broken pipe", "network is unreachable", "no route to host", "relay closed", "lookup ",
                    "decompress", "corrupt input", "no such file", "no public relay", "sharing different files", "text was sent",
                    "cannot verify this sender", "no saved file list", "verification failed for", "the saved partial transfer was kept",
                    "waiting for peer to rejoin", "sas verification refused", "peer refused sas verification", "sas initialization/reveal timed out", "sas commitment mismatch", "sas verification requires", "--confirm requires sas support"
                ).any{lower.contains(it)}
            )
        }
        return error?.let(::explainFailure)
            ?: "Croc exited with error (code $exit) without a specific reason. Check the code, network connection, and that the sender is still sharing."
    }
    fun healthy(
        stopped: () -> Boolean,
        slowThresholdNs: Long = NetworkStatus.SLOW_PATH_PROBE_THRESHOLD_NS,
        onSlowPath: () -> Unit = { NetworkStatus.recordSlowPath() },
        connect: (String) -> Boolean = { endpoint ->
            val target = RelayDns.resolveEndpoint(endpoint, stopped = stopped)
            val (host, port) = RelayDns.parseEndpoint(target) ?: (endpoint.substringBefore(':') to "9009")
            Socket().use { socket -> socket.connect(InetSocketAddress(host, port.toIntOrNull() ?: 9009), 3000) }
            true
        },
    ): List<String> {
        val poolSize = relays.size.coerceIn(1, MAX_RELAYS)
        val pool = Executors.newFixedThreadPool(poolSize)
        try {
            val tasks = relays.map { endpoint ->
                pool.submit(Callable {
                    val startedNs = System.nanoTime()
                    val ok = runCatching { connect(endpoint) }.getOrDefault(false)
                    if (ok) endpoint to (System.nanoTime() - startedNs) else null
                })
            }
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
            while (!stopped() && System.nanoTime() < deadline && tasks.any { !it.isDone }) Thread.sleep(50)
            val results = tasks.filter { it.isDone && !it.isCancelled }.mapNotNull { runCatching { it.get() }.getOrNull() }
            if (results.isNotEmpty() && results.minOf { it.second } >= slowThresholdNs) {
                onSlowPath()
            }
            return results.map { it.first }.sorted()
        } finally {
            pool.shutdownNow()
        }
    }
    fun replacement(old:String,endpoint:String,easySendMe:Boolean=false):String {
        val pool = currentPool
        if (pool.canSatisfyAllCompat(endpoint)) {
            repeat(4096) {
                val base = rawNewCode()
                val code = if (easySendMe) QrSharing.newEasySendMeCode(base) else base
                if (code != old && pool.primaryRelay(code) == endpoint && pool.isCompatIntersectionCode(code)) {
                    return code
                }
            }
        }
        repeat(256){
            val base=rawNewCode()
            val code=if(easySendMe)QrSharing.newEasySendMeCode(base) else base
            if(code!=old && pool.primaryRelay(code)==endpoint)return code
        }
        error("Could not generate a replacement code. Retry or use Sendme.")
    }
}
