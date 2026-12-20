package com.vinaywinai.databeam

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import org.json.JSONObject
import java.nio.charset.StandardCharsets
import java.security.KeyStore
import java.security.SecureRandom
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * Authenticates and encrypts DataBeam preferences, active transfer state, and transfer history
 * records at rest using AES-256-GCM backed by an Android Keystore key encryption key (KEK).
 */
object SecureStorage {
    private const val KEYSTORE_PROVIDER = "AndroidKeyStore"
    private const val KEK_ALIAS = "databeam_master_kek_v1"
    private const val KEYRING_PREFS = "databeam_keyring"
    private const val KEYRING_ENTRY = "wrapped_dek_v1"
    private const val ENVELOPE_VERSION = 1
    private const val ENVELOPE_ALG = "aes-256-gcm"
    private const val GCM_IV_BYTES = 12
    private const val GCM_TAG_BITS = 128
    private const val DEK_BYTES = 32
    private val DEK_WRAP_AAD = "databeam:dek:v1".toByteArray(StandardCharsets.UTF_8)

    interface KeyEngine {
        fun encrypt(context: Context, aad: ByteArray, plaintext: ByteArray): EncryptedPayload
        fun decrypt(context: Context, aad: ByteArray, payload: EncryptedPayload): ByteArray
    }

    data class EncryptedPayload(val iv: ByteArray, val ciphertext: ByteArray)

    private val random = SecureRandom()

    @Volatile
    private var testEngine: KeyEngine? = null

    // B14 tradeoff (accepted): the DEK spec is cached for the process
    // lifetime because AndroidKeyStore cannot perform arbitrary AES-GCM
    // data encryption with a non-exportable key in-process without a
    // per-op Keystore round trip. SecretKeySpec retains its own copy of
    // the key bytes (zeroing our source array does not clear it); the
    // exposure is limited to same-process memory disclosure. Revisit if
    // a Keystore-backed Cipher path becomes viable.
    @Volatile
    private var cachedDekSpec: SecretKeySpec? = null

    internal fun installTestEngine(engine: KeyEngine?) {
        synchronized(this) {
            testEngine = engine
            cachedDekSpec = null
        }
    }

    internal fun clearInMemoryCacheForTests() {
        synchronized(this) {
            cachedDekSpec = null
        }
    }

    fun isEncryptedEnvelope(raw: String): Boolean {
        val trimmed = raw.trim()
        if (!trimmed.startsWith("{")) return false
        return runCatching {
            val obj = JSONObject(trimmed)
            obj.optInt("databeam_enc") == ENVELOPE_VERSION && obj.optString("alg") == ENVELOPE_ALG
        }.getOrDefault(false)
    }

    fun encryptString(
        context: Context,
        domainAad: String,
        plaintext: String,
        markMigrated: Boolean = true,
    ): String {
        val aad = domainAad.toByteArray(StandardCharsets.UTF_8)
        val payload = engine().encrypt(context, aad, plaintext.toByteArray(StandardCharsets.UTF_8))
        val enc = Base64.getEncoder()
        val envelope = JSONObject()
            .put("databeam_enc", ENVELOPE_VERSION)
            .put("alg", ENVELOPE_ALG)
            .put("iv", enc.encodeToString(payload.iv))
            .put("ct", enc.encodeToString(payload.ciphertext))
            .toString()
        if (markMigrated) recordMigrated(context, domainAad)
        return envelope
    }

    // Legacy-plaintext migration record (B7, mirrors desktop secure_storage):
    // each AAD (settings/state singletons; per-record for history files) is
    // recorded after an encrypted write persists for it. While this record is
    // intact, plaintext presented for that AAD is rejected instead of trusted
    // (accidental-downgrade / partial-migration protection), while AADs never
    // yet encrypted still migrate on next write. It does not defend against
    // an attacker who can delete or edit app storage SharedPreferences.
    private const val MIGRATION_PREFS = "databeam_storage_migration"
    private const val MIGRATED_AADS_KEY = "migrated_aads"
    private val migrationPrefsLock = Any()

