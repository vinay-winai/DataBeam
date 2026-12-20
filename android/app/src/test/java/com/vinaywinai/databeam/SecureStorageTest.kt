package com.vinaywinai.databeam

import android.content.Context
import android.content.ContextWrapper
import android.content.SharedPreferences
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test
import java.io.File
import java.lang.reflect.Proxy
import java.nio.file.Files
import java.security.SecureRandom
import javax.crypto.AEADBadTagException

class SecureStorageTest {
    private val key = ByteArray(32).also { SecureRandom().nextBytes(it) }
    private val prefsBacking = mutableMapOf<String, MutableMap<String, Any?>>()
    private val prefsProxies = mutableMapOf<String, SharedPreferences>()
    private var tempFilesDir: File? = null

    private fun makePrefs(name: String): SharedPreferences = prefsProxies.getOrPut(name) {
        val backing = prefsBacking.getOrPut(name) { mutableMapOf() }
        Proxy.newProxyInstance(
            SharedPreferences::class.java.classLoader,
            arrayOf(SharedPreferences::class.java)
        ) { _, method, args ->
            when (method.name) {
                "getAll" -> backing.toMap()
                "getString" -> backing[args[0] as String] as? String ?: args[1] as? String
                "getStringSet" -> backing[args[0] as String] as? Set<*> ?: args[1] as? Set<*>
                "getBoolean" -> backing[args[0] as String] as? Boolean ?: args[1] as Boolean
                "getInt" -> backing[args[0] as String] as? Int ?: args[1] as Int
                "contains" -> backing.containsKey(args[0] as String)
                "edit" -> makeEditor(backing)
                else -> null
            }
        } as SharedPreferences
    }

    private fun makeEditor(backing: MutableMap<String, Any?>): SharedPreferences.Editor {
        var clearFirst = false
        val pending = mutableMapOf<String, Any?>()
        val removals = mutableSetOf<String>()
        fun flush() {
            if (clearFirst) backing.clear()
            for (k in removals) backing.remove(k)
            for ((k, v) in pending) {
                if (v == null) backing.remove(k) else backing[k] = v
            }
        }
        lateinit var editor: SharedPreferences.Editor
        editor = Proxy.newProxyInstance(
            SharedPreferences.Editor::class.java.classLoader,
            arrayOf(SharedPreferences.Editor::class.java)
        ) { _, method, args ->
            when (method.name) {
                "clear" -> { clearFirst = true; editor }
                "remove" -> { removals.add(args[0] as String); pending.remove(args[0] as String); editor }
                "putString" -> { pending[args[0] as String] = args[1]; editor }
                "putBoolean" -> { pending[args[0] as String] = args[1]; editor }
                "putInt" -> { pending[args[0] as String] = args[1]; editor }
                "putLong" -> { pending[args[0] as String] = args[1]; editor }
                "putStringSet" -> { pending[args[0] as String] = args[1]; editor }
                "commit" -> { flush(); true }
                "apply" -> { flush(); Unit }
                else -> editor
            }
        } as SharedPreferences.Editor
        return editor
    }

    private fun fakeContext(): Context = object : ContextWrapper(null) {
        override fun getApplicationContext(): Context = this
        override fun getSharedPreferences(name: String?, mode: Int): SharedPreferences =
            makePrefs(requireNotNull(name))
        override fun getFilesDir(): File =
            tempFilesDir ?: Files.createTempDirectory("databeam-sec-").toFile().also { tempFilesDir = it }
    }

    @Before fun setUp() {
        prefsBacking.clear()
        prefsProxies.clear()
        AppSettings.resetCacheForTests()
        SecureStorage.installTestEngine(object : SecureStorage.KeyEngine {
            override fun encrypt(context: Context, aad: ByteArray, plaintext: ByteArray) =
                SecureStorage.aesGcmEncryptWithRawKey(key, aad, plaintext)

            override fun decrypt(context: Context, aad: ByteArray, payload: SecureStorage.EncryptedPayload) =
                SecureStorage.aesGcmDecryptWithRawKey(key, aad, payload)
        })
    }

    @After fun tearDown() {
        SecureStorage.installTestEngine(null)
        AppSettings.resetCacheForTests()
        prefsBacking.clear()
        prefsProxies.clear()
        tempFilesDir?.deleteRecursively()
        tempFilesDir = null
    }

