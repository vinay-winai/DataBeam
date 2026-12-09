package com.vinaywinai.databeam

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class NetworkStatusTest {
    @Test
    fun internetCapabilitiesRequireValidatedInternet() {
        assertTrue(NetworkStatus.hasInternetCapabilities(hasInternet = true, isValidated = true))
        assertFalse(NetworkStatus.hasInternetCapabilities(hasInternet = true, isValidated = false))
        assertFalse(NetworkStatus.hasInternetCapabilities(hasInternet = false, isValidated = true))
        assertFalse(NetworkStatus.hasInternetCapabilities(hasInternet = false, isValidated = false))
    }

    @Test
    fun vpnDetectionAndConnectionDelayModesMatchSettingsAndPhase() {
        assertEquals(ConnectionDelayMode.AUTO, ConnectionDelayMode.fromStored(null))
        assertEquals(7_000L, ConnectionDelayMode.AUTO.waitMillis(vpnDetected = false))
        assertEquals(30_000L, ConnectionDelayMode.AUTO.waitMillis(vpnDetected = false, slowPath = true))
        assertEquals(30_000L, ConnectionDelayMode.AUTO.waitMillis(vpnDetected = true))
        assertEquals(7_000L, ConnectionDelayMode.SEVEN_SEC.waitMillis(vpnDetected = true))
        assertEquals(7_000L, ConnectionDelayMode.SEVEN_SEC.waitMillis(vpnDetected = false, slowPath = true))
        assertEquals(30_000L, ConnectionDelayMode.THIRTY_SEC.waitMillis(vpnDetected = false))

        assertTrue(NetworkStatus.isSlowPathRecentAt(1_000L, 10_000L, ttlNs = 180_000L))
        assertFalse(NetworkStatus.isSlowPathRecentAt(null, 10_000L, ttlNs = 180_000L))
        assertFalse(NetworkStatus.isSlowPathRecentAt(1_000L, 181_000L, ttlNs = 180_000L))
        NetworkStatus.clearSlowPath()
        assertFalse(NetworkStatus.isSlowPathRecent())
        NetworkStatus.recordSlowPath()
        assertTrue(NetworkStatus.isSlowPathRecent())
        NetworkStatus.clearSlowPath()
        assertFalse(NetworkStatus.isSlowPathRecent())

        assertNull(NetworkStatus.vpnBadgeText(vpnDetected = false, ConnectionDelayMode.AUTO))
        assertEquals("VPN detected · 30s wait", NetworkStatus.vpnBadgeText(vpnDetected = true, ConnectionDelayMode.AUTO))
        assertEquals("VPN detected · 7s wait", NetworkStatus.vpnBadgeText(vpnDetected = true, ConnectionDelayMode.SEVEN_SEC))
    }

    @Test
    fun privateOrLocalRelayAllowsOfflineLanCrocOnly() {
        assertTrue(NetworkStatus.allowsOfflineLanCroc("Croc", false, "192.168.1.25:9009"))
        assertTrue(NetworkStatus.allowsOfflineLanCroc("Croc", false, "10.0.0.5:9009"))
        assertTrue(NetworkStatus.allowsOfflineLanCroc("Croc", false, "127.0.0.1:9009"))
        assertTrue(NetworkStatus.allowsOfflineLanCroc("Croc", false, "myserver.local:9009"))
        assertTrue(NetworkStatus.allowsOfflineLanCroc("Croc", false, "[fd12:3456::1]:9009"))

        assertFalse(NetworkStatus.allowsOfflineLanCroc("Croc", true, "192.168.1.25:9009"))
        assertFalse(NetworkStatus.allowsOfflineLanCroc("Sendme", false, "192.168.1.25:9009"))
        assertFalse(NetworkStatus.allowsOfflineLanCroc("EasySendMe", false, "192.168.1.25:9009"))
        assertFalse(NetworkStatus.allowsOfflineLanCroc("Croc", false, ""))
        assertFalse(NetworkStatus.allowsOfflineLanCroc("Croc", false, "croc.schollz.com:9009"))
        assertFalse(NetworkStatus.allowsOfflineLanCroc("Croc", false, "8.8.8.8:9009"))
    }
}
