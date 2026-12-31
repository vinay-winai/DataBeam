package com.vinaywinai.databeam

import org.junit.Assert.*
import org.junit.Test

class StorageSpaceTest {
    @Test fun crocDirectNeeds1xAndRespectsPartialProgress() {
        val mib = 1048576L
        assertNull(StorageSpace.evaluateCrocReceive(100 * mib, 0, direct = true, customFolder = false, internalFree = 110 * mib, destFree = 110 * mib, destSameAsInternal = true))
        val err = StorageSpace.evaluateCrocReceive(100 * mib, 0, direct = true, customFolder = false, internalFree = 90 * mib, destFree = 90 * mib, destSameAsInternal = true)
        assertNotNull(err)
        assertTrue(err!!.contains("Not enough free space"))
        // Resuming with 40 MiB already on disk needs 60 MiB -> fits in 90 MiB.
        assertNull(StorageSpace.evaluateCrocReceive(100 * mib, 40 * mib, direct = true, customFolder = false, internalFree = 90 * mib, destFree = 90 * mib, destSameAsInternal = true))
    }

    @Test fun crocStagedInternalNeeds2xAndSuggestsDownloadsWhen1xFits() {
        val mib = 1048576L
        val err = StorageSpace.evaluateCrocReceive(100 * mib, 0, direct = false, customFolder = true, internalFree = 150 * mib, destFree = 150 * mib, destSameAsInternal = true)
        assertNotNull(err)
        assertTrue(err!!.contains("Downloads / DataBeam"))
    }

    @Test fun crocFallbackToStagingRechecksSpaceForTheCopy() {
        val mib = 1048576L
        val total = 100 * mib
        val free = 150 * mib
        assertNull(StorageSpace.evaluateCrocReceive(total, 0, direct = true, customFolder = false, internalFree = free, destFree = free, destSameAsInternal = true))
        val problem = StorageSpace.evaluateCrocReceive(total, 0, direct = false, customFolder = false, internalFree = free, destFree = free, destSameAsInternal = true)
        assertTrue(problem?.contains(ProgressEvents.size(2 * total)) == true)
        assertNull(StorageSpace.evaluateCrocReceive(total, 50 * mib, direct = false, customFolder = false, internalFree = free, destFree = free, destSameAsInternal = true))
    }

    @Test fun customInternalFolderWarnsOn2xAndExternalShows1xPlus1xNote() {
        assertNull(StorageSpace.folderSpaceNote("", sameAsInternal = true, apiLevel = 34))

        val internalWarn = StorageSpace.folderSpaceNote("content://tree/primary:Docs", sameAsInternal = true, apiLevel = 34)
        assertNotNull(internalWarn)
        assertTrue(internalWarn!!.second)
        assertTrue(internalWarn.first.contains("2× free phone space"))
        assertTrue(internalWarn.first.contains("Downloads / DataBeam"))
        assertTrue(internalWarn.first.contains("Croc"))

        val legacyWarn = StorageSpace.folderSpaceNote("content://tree/primary:Docs", sameAsInternal = true, apiLevel = 28)
        assertNotNull(legacyWarn)
        assertTrue(legacyWarn!!.second)
        assertFalse(legacyWarn.first.contains("Croc"))

        val extNote = StorageSpace.folderSpaceNote("content://tree/AC8D-0D4C:test", sameAsInternal = false, apiLevel = 34)
        assertNotNull(extNote)
        assertFalse(extNote!!.second)
        assertTrue(extNote.first.contains("1× temporary internal"))
    }