    @Test fun envelopeEncryptsHidesSecretsAndRejectsTamperingOrWrongDomain() {
        val ctx = fakeContext()
        val secretCode = "7777-secret-phrase"
        val envelope = SecureStorage.encryptString(ctx, "databeam:settings:v1", secretCode)
        assertTrue(SecureStorage.isEncryptedEnvelope(envelope))
        assertFalse(envelope.contains(secretCode))
        assertEquals(secretCode, SecureStorage.decryptString(ctx, "databeam:settings:v1", envelope))

        val parsed = JSONObject(envelope)
        assertEquals(1, parsed.getInt("databeam_enc"))
        assertEquals("aes-256-gcm", parsed.getString("alg"))

        try {
            SecureStorage.decryptString(ctx, "databeam:transfer-state:v1", envelope)
            fail("Different AAD domain must fail GCM authentication")
        } catch (_: AEADBadTagException) {
        }

        val tamperedBytes = java.util.Base64.getDecoder().decode(parsed.getString("ct"))
        tamperedBytes[0] = (tamperedBytes[0].toInt() xor 0xFF).toByte()
        parsed.put("ct", java.util.Base64.getEncoder().encodeToString(tamperedBytes))
        try {
            SecureStorage.decryptString(ctx, "databeam:settings:v1", parsed.toString())
            fail("Modified ciphertext must fail GCM authentication")
        } catch (_: AEADBadTagException) {
        }
    }

    @Test fun legacyPlaintextAcceptedOnlyBeforeMigrationMarker() {
        val ctx = fakeContext()
        val aad = "databeam:test-b7:v1"
        // Before any encrypted write for this AAD: legacy plaintext migrates in.
        val (plain, wasEncrypted) = SecureStorage.decryptIfEnvelope(ctx, aad, "{\"secret\":\"old\"}")
        assertFalse(wasEncrypted)
        assertEquals("{\"secret\":\"old\"}", plain)
        // First encrypted write records the migration...
        SecureStorage.encryptString(ctx, aad, "new")
        // ...after which a stripped/crafted plaintext replacement is rejected.
        try {
            SecureStorage.decryptIfEnvelope(ctx, aad, "{\"secret\":\"crafted\"}")
            fail("Legacy plaintext must be rejected after the AAD migrated")
        } catch (_: IllegalArgumentException) {
        }
        // A different, never-encrypted AAD (unmigrated legacy sibling) still migrates.
        val (sibling, siblingEncrypted) = SecureStorage.decryptIfEnvelope(ctx, "databeam:test-b7-sibling:v1", "{\"secret\":\"old\"}")
        assertFalse(siblingEncrypted)
        assertEquals("{\"secret\":\"old\"}", sibling)
    }

    @Test fun appSettingsEncryptsAtRestAndMigratesLegacyPlaintextKeys() {
        val ctx = fakeContext()
        val rawPrefs = prefsBacking.getOrPut("settings") { mutableMapOf() }
        rawPrefs["code-Croc"] = "legacycustomcode99"
        rawPrefs["relay"] = "192.168.1.99:9009"
        rawPrefs["recent-Croc-send"] = "[\"legacycustomcode99\"]"
        rawPrefs["verifySasSend"] = true

        assertEquals("legacycustomcode99", AppSettings.code(ctx, "Croc"))
        assertEquals("192.168.1.99:9009", AppSettings.relay(ctx))
        assertEquals(listOf("legacycustomcode99"), AppSettings.recent(ctx, "Croc", "send"))
        assertTrue(AppSettings.verifySas(ctx, "send"))

        // Migration removes all legacy plaintext keys and stores only encrypted blob.
        assertEquals(setOf("__enc_settings_v1"), rawPrefs.keys)
        val blob = rawPrefs["__enc_settings_v1"] as String
        assertTrue(SecureStorage.isEncryptedEnvelope(blob))
        assertFalse(blob.contains("legacycustomcode99"))
        assertFalse(blob.contains("192.168.1.99"))

        AppSettings.remember(ctx, "EasySendMe", "send", "teamshare-esm")
        val updatedBlob = rawPrefs["__enc_settings_v1"] as String
        assertFalse(updatedBlob.contains("teamshare-esm"))
        assertEquals(listOf("teamshare-esm"), AppSettings.recent(ctx, "EasySendMe", "send"))
    }

