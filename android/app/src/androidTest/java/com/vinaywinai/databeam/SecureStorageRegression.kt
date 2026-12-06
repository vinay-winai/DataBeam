package com.vinaywinai.databeam

import android.app.Instrumentation
import android.content.Context
import android.content.ContextWrapper
import android.os.Bundle
import org.json.JSONObject
import java.io.File
import java.util.UUID
import javax.crypto.AEADBadTagException

/** Verifies real AndroidKeyStore AES-256-GCM encryption, migration, and tamper rejection on hardware. */
object SecureStorageRegression {
    fun run(runner: Instrumentation) {
        val c = runner.targetContext
        val nonce = UUID.randomUUID().toString()
        val root = File(c.filesDir, "sec-fixture-$nonce").apply { mkdirs() }
        val fake = object : ContextWrapper(c) {
            override fun getFilesDir() = root
            override fun getSharedPreferences(name: String, mode: Int) =
                c.getSharedPreferences("sec-$nonce-$name", mode)
        }
        var code = 1
        val result = Bundle()
        try {
            // 1. Hardware AndroidKeyStore encrypts/decrypts AppSettings and migrates plaintext keys.
            val settingsPrefs = fake.getSharedPreferences("settings", Context.MODE_PRIVATE)
            val legacySecret = "hw-secret-code-$nonce"
            val legacyRelay = "10.9.8.7:9009"
            settingsPrefs.edit()
                .putString("code-Croc", legacySecret)
                .putString("relay", legacyRelay)
                .putString("recent-Croc-send", "[\"$legacySecret\"]")
                .putBoolean("verifySasSend", true)
                .commit()

            check(AppSettings.code(fake, "Croc") == legacySecret)
            check(AppSettings.relay(fake) == legacyRelay)
            check(AppSettings.recent(fake, "Croc", "send") == listOf(legacySecret))
            check(AppSettings.verifySas(fake, "send"))
            check(settingsPrefs.all.keys == setOf("__enc_settings_v1")) {
                "Legacy plaintext settings keys survived migration: ${settingsPrefs.all.keys}"
            }
            val settingsBlob = settingsPrefs.getString("__enc_settings_v1", "")!!
            check(SecureStorage.isEncryptedEnvelope(settingsBlob))
            check(!settingsBlob.contains(legacySecret) && !settingsBlob.contains(legacyRelay))

            // 2. Evicting DEK cache forces real AndroidKeyStore hardware unwrap on next read.
            SecureStorage.clearInMemoryCacheForTests()
            AppSettings.resetCacheForTests()
            check(AppSettings.code(fake, "Croc") == legacySecret)

            // 3. Domain AAD mismatch & tampered ciphertext fail GCM authentication on hardware key.
            try {
                SecureStorage.decryptString(fake, "databeam:wrong-domain:v1", settingsBlob)
                error("Wrong AAD decrypted unexpectedly")
            } catch (_: AEADBadTagException) {
            }
            val parsed = JSONObject(settingsBlob)
            val ct = java.util.Base64.getDecoder().decode(parsed.getString("ct"))
            ct[0] = (ct[0].toInt() xor 0xFF).toByte()
            parsed.put("ct", java.util.Base64.getEncoder().encodeToString(ct))
            try {
                SecureStorage.decryptString(fake, "databeam:settings:v1", parsed.toString())
                error("Tampered ciphertext decrypted unexpectedly")
            } catch (_: AEADBadTagException) {
            }

            // 4. TransferService state & TransferCleanup history records stay encrypted at rest.
            val sasToken = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            val state = JSONObject()
                .put("id", "hw_rec_1")
                .put("action", "send")
                .put("mode", "Croc")
                .put("status", "stopped")
                .put("text", "hw test text")
                .put("payloadNames", org.json.JSONArray().put("Text"))
                .put("code", legacySecret)
                .put("crocSasResumeToken", sasToken)
            TransferService.saveState(fake, state, sync = true)
            val rawTransfer = fake.getSharedPreferences("transfer", Context.MODE_PRIVATE).getString("state", "")!!
            check(SecureStorage.isEncryptedEnvelope(rawTransfer))
            check(!rawTransfer.contains(legacySecret) && !rawTransfer.contains(sasToken))
            check(TransferService.state(fake).optString("crocSasResumeToken") == sasToken)

            TransferCleanup.record(fake, state, status = "stopped")
            val recFile = File(root, "transfer-records/hw_rec_1.json")
            val recRaw = recFile.readText()
            check(SecureStorage.isEncryptedEnvelope(recRaw))
            check(!recRaw.contains(legacySecret) && !recRaw.contains(sasToken))
            check(TransferCleanup.sendHistory(fake).single().optString("code") == legacySecret)

            val fixedTs = 123_456_789L
            val recvTsFile = File(root, "transfer-records/hw_rec_ts.json")
            recvTsFile.writeText(
                SecureStorage.encryptString(
                    fake,
                    "databeam:transfer-record:hw_rec_ts:v1",
                    JSONObject()
                        .put("id", "hw_rec_ts")
                        .put("action", "receive")
                        .put("mode", "Croc")
                        .put("status", "interrupted")
                        .put("updatedAt", fixedTs)
                        .put("crocSasResumeToken", sasToken)
                        .toString()
                )
            )
            TransferService.setBusyForTests(true)
            try {
                TransferCleanup.clearSasTokens(fake, "receive")
                check(TransferCleanup.crocReceiveHistory(fake).single { it.optString("id") == "hw_rec_ts" }.optString("crocSasResumeToken") == sasToken)
            } finally {
                TransferService.setBusyForTests(false)
            }
            TransferCleanup.clearSasTokens(fake, "receive")
            val cleanedHw = TransferCleanup.crocReceiveHistory(fake).single { it.optString("id") == "hw_rec_ts" }
            check(!cleanedHw.has("crocSasResumeToken") && cleanedHw.optLong("updatedAt") == fixedTs)

            code = 0
            result.putString("result", "PASS hardware AndroidKeyStore encryption, migration, tamper rejection, and transfer records")
        } catch (error: Throwable) {
            result.putString("error", error.stackTraceToString())
        } finally {
            AppSettings.resetCacheForTests()
            root.deleteRecursively()
            c.deleteSharedPreferences("sec-$nonce-settings")
            c.deleteSharedPreferences("sec-$nonce-transfer")
        }
        runner.finish(code, result)
    }
}