    @Test fun sendmeReviewStorageChecksKeepVsDeleteOldToFit() {
        val gib = 1024L * 1024L * 1024L
        // Internal 2x: 20 GiB free + 12 GiB old partial on disk, modified 12 GiB file (0 unchanged).
        // Keeping old fails (needs 24 GiB, has 20 GiB); deleting old frees 12 GiB -> 32 GiB >= 24 GiB.
        val fitsAfterDelete = StorageSpace.evaluateSendmeReviewStorage(
            internalFree = 20 * gib,
            destFree = 20 * gib,
            destSameAsInternal = true,
            destDirectCroc = true,
            downloadsDirectCroc = true,
            payloadSize = 12 * gib,
            unchangedBytes = 0L,
            oldStoreBytes = 12 * gib,
        )
        assertNotNull(fitsAfterDelete.warning)
        assertTrue(fitsAfterDelete.canDeleteOldToFit)

        // Internal 2x with 0 old store -> cannot recover space by deleting old.
        val noOldStore = StorageSpace.evaluateSendmeReviewStorage(
            internalFree = 20 * gib,
            destFree = 20 * gib,
            destSameAsInternal = true,
            destDirectCroc = true,
            downloadsDirectCroc = true,
            payloadSize = 12 * gib,
            unchangedBytes = 0L,
            oldStoreBytes = 0L,
        )
        assertNotNull(noOldStore.warning)
        assertFalse(noOldStore.canDeleteOldToFit)

        // External destination is too small even if internal partial is deleted.
        val externalFull = StorageSpace.evaluateSendmeReviewStorage(
            internalFree = 20 * gib,
            destFree = 8 * gib,
            destSameAsInternal = false,
            destDirectCroc = false,
            downloadsDirectCroc = true,
            payloadSize = 12 * gib,
            unchangedBytes = 0L,
            oldStoreBytes = 12 * gib,
        )
        assertNotNull(externalFull.warning)
        assertFalse(externalFull.canDeleteOldToFit)

        // External destination fits 1x internal + 1x dest -> no warning.
        val externalFits = StorageSpace.evaluateSendmeReviewStorage(
            internalFree = 13 * gib,
            destFree = 13 * gib,
            destSameAsInternal = false,
            destDirectCroc = false,
            downloadsDirectCroc = true,
            payloadSize = 12 * gib,
            unchangedBytes = 2 * gib,
            oldStoreBytes = 12 * gib,
        )
        assertNull(externalFits.warning)
        assertFalse(externalFits.canDeleteOldToFit)

        // Internal 2x where 1x fits recommends Croc.
        val recommendCroc = StorageSpace.evaluateSendmeReviewStorage(
            internalFree = 15 * gib,
            destFree = 15 * gib,
            destSameAsInternal = true,
            destDirectCroc = true,
            downloadsDirectCroc = true,
            payloadSize = 12 * gib,
            unchangedBytes = 0L,
            oldStoreBytes = 0L,
        )
        assertTrue(recommendCroc.warning?.contains("Switch to Croc") == true)
        assertFalse(recommendCroc.canDeleteOldToFit)

        // Custom internal SAF where Downloads/DataBeam direct Croc fits recommends switching folder + Croc.
        val switchFolder = StorageSpace.evaluateSendmeReviewStorage(
            internalFree = 15 * gib,
            destFree = 15 * gib,
            destSameAsInternal = true,
            destDirectCroc = false,
            downloadsDirectCroc = true,
            payloadSize = 12 * gib,
            unchangedBytes = 0L,
            oldStoreBytes = 0L,
        )
        assertTrue(switchFolder.warning?.contains("Downloads / DataBeam") == true)
        assertFalse(switchFolder.canDeleteOldToFit)

        // Zero payload and unknown internal free skip warning cleanly.
        assertNull(
            StorageSpace.evaluateSendmeReviewStorage(
                internalFree = 0L,
                destFree = 0L,
                destSameAsInternal = true,
                destDirectCroc = true,
                downloadsDirectCroc = true,
                payloadSize = 0L,
                unchangedBytes = 0L,
                oldStoreBytes = 0L,
            ).warning
        )
        assertNull(
            StorageSpace.evaluateSendmeReviewStorage(
                internalFree = null,
                destFree = null,
                destSameAsInternal = true,
                destDirectCroc = true,
                downloadsDirectCroc = true,
                payloadSize = 12 * gib,
                unchangedBytes = 0L,
                oldStoreBytes = 0L,
            ).warning
        )

        // Overflow guard near Long.MAX_VALUE never wraps negative.
        val nearMax = StorageSpace.evaluateSendmeReviewStorage(
            internalFree = Long.MAX_VALUE - gib,
            destFree = Long.MAX_VALUE - gib,
            destSameAsInternal = true,
            destDirectCroc = true,
            downloadsDirectCroc = true,
            payloadSize = 12 * gib,
            unchangedBytes = 0L,
            oldStoreBytes = 10 * gib,
        )
        assertNull(nearMax.warning)
        assertFalse(nearMax.canDeleteOldToFit)

        // Android internal 2x: renamed 11 GiB file (10 GiB cached) + 1 GiB unchanged = 11 GiB reusable credits
        // -> needs (12 - 11) + 12 = 13 GiB <= 15 GiB free (would fail with unchangedBytes alone: 11 + 12 = 23 GiB > 15 GiB).
        val renamedFits = StorageSpace.evaluateSendmeReviewStorage(
            internalFree = 15 * gib,
            destFree = 15 * gib,
            destSameAsInternal = true,
            destDirectCroc = true,
            downloadsDirectCroc = true,
            payloadSize = 12 * gib,
            unchangedBytes = 11 * gib,
            oldStoreBytes = 11 * gib,
        )
        assertNull(renamedFits.warning)
        assertFalse(renamedFits.canDeleteOldToFit)
    }
}