    @Test fun transferStateAndCleanupHistoryEncryptCodesAndTokensAtRest() {
        val ctx = fakeContext()
        val secretCode = "private-history-code"
        val secretText = "One-time recovery code"
        val sasToken = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
        val state = JSONObject()
            .put("id", "sec_hist_1")
            .put("action", "send")
            .put("mode", "Croc")
            .put("status", "stopped")
            .put("code", secretCode)
            .put("text", secretText)
            .put("crocSasResumeToken", sasToken)

        TransferService.saveState(ctx, state, sync = true)
        val rawState = prefsBacking["transfer"]!!["state"] as String
        assertTrue(SecureStorage.isEncryptedEnvelope(rawState))
        assertFalse(rawState.contains(secretCode))
        assertFalse(rawState.contains(sasToken))
        val decodedState = TransferService.state(ctx)
        assertEquals(secretCode, decodedState.optString("code"))
        assertEquals(sasToken, decodedState.optString("crocSasResumeToken"))

        TransferCleanup.record(ctx, state, status = "stopped")
        val recordFile = File(ctx.filesDir, "transfer-records/sec_hist_1.json")
        val diskRecord = recordFile.readText()
        assertTrue(SecureStorage.isEncryptedEnvelope(diskRecord))
        assertFalse(diskRecord.contains(secretCode))
        assertFalse(diskRecord.contains(secretText))
        assertFalse(diskRecord.contains(sasToken))

        val loadedHistory = TransferCleanup.sendHistory(ctx)
        assertEquals(1, loadedHistory.size)
        assertEquals(secretCode, loadedHistory[0].optString("code"))
        assertEquals(sasToken, loadedHistory[0].optString("crocSasResumeToken"))

        TransferService.clearState(ctx, sync = true)
        assertEquals(0, TransferService.state(ctx).length())
        TransferCleanup.discardSend(ctx, "sec_hist_1")
        assertFalse(recordFile.exists())
        assertTrue(TransferCleanup.sendHistory(ctx).isEmpty())
    }

    @Test fun decryptIfEnvelopeRejectsUnsupportedVersionWrongAlgAndBadIv() {
        val ctx = fakeContext()
        val futureEnv = JSONObject()
            .put("databeam_enc", 2)
            .put("alg", "aes-256-gcm")
            .put("iv", java.util.Base64.getEncoder().encodeToString(ByteArray(12)))
            .put("ct", java.util.Base64.getEncoder().encodeToString(ByteArray(16)))
            .toString()
        assertTrue(
            runCatching { SecureStorage.decryptIfEnvelope(ctx, "databeam:settings:v1", futureEnv) }.isFailure
        )

        val wrongAlg = JSONObject()
            .put("databeam_enc", 1)
            .put("alg", "chacha20-poly1305")
            .put("iv", java.util.Base64.getEncoder().encodeToString(ByteArray(12)))
            .put("ct", java.util.Base64.getEncoder().encodeToString(ByteArray(16)))
            .toString()
        assertTrue(
            runCatching { SecureStorage.decryptIfEnvelope(ctx, "databeam:settings:v1", wrongAlg) }.isFailure
        )

        val badIv = JSONObject()
            .put("databeam_enc", 1)
            .put("alg", "aes-256-gcm")
            .put("iv", java.util.Base64.getEncoder().encodeToString(ByteArray(4)))
            .put("ct", java.util.Base64.getEncoder().encodeToString(ByteArray(16)))
            .toString()
        assertTrue(
            runCatching { SecureStorage.decryptIfEnvelope(ctx, "databeam:settings:v1", badIv) }.isFailure
        )
    }

