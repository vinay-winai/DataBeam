package com.vinaywinai.databeam

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class HistoryFilterTest {
    @Test fun filtersByStatusAndEngine() {
        assertTrue(HistoryFilter.matches("complete", "Croc", HistoryStatusFilter.All, HistoryEngineFilter.All))
        assertTrue(HistoryFilter.matches("interrupted", "Croc", HistoryStatusFilter.Partial, HistoryEngineFilter.Croc))
        assertFalse(HistoryFilter.matches("complete", "Croc", HistoryStatusFilter.Partial, HistoryEngineFilter.All))
        assertTrue(HistoryFilter.matches("complete", "Sendme", HistoryStatusFilter.Complete, HistoryEngineFilter.Sendme))
        assertFalse(HistoryFilter.matches("complete", "EasySendMe", HistoryStatusFilter.Complete, HistoryEngineFilter.Sendme))
    }

    @Test fun matchesPayloadByFullFileDigestsRegardlessOfWrapperOrEntryOrder() {
        val fileA = HistoryOfferEntry("dir/a.bin", 1024L, "file", "digestA")
        val fileB = HistoryOfferEntry("dir/b.bin", 2048L, "file", "digestB")
        val emptyDir = HistoryOfferEntry("dir/empty", 0L, "directory", "")
        val a = HistoryOffer("sha256", 3072L, true, listOf(fileA, fileB, emptyDir))
        val b = HistoryOffer("sha256", 3072L, true, listOf(emptyDir, fileB, fileA))

        assertTrue(HistoryFilter.offersMatchPayload(a, b))

        val differentDigest = b.copy(entries = listOf(fileA.copy(digest = "other"), fileB, emptyDir))
        assertFalse(HistoryFilter.offersMatchPayload(a, differentDigest))

        val weakAlgo = a.copy(algorithm = "imohash", strong = false)
        assertFalse(HistoryFilter.hasFullPayloadHashes(weakAlgo))
        assertFalse(HistoryFilter.offersMatchPayload(weakAlgo, weakAlgo))

        val missingDigest = a.copy(entries = listOf(fileA.copy(digest = ""), fileB))
        assertFalse(HistoryFilter.hasFullPayloadHashes(missingDigest))
    }
}