    internal fun recordMigrated(context: Context, domainAad: String) {
        synchronized(migrationPrefsLock) {
            runCatching {
                val prefs = context.getSharedPreferences(MIGRATION_PREFS, Context.MODE_PRIVATE)
                val aads = prefs.getStringSet(MIGRATED_AADS_KEY, emptySet())?.toMutableSet() ?: mutableSetOf()
                if (aads.add(domainAad)) prefs.edit().putStringSet(MIGRATED_AADS_KEY, aads).commit()
            }
        }
    }

    private fun wasMigrated(context: Context, domainAad: String): Boolean =
        runCatching {
            context.getSharedPreferences(MIGRATION_PREFS, Context.MODE_PRIVATE)
                .getStringSet(MIGRATED_AADS_KEY, emptySet())?.contains(domainAad) == true
        }.getOrDefault(false)

    private fun legacyPlaintext(context: Context, domainAad: String, stored: String): Pair<String, Boolean> {
        require(!wasMigrated(context, domainAad)) {
            "Legacy plaintext rejected after encrypted-storage migration"
        }
        return stored to false
    }

    fun decryptString(context: Context, domainAad: String, stored: String): String {
        val (plain, wasEncrypted) = decryptIfEnvelope(context, domainAad, stored)
        require(wasEncrypted) { "Not a DataBeam encrypted payload" }
        return plain
    }

    /**
     * Parses `stored` once and returns `(plaintext, wasEncrypted)`.
     * Throws on tampered or wrong-domain encrypted envelopes; returns legacy plaintext unchanged.
     */
    fun decryptIfEnvelope(context: Context, domainAad: String, stored: String): Pair<String, Boolean> {
        val trimmed = stored.trim()
        if (!trimmed.startsWith("{")) return legacyPlaintext(context, domainAad, stored)
        val obj = runCatching { JSONObject(trimmed) }.getOrNull() ?: return legacyPlaintext(context, domainAad, stored)
        if (!obj.has("databeam_enc")) {
            return legacyPlaintext(context, domainAad, stored)
        }
        require(obj.optInt("databeam_enc") == ENVELOPE_VERSION && obj.optString("alg") == ENVELOPE_ALG) {
            "Unsupported DataBeam encrypted payload"
        }
        val dec = Base64.getDecoder()
        val iv = dec.decode(obj.getString("iv"))
        require(iv.size == GCM_IV_BYTES) { "Invalid IV size" }
        val ct = dec.decode(obj.getString("ct"))
        val plain = engine().decrypt(context, domainAad.toByteArray(StandardCharsets.UTF_8), EncryptedPayload(iv, ct))
        return String(plain, StandardCharsets.UTF_8) to true
    }

    private fun engine(): KeyEngine = testEngine ?: AndroidKeyStoreEngine