    @Test fun appSettingsPreservesUnreadableEncryptedBlobWithoutOverwriting() {
        val ctx = fakeContext()
        val futureBlob = JSONObject()
            .put("databeam_enc", 2)
            .put("alg", "aes-256-gcm")
            .put("iv", "AAAAAAAAAAAAAAAA")
            .put("ct", "BBBBBBBBBBBBBBBBBBBB")
            .toString()
        prefsBacking.getOrPut("settings") { mutableMapOf() }["__enc_settings_v1"] = futureBlob
        assertEquals("", AppSettings.code(ctx, "Croc"))
        AppSettings.setCode(ctx, "Croc", "overwrite-attempt")
        assertEquals(futureBlob, prefsBacking["settings"]!!["__enc_settings_v1"])
    }

    @Test fun transferCleanupMigratesLegacyRecordsProtectsUnreadableDirsAndClearsCompatBreak() {
        val ctx = fakeContext()
        val legacyId = "legacy_plain_1"
        val legacyFile = File(ctx.filesDir, "transfer-records/$legacyId.json").apply { parentFile!!.mkdirs() }
        val legacyJson = JSONObject()
            .put("id", legacyId)
            .put("action", "send")
            .put("mode", "Croc")
            .put("status", "stopped")
            .put("text", "legacy-secret-text")
            .put("code", "plain-secret-99")
            .put("updatedAt", 10L)
            .toString()
        legacyFile.writeText(legacyJson)

        val loaded = TransferCleanup.sendHistory(ctx)
        assertEquals(1, loaded.size)
        assertEquals("plain-secret-99", loaded[0].optString("code"))
        assertTrue(SecureStorage.isEncryptedEnvelope(legacyFile.readText()))

        // Simulate compat-epoch upgrade clearing history, partials, and coupled transfer state.
        File(ctx.filesDir, "received/p1").apply { mkdirs() }.resolve("part.bin").writeText("abc")
        File(ctx.filesDir, "blobs/b1").apply { mkdirs() }.resolve("blob.bin").writeText("def")
        File(ctx.filesDir, "outgoing/o1").apply { mkdirs() }.resolve("out.bin").writeText("ghi")
        File(ctx.filesDir, "croc-resume").apply { mkdirs() }.resolve("r1.json").writeText("{}")
        AppSettings.setVerifySas(ctx, "send", true)
        AppSettings.setVerifySas(ctx, "receive", true)
        AppSettings.setRelay(ctx, "custom.relay:9009")
        AppSettings.remember(ctx, "Croc", "send", "remembered-code-1")
        TransferService.saveState(
            ctx,
            JSONObject().put("id", "sess1").put("status", "stopped").put("action", "send"),
            sync = true
        )
        File(ctx.filesDir, "compat-epoch").writeText("1")

        assertTrue(TransferCleanup.ensureCompatEpoch(ctx))
        assertFalse(File(ctx.filesDir, "received/p1").exists())
        assertFalse(File(ctx.filesDir, "blobs/b1").exists())
        assertFalse(File(ctx.filesDir, "outgoing/o1").exists())
        assertFalse(File(ctx.filesDir, "croc-resume").exists())
        assertFalse(legacyFile.exists())
        assertEquals(0, TransferService.state(ctx).length())
        assertFalse(AppSettings.verifySas(ctx, "send"))
        assertFalse(AppSettings.verifySas(ctx, "receive"))
        assertEquals("", AppSettings.code(ctx, "Croc"))
        assertTrue(AppSettings.recent(ctx, "Croc", "send").isEmpty())
        assertEquals("custom.relay:9009", AppSettings.relay(ctx))
        assertFalse(TransferCleanup.ensureCompatEpoch(ctx))
    }

