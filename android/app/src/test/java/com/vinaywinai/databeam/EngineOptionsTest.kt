package com.vinaywinai.databeam

import org.junit.Assert.*
import org.junit.Test

class EngineOptionsTest {
    @Test fun summariesAndDetailsCoverAllEngines() {
        assertEquals(EngineOptions.all, EngineOptions.details.map { it.name })
        assertEquals("Fast relay · Text & web · Works with croc CLI", EngineOptions.summary("Croc"))
        assertEquals("Best direct & roaming · Broadcast", EngineOptions.summary("Sendme"))
        assertEquals("Short code + Sendme · DataBeam apps only", EngineOptions.summary("EasySendMe"))
        assertEquals("Short code + Sendme · DataBeam apps only", EngineOptions.summary("Unknown"))
    }

    @Test fun prosAndConsReflectFinalizedTradeoffs() {
        val byName = EngineOptions.details.associateBy { it.name }
        val croc = byName.getValue("Croc")
        assertTrue(croc.pros.contains("Faster free public relays"))
        assertTrue(croc.pros.contains("Text transfers"))
        assertTrue(croc.cons.any { it.contains("Default relay/direct path is fixed at start") })

        val sendme = byName.getValue("Sendme")
        assertTrue(sendme.pros.contains("Strongest default security (no 2FA needed)"))
        assertTrue(sendme.cons.any { it.contains("2x temp space") })

        val esm = byName.getValue("EasySendMe")
        assertTrue(esm.pros.any { it.contains("short code (+ optional 2FA)") })
        assertTrue(esm.cons.none { it.contains("Broadcast") })
    }
}
