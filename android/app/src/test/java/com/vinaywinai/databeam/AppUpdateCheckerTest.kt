package com.vinaywinai.databeam

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AppUpdateCheckerTest {
    @Test
    fun numericSemverComparisonHandlesMultiDigitMinor() {
        assertTrue(AppUpdateChecker.isUpdateAvailable("1.1.0", "1.0.4"))
        assertTrue(AppUpdateChecker.isUpdateAvailable("1.10.0", "1.2.0"))
        assertTrue(AppUpdateChecker.isUpdateAvailable("2.0.0", "1.9.9"))
        assertFalse(AppUpdateChecker.isUpdateAvailable("1.1.0", "1.1.0"))
        assertFalse(AppUpdateChecker.isUpdateAvailable("1.0.4", "1.1.0"))
        assertFalse(AppUpdateChecker.isUpdateAvailable("1.1.0", "1.1.0-tailcat"))
        assertTrue(AppUpdateChecker.isUpdateAvailable("1.1.1", "1.1.0-tailcat"))
    }

    @Test
    fun parseLatestReleaseFiltersDraftsPrereleasesAndSanitizesUrls() {
        val stable = """
            {
              "tag_name": "v1.2.0",
              "draft": false,
              "prerelease": false,
              "html_url": "https://github.com/vinay-winai/DataBeam/releases/tag/v1.2.0"
            }
        """.trimIndent()
        val parsed = AppUpdateChecker.parseLatestRelease(stable, "1.1.0")
        assertNotNull(parsed)
        assertEquals("1.2.0", parsed!!.version)
        assertEquals("https://github.com/vinay-winai/DataBeam/releases/tag/v1.2.0", parsed.url)

        val draft = """{"tag_name":"v1.2.0","draft":true,"prerelease":false}"""
        assertNull(AppUpdateChecker.parseLatestRelease(draft, "1.1.0"))

        val prerelease = """{"tag_name":"v1.2.0","draft":false,"prerelease":true}"""
        assertNull(AppUpdateChecker.parseLatestRelease(prerelease, "1.1.0"))

        val suffix = """{"tag_name":"v1.2.0-rc.1","draft":false,"prerelease":false}"""
        assertNull(AppUpdateChecker.parseLatestRelease(suffix, "1.1.0"))

        val untrustedUrl = """{"tag_name":"v1.2.0","draft":false,"prerelease":false,"html_url":"https://evil.example/apk"}"""
        assertEquals(AppUpdateChecker.RELEASES_URL, AppUpdateChecker.parseLatestRelease(untrustedUrl, "1.1.0")!!.url)
    }

    @Test
    fun shouldFetchRespectsThreeHourIntervalAndClockSkew() {
        val threeHours = AppUpdateChecker.CHECK_INTERVAL_MS
        assertTrue(AppUpdateChecker.shouldFetch(0L, 1_000_000L, 0L, 100L))
        assertFalse(AppUpdateChecker.shouldFetch(1_000_000L, 1_000_000L + threeHours - 1L, 0L, 100L))
        assertTrue(AppUpdateChecker.shouldFetch(1_000_000L, 1_000_000L + threeHours, 0L, 100L))
        assertFalse(AppUpdateChecker.shouldFetch(0L, 1_000_000L, 5_000L, 4_999L))
        // Clock jumped backwards relative to stored timestamp -> allow refresh safely.
        assertTrue(AppUpdateChecker.shouldFetch(2_000_000L, 1_000_000L, 0L, 100L))
    }

    @Test
    fun sanitizeReleaseUrlRequiresPathBoundary() {
        assertEquals(
            AppUpdateChecker.RELEASES_URL,
            AppUpdateChecker.sanitizeReleaseUrl("https://github.com/vinay-winai/DataBeam/releases-other"),
        )
        assertEquals(
            "https://github.com/vinay-winai/DataBeam/releases/tag/v1.2.0",
            AppUpdateChecker.sanitizeReleaseUrl("https://github.com/vinay-winai/DataBeam/releases/tag/v1.2.0"),
        )
    }
}