    @Test fun transferCleanupPreservesBlobsForUnreadableRecordsAndSkipsCompatDowngrade() {
        val ctx = fakeContext()
        File(ctx.filesDir, "compat-epoch").writeText(
            (TransferCleanup.CURRENT_STORAGE_COMPAT_EPOCH + 1).toString()
        )
        val unreadableId = "unreadable_rec_1"
        val recFile = File(ctx.filesDir, "transfer-records/$unreadableId.json").apply { parentFile!!.mkdirs() }
        recFile.writeText("{not-json-at-all")
        val unreadableBlob = File(ctx.filesDir, "blobs/$unreadableId/chunk.bin").apply {
            parentFile!!.mkdirs()
            writeText("keep-unreadable-blob")
        }

        // Downgrade epoch must not clear records, blobs, or downgrade marker.
        assertFalse(TransferCleanup.ensureCompatEpoch(ctx))
        assertTrue(unreadableBlob.exists())
        assertEquals(
            (TransferCleanup.CURRENT_STORAGE_COMPAT_EPOCH + 1).toString(),
            File(ctx.filesDir, "compat-epoch").readText()
        )

        // Expiring and capping other records that point at the same cacheBase must keep blobs belonging to unreadable records.
        val sharedCacheBase = File(ctx.filesDir.canonicalFile, "blobs/$unreadableId").absolutePath
        File(ctx.filesDir, "transfer-records/old_rec_1.json").writeText(
            JSONObject()
                .put("id", "old_rec_1")
                .put("action", "receive")
                .put("mode", "Sendme")
                .put("status", "complete")
                .put("workingCleaned", true)
                .put("cacheBase", sharedCacheBase)
                .put("updatedAt", 1L)
                .toString()
        )
        AppSettings.setCleanupDays(ctx, 7)
        TransferCleanup.clearAgedTransfers(ctx)
        assertFalse(File(ctx.filesDir, "transfer-records/old_rec_1.json").exists())
        assertTrue(unreadableBlob.exists())

        val now = System.currentTimeMillis()
        File(ctx.filesDir, "transfer-records/cap_old.json").writeText(
            JSONObject()
                .put("id", "cap_old")
                .put("action", "receive")
                .put("mode", "Sendme")
                .put("status", "complete")
                .put("workingCleaned", true)
                .put("cacheBase", sharedCacheBase)
                .put("updatedAt", now - 10_000L)
                .toString()
        )
        File(ctx.filesDir, "transfer-records/cap_new.json").writeText(
            JSONObject()
                .put("id", "cap_new")
                .put("action", "receive")
                .put("mode", "Sendme")
                .put("status", "complete")
                .put("workingCleaned", true)
                .put("updatedAt", now)
                .toString()
        )
        TransferCleanup.capHistory(ctx, limit = 1)
        assertFalse(File(ctx.filesDir, "transfer-records/cap_old.json").exists())
        assertTrue(unreadableBlob.exists())
    }

    @Test fun transferCleanupClearSasTokensPreservesUpdatedAtAndRespectsBusyGuard() {
        val ctx = fakeContext()
        val sasToken = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"
        val recvTs = 123_456_789L
        val sendTs = 654_321_987L
        val recvId = "sas_recv_ts"
        val sendId = "sas_send_ts"
        File(ctx.filesDir, "transfer-records").mkdirs()
        File(ctx.filesDir, "transfer-records/$recvId.json").writeText(
            SecureStorage.encryptString(
                ctx,
                "databeam:transfer-record:$recvId:v1",
                JSONObject()
                    .put("id", recvId)
                    .put("action", "receive")
                    .put("mode", "Croc")
                    .put("status", "interrupted")
                    .put("updatedAt", recvTs)
                    .put("crocSasResumeToken", sasToken)
                    .toString()
            )
        )
        val sendSnapshot = JSONObject()
            .put("id", sendId)
            .put("action", "send")
            .put("mode", "Croc")
            .put("status", "stopped")
            .put("payloadNames", org.json.JSONArray().put("file.bin"))
            .put("updatedAt", sendTs)
            .put("crocSasResumeToken", sasToken)
        File(ctx.filesDir, "transfer-records/$sendId.json").writeText(
            SecureStorage.encryptString(ctx, "databeam:transfer-record:$sendId:v1", sendSnapshot.toString())
        )

        TransferService.setBusyForTests(true)
        try {
            TransferCleanup.clearSasTokens(ctx, "receive")
            TransferCleanup.updateSasAndClearTokens(ctx, JSONObject(sendSnapshot.toString()).apply { remove("crocSasResumeToken") }, "send")
            val stillLockedRecv = TransferCleanup.crocReceiveHistory(ctx).single { it.optString("id") == recvId }
            val stillLockedSend = TransferCleanup.sendHistory(ctx).single { it.optString("id") == sendId }
            assertEquals(sasToken, stillLockedRecv.optString("crocSasResumeToken"))
            assertEquals(sasToken, stillLockedSend.optString("crocSasResumeToken"))
        } finally {
            TransferService.setBusyForTests(false)
        }

        TransferCleanup.clearSasTokens(ctx, "receive")
        val updatedRecv = TransferCleanup.crocReceiveHistory(ctx).single { it.optString("id") == recvId }
        assertFalse(updatedRecv.has("crocSasResumeToken"))
        assertEquals(recvTs, updatedRecv.optLong("updatedAt"))

        sendSnapshot.remove("crocSasResumeToken")
        TransferCleanup.updateSasAndClearTokens(ctx, sendSnapshot, "send")
        val updatedSend = TransferCleanup.sendHistory(ctx).single { it.optString("id") == sendId }
        assertFalse(updatedSend.has("crocSasResumeToken"))
        assertEquals(sendTs, updatedSend.optLong("updatedAt"))
    }

