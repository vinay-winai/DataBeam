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

    @Test
    fun validatesAndRedactsOptionalRelayPassAndGeneratesPerSendToken() {
        val info = LocalWifiHandoff.Info("AndroidShare_1234", "secret-pass-99", "192.168.49.1", "ephemeral-relay-123")
        assertTrue(LocalWifiHandoff.isValidOfferInfo(info.ssid, info.password, info.hostIp, info.relayPass))
        assertFalse(info.toString().contains("ephemeral-relay-123"))
        assertTrue(info.toString().contains("<redacted>"))

        val json = LocalWifiHandoff.toOfferJson(info)
        val parsed = LocalWifiHandoff.fromOfferJson(json)
        assertEquals("ephemeral-relay-123", parsed?.relayPass)
        assertFalse(LocalWifiHandoff.isValidOfferInfo(info.ssid, info.password, info.hostIp, "short"))
        assertFalse(LocalWifiHandoff.isValidOfferInfo(info.ssid, info.password, info.hostIp, "bad space pass"))
        assertNull(LocalWifiHandoff.fromOfferJson(json.put("relay_pass", "short")))

        val first = LocalWifiHandoff.prepareLocalRelayPassForSend("sess-1", needsEphemeralPass = true)
        assertNotNull(first)
        assertEquals(32, first!!.length)
        assertTrue(LocalWifiHandoff.hasLocalRelayPassForSend("sess-1"))
        assertFalse(LocalWifiHandoff.hasLocalRelayPassForSend("sess-2"))
        assertEquals(first, LocalWifiHandoff.prepareLocalRelayPassForSend("sess-1", needsEphemeralPass = true))
        val second = LocalWifiHandoff.prepareLocalRelayPassForSend("sess-2", needsEphemeralPass = true)
        assertNotNull(second)
        assertFalse(first == second)
        assertNull(LocalWifiHandoff.prepareLocalRelayPassForSend("sess-2", needsEphemeralPass = false))
        assertFalse(LocalWifiHandoff.hasLocalRelayPassForSend("sess-2"))

        assertFalse(LocalWifiHandoff.shouldUseEphemeralLocalRelayPass(isHosting = false, customRelay = ""))
        assertTrue(LocalWifiHandoff.shouldUseEphemeralLocalRelayPass(isHosting = true, customRelay = ""))
        assertFalse(LocalWifiHandoff.shouldUseEphemeralLocalRelayPass(isHosting = false, customRelay = "1.getcroc.com:9009"))
        assertTrue(LocalWifiHandoff.shouldUseEphemeralLocalRelayPass(isHosting = true, customRelay = "1.getcroc.com:9009"))
        assertFalse(LocalWifiHandoff.shouldUseEphemeralLocalRelayPass(isHosting = false, customRelay = "relay.example.com:9009"))
        assertTrue(LocalWifiHandoff.shouldUseEphemeralLocalRelayPass(isHosting = true, customRelay = "relay.example.com:9009"))
        assertFalse(LocalWifiHandoff.shouldUseEphemeralLocalRelayPass(isHosting = false, customRelay = "127.0.0.1:19009"))
        assertTrue(LocalWifiHandoff.shouldUseEphemeralLocalRelayPass(isHosting = true, customRelay = "127.0.0.1:19009"))
        assertFalse(LocalWifiHandoff.shouldUseEphemeralLocalRelayPass(isHosting = false, customRelay = "127.0.0.1:9009"))
        assertFalse(LocalWifiHandoff.shouldUseEphemeralLocalRelayPass(isHosting = true, customRelay = "127.0.0.1:9009"))
        assertFalse(LocalWifiHandoff.shouldUseEphemeralLocalRelayPass(isHosting = true, customRelay = "localhost:9010"))
    }

    @Test
    fun explainsDirectHotspotBadPasswordSeparatelyFromCustomRelay() {
        val adv = RelayRecovery.failureMessage("bad password", 1, directHotspot = true, basicProfile = false)
        assertTrue(adv.contains("direct Wi-Fi"))
        assertTrue(adv.contains("Settings -> Relays"))
        val basic = RelayRecovery.failureMessage("bad password", 1, directHotspot = true, basicProfile = true)
        assertTrue(basic.contains("direct Wi-Fi"))
        assertTrue(basic.contains("Advanced"))
        val normal = RelayRecovery.failureMessage("bad password", 1, directHotspot = false, basicProfile = false)
        assertTrue(normal.contains("Custom relay rejected"))
    }

    @Test
    fun localOnlyCrocArgsAndDirectLanJson() {
        val localArgs = CrocCommand.baseArgs("/bin/libcroc.so", "", "secret-pass", localOnly = true)
        assertTrue(localArgs.contains("--local"))
        assertFalse(localArgs.contains("--relay"))
        assertFalse(localArgs.contains("--disable-clipboard"))

        val relayArgs = CrocCommand.baseArgs("/bin/libcroc.so", "relay.example.com:9009", "secret-pass", localOnly = false)
        assertFalse(relayArgs.contains("--local"))
        assertTrue(relayArgs.contains("--relay"))
        assertTrue(relayArgs.contains("--disable-clipboard"))

        assertEquals("192.168.1.42", LocalWifiHandoff.fromLocalLanJson(org.json.JSONObject().put("host_ip", " 192.168.1.42 ")))
        assertNull(LocalWifiHandoff.fromLocalLanJson(org.json.JSONObject().put("host_ip", "8.8.8.8")))
        assertNull(LocalWifiHandoff.fromLocalLanJson(org.json.JSONObject().put("host_ip", "127.0.0.1")))
    }
}
