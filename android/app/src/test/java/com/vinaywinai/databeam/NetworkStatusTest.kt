package com.vinaywinai.databeam

import org.junit.Assert.assertFalse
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
