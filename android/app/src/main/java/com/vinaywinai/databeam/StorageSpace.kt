package com.vinaywinai.databeam

import android.content.Context
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.StatFs
import android.os.storage.StorageManager
import android.provider.DocumentsContract
import android.system.Os
import org.json.JSONObject
import java.io.File

/** Free-space inspection and connected pre-download storage checks. */
object StorageSpace {
    data class Destination(val freeBytes: Long?, val sameAsInternal: Boolean, val directCroc: Boolean)
    data class ReviewStorageStatus(val warning: String?, val canDeleteOldToFit: Boolean)

    private fun saturatingAdd(a: Long, b: Long): Long =
        if (b > 0L && Long.MAX_VALUE - a < b) Long.MAX_VALUE else a + b

    private fun evaluateSendmeStorageWarning(
        internalFree: Long?,
        destFree: Long?,
        destSameAsInternal: Boolean,
        destDirectCroc: Boolean,
        downloadsDirectCroc: Boolean,
        payloadSize: Long,
        localBytes: Long,
    ): String? {
        if (payloadSize <= 0L) return null
        val remainingBlob = (payloadSize - localBytes.coerceAtLeast(0L)).coerceAtLeast(0L)
        val neededInternal = if (destSameAsInternal) saturatingAdd(remainingBlob, payloadSize) else remainingBlob
        if (!destSameAsInternal && destFree != null && destFree < payloadSize) {
            return "Not enough free space in the selected save folder (needs ${ProgressEvents.size(payloadSize)}; ${ProgressEvents.size(destFree)} available). Free up space and try again."
        }
        if (internalFree != null && internalFree < neededInternal) {
            val extOk = destSameAsInternal || destFree == null || destFree >= payloadSize
            val recommendCroc = if (destSameAsInternal) {
                destDirectCroc && internalFree >= payloadSize
            } else {
                extOk && internalFree >= payloadSize
            }
            val switchFolderAndCroc = destSameAsInternal &&
                !destDirectCroc &&
                downloadsDirectCroc &&
                internalFree >= payloadSize
            return when {
                recommendCroc ->
                    "Not enough free space for Sendme (needs ${ProgressEvents.size(neededInternal)}; ${ProgressEvents.size(internalFree)} available). Switch to Croc instead, which only needs ${ProgressEvents.size(payloadSize)}."
                switchFolderAndCroc ->
                    "Not enough free space when copying to a custom folder (needs ${ProgressEvents.size(neededInternal)}; ${ProgressEvents.size(internalFree)} available). Switch save location to Downloads / DataBeam and use Croc instead, which only needs ${ProgressEvents.size(payloadSize)}, or free up space."
                else ->
                    "Not enough free space to receive (needs ${ProgressEvents.size(neededInternal)}; ${ProgressEvents.size(internalFree)} available). Free up space and try again."
            }
        }
        return null
    }

    fun evaluateSendmeReviewStorage(
        internalFree: Long?,
        destFree: Long?,
        destSameAsInternal: Boolean,
        destDirectCroc: Boolean,
        downloadsDirectCroc: Boolean,
        payloadSize: Long,
        unchangedBytes: Long,
        oldStoreBytes: Long,
    ): ReviewStorageStatus {
        val warning = evaluateSendmeStorageWarning(
            internalFree = internalFree,
            destFree = destFree,
            destSameAsInternal = destSameAsInternal,
            destDirectCroc = destDirectCroc,
            downloadsDirectCroc = downloadsDirectCroc,
            payloadSize = payloadSize,
            localBytes = unchangedBytes,
        ) ?: return ReviewStorageStatus(null, canDeleteOldToFit = false)
        if (oldStoreBytes <= 0L) return ReviewStorageStatus(warning, canDeleteOldToFit = false)
        val internalAfter = internalFree?.let { saturatingAdd(it, oldStoreBytes) }
        val destAfter = if (destSameAsInternal) internalAfter else destFree
        val afterDelete = evaluateSendmeStorageWarning(
            internalFree = internalAfter,
            destFree = destAfter,
            destSameAsInternal = destSameAsInternal,
            destDirectCroc = destDirectCroc,
            downloadsDirectCroc = downloadsDirectCroc,
            payloadSize = payloadSize,
            localBytes = 0L,
        )
        return ReviewStorageStatus(warning, canDeleteOldToFit = afterDelete == null)
    }

