package com.vinaywinai.databeam

import android.content.Context
import android.content.ContextWrapper
import android.content.SharedPreferences
import org.junit.After
import org.junit.Assert.*
import org.junit.Test
import java.io.File
import java.lang.reflect.Proxy
import java.nio.file.Files
import java.security.SecureRandom

class TransferCleanupTest {
    private val key=ByteArray(32).also{SecureRandom().nextBytes(it)}
    private val prefsBacking=mutableMapOf<String,MutableMap<String,Any?>>()
    private val tempDirs=mutableListOf<File>()

    private fun makePrefs(name:String):SharedPreferences {
        val backing=prefsBacking.getOrPut(name){mutableMapOf()}
        return Proxy.newProxyInstance(
            SharedPreferences::class.java.classLoader,
            arrayOf(SharedPreferences::class.java)
        ){_,method,args->
            when(method.name){
                "getAll"->backing.toMap()
                "getString"->backing[args[0] as String] as? String ?: args[1] as? String
                "getBoolean"->backing[args[0] as String] as? Boolean ?: args[1] as Boolean
                "getInt"->backing[args[0] as String] as? Int ?: args[1] as Int
                "getLong"->backing[args[0] as String] as? Long ?: args[1] as Long
                "contains"->backing.containsKey(args[0] as String)
                "edit"->makeEditor(backing)
                else->null
            }
        } as SharedPreferences
    }

    private fun makeEditor(backing:MutableMap<String,Any?>):SharedPreferences.Editor {
        var clearFirst=false
        val pending=mutableMapOf<String,Any?>()
        val removals=mutableSetOf<String>()
        fun flush(){
            if(clearFirst)backing.clear()
            for(k in removals)backing.remove(k)
            for((k,v) in pending){if(v==null)backing.remove(k) else backing[k]=v}
        }
        lateinit var editor:SharedPreferences.Editor
        editor=Proxy.newProxyInstance(
            SharedPreferences.Editor::class.java.classLoader,
            arrayOf(SharedPreferences.Editor::class.java)
        ){_,method,args->
            when(method.name){
                "clear"->{clearFirst=true;editor}
                "remove"->{removals.add(args[0] as String);pending.remove(args[0] as String);editor}
                "putString"->{pending[args[0] as String]=args[1];editor}
                "putBoolean"->{pending[args[0] as String]=args[1];editor}
                "putInt"->{pending[args[0] as String]=args[1];editor}
                "putLong"->{pending[args[0] as String]=args[1];editor}
                "putStringSet"->{pending[args[0] as String]=args[1];editor}
                "commit"->{flush();true}
                "apply"->{flush();Unit}
                else->editor
            }
        } as SharedPreferences.Editor
        return editor
    }

    private fun installFakeContext():Context {
        prefsBacking.clear()
        AppSettings.resetCacheForTests()
        SecureStorage.clearInMemoryCacheForTests()
        SecureStorage.installTestEngine(object:SecureStorage.KeyEngine{
            override fun encrypt(context:Context,aad:ByteArray,plaintext:ByteArray)=
                SecureStorage.aesGcmEncryptWithRawKey(key,aad,plaintext)
            override fun decrypt(context:Context,aad:ByteArray,payload:SecureStorage.EncryptedPayload)=
                SecureStorage.aesGcmDecryptWithRawKey(key,aad,payload)
        })
        val dir=Files.createTempDirectory("databeam-cleanup-ctx-").toFile().also{tempDirs.add(it)}
        return object:ContextWrapper(null){
            override fun getApplicationContext():Context=this
            override fun getSharedPreferences(name:String?,mode:Int):SharedPreferences=makePrefs(requireNotNull(name))
            override fun getFilesDir():File=dir
        }
    }

    @After fun tearDown(){
        SecureStorage.installTestEngine(null)
        SecureStorage.clearInMemoryCacheForTests()
        AppSettings.resetCacheForTests()
        prefsBacking.clear()
        for(dir in tempDirs)dir.deleteRecursively()
        tempDirs.clear()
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
}
