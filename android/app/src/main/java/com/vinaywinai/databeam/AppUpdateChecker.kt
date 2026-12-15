package com.vinaywinai.databeam

import android.content.Context
import android.os.SystemClock
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.net.URL
import java.util.concurrent.atomic.AtomicBoolean
import javax.net.ssl.HttpsURLConnection

data class AppUpdateInfo(val version: String, val url: String)

/** Bounded background check against GitHub Releases (at most once every 3 hours). */
object AppUpdateChecker {
    const val RELEASES_URL = "https://github.com/vinay-winai/DataBeam/releases/latest"
    private const val API_URL = "https://api.github.com/repos/vinay-winai/DataBeam/releases/latest"
    private const val ALLOWED_RELEASE_URL_PREFIX = "https://github.com/vinay-winai/DataBeam/releases"
    private const val PREFS_NAME = "app-update"
    private const val KEY_LATEST_VERSION = "latest_version"
    private const val KEY_RELEASE_URL = "release_url"
    private const val KEY_CHECKED_AT_WALL_MS = "checked_at_wall_ms"
    internal const val CHECK_INTERVAL_MS = 3L * 60L * 60L * 1000L
    private const val RETRY_INTERVAL_MS = 5L * 60L * 1000L
    private const val MAX_JSON_BYTES = 1024 * 1024
    private val checking = AtomicBoolean(false)
    @Volatile private var nextCheckElapsedMs = 0L

    private fun prefs(c: Context) = c.getSharedPreferences(PREFS_NAME, 0)

    internal fun parseStableSemver(raw: String): Triple<Int, Int, Int>? {
        val clean = raw.trim().removePrefix("v").removePrefix("V")
        if (clean.isEmpty() || '-' in clean || '+' in clean) return null
        val parts = clean.split('.')
        if (parts.size != 3) return null
        val nums = parts.map { part ->
            if (part.isEmpty() || !part.all { it in '0'..'9' }) return null
            part.toIntOrNull() ?: return null
        }
        return Triple(nums[0], nums[1], nums[2])
    }

    internal fun baseSemver(raw: String): Triple<Int, Int, Int>? {
        val base = raw.trim().substringBefore('-').substringBefore('+')
        return parseStableSemver(base)
    }

    internal fun isUpdateAvailable(latestVersion: String, currentVersion: String): Boolean {
        val latest = parseStableSemver(latestVersion) ?: return false
        val current = baseSemver(currentVersion) ?: return false
        if (latest.first != current.first) return latest.first > current.first
        if (latest.second != current.second) return latest.second > current.second
        return latest.third > current.third
    }

    internal fun sanitizeReleaseUrl(rawUrl: String?): String {
        val trimmed = rawUrl.orEmpty().trim()
        return if (trimmed.startsWith(ALLOWED_RELEASE_URL_PREFIX)) trimmed else RELEASES_URL
    }

    internal fun parseLatestRelease(jsonBody: String, currentVersion: String): AppUpdateInfo? {
        val json = JSONObject(jsonBody)
        if (json.optBoolean("draft") || json.optBoolean("prerelease")) return null
        val tag = json.optString("tag_name").trim()
        val parsed = parseStableSemver(tag) ?: return null
        val normalized = "${parsed.first}.${parsed.second}.${parsed.third}"
        if (!isUpdateAvailable(normalized, currentVersion)) return null
        return AppUpdateInfo(normalized, sanitizeReleaseUrl(json.optString("html_url")))
    }

    internal fun shouldFetch(
        lastCheckedWallMs: Long,
        nowWallMs: Long,
        nextElapsedMs: Long,
        nowElapsedMs: Long,
    ): Boolean {
        if (nextElapsedMs > 0L && nowElapsedMs < nextElapsedMs) return false
        if (lastCheckedWallMs in 1L..nowWallMs && nowWallMs - lastCheckedWallMs < CHECK_INTERVAL_MS) return false
        return true
    }

