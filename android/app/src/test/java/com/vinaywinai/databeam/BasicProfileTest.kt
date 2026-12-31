package com.vinaywinai.databeam

import org.json.JSONObject
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

class BasicProfileTest {
    private val env = FakeAndroidTestEnv("databeam-basic-")

    @Before fun setUp() {
        env.installEngine()
    }

    @After fun tearDown() {
        env.tearDown()
    }

    @Test fun profileLabelsAndFreshVsUpgradedDetection() {
        assertEquals("Basic", SettingsProfile.CASUAL.label)
        assertEquals("Advanced", SettingsProfile.PRO.label)

        val fresh = env.newContext(reuseSingleDir = true)
        assertFalse(AppSettings.hasChosenProfile(fresh))
        assertTrue(AppSettings.isBasicProfile(fresh))

        AppSettings.applySettingsProfile(fresh, SettingsProfile.CASUAL)
        assertTrue(AppSettings.hasChosenProfile(fresh))
        assertTrue(AppSettings.isBasicProfile(fresh))

        // Upgraded installs with any existing setting skip the first-run chooser.
        val envUpgraded = FakeAndroidTestEnv("databeam-basic-up-")
        try {
            envUpgraded.installEngine()
            val upgraded = envUpgraded.newContext(reuseSingleDir = true)
            AppSettings.setCleanupDays(upgraded, 30)
            assertTrue(AppSettings.hasChosenProfile(upgraded))
        } finally {
            envUpgraded.tearDown()
        }
    }

    @Test fun basicProfilePreservesAllAdvancedSettingsNonDestructively() {
        val ctx = env.newContext(reuseSingleDir = true)
        AppSettings.applySettingsProfile(ctx, SettingsProfile.PRO)
        val saved = AppSettings.upsertCustomRelay(ctx, null, "10.0.0.5:9109", "secret").getOrThrow()
        assertEquals(
            "https://relay.example.com:8443/iroh/",
            AppSettings.saveCustomIrohRelay(ctx, "https://relay.example.com:8443/iroh").getOrThrow(),
        )
        AppSettings.setCrocRoutePreference(ctx, CrocRoutePreference.ALWAYS_RELAY)
        AppSettings.setSkipDuplicateFiles(ctx, true)
        AppSettings.setBroadcast(ctx, true)
        AppSettings.setUnwrapPayload(ctx, false)
        AppSettings.setCleanupDays(ctx, 30)
        AppSettings.setHistoryCapEnabled(ctx, false)
        AppSettings.setConnectionDelayMode(ctx, ConnectionDelayMode.THIRTY_SEC)
        AppSettings.setVerifySas(ctx, "send", true)
        AppSettings.setVerifySas(ctx, "receive", true)

        AppSettings.applySettingsProfile(ctx, SettingsProfile.CASUAL)
        assertTrue(AppSettings.isBasicProfile(ctx))
        // Effective values in Basic always use safe defaults.
        assertEquals("", AppSettings.relay(ctx))
        assertEquals("", AppSettings.activeCustomIrohRelay(ctx))
        assertEquals("https://relay.example.com:8443/iroh/", AppSettings.savedCustomIrohRelay(ctx))
        assertEquals(CrocRoutePreference.PREFER_RELAY_KEEP_LAN, AppSettings.crocRoutePreference(ctx))
        assertFalse(AppSettings.skipDuplicateFiles(ctx))
        assertFalse(AppSettings.broadcast(ctx))
        assertTrue(AppSettings.unwrapPayload(ctx))
        assertEquals(7, AppSettings.cleanupDays(ctx))
        assertEquals(30, AppSettings.rawCleanupDays(ctx))
        assertTrue(AppSettings.historyCapEnabled(ctx))
        assertFalse(AppSettings.rawHistoryCapEnabled(ctx))
        assertEquals(ConnectionDelayMode.AUTO, AppSettings.connectionDelayMode(ctx))
        assertEquals(listOf(saved.id), AppSettings.savedCustomRelays(ctx).map { it.id })
        assertTrue(AppSettings.verifySas(ctx, "send"))
        assertTrue(AppSettings.verifySas(ctx, "receive"))

        // Switching back to Advanced restores every saved preference verbatim.
        AppSettings.applySettingsProfile(ctx, SettingsProfile.PRO)
        assertEquals("10.0.0.5:9109", AppSettings.relay(ctx))
        assertEquals("https://relay.example.com:8443/iroh/", AppSettings.activeCustomIrohRelay(ctx))
        assertEquals(CrocRoutePreference.ALWAYS_RELAY, AppSettings.crocRoutePreference(ctx))
        assertTrue(AppSettings.skipDuplicateFiles(ctx))
        assertTrue(AppSettings.broadcast(ctx))
        assertFalse(AppSettings.unwrapPayload(ctx))
        assertEquals(30, AppSettings.cleanupDays(ctx))
        assertFalse(AppSettings.historyCapEnabled(ctx))
        assertEquals(ConnectionDelayMode.THIRTY_SEC, AppSettings.connectionDelayMode(ctx))
    }

