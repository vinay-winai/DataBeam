package com.vinaywinai.databeam

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

class RelayDnsTest {
    @Test fun parsesDohIpv4AnswerSkippingCnames() {
        val body = """{"Status":0,"Answer":[{"name":"1.getcroc.com.","type":5,"data":"relay.example."},{"name":"relay.example.","type":1,"data":"142.132.189.179"}]}"""
        assertEquals("142.132.189.179", RelayDns.parseDohIpv4Answer(body))
        assertNull(RelayDns.parseDohIpv4Answer("""{"Status":3}"""))
    }

    @Test fun skipsLookupForNumericIps() {
        assertFalse(RelayDns.needsDnsLookup("142.132.189.179"))
        assertFalse(RelayDns.needsDnsLookup("2a01:4f8::1"))
        assertTrue(RelayDns.needsDnsLookup("1.getcroc.com"))
        assertEquals("142.132.189.179:9009", RelayDns.resolveEndpoint("142.132.189.179:9009"))
    }

    @Test fun usesSystemDnsWhenFastWithoutCallingDoh() {
        val dohCalled = AtomicBoolean(false)
        val clock = AtomicLong(0L)
        val result = RelayDns.resolveHost(
            host = "1.getcroc.com",
            nowMs = { clock.get() },
            sleepMs = { ms -> clock.addAndGet(ms); Thread.sleep(1) },
            systemResolver = { "142.132.189.179" },
            dohResolver = {
                dohCalled.set(true)
                "1.1.1.1"
            },
        )
        assertEquals("142.132.189.179", result)
        assertFalse(dohCalled.get())
    }

    @Test fun fallsBackToDohWhenSystemDnsStalls() {
        val clock = AtomicLong(0L)
        val fallbackNotified = AtomicBoolean(false)
        val result = RelayDns.resolveHost(
            host = "1.getcroc.com",
            systemGraceMs = 100L,
            totalTimeoutMs = 5_000L,
            nowMs = { clock.get() },
            sleepMs = { ms -> clock.addAndGet(ms); Thread.sleep(5) },
            systemResolver = {
                Thread.sleep(600L)
                null
            },
            dohResolver = { "142.132.189.179" },
            onFallback = { fallbackNotified.set(true) },
        )
        assertEquals("142.132.189.179", result)
        assertTrue(fallbackNotified.get())
    }

    @Test fun parsesDohIpv6AnswerAndConcurrentRaceFallsBackFromStalledIpv4() {
        val aaaaBody = """{"Status":0,"Answer":[{"name":"1.getcroc.com.","type":28,"data":"2a01:4f8:1c1e:621a::1"}]}"""
        assertEquals("2a01:4f8:1c1e:621a::1", RelayDns.parseDohIpv6Answer(aaaaBody))
        assertNull(RelayDns.parseDohIpv4Answer(aaaaBody))

        val result = RelayDns.dohRace(
            host = "1.getcroc.com",
            budgetMs = 1_500L,
            query = { url, recordType ->
                if (url.contains("1.1.1.1") && recordType == 1) {
                    Thread.sleep(2_000L)
                    null
                } else if (url.contains("8.8.8.8") && recordType == 28) {
                    "2a01:4f8:1c1e:621a::1"
                } else {
                    null
                }
            },
        )
        assertEquals("2a01:4f8:1c1e:621a::1", result)
    }

    @Test fun formatsIpv4AndIpv6EndpointsCorrectly() {
        assertEquals("142.132.189.179:9009", RelayDns.formatEndpoint("142.132.189.179", "9009"))
        assertEquals("[2a01:4f8::1]:9009", RelayDns.formatEndpoint("2a01:4f8::1", "9009"))
        assertEquals("1.getcroc.com" to "9009", RelayDns.parseEndpoint("1.getcroc.com:9009"))
        assertEquals("2a01:4f8::1" to "9009", RelayDns.parseEndpoint("[2a01:4f8::1]:9009"))
    }

    @Test fun dohSuccessCallbackFiresOnlyWhenDohResolvesAfterSystemStall() {
        val clock = AtomicLong(0L)
        val dohSuccess = AtomicBoolean(false)
        val resolved = RelayDns.resolveHost(
            host = "1.getcroc.com",
            systemGraceMs = 50L,
            totalTimeoutMs = 1_500L,
            nowMs = { clock.get() },
            sleepMs = { ms -> clock.addAndGet(ms); Thread.sleep(5) },
            systemResolver = { null },
            dohResolver = { "142.132.189.179" },
            onDohSuccess = { dohSuccess.set(true) },
        )
        assertEquals("142.132.189.179", resolved)
        assertTrue(dohSuccess.get())

        val offlineClock = AtomicLong(0L)
        val offlineDohSuccess = AtomicBoolean(false)
        val offlineResolved = RelayDns.resolveHost(
            host = "1.getcroc.com",
            systemGraceMs = 50L,
            totalTimeoutMs = 1_500L,
            nowMs = { offlineClock.get() },
            sleepMs = { ms -> offlineClock.addAndGet(ms); Thread.sleep(5) },
            systemResolver = { null },
            dohResolver = { null },
            onDohSuccess = { offlineDohSuccess.set(true) },
        )
        assertNull(offlineResolved)
        assertFalse(offlineDohSuccess.get())
    }

    @Test fun loopbackAndIpValidationRejectSpoofedHostnamesAndMalformedIpv6() {
        assertFalse(RelayDns.isLoopbackEndpoint("127.evil.com:9009"))
        assertFalse(RelayDns.isLoopbackEndpoint("127.1:9009"))
        assertTrue(RelayDns.isLoopbackEndpoint("127.0.0.1:9009"))
        assertTrue(RelayDns.isLoopbackEndpoint("127.0.0.2:9009"))
        assertTrue(RelayDns.isLoopbackEndpoint("localhost:9009"))
        assertTrue(RelayDns.isLoopbackEndpoint("::1"))
        assertTrue(RelayDns.isLoopbackEndpoint("[::1]:9009"))
        assertTrue(RelayDns.isLoopbackEndpoint("[0:0:0:0:0:0:0:1]:9009"))
        assertNull(RelayDns.parseEndpoint("::1"))
        assertNull(RelayDns.parseEndpoint("2001:db8::1"))
        assertFalse(RelayDns.isIpLiteral(":::"))
        assertFalse(RelayDns.isIpLiteral("1:2:3::4::5"))
        assertTrue(RelayDns.isIpLiteral("2001:db8::1"))
        assertTrue(RelayDns.isIpLiteral("::ffff:192.0.2.1"))
        assertTrue(RelayDns.isLikelyLocalHostname("myrelay.local"))
        assertTrue(RelayDns.isLikelyLocalHostname("nas"))
        assertFalse(RelayDns.isLikelyLocalHostname("relay.example.com"))
    }
}