    @Synchronized
    fun availableUpdate(c: Context, currentVersion: String): AppUpdateInfo? {
        val p = prefs(c)
        val latest = p.getString(KEY_LATEST_VERSION, null)?.trim().orEmpty()
        if (latest.isEmpty() || !isUpdateAvailable(latest, currentVersion)) return null
        return AppUpdateInfo(latest, sanitizeReleaseUrl(p.getString(KEY_RELEASE_URL, null)))
    }

    @Synchronized
    fun observe(c: Context, version: String, url: String = RELEASES_URL) {
        val parsed = parseStableSemver(version) ?: return
        val normalized = "${parsed.first}.${parsed.second}.${parsed.third}"
        prefs(c).edit()
            .putString(KEY_LATEST_VERSION, normalized)
            .putString(KEY_RELEASE_URL, sanitizeReleaseUrl(url))
            .putLong(KEY_CHECKED_AT_WALL_MS, System.currentTimeMillis())
            .apply()
    }

    @Synchronized
    private fun clearObservedVersion(c: Context) {
        prefs(c).edit()
            .remove(KEY_LATEST_VERSION)
            .remove(KEY_RELEASE_URL)
            .putLong(KEY_CHECKED_AT_WALL_MS, System.currentTimeMillis())
            .apply()
    }

    @Synchronized
    fun clearForTest(c: Context) {
        prefs(c).edit().clear().commit()
        nextCheckElapsedMs = 0L
    }

    fun check(c: Context, currentVersion: String, force: Boolean = false, onChanged: () -> Unit) {
        val appContext = c.applicationContext ?: c
        val nowElapsed = SystemClock.elapsedRealtime()
        val nowWall = System.currentTimeMillis()
        val lastCheckedWall = prefs(appContext).getLong(KEY_CHECKED_AT_WALL_MS, 0L)
        if (!force && !shouldFetch(lastCheckedWall, nowWall, nextCheckElapsedMs, nowElapsed)) return
        if (!checking.compareAndSet(false, true)) return
        Thread {
            try {
                val body = fetchLatestReleaseJson()
                val update = parseLatestRelease(body, currentVersion)
                if (update != null) {
                    observe(appContext, update.version, update.url)
                } else {
                    clearObservedVersion(appContext)
                }
                nextCheckElapsedMs = SystemClock.elapsedRealtime() + CHECK_INTERVAL_MS
                onChanged()
            } catch (_: Exception) {
                nextCheckElapsedMs = SystemClock.elapsedRealtime() + RETRY_INTERVAL_MS
            } finally {
                checking.set(false)
            }
        }.apply {
            isDaemon = true
            name = "DataBeam-app-update"
            start()
        }
    }

    private fun fetchLatestReleaseJson(): String {
        val start = SystemClock.elapsedRealtime()
        val connection = URL(API_URL).openConnection() as HttpsURLConnection
        try {
            connection.useCaches = false
            connection.setRequestProperty("Cache-Control", "no-cache")
            connection.setRequestProperty("Accept", "application/vnd.github+json")
            connection.setRequestProperty("User-Agent", "DataBeam-Android")
            connection.connectTimeout = 5000
            connection.readTimeout = 10000
            connection.instanceFollowRedirects = false
            check(connection.responseCode == 200) { "Release check failed: HTTP ${connection.responseCode}" }
            val bytes = ByteArrayOutputStream()
            connection.inputStream.use { input ->
                val buffer = ByteArray(16384)
                while (true) {
                    val remaining = 15000 - (SystemClock.elapsedRealtime() - start)
                    check(remaining > 0) { "Release check timed out" }
                    connection.readTimeout = minOf(10000, remaining.toInt())
                    val n = input.read(buffer)
                    if (n < 0) break
                    check(bytes.size() + n <= MAX_JSON_BYTES) { "Release metadata exceeds size limit" }
                    bytes.write(buffer, 0, n)
                }
            }
            return Charsets.UTF_8.newDecoder().decode(java.nio.ByteBuffer.wrap(bytes.toByteArray())).toString()
        } finally {
            connection.disconnect()
        }
    }
}
