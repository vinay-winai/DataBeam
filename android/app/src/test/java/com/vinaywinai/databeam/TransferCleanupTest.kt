package com.vinaywinai.databeam

import android.content.Context
import org.junit.After
import org.junit.Assert.*
import org.junit.Test
import java.io.File
import java.nio.file.Files

class TransferCleanupTest {
    private val env = FakeAndroidTestEnv("databeam-cleanup-ctx-")

    private fun installFakeContext(): Context {
        env.installEngine(clearSecureCache = true)
        return env.newContext()
    }

    @After fun tearDown() {
        env.tearDown(clearSecureCache = true)
    }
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

    @Test fun textTitleCollapsesWhitespaceBoundsScanAndHandlesEmoji(){
        assertNull(TransferCleanup.textTitle("   \n\t  "))
        assertEquals("Text: hello world",TransferCleanup.textTitle("  hello\n\t  world  "))
        val fiftyEmojis="😀".repeat(50)
        val truncated=TransferCleanup.textTitle(fiftyEmojis)!!
        assertEquals("Text: "+"😀".repeat(40)+"…",truncated)
    }

    @Test fun crocTextReceiveUsesEncryptedSidecarIncludesHistoryAndCleansAllArtifacts(){
        val ctx=installFakeContext()
        val secret="Line one 😀\nLine two secret payload"
        val id="croc_text_hist_1"
        val saved=TransferCleanup.saveReceivedText(ctx,id,secret)!!
        assertEquals(secret.toByteArray(Charsets.UTF_8).size.toLong(),saved.bytes)
        assertFalse(saved.truncated)
        assertEquals("Text: Line one 😀 Line two secret payload",saved.preview)

        val sidecarFile=File(ctx.filesDir,"transfer-records/$id.text")
        assertTrue(sidecarFile.isFile)
        assertFalse(sidecarFile.readText(Charsets.UTF_8).contains("secret payload"))
        assertEquals(secret,TransferCleanup.readReceivedText(ctx,id))

        val rawState=org.json.JSONObject()
            .put("id",id)
            .put("action","receive")
            .put("mode","Croc")
            .put("status","complete")
            .put("code","7777-alpha-beta")
            .put("receiveCode","7777-alpha-beta")
            .put("crocSasResumeToken","abcdef")
            .put("text",secret)
            .put("isText",true)
            .put("textPreview",saved.preview)
            .put("textBytes",saved.bytes)
            .put("textTruncated",saved.truncated)
            .put("done",saved.bytes)
            .put("total",saved.bytes)
            .put("workingCleaned",true)
        TransferCleanup.record(ctx,rawState,"complete")

        val jsonFile=File(ctx.filesDir,"transfer-records/$id.json")
        assertTrue(jsonFile.isFile)
        val rawDiskJson=jsonFile.readText(Charsets.UTF_8)
        assertFalse(rawDiskJson.contains("secret payload"))
        assertFalse(rawDiskJson.contains("7777-alpha-beta"))

        val history=TransferCleanup.receiveHistory(ctx)
        assertEquals(1,history.size)
        val entry=history.single()
        assertFalse(entry.has("text"))
        assertFalse(entry.has("code"))
        assertTrue(entry.optBoolean("isText"))
        assertEquals(saved.preview,entry.optString("textPreview"))
        assertTrue(TransferCleanup.crocReceiveHistory(ctx).isEmpty())

        TransferCleanup.discardReceive(ctx,id)
        assertFalse(jsonFile.exists())
        assertFalse(sidecarFile.exists())
        assertNull(TransferCleanup.readReceivedText(ctx,id))
        assertTrue(TransferCleanup.receiveHistory(ctx).isEmpty())
    }

    @Test fun textReceiveTruncatesOversizedPayloadAndDeletesSidecarOnCapAndClearCompleted(){
        val ctx=installFakeContext()
        val emojiOversized="😀".repeat(TransferCleanup.MAX_HISTORY_TEXT_BYTES/4 + 10)
        val cappedId="croc_text_oversized"
        val saved=TransferCleanup.saveReceivedText(ctx,cappedId,emojiOversized)!!
        assertTrue(saved.truncated)
        assertEquals(TransferCleanup.MAX_HISTORY_TEXT_BYTES.toLong(),saved.bytes)
        val decrypted=TransferCleanup.readReceivedText(ctx,cappedId)!!
        assertEquals(TransferCleanup.MAX_HISTORY_TEXT_BYTES,decrypted.toByteArray(Charsets.UTF_8).size)
        TransferCleanup.record(ctx,org.json.JSONObject()
            .put("id",cappedId).put("action","receive").put("mode","Croc")
            .put("status","complete").put("isText",true).put("textPreview",saved.preview)
            .put("textBytes",saved.bytes).put("textTruncated",saved.truncated)
            .put("done",saved.bytes).put("total",saved.bytes).put("workingCleaned",true),"complete",allowCap=false)
        Thread.sleep(2)

        for(i in 1..25){
            Thread.sleep(2)
            val id="text_cap_$i"
            val info=TransferCleanup.saveReceivedText(ctx,id,"Message #$i")!!
            TransferCleanup.record(ctx,org.json.JSONObject()
                .put("id",id).put("action","receive").put("mode","Croc")
                .put("status","complete").put("isText",true).put("textPreview",info.preview)
                .put("textBytes",info.bytes).put("done",info.bytes).put("total",info.bytes)
                .put("workingCleaned",true),"complete",allowCap=true)
        }
        assertFalse(File(ctx.filesDir,"transfer-records/$cappedId.text").exists())
        assertFalse(File(ctx.filesDir,"transfer-records/$cappedId.json").exists())
        assertTrue(TransferCleanup.receiveHistory(ctx).size<=TransferCleanup.HISTORY_CAP_PER_DIRECTION)

        assertTrue(TransferCleanup.clearCompleted(ctx,"receive")>0)
        assertEquals(0,TransferCleanup.receiveHistory(ctx).size)
        val remainingFiles=File(ctx.filesDir,"transfer-records").list()?.toList().orEmpty()
        assertTrue("Expected empty transfer-records after clearCompleted, found $remainingFiles",remainingFiles.isEmpty())
    }