    fun internalFreeBytes(c: Context): Long? = runCatching {
        StatFs(c.filesDir.canonicalPath).availableBytes
    }.getOrNull()

    fun inspectDestination(c: Context, saveFolder: String): Destination {
        val internal = internalFreeBytes(c)
        if (saveFolder.isEmpty()) {
            val downloads = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
            val free = runCatching { StatFs(downloads.canonicalPath).availableBytes }.getOrNull() ?: internal
            return Destination(free, sameAsInternal = true, directCroc = Build.VERSION.SDK_INT >= 29)
        }
        val uri = runCatching { Uri.parse(saveFolder) }.getOrNull()
            ?: return Destination(null, sameAsInternal = false, directCroc = false)
        if (uri.authority == "com.android.externalstorage.documents") {
            val docId = runCatching { DocumentsContract.getTreeDocumentId(uri) }.getOrNull().orEmpty()
            if (docId.startsWith("primary:")) {
                val primary = Environment.getExternalStorageDirectory()
                val free = runCatching { StatFs(primary.canonicalPath).availableBytes }.getOrNull() ?: internal
                return Destination(free, sameAsInternal = true, directCroc = false)
            }
            val uuid = docId.substringBefore(':')
            val volumeFree = runCatching {
                val sm = c.getSystemService(StorageManager::class.java)
                val match = sm?.storageVolumes?.firstOrNull { it.uuid.equals(uuid, ignoreCase = true) }
                if (Build.VERSION.SDK_INT >= 30) {
                    match?.directory?.canonicalPath?.let { StatFs(it).availableBytes }
                } else null
            }.getOrNull()
            if (volumeFree != null) return Destination(volumeFree, sameAsInternal = false, directCroc = false)
        }
        val fdFree = runCatching {
            val docUri = Storage.treeRoot(uri)
            c.contentResolver.openFileDescriptor(docUri, "r")?.use { pfd ->
                val stat = Os.fstatvfs(pfd.fileDescriptor)
                stat.f_bavail * stat.f_frsize
            }
        }.getOrNull()
        return Destination(fdFree, sameAsInternal = false, directCroc = false)
    }

    fun pendingAllocatedBytes(c: Context, offer: JSONObject, rows: JSONObject): Long {
        var total = 0L
        val entries = offer.optJSONArray("entries") ?: return 0L
        for (i in 0 until entries.length()) {
            val entry = entries.optJSONObject(i) ?: continue
            if (entry.optString("kind") != "file") continue
            val path = entry.optString("path")
            val size = entry.optLong("size").coerceAtLeast(0L)
            if (size == 0L) continue
            val saved = rows.optString(path)
            if (saved.isEmpty()) continue
            runCatching {
                val uri = Uri.parse(saved)
                c.contentResolver.query(uri, arrayOf(android.provider.MediaStore.Downloads.DATA), null, null, null)?.use { cur ->
                    if (cur.moveToFirst()) {
                        val physical = cur.getString(0)
                        if (!physical.isNullOrEmpty() && File(physical).isFile) {
                            val allocated = Os.lstat(physical).st_blocks * 512L
                            total += allocated.coerceAtMost(size)
                        }
                    }
                }
            }
        }
        return total
    }

    fun stagedAllocatedBytes(outputDir: File, offer: JSONObject): Long {
        var total = 0L
        val entries = offer.optJSONArray("entries") ?: return 0L
        for (i in 0 until entries.length()) {
            val entry = entries.optJSONObject(i) ?: continue
            if (entry.optString("kind") != "file") continue
            val size = entry.optLong("size").coerceAtLeast(0L)
            if (size == 0L) continue
            val relPath = entry.optString("path")
            if (relPath.isEmpty() || relPath.split('/').any { it.isEmpty() || it == "." || it == ".." || '\\' in it }) continue
            val file = File(outputDir, relPath)
            runCatching {
                if (file.isFile) {
                    val allocated = Os.lstat(file.absolutePath).st_blocks * 512L
                    total += allocated.coerceAtMost(size)
                }
            }
        }
        return total
    }