    @Test fun basicTransferLabelsContainNoEngineJargon() {
        val banned = listOf("croc", "sendme", "easysendme", "derp", "doh", "iroh", "tailcat", "-esm", "2fa", "sas", "pake", "ticket", "broadcast")
        val samples = listOf(
            JSONObject().put("action", "send").put("mode", "EasySendMe").put("status", "running").put("phase", "Waiting for receiver"),
            JSONObject().put("action", "send").put("mode", "Croc").put("status", "running").put("phase", "Waiting for receiver").put("browserSend", true),
            JSONObject().put("action", "receive").put("mode", "Croc").put("status", "running").put("phase", "Resolving relay DNS"),
            JSONObject().put("action", "receive").put("mode", "Sendme").put("status", "running").put("phase", "Opening transfer channels"),
            JSONObject().put("action", "receive").put("mode", "Croc").put("status", "running").put("troubleshooting", true),
            JSONObject().put("action", "receive").put("mode", "Croc").put("status", "running").put("phase", "Verifying files"),
            JSONObject().put("action", "receive").put("mode", "Croc").put("status", "complete"),
            JSONObject().put("action", "send").put("mode", "EasySendMe").put("status", "complete"),
            JSONObject().put("action", "receive").put("mode", "Croc").put("status", "paused"),
            JSONObject().put("action", "receive").put("mode", "Croc").put("status", "interrupted").put("message", "Timed out resolving Croc relay DNS"),
            JSONObject().put("action", "receive").put("mode", "Sendme").put("status", "interrupted").put("message", "Invalid ticket or room not found"),
            JSONObject().put("action", "receive").put("mode", "Croc").put("status", "interrupted").put("message", "Not enough storage space"),
            JSONObject().put("action", "receive").put("mode", "Croc").put("status", "interrupted").put("message", "EOF connection reset"),
            JSONObject().put("action", "receive").put("mode", "Croc").put("status", "interrupted").put("message", "Timed out waiting for peer"),
            JSONObject().put("action", "receive").put("mode", "Croc").put("status", "interrupted").put("message", "unknown failure"),
        )
        for (sample in samples) {
            val combined = "${TransferLabels.basicTitle(sample)} ${TransferLabels.basicMessage(sample)}".lowercase()
            for (word in banned) {
                assertFalse("Basic label leaked '$word': $combined", combined.contains(word))
            }
        }
    }

    @Test fun basicErrorTextsMapToExpectedPlainMessages() {
        assertEquals(
            "Not enough storage space on this device.",
            TransferLabels.basicErrorText(JSONObject().put("action", "receive").put("message", "Not enough disk space")),
        )
        assertEquals(
            "No internet connection. Connect and try again.",
            TransferLabels.basicErrorText(JSONObject().put("action", "receive").put("message", "Relay DNS lookup failed")),
        )
        assertEquals(
            "Code not found or expired. Check it and try again.",
            TransferLabels.basicErrorText(JSONObject().put("action", "receive").put("message", "wrong password")),
        )
        assertEquals(
            "Transfer paused. Tap Continue to finish.",
            TransferLabels.basicErrorText(JSONObject().put("action", "receive").put("message", "network changed")),
        )
        assertEquals(
            "Couldn't connect. Make sure both devices are online and that you entered the full code exactly as shared.",
            TransferLabels.basicErrorText(JSONObject().put("action", "receive").put("message", "timed out waiting")),
        )
        assertEquals(
            "This transfer uses a custom relay. Ask the sender to turn it off and send again, or switch to Advanced in Settings.",
            TransferLabels.basicErrorText(JSONObject().put("action", "receive").put("message", "Custom relay x:9009 requires a relay password.")),
        )
        assertEquals(
            "This send uses a custom relay. Switch to Advanced in Settings.",
            TransferLabels.basicErrorText(JSONObject().put("action", "send").put("message", "Custom relay x:9009 requires a relay password.")),
        )
        assertEquals(
            "Files didn't match. Ask the sender to start a new transfer.",
            TransferLabels.basicErrorText(JSONObject().put("action", "receive").put("message", "sender offered different files")),
        )
        assertEquals(
            "Files didn't match. Ask the sender to start a new transfer.",
            TransferLabels.basicErrorText(JSONObject().put("action", "receive").put("message", "file verification failed")),
        )
        assertEquals(
            "Code not found or expired. Check it and try again.",
            TransferLabels.basicErrorText(JSONObject().put("action", "receive").put("message", "Transfer code mismatch or encryption verification failed.")),
        )
        assertEquals(
            "This code is already being used by another device. Ask for a new code.",
            TransferLabels.basicErrorText(JSONObject().put("action", "receive").put("message", "another receiver connected")),
        )
        assertEquals(
            "Something went wrong. Please try again.",
            TransferLabels.basicErrorText(JSONObject().put("action", "receive").put("message", "mystery error")),
        )
    }

