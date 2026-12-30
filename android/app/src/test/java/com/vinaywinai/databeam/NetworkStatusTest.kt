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
    fun classifyOnlineStateChecksUnderlyingNetworkBehindVpn() {
        assertEquals(
            NetworkStatus.OnlineCheck.ONLINE,
            NetworkStatus.classifyOnlineState(
                activeHasInternet = true,
                activeIsValidated = true,
                activeIsVpn = false,
                hasNonVpnInternetNetwork = false,
                anyNonVpnValidated = false,
            ),
        )
        assertEquals(
            NetworkStatus.OnlineCheck.OFFLINE,
            NetworkStatus.classifyOnlineState(
                activeHasInternet = true,
                activeIsValidated = false,
                activeIsVpn = false,
                hasNonVpnInternetNetwork = false,
                anyNonVpnValidated = false,
            ),
        )
        assertEquals(
            NetworkStatus.OnlineCheck.OFFLINE,
            NetworkStatus.classifyOnlineState(
                activeHasInternet = false,
                activeIsValidated = true,
                activeIsVpn = true,
                hasNonVpnInternetNetwork = true,
                anyNonVpnValidated = true,
            ),
        )
        assertEquals(
            NetworkStatus.OnlineCheck.OFFLINE,
            NetworkStatus.classifyOnlineState(
                activeHasInternet = true,
                activeIsValidated = true,
                activeIsVpn = true,
                hasNonVpnInternetNetwork = false,
                anyNonVpnValidated = false,
            ),
        )
        assertEquals(
            NetworkStatus.OnlineCheck.ONLINE,
            NetworkStatus.classifyOnlineState(
                activeHasInternet = true,
                activeIsValidated = true,
                activeIsVpn = true,
                hasNonVpnInternetNetwork = true,
                anyNonVpnValidated = true,
            ),
        )
        assertEquals(
            NetworkStatus.OnlineCheck.UNVALIDATED_UNDER_VPN,
            NetworkStatus.classifyOnlineState(
                activeHasInternet = true,
                activeIsValidated = true,
                activeIsVpn = true,
                hasNonVpnInternetNetwork = true,
                anyNonVpnValidated = false,
            ),
        )
        assertEquals(
            NetworkStatus.OnlineCheck.UNVALIDATED_UNDER_VPN,
            NetworkStatus.classifyOnlineState(
                activeHasInternet = true,
                activeIsValidated = false,
                activeIsVpn = true,
                hasNonVpnInternetNetwork = true,
                anyNonVpnValidated = true,
            ),
        )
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

        assertNull(NetworkStatus.peerVpnBadgeText(peerVpnDetected = false, delayMode = ConnectionDelayMode.AUTO))
        assertEquals(
            "Peer VPN detected · 30s wait",
            NetworkStatus.peerVpnBadgeText(peerVpnDetected = true, delayMode = ConnectionDelayMode.AUTO),
        )
        assertEquals(
            "VPN detected · 30s wait",
            NetworkStatus.vpnBadgeText(localVpnDetected = true, delayMode = ConnectionDelayMode.AUTO),
        )
        assertEquals(
            "Peer VPN detected · 7s wait",
            NetworkStatus.peerVpnBadgeText(peerVpnDetected = true, delayMode = ConnectionDelayMode.SEVEN_SEC),
        )
        assertEquals(
            "30s timeout active (2 transfers left)",
            NetworkStatus.vpnBadgeText(localVpnDetected = false, delayMode = ConnectionDelayMode.AUTO, extendedRemainingCount = 2),
        )
        assertEquals(
            "30s timeout active (auto-extended)",
            NetworkStatus.vpnBadgeText(localVpnDetected = false, delayMode = ConnectionDelayMode.SEVEN_SEC, extendedActive = true),
        )
        assertNull(
            NetworkStatus.vpnBadgeText(localVpnDetected = false, delayMode = ConnectionDelayMode.THIRTY_SEC, extendedActive = true, extendedRemainingCount = 3),
        )

        assertTrue(NetworkStatus.isSevenSecTimeoutFailure("Did not reach the sender via Croc relay within 7s", 7_000L, ConnectionDelayMode.AUTO))
        assertTrue(NetworkStatus.isSevenSecTimeoutFailure("Other device did not rejoin within 7s after the transfer was interrupted.", 7_000L, ConnectionDelayMode.SEVEN_SEC))
        assertTrue(NetworkStatus.isSevenSecTimeoutFailure("context deadline exceeded", 7_000L, ConnectionDelayMode.AUTO))
        assertTrue(NetworkStatus.isSevenSecTimeoutFailure("Other device did not rejoin before the reconnect timeout expired", 7_000L, ConnectionDelayMode.AUTO))
        assertFalse(NetworkStatus.isSevenSecTimeoutFailure(CrocResumeTimeout.NETWORK_CHANGE_FAST_FAIL_MESSAGE, 7_000L, ConnectionDelayMode.AUTO))
        assertFalse(NetworkStatus.isSevenSecTimeoutFailure(CrocResumeTimeout.PAUSED_NETWORK_LOST_MESSAGE, 7_000L, ConnectionDelayMode.AUTO))
        assertFalse(NetworkStatus.isSevenSecTimeoutFailure("Did not reach the sender within 30s", 30_000L, ConnectionDelayMode.AUTO))
        assertFalse(NetworkStatus.isSevenSecTimeoutFailure("SAS verification refused", 7_000L, ConnectionDelayMode.AUTO))
        assertFalse(NetworkStatus.isSevenSecTimeoutFailure("Room not found", 7_000L, ConnectionDelayMode.AUTO))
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
