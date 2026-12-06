package com.vinaywinai.databeam

import org.junit.Assert.*
import org.junit.Test
import java.io.File
import java.nio.file.Files

class TransferCleanupTest {
    @Test fun deletionCannotTargetRootOtherNamespacesOrTraversal(){
        val root=Files.createTempDirectory("databeam-cleanup-").toFile()
        try {
            for(relative in listOf("received","","../outside","received/../outside","received/a/b","shared_prefs/state","blobs/..","/received/a")){
                assertTrue(relative,runCatching{TransferCleanup.target(root,relative)}.isFailure)
            }
        }finally{root.delete()}
    }
    @Test fun deletingOneTransferKeepsItsNeighbourAndOtherPrivateFiles(){
        val root=Files.createTempDirectory("databeam-cleanup-").toFile()
        try {
            val first=File(root,"received/one").apply{mkdirs()};File(first,"payload").writeText("temporary")
            val second=File(root,"received/two").apply{mkdirs()};val sentinel=File(second,"keep").apply{writeText("resume")}
            val other=File(root,"other").apply{writeText("settings")}
            assertTrue(TransferCleanup.remove(root,"received/one")>0)
            assertFalse(first.exists());assertEquals("resume",sentinel.readText());assertEquals("settings",other.readText())
            assertEquals(0,TransferCleanup.remove(root,"received/absent"))
        }finally{root.deleteRecursively()}
    }

    @Test fun overflowIdsToPruneKeepsRecent20AndProtectsActiveAndUnsaved(){
        val entries=(25 downTo 1).map { index->
            org.json.JSONObject()
                .put("id","rec_$index")
                .put("action","receive")
                .put("status",if(index==2)"complete" else "interrupted")
                .put("workingCleaned",index!=2)
                .put("updatedAt",1000L+index)
        }
        val prune=TransferCleanup.overflowIdsToPrune(entries,limit=20,protectedId="rec_1")
        assertFalse("rec_25" in prune)
        assertFalse("rec_6" in prune)
        assertFalse("rec_1" in prune)
        assertFalse("rec_2" in prune)
        assertEquals(listOf("rec_5","rec_4","rec_3"),prune)
    }

    @Test fun buildRecordPayloadPreservesSasTokenWhileIncompleteAndStripsOnComplete(){
        val base=org.json.JSONObject()
            .put("id","croc_sas_1")
            .put("action","send")
            .put("mode","Croc")
            .put("code","7777-alpha-beta")
            .put("crocSasResumeToken","0123456789abcdef0123456789abcdef")

        val interrupted=TransferCleanup.buildRecordPayload(base,status="interrupted",nowMs=42L)!!
        assertEquals("0123456789abcdef0123456789abcdef",interrupted.optString("crocSasResumeToken"))

        val completed=TransferCleanup.buildRecordPayload(base,status="complete",nowMs=99L)!!
        assertFalse(completed.has("crocSasResumeToken"))
        assertEquals("7777-alpha-beta",completed.optString("code"))
    }
}
