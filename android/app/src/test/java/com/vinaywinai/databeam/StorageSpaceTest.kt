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
}
