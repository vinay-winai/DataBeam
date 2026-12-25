package com.vinaywinai.databeam

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class LocalWifiHandoffTest {
    @Test
    fun validatesPrivateLocalIpsAndRejectsPublicOrLoopback() {
        assertTrue(LocalWifiHandoff.isPrivateLocalIp("192.168.49.1"))
        assertTrue(LocalWifiHandoff.isPrivateLocalIp("10.0.0.1"))
        assertTrue(LocalWifiHandoff.isPrivateLocalIp("172.16.1.5"))
        assertTrue(LocalWifiHandoff.isPrivateLocalIp("169.254.1.2"))
        assertTrue(LocalWifiHandoff.isPrivateLocalIp("fe80::1"))
        assertTrue(LocalWifiHandoff.isPrivateLocalIp("fd12:3456::1"))

        assertFalse(LocalWifiHandoff.isPrivateLocalIp(""))
        assertFalse(LocalWifiHandoff.isPrivateLocalIp("127.0.0.1"))
        assertFalse(LocalWifiHandoff.isPrivateLocalIp("0.0.0.0"))
        assertFalse(LocalWifiHandoff.isPrivateLocalIp("8.8.8.8"))
        assertFalse(LocalWifiHandoff.isPrivateLocalIp("example.com"))
    }

    @Test
    fun validatesOfferInfoAndRedactsToString() {
        val info = LocalWifiHandoff.Info("AndroidShare_1234", "secret-pass-99", "192.168.49.1")
        assertTrue(LocalWifiHandoff.isValidOfferInfo(info.ssid, info.password, info.hostIp))
        assertTrue(info.toString().contains("<redacted>"))
        assertFalse(info.toString().contains("secret-pass-99"))

        val json = LocalWifiHandoff.toOfferJson(info)
        val parsed = LocalWifiHandoff.fromOfferJson(json)
        assertNotNull(parsed)
        assertEquals(info, parsed)

        assertFalse(LocalWifiHandoff.isValidOfferInfo("", "secret-pass-99", "192.168.49.1"))
        assertFalse(LocalWifiHandoff.isValidOfferInfo("bad\nssid", "secret-pass-99", "192.168.49.1"))
        assertFalse(LocalWifiHandoff.isValidOfferInfo("ok", "short", "192.168.49.1"))
        assertFalse(LocalWifiHandoff.isValidOfferInfo("ok", "secret-pass-99", "8.8.8.8"))
        assertNull(LocalWifiHandoff.fromOfferJson(json.put("host_ip", "127.0.0.1")))
    }

    @Test
    fun recognizesOemSoftApInterfacesAndExcludesClientWlan0() {
        assertTrue(LocalWifiHandoff.isHotspotInterfaceName("wlan1"))
        assertTrue(LocalWifiHandoff.isHotspotInterfaceName("wlan2"))
        assertTrue(LocalWifiHandoff.isHotspotInterfaceName("swlan0"))
        assertTrue(LocalWifiHandoff.isHotspotInterfaceName("ap0"))
        assertTrue(LocalWifiHandoff.isHotspotInterfaceName("softap0"))
        assertTrue(LocalWifiHandoff.isHotspotInterfaceName("p2p-wlan0-0"))
        assertFalse(LocalWifiHandoff.isHotspotInterfaceName("wlan0"))
        assertFalse(LocalWifiHandoff.isHotspotInterfaceName("tun1"))
        assertFalse(LocalWifiHandoff.isHotspotInterfaceName("rmnet_data0"))
    }

    @Test
    fun formatsDirectHotspotRelayForIpv4AndIpv6() {
        assertEquals("10.171.151.215:9009", LocalWifiHandoff.formatHostPort("10.171.151.215"))
        assertEquals("[fe80::1]:9009", LocalWifiHandoff.formatHostPort("fe80::1"))
        assertEquals("[fe80::1]:9009", LocalWifiHandoff.formatHostPort("[fe80::1]"))
    }
}