    @Test fun savedCustomCrocRelaysMigrateValidatePasswordAndIsolateEasySendMe() {
        val ctx = fakeContext()
        AppSettings.setRelay(ctx, "192.168.1.50:9009")
        assertEquals("192.168.1.50:9009", AppSettings.relay(ctx))
        assertEquals(1, AppSettings.savedCustomRelays(ctx).size)

        // Personal non-public relay requires password before saving or transferring.
        assertTrue(AppSettings.activeCustomRelayConfig(ctx).isFailure)
        assertTrue(AppSettings.upsertCustomRelay(ctx, null, "129.225.84.238:9109", "").isFailure)

        val personal = AppSettings.upsertCustomRelay(ctx, null, "129.225.84.238:9109", "my-relay-secret").getOrThrow()
        assertEquals("129.225.84.238:9109", AppSettings.relay(ctx))
        assertEquals("129.225.84.238:9109" to "my-relay-secret", AppSettings.activeCustomRelayConfig(ctx).getOrThrow())
        // EasySendMe omits user non-loopback custom relays.
        assertEquals("", AppSettings.easySendMeCrocRelay(ctx))

        // Selecting None clears active custom relay while preserving saved list.
        AppSettings.selectCustomRelay(ctx, null)
        assertEquals("", AppSettings.relay(ctx))
        assertEquals(2, AppSettings.savedCustomRelays(ctx).size)

        // Known public and loopback relays allow blank password; loopback stays enabled for ESM tests.
        assertTrue(AppSettings.upsertCustomRelay(ctx, null, "croc.schollz.com:9009", "").isSuccess)
        val loopback = AppSettings.upsertCustomRelay(ctx, null, "127.0.0.1:19009", "").getOrThrow()
        assertEquals("127.0.0.1:19009", AppSettings.easySendMeCrocRelay(ctx))

        AppSettings.deleteCustomRelay(ctx, loopback.id)
        AppSettings.deleteCustomRelay(ctx, personal.id)
        assertEquals("", AppSettings.relay(ctx))
    }

    @Test fun deferredMigrationMarkerOnlyRecordsAfterPersistenceAndConcurrentUpdatesKeepAllAads() {
        val ctx = fakeContext()
        val aad = "databeam:deferred-migration:v1"
        SecureStorage.encryptString(ctx, aad, "payload", markMigrated = false)
        // Before persistence calls recordMigrated, legacy plaintext is still accepted.
        val (plain, wasEncrypted) = SecureStorage.decryptIfEnvelope(ctx, aad, "{\"legacy\":true}")
        assertFalse(wasEncrypted)
        assertEquals("{\"legacy\":true}", plain)

        SecureStorage.recordMigrated(ctx, aad)
        assertTrue(runCatching {
            SecureStorage.decryptIfEnvelope(ctx, aad, "{\"legacy\":true}")
        }.isFailure)

        val count = 24
        val threads = (0 until count).map { idx ->
            Thread {
                SecureStorage.recordMigrated(ctx, "databeam:concurrent:$idx:v1")
            }.also { it.start() }
        }
        threads.forEach { it.join() }
        for (idx in 0 until count) {
            val concurrentAad = "databeam:concurrent:$idx:v1"
            assertTrue(
                "Expected $concurrentAad to remain recorded after concurrent updates",
                runCatching { SecureStorage.decryptIfEnvelope(ctx, concurrentAad, "{\"legacy\":true}") }.isFailure,
            )
        }
    }
}