    internal fun aesGcmEncryptWithRawKey(keyBytes: ByteArray, aad: ByteArray, plaintext: ByteArray): EncryptedPayload {
        val iv = ByteArray(GCM_IV_BYTES)
        random.nextBytes(iv)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, SecretKeySpec(keyBytes, "AES"), GCMParameterSpec(GCM_TAG_BITS, iv))
        cipher.updateAAD(aad)
        return EncryptedPayload(iv, cipher.doFinal(plaintext))
    }

    internal fun aesGcmDecryptWithRawKey(keyBytes: ByteArray, aad: ByteArray, payload: EncryptedPayload): ByteArray {
        require(payload.iv.size == GCM_IV_BYTES) { "Invalid IV size" }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, SecretKeySpec(keyBytes, "AES"), GCMParameterSpec(GCM_TAG_BITS, payload.iv))
        cipher.updateAAD(aad)
        return cipher.doFinal(payload.ciphertext)
    }

    private object AndroidKeyStoreEngine : KeyEngine {
        override fun encrypt(context: Context, aad: ByteArray, plaintext: ByteArray): EncryptedPayload {
            val dek = obtainDek(runCatching { context.applicationContext }.getOrNull() ?: context)
            val iv = ByteArray(GCM_IV_BYTES)
            random.nextBytes(iv)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, dek, GCMParameterSpec(GCM_TAG_BITS, iv))
            cipher.updateAAD(aad)
            return EncryptedPayload(iv, cipher.doFinal(plaintext))
        }

        override fun decrypt(context: Context, aad: ByteArray, payload: EncryptedPayload): ByteArray {
            require(payload.iv.size == GCM_IV_BYTES) { "Invalid IV size" }
            val dek = obtainDek(runCatching { context.applicationContext }.getOrNull() ?: context)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, dek, GCMParameterSpec(GCM_TAG_BITS, payload.iv))
            cipher.updateAAD(aad)
            return cipher.doFinal(payload.ciphertext)
        }

        private fun obtainDek(context: Context): SecretKeySpec {
            cachedDekSpec?.let { return it }
            synchronized(SecureStorage) {
                cachedDekSpec?.let { return it }
                val prefs = context.getSharedPreferences(KEYRING_PREFS, Context.MODE_PRIVATE)
                val existing = prefs.getString(KEYRING_ENTRY, null)
                val ks = KeyStore.getInstance(KEYSTORE_PROVIDER).apply { load(null) }
                val existingKek = runCatching { ks.getKey(KEK_ALIAS, null) as? SecretKey }.getOrNull()
                val rawDek = if (!existing.isNullOrBlank()) {
                    val kek = existingKek ?: error("Android Keystore key missing for stored encryption key")
                    runCatching { unwrapDek(kek, existing) }.getOrElse { err ->
                        throw IllegalStateException("Stored encryption key could not be unwrapped from Android Keystore", err)
                    }
                } else {
                    val fresh = ByteArray(DEK_BYTES)
                    random.nextBytes(fresh)
                    val kek = existingKek ?: createKek()
                    val wrapped = runCatching { wrapDek(kek, fresh) }.getOrElse {
                        runCatching { ks.deleteEntry(KEK_ALIAS) }
                        wrapDek(createKek(), fresh)
                    }
                    check(prefs.edit().putString(KEYRING_ENTRY, wrapped).commit()) {
                        "Could not persist wrapped encryption key"
                    }
                    fresh
                }
                val spec = SecretKeySpec(rawDek, "AES")
                rawDek.fill(0)
                cachedDekSpec = spec
                return spec
            }
        }

        private fun createKek(): SecretKey {
            val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE_PROVIDER)
            val spec = KeyGenParameterSpec.Builder(
                KEK_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setRandomizedEncryptionRequired(true)
                .setUserAuthenticationRequired(false)
                .build()
            generator.init(spec)
            return generator.generateKey()
        }

        private fun wrapDek(kek: SecretKey, rawDek: ByteArray): String {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, kek)
            cipher.updateAAD(DEK_WRAP_AAD)
            val wrapped = cipher.doFinal(rawDek)
            val enc = Base64.getEncoder()
            return "${enc.encodeToString(cipher.iv)}:${enc.encodeToString(wrapped)}"
        }

        private fun unwrapDek(kek: SecretKey, encoded: String): ByteArray {
            val parts = encoded.split(':', limit = 2)
            require(parts.size == 2) { "Corrupt wrapped key entry" }
            val dec = Base64.getDecoder()
            val iv = dec.decode(parts[0])
            val ct = dec.decode(parts[1])
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, kek, GCMParameterSpec(GCM_TAG_BITS, iv))
            cipher.updateAAD(DEK_WRAP_AAD)
            return cipher.doFinal(ct)
        }
    }
}