    @Test fun isSendmeRelayDownErrorMatchesOutagesAndIgnoresLocalErrors() {
        assertTrue(TransferLabels.isSendmeRelayDownError("No Sendme public relay connection established within 20 seconds"))
        assertTrue(TransferLabels.isSendmeRelayDownError("DERP relay lookup failed"))
        assertTrue(TransferLabels.isSendmeRelayDownError("timed out waiting for iroh relay"))
        assertTrue(TransferLabels.isSendmeRelayDownError("dial tcp: lookup example.com: no such host"))
        assertFalse(TransferLabels.isSendmeRelayDownError("wrong password"))
        assertFalse(TransferLabels.isSendmeRelayDownError("Transfer cancelled"))
        assertFalse(TransferLabels.isSendmeRelayDownError("C:\\Users\\me\\relay\\report.pdf: access denied"))
    }

    @Test fun legacyRelayWithoutSettingsProfileDefaultsToAdvanced() {
        val ctx = env.newContext(reuseSingleDir = true)
        val raw = JSONObject().put("relay", "10.0.0.9:9009").toString()
        val encrypted = SecureStorage.encryptString(ctx, "databeam:settings:v1", raw, markMigrated = true)
        ctx.getSharedPreferences("settings", 0).edit().putString("__enc_settings_v1", encrypted).commit()
        AppSettings.resetCacheForTests()
        assertTrue(AppSettings.isProProfile(ctx))
        assertEquals("10.0.0.9:9009", AppSettings.relay(ctx))
        assertTrue(AppSettings.hasChosenProfile(ctx))
    }

    @Test fun customIrohRelayValidationAndReset() {
        assertEquals("https://relay.example.com/", AppSettings.validateCustomIrohRelayUrl("https://relay.example.com").getOrThrow())
        assertEquals("http://127.0.0.1:3340/", AppSettings.validateCustomIrohRelayUrl("http://127.0.0.1:3340").getOrThrow())
        assertEquals("http://[::1]:3340/", AppSettings.validateCustomIrohRelayUrl("http://[::1]:3340").getOrThrow())
        assertEquals("http://192.168.1.50:3340/", AppSettings.validateCustomIrohRelayUrl("http://192.168.1.50:3340").getOrThrow())
        assertEquals("http://localhost:3340/", AppSettings.validateCustomIrohRelayUrl("http://localhost:3340").getOrThrow())
        assertEquals("http://box.local:3340/", AppSettings.validateCustomIrohRelayUrl("http://box.local:3340").getOrThrow())

        for (bad in listOf(
            "",
            "relay.example.com",
            "wss://relay.example.com",
            "http://relay.example.com",
            "http://8.8.8.8:3340",
            "https://user:pass@relay.example.com",
            "https://relay.example.com?token=1",
            "https://relay.example.com/#frag",
            "https://relay.example.com/a b",
            "https://relay.example.com:0",
            "https://relay.example.com:65536",
        )) {
            assertTrue("expected failure for $bad", AppSettings.validateCustomIrohRelayUrl(bad).isFailure)
        }

        val ctx = env.newContext(reuseSingleDir = true)
        AppSettings.applySettingsProfile(ctx, SettingsProfile.PRO)
        AppSettings.saveCustomIrohRelay(ctx, "https://relay.example.com").getOrThrow()
        assertEquals("https://relay.example.com/", AppSettings.activeCustomIrohRelay(ctx))
        // Disabling keeps the saved URL so it can be re-enabled without re-typing.
        AppSettings.setCustomIrohRelayEnabled(ctx, false)
        assertEquals("", AppSettings.activeCustomIrohRelay(ctx))
        assertEquals("https://relay.example.com/", AppSettings.savedCustomIrohRelay(ctx))
        assertFalse(AppSettings.isCustomIrohRelayEnabled(ctx))
        AppSettings.setCustomIrohRelayEnabled(ctx, true)
        assertEquals("https://relay.example.com/", AppSettings.activeCustomIrohRelay(ctx))
        AppSettings.resetDefaults(ctx)
        assertEquals("", AppSettings.savedCustomIrohRelay(ctx))
        assertFalse(AppSettings.isCustomIrohRelayEnabled(ctx))
    }
}
