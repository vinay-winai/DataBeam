package com.vinaywinai.databeam

import android.content.Context
import android.content.ContextWrapper
import android.content.SharedPreferences
import java.io.File
import java.lang.reflect.Proxy
import java.nio.file.Files
import java.security.SecureRandom

internal class FakeAndroidTestEnv(private val dirPrefix: String) {
    val key = ByteArray(32).also { SecureRandom().nextBytes(it) }
    val prefsBacking = mutableMapOf<String, MutableMap<String, Any?>>()
    private val prefsProxies = mutableMapOf<String, SharedPreferences>()
    private val tempDirs = mutableListOf<File>()

    fun makePrefs(name: String): SharedPreferences = prefsProxies.getOrPut(name) {
        val backing = prefsBacking.getOrPut(name) { mutableMapOf() }
        Proxy.newProxyInstance(
            SharedPreferences::class.java.classLoader,
            arrayOf(SharedPreferences::class.java),
        ) { _, method, args ->
            when (method.name) {
                "getAll" -> backing.toMap()
                "getString" -> backing[args[0] as String] as? String ?: args[1] as? String
                "getStringSet" -> backing[args[0] as String] as? Set<*> ?: args[1] as? Set<*>
                "getBoolean" -> backing[args[0] as String] as? Boolean ?: args[1] as Boolean
                "getInt" -> backing[args[0] as String] as? Int ?: args[1] as Int
                "getLong" -> backing[args[0] as String] as? Long ?: args[1] as Long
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
            arrayOf(SharedPreferences.Editor::class.java),
        ) { _, method, args ->
            when (method.name) {
                "clear" -> { clearFirst = true; editor }
                "remove" -> { removals.add(args[0] as String); pending.remove(args[0] as String); editor }
                "putString", "putBoolean", "putInt", "putLong", "putStringSet" -> {
                    pending[args[0] as String] = args[1]
                    editor
                }
                "commit" -> { flush(); true }
                "apply" -> { flush(); Unit }
                else -> editor
            }
        } as SharedPreferences.Editor
        return editor
    }

    fun installEngine(clearSecureCache: Boolean = false) {
        prefsBacking.clear()
        prefsProxies.clear()
        AppSettings.resetCacheForTests()
        if (clearSecureCache) SecureStorage.clearInMemoryCacheForTests()
        SecureStorage.installTestEngine(object : SecureStorage.KeyEngine {
            override fun encrypt(context: Context, aad: ByteArray, plaintext: ByteArray) =
                SecureStorage.aesGcmEncryptWithRawKey(key, aad, plaintext)

            override fun decrypt(context: Context, aad: ByteArray, payload: SecureStorage.EncryptedPayload) =
                SecureStorage.aesGcmDecryptWithRawKey(key, aad, payload)
        })
    }

    fun newContext(reuseSingleDir: Boolean = false): Context {
        val dir = if (reuseSingleDir && tempDirs.isNotEmpty()) {
            tempDirs.first()
        } else {
            Files.createTempDirectory(dirPrefix).toFile().also { tempDirs.add(it) }
        }
        return object : ContextWrapper(null) {
            override fun getApplicationContext(): Context = this
            override fun getSharedPreferences(name: String?, mode: Int): SharedPreferences =
                makePrefs(requireNotNull(name))
            override fun getFilesDir(): File = dir
        }
    }

    fun tearDown(clearSecureCache: Boolean = false) {
        SecureStorage.installTestEngine(null)
        if (clearSecureCache) SecureStorage.clearInMemoryCacheForTests()
        AppSettings.resetCacheForTests()
        prefsBacking.clear()
        prefsProxies.clear()
        for (dir in tempDirs) dir.deleteRecursively()
        tempDirs.clear()
    }
}
