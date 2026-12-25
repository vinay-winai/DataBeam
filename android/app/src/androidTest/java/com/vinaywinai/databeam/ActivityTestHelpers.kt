package com.vinaywinai.databeam

import android.app.Activity
import android.app.Instrumentation
import android.content.ContentValues
import android.content.Context
import android.content.ContextWrapper
import android.content.Intent
import android.content.SharedPreferences
import android.graphics.Bitmap
import android.net.Uri
import android.provider.MediaStore
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import java.io.File
import java.io.InputStream
import java.security.MessageDigest
import java.util.UUID

internal fun Instrumentation.runOnMain(block: () -> Unit) {
    var failure: Throwable? = null
    runOnMainSync {
        try {
            block()
        } catch (error: Throwable) {
            failure = error
        }
    }
    failure?.let { throw it }
}

internal fun Instrumentation.launchMainActivity(configure: Intent.() -> Unit = {}): MainActivity =
    startActivitySync(
        Intent(targetContext, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            .apply(configure)
    ) as MainActivity

internal fun Activity?.mainField(name: String): Any? =
    MainActivity::class.java.getDeclaredField(name).apply { isAccessible = true }.get(this)

internal fun Activity?.callMain(name: String): Any? =
    MainActivity::class.java.getDeclaredMethod(name).apply { isAccessible = true }.invoke(this)

internal fun Activity?.callMain(name: String, vararg typedArgs: Pair<Class<*>, Any?>): Any? =
    MainActivity::class.java
        .getDeclaredMethod(name, *typedArgs.map { it.first }.toTypedArray())
        .apply { isAccessible = true }
        .invoke(this, *typedArgs.map { it.second }.toTypedArray())

internal fun Activity?.renderMain() {
    (this as MainActivity).render()
}

internal fun Activity.selectEngineForTest(mode: String) {
    (this as MainActivity).selectMode(mode)
}

internal fun navigationButton(activity: Activity?, page: String): Button {
    val tabs = activity.mainField("navigationTabs") as Map<*, *>
    (tabs[page] as? Button)?.let { return it }
    val label = when (page) {
        "send" -> "Send"
        "receive" -> "Receive"
        "transfer" -> "Transfer"
        "history" -> "History"
        "settings" -> "Settings"
        else -> error("Unknown tab $page")
    }
    val footer = activity.mainField("footer") as ViewGroup
    for (i in 0 until footer.childCount) {
        val child = footer.getChildAt(i)
        if (child is Button && child.text.toString() == label) return child
    }
    error("Missing navigation button $label")
}

internal fun View.findView(predicate: (View) -> Boolean): View? {
    if (predicate(this)) return this
    if (this is ViewGroup) {
        for (i in 0 until childCount) {
            getChildAt(i).findView(predicate)?.let { return it }
        }
    }
    return null
}

internal fun View.findButton(text: String): Button? =
    findView { it is Button && it.text.toString() == text } as? Button

internal fun Instrumentation.withScreenshot(errorMessage: String = "Screenshot unavailable", useBitmap: (Bitmap) -> Unit) {
    waitForIdleSync()
    val shot = uiAutomation.takeScreenshot() ?: error(errorMessage)
    try {
        useBitmap(shot)
    } finally {
        shot.recycle()
    }
}

internal fun Instrumentation.saveScreenshot(cacheDir: File, name: String) {
    waitForIdleSync()
    uiAutomation.takeScreenshot()?.let { bitmap ->
        try {
            File(cacheDir, name).outputStream().use {
                bitmap.compress(Bitmap.CompressFormat.PNG, 100, it)
            }
        } finally {
            bitmap.recycle()
        }
    }
}

internal fun sha256Hex(stream: InputStream): String {
    val digest = MessageDigest.getInstance("SHA-256")
    stream.use { input ->
        val buf = ByteArray(65536)
        while (true) {
            val n = input.read(buf)
            if (n < 0) break
            digest.update(buf, 0, n)
        }
    }
    return digest.digest().joinToString("") { "%02x".format(it) }
}

internal fun Context.sha256Uri(uri: Uri): String =
    contentResolver.openInputStream(uri)!!.use { sha256Hex(it) }

internal fun stopTransferIfBusy(context: Context, timeoutMs: Long = 15_000L) {
    if (!TransferService.isBusy()) return
    context.startService(Intent(context, TransferService::class.java).setAction("stop"))
    val deadline = System.currentTimeMillis() + timeoutMs
    while (TransferService.isBusy() && System.currentTimeMillis() < deadline) {
        Thread.sleep(100)
    }
}

internal class PrefsBackup(private val prefs: SharedPreferences) {
    private val snapshot: Map<String, *> = prefs.all.toMap()

    fun restore() {
        val editor = prefs.edit().clear()
        snapshot.forEach { (key, value) ->
            when (value) {
                is String -> editor.putString(key, value)
                is Boolean -> editor.putBoolean(key, value)
                is Int -> editor.putInt(key, value)
                is Long -> editor.putLong(key, value)
                is Float -> editor.putFloat(key, value)
                is Set<*> -> editor.putStringSet(key, value.filterIsInstance<String>().toSet())
            }
        }
        editor.commit()
    }
}

internal fun restoreTransferState(context: Context, original: String?, clearFirst: Boolean = true) {
    if (original == null) {
        TransferService.clearState(context, sync = true)
    } else {
        if (clearFirst) TransferService.clearState(context, sync = true)
        context.getSharedPreferences("transfer", 0).edit().putString("state", original).commit()
    }
}

internal fun Context.insertDownloadsTextFixture(
    name: String,
    content: String,
    relativePath: String = "Download/DataBeam/",
    created: MutableList<Uri>? = null,
): Uri {
    val uri = contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, ContentValues().apply {
        put(MediaStore.Downloads.DISPLAY_NAME, name)
        put(MediaStore.Downloads.MIME_TYPE, "text/plain")
        put(MediaStore.Downloads.RELATIVE_PATH, relativePath)
    })!!
    created?.add(uri)
    contentResolver.openOutputStream(uri)!!.use { it.write(content.toByteArray()) }
    return uri
}

internal fun Context.cleanupTestSessions(sessions: Iterable<String>) {
    sessions.forEach { id ->
        UUID.fromString(id)
        for (ext in listOf("json", "tmp", "json.tmp", "text", "text.tmp")) {
            File(filesDir, "transfer-records/$id.$ext").delete()
        }
        for (root in listOf("outgoing", "received", "blobs")) {
            val parent = File(filesDir, root).canonicalFile
            val child = File(parent, id).canonicalFile
            check(child.parentFile == parent)
            child.deleteRecursively()
        }
    }
}

internal fun Context.isolatedTestContext(prefix: String, root: File? = null): Context =
    object : ContextWrapper(this) {
        override fun getFilesDir(): File = root ?: super.getFilesDir()
        override fun getSharedPreferences(name: String, mode: Int): SharedPreferences =
            this@isolatedTestContext.getSharedPreferences("$prefix-$name", mode)
    }