    @Test fun recordSequenceGuardDropsStaleSnapshotsAndPreventsResurrectionAfterDelete(){
        val ctx=installFakeContext()
        val id="seq_guard_1"
        val complete=org.json.JSONObject()
            .put("id",id).put("action","receive").put("mode","Croc")
            .put("status","complete").put("workingCleaned",true).put("done",100).put("total",100)
        val staleRunning=org.json.JSONObject()
            .put("id",id).put("action","receive").put("mode","Croc")
            .put("status","running").put("done",50).put("total",100)

        assertTrue(TransferCleanup.record(ctx,complete,"complete",allowCap=false,expectedSequence=5L))
        assertFalse(TransferCleanup.record(ctx,staleRunning,"running",allowCap=false,expectedSequence=4L))
        val afterStale=TransferCleanup.receiveHistory(ctx).single{it.optString("id")==id}
        assertEquals("complete",afterStale.optString("status"))
        assertEquals(100L,afterStale.optLong("done"))

        assertTrue(TransferCleanup.clearCompleted(ctx,"receive")>0)
        assertFalse(TransferCleanup.record(ctx,staleRunning,"running",allowCap=false,expectedSequence=99L))
        assertTrue(TransferCleanup.receiveHistory(ctx).none{it.optString("id")==id})
    }

    @Test fun savedRefusesDeletionWhenCompletionReceiptSequenceIsRejected(){
        val ctx=installFakeContext()
        val id="seq_saved_reject_1"
        val dir=File(ctx.filesDir,"received/$id").apply{mkdirs()}
        val running=org.json.JSONObject().put("id",id).put("action","receive").put("mode","Croc")
        assertTrue(TransferCleanup.record(ctx,running,"running",allowCap=false,expectedSequence=5L))

        val result=runCatching{TransferCleanup.saved(ctx,running,expectedSequence=4L)}
        assertTrue(result.isFailure)
        assertTrue(dir.isDirectory)
    }

    @Test fun ensureCompatEpochDeletesInvalidNameChildrenAndAdvancesEpoch(){
        val ctx=installFakeContext()
        val legacy=File(ctx.filesDir,"received/legacy.cache").apply{mkdirs()}
        File(legacy,"old.bin").writeText("stale")

        assertTrue(TransferCleanup.ensureCompatEpoch(ctx))
        assertFalse(legacy.exists())
        assertEquals(
            TransferCleanup.CURRENT_STORAGE_COMPAT_EPOCH.toString(),
            File(ctx.filesDir,"compat-epoch").readText().trim(),
        )
    }

    @Test fun clearCompletedPreservesUnsavedReceiveExport(){
        val ctx=installFakeContext()
        val unsavedId="rec_unsaved_1"
        val savedId="rec_saved_1"
        File(ctx.filesDir,"received/$unsavedId").apply{mkdirs()}.let{File(it,"file.bin").writeText("keep")}
        val unsaved=org.json.JSONObject()
            .put("id",unsavedId)
            .put("action","receive")
            .put("mode","Croc")
            .put("status","complete")
            .put("workingCleaned",false)
        val saved=org.json.JSONObject()
            .put("id",savedId)
            .put("action","receive")
            .put("mode","Croc")
            .put("status","complete")
            .put("workingCleaned",true)
        assertTrue(TransferCleanup.record(ctx,unsaved,"complete",allowCap=false))
        assertTrue(TransferCleanup.record(ctx,saved,"complete",allowCap=false))

        val removed=TransferCleanup.clearCompleted(ctx,"receive")
        assertEquals(1,removed)
        assertTrue(File(ctx.filesDir,"transfer-records/$unsavedId.json").isFile)
        assertFalse(File(ctx.filesDir,"transfer-records/$savedId.json").isFile)
    }

    @Test fun buildRecordPayloadPreservesDirectLinkAndSenderRoutes(){
        val id="cccccccccccccccccccccccccccccccc"
        val src=org.json.JSONObject()
            .put("id",id)
            .put("action","send")
            .put("mode","Sendme")
            .put("status","complete")
            .put("localOnly",true)
            .put("directLinkKind","offline_lan")
            .put("lastSenderRoutes",org.json.JSONObject().put("peer1","direct"))
        val saved=TransferCleanup.buildRecordPayload(src,"complete",1234L)!!
        assertEquals("offline_lan",saved.optString("directLinkKind"))
        assertTrue(saved.optBoolean("localOnly"))
        assertEquals("direct",saved.getJSONObject("lastSenderRoutes").optString("peer1"))
    }
}
