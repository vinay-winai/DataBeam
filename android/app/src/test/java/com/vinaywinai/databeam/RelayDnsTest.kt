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

    @Test fun formatsIpv4AndIpv6EndpointsCorrectly() {
        assertEquals("142.132.189.179:9009", RelayDns.formatEndpoint("142.132.189.179", "9009"))
        assertEquals("[2a01:4f8::1]:9009", RelayDns.formatEndpoint("2a01:4f8::1", "9009"))
        assertEquals("1.getcroc.com" to "9009", RelayDns.parseEndpoint("1.getcroc.com:9009"))
        assertEquals("2a01:4f8::1" to "9009", RelayDns.parseEndpoint("[2a01:4f8::1]:9009"))
    }
}