    fun crocReceiveProblem(c: Context, offer: JSONObject, output: File, rows: JSONObject, saveFolder: String, direct: Boolean): String? {
        val allocated = if (direct) pendingAllocatedBytes(c, offer, rows) else stagedAllocatedBytes(output, offer)
        val dest = inspectDestination(c, saveFolder)
        return evaluateCrocReceive(
            total = offer.optLong("total").coerceAtLeast(0L),
            partialAllocated = allocated,
            direct = direct,
            customFolder = saveFolder.isNotEmpty(),
            internalFree = internalFreeBytes(c),
            destFree = dest.freeBytes,
            destSameAsInternal = dest.sameAsInternal,
        )
    }

    fun evaluateCrocReceive(
        total: Long,
        partialAllocated: Long,
        direct: Boolean,
        customFolder: Boolean,
        internalFree: Long?,
        destFree: Long?,
        destSameAsInternal: Boolean,
    ): String? {
        if (total <= 0L) return null
        val remaining = (total - partialAllocated).coerceAtLeast(0L)
        if (direct) {
            val free = destFree ?: internalFree ?: return null
            if (remaining > 0L && free < remaining) {
                return "Not enough free space to receive (needs ${ProgressEvents.size(remaining)}; ${ProgressEvents.size(free)} available). Free up space and try again."
            }
            return null
        }
        if (destSameAsInternal) {
            val free = internalFree ?: destFree ?: return null
            val needed = remaining + total
            if (free < needed) {
                if (customFolder && remaining > 0L && free >= remaining) {
                    return "Not enough free space when copying to a custom folder (needs ${ProgressEvents.size(needed)}; ${ProgressEvents.size(free)} available). Switch save location to Downloads / DataBeam (needs ${ProgressEvents.size(remaining)}), or free up space."
                }
                return "Not enough free space to receive (needs ${ProgressEvents.size(needed)}; ${ProgressEvents.size(free)} available). Free up space and try again."
            }
            return null
        }
        if (remaining > 0L && internalFree != null && internalFree < remaining) {
            return "Not enough free device space to receive (needs ${ProgressEvents.size(remaining)}; ${ProgressEvents.size(internalFree)} available). Free up space and try again."
        }
        if (destFree != null && destFree < total) {
            return "Not enough free space in the selected save folder (needs ${ProgressEvents.size(total)}; ${ProgressEvents.size(destFree)} available). Free up space and try again."
        }
        return null
    }

    fun customInternalFolderWarning(
        saveFolder: String,
        sameAsInternal: Boolean,
        apiLevel: Int = Build.VERSION.SDK_INT,
    ): String? {
        if (saveFolder.isEmpty() || !sameAsInternal) return null
        return if (apiLevel >= 29) {
            "Custom internal folders need 2× free phone space to copy files after download. For 1× space on large files, use Downloads / DataBeam with Croc."
        } else {
            "Custom internal folders need 2× free phone space to copy files after download."
        }
    }

    fun folderSpaceNote(
        saveFolder: String,
        sameAsInternal: Boolean,
        apiLevel: Int = Build.VERSION.SDK_INT,
    ): Pair<String, Boolean>? {
        if (saveFolder.isEmpty()) return null
        customInternalFolderWarning(saveFolder, sameAsInternal, apiLevel)?.let { return it to true }
        return "External destination: needs 1× temporary internal phone space + 1× destination space." to false
    }

    fun inspectFolderSpaceNote(c: Context, saveFolder: String): Pair<String, Boolean>? {
        if (saveFolder.isEmpty()) return null
        val dest = inspectDestination(c, saveFolder)
        return folderSpaceNote(saveFolder, dest.sameAsInternal)
    }
}
