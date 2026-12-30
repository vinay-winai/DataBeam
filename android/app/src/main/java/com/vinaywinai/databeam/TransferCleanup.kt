package com.vinaywinai.databeam

import android.content.Context
import android.net.Uri
import android.provider.MediaStore
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.nio.file.Files
import java.nio.file.SimpleFileVisitor
import java.nio.file.FileVisitResult
import java.nio.file.attribute.BasicFileAttributes
import java.security.MessageDigest
import java.util.concurrent.locks.ReentrantLock

/** Private working storage only. Public documents are verification inputs, never delete targets. */
object TransferCleanup {
    const val CURRENT_STORAGE_COMPAT_EPOCH=2
    val lock=ReentrantLock()
    const val DAY_MS=24L*60*60*1000
    const val HISTORY_CAP_PER_DIRECTION=20
    const val MAX_HISTORY_TEXT_BYTES=8*1024*1024
    data class SavedReceivedText(val bytes:Long,val truncated:Boolean,val preview:String)
    data class Candidate(val relative:String,val bytes:Long,val kind:String)
    data class ReceiveDraft(val id:String,val mode:String,val input:String,val updatedAt:Long)
    data class Report(val reclaimed:Long,val candidates:List<Candidate>,val protectedBytes:Long,val receives:List<ReceiveDraft>)
    private val validId=Regex("[A-Za-z0-9_-]{1,100}")
    private val namespaces=setOf("received","outgoing","blobs")
    private val recordCache=java.util.concurrent.ConcurrentHashMap<String,Pair<String,String>>()
    private val asyncCleanupExecutor=java.util.concurrent.Executors.newSingleThreadExecutor()
    fun enqueue(task:()->Unit){asyncCleanupExecutor.execute{runCatching{task()}}}
    internal fun awaitBackgroundTasksForTest(){asyncCleanupExecutor.submit{}.get()}
    fun target(root:File,relative:String):File {
        val parts=relative.split('/')
        require(parts.size==2 && parts[0] in namespaces && validId.matches(parts[1])){"Invalid private transfer directory"}
        val base=root.canonicalFile;val parent=File(base,parts[0])
        require(parent.canonicalFile==parent){"Unsafe transfer storage location"}
        val result=File(parent,parts[1]);require(result.canonicalFile==result){"Unsafe transfer directory"};return result
    }
    fun size(file:File):Long {
        if(Files.isSymbolicLink(file.toPath()))return 0
        return if(file.isFile)runCatching{android.system.Os.lstat(file.absolutePath).st_blocks*512}.getOrDefault(file.length()) else file.listFiles()?.sumOf{size(it)} ?: 0
    }
    private fun deleteTreeNoFollow(file:File):Long {
        val root=file.toPath()
        if(!Files.exists(root,java.nio.file.LinkOption.NOFOLLOW_LINKS))return 0
        var bytes=0L
        Files.walkFileTree(root,object:SimpleFileVisitor<java.nio.file.Path>(){
            override fun visitFile(path:java.nio.file.Path,attributes:BasicFileAttributes):FileVisitResult {
                if(!attributes.isSymbolicLink){
                    bytes+=runCatching{android.system.Os.lstat(path.toString()).st_blocks*512}.getOrDefault(attributes.size())
                }
                Files.delete(path)
                return FileVisitResult.CONTINUE
            }
            override fun postVisitDirectory(path:java.nio.file.Path,error:java.io.IOException?):FileVisitResult {if(error!=null)throw error;Files.delete(path);return FileVisitResult.CONTINUE}
        })
        return bytes
    }
    fun remove(root:File,relative:String):Long = deleteTreeNoFollow(target(root,relative))
    private fun catalog(c:Context)=File(c.filesDir,"transfer-records").apply{mkdirs()}
    internal fun textTitle(raw:String,maxChars:Int=40):String? {
        val sb=StringBuilder()
        var inSpace=true
        var truncated=false
        var i=0
        var count=0
        while(i<raw.length){
            val cp=raw.codePointAt(i)
            val charCount=Character.charCount(cp)
            i+=charCount
            if(Character.isWhitespace(cp)){
                if(!inSpace && count>0)inSpace=true
            } else {
                if(inSpace && count>0){
                    if(count>=maxChars){truncated=true;break}
                    sb.append(' ')
                    count++
                }
                inSpace=false
                if(count>=maxChars){truncated=true;break}
                sb.appendCodePoint(cp)
                count++
            }
        }
        if(count==0)return null
        return if(truncated)"Text: $sb…" else "Text: $sb"
    }
    private fun truncateUtf8Bytes(raw:String,maxBytes:Int=MAX_HISTORY_TEXT_BYTES):Triple<String,Int,Boolean> {
        var bytes=0
        var end=0
        var i=0
        while(i<raw.length){
            val cp=raw.codePointAt(i)
            val charCount=Character.charCount(cp)
            val cpBytes=when {
                cp<=0x7F -> 1
                cp<=0x7FF -> 2
                cp<=0xFFFF -> 3
                else -> 4
            }
            if(bytes+cpBytes>maxBytes)return Triple(raw.substring(0,end),bytes,true)
            bytes+=cpBytes
            i+=charCount
            end=i
        }
        return Triple(raw,bytes,false)
    }
    private fun textFile(c:Context,id:String)=File(catalog(c),"$id.text")
    private fun textAad(id:String)="databeam:transfer-record-text:$id:v1"
    // File.renameTo does not replace an existing destination on Windows
    // (unit tests run on a Windows host JVM; Android/Linux replaces
    // atomically), so overwriting an existing record/epoch marker failed
    // there while passing CI. NIO move with REPLACE_EXISTING is atomic
    // where supported and replaces everywhere; fall back to a plain
    // replacing move only when ATOMIC_MOVE itself is unsupported.
    private fun moveReplacingAtomically(source:File,target:File):Boolean = try {
        Files.move(source.toPath(),target.toPath(),java.nio.file.StandardCopyOption.ATOMIC_MOVE,java.nio.file.StandardCopyOption.REPLACE_EXISTING)
        true
    } catch(_:java.nio.file.AtomicMoveNotSupportedException){
        runCatching{Files.move(source.toPath(),target.toPath(),java.nio.file.StandardCopyOption.REPLACE_EXISTING)}.isSuccess
    } catch(_:Exception){
        false
    }
    private fun writeFileAtomicallyLocked(file:File,temp:File,content:String,strictSync:Boolean,errorMessage:String) {
        try {
            FileOutputStream(temp).use { stream ->
                stream.write(content.toByteArray(Charsets.UTF_8))
                stream.flush()
                if (strictSync) stream.fd.sync() else runCatching { stream.fd.sync() }
            }
            if (!moveReplacingAtomically(temp, file)) throw java.io.IOException(errorMessage)
        } finally {
            if (temp.exists()) temp.delete()
        }
    }
    private fun writeAtomicUtf8(file:File,content:String) {
        // Unique temp name (no fixed "$name.tmp" relying on caller locking),
        // and no delete-then-rename / copyTo fallback: either the rename
        // lands atomically or the write fails leaving the old file intact.
        val tmp=File(file.parentFile,"${file.name}.${java.util.UUID.randomUUID()}.tmp")
        writeFileAtomicallyLocked(file,tmp,content,strictSync=false,errorMessage="Could not replace ${file.name}")
    }
    private val recordSequenceById=mutableMapOf<String,Long>()

    fun saveReceivedText(c:Context,id:String,rawText:String):SavedReceivedText? {
        if(!validId.matches(id))return null
        val (bounded,bytes,truncated)=truncateUtf8Bytes(rawText,MAX_HISTORY_TEXT_BYTES)
        val aad=textAad(id)
        val envelope=SecureStorage.encryptString(c,aad,bounded,markMigrated=false)
        synchronized(this){writeAtomicUtf8(textFile(c,id),envelope)}
        SecureStorage.recordMigrated(c,aad)
        val preview=textTitle(bounded).orEmpty()
        return SavedReceivedText(bytes.toLong(),truncated,preview)
    }
    fun readReceivedText(c:Context,id:String):String? {
        if(!validId.matches(id))return null
        val file=textFile(c,id)
        val stored=synchronized(this){
            if(!file.isFile)null else runCatching{file.readText(Charsets.UTF_8)}.getOrNull()
        } ?: return null
        return runCatching{SecureStorage.decryptString(c,textAad(id),stored)}.getOrNull()
    }
    private fun deleteCatalogFiles(c:Context,id:String,requireDeleted:Boolean=false):Boolean {
        val dir=catalog(c)
        val receipt=File(dir,"$id.json")
        val receiptTmp=File(dir,"$id.tmp")
        val textSidecar=textFile(c,id)
        return synchronized(this){
            recordSequenceById[id]=Long.MAX_VALUE
            recordCache.remove(receipt.absolutePath)
            receiptTmp.delete()
            dir.listFiles { _, name -> name.startsWith("${textSidecar.name}.") && name.endsWith(".tmp") }?.forEach { it.delete() }
            val deletedJson=receipt.delete()
            val deletedText=!textSidecar.exists() || textSidecar.delete()
            if(requireDeleted)check(!receipt.exists() && !textSidecar.exists()){"Could not clear transfer history"}
            deletedJson && deletedText
        }
    }
    private fun includeInReceiveHistory(c:Context,entry:JSONObject):Boolean = when {
        entry.optString("status")=="complete" -> entry.optBoolean("workingCleaned") || entry.optBoolean("isText")
        entry.optString("mode")=="Croc" || entry.optBoolean("nativeReadyToSave") -> true
        else -> isSavedNativeReceive(c,entry)
    }
    internal fun buildRecordPayload(state:JSONObject,status:String=state.optString("status"),nowMs:Long=System.currentTimeMillis()):JSONObject? {
        val id=state.optString("id");if(!validId.matches(id))return null
        val value=JSONObject().put("id",id).put("status",status).put("updatedAt",nowMs)
        if(status=="complete")value.put("completedAt",state.optLong("completedAt",nowMs))
        for(key in listOf("action","mode","code","randomCode","receiveCode","ticket","ticketCode","paths","uris","sourceNames","text","isText","textPreview","textBytes","textTruncated","browserSend","broadcast","output","cacheBase","saveFolder","saveFolderLabel","relay","route","lastSenderRoutes","directLinkKind","localOnly","published","publishedDirectories","workingCleaned","referencedSources","done","total","message","payloadNames","timing","crocWrapper","crocReadyToSave","crocDirect","crocStaged","crocPending","crocMoveTargets","crocMoved","unwrapCroc","crocUnwrapPending","nativeWrapper","nativePublishedWrapper","nativeReadyToSave","nativeMoved","nativeMoveTargets","unwrapSendme","crocSasResumeToken"))if(state.has(key))value.put(key,state.get(key))
        val isReceiveText=value.optString("action")=="receive" && value.optBoolean("isText")
        if(isReceiveText){
            // Received text bodies live in encrypted <id>.text sidecars, never in JSON indexes or recordCache.
            value.remove("text")
        }
        if(status=="complete"){
            value.remove("crocSasResumeToken")
        }
        if(status=="complete" && (state.optBoolean("workingCleaned") || isReceiveText)){
            value.remove("code")
            value.remove("receiveCode")
            value.remove("ticket")
            value.remove("ticketCode")
            value.remove("crocPending")
            value.remove("crocReadyToSave")
            value.remove("nativeReadyToSave")
        }
        return value
    }
    private fun writeEncryptedRecordAtomic(
        c:Context,
        file:File,
        id:String,
        jsonText:String,
        expectedSequence:Long?=null,
    ):String? {
        val aad="databeam:transfer-record:$id:v1"
        val encoded=SecureStorage.encryptString(c,aad,jsonText,markMigrated=false)
        val temp=File(file.parentFile,"$id.tmp")
        val committed=synchronized(this){
            if(expectedSequence!=null){
                val prev=recordSequenceById[id] ?: Long.MIN_VALUE
                if(expectedSequence<prev)return@synchronized false
            }
            writeFileAtomicallyLocked(file,temp,encoded,strictSync=true,errorMessage="Cannot record transfer cleanup state")
            if(expectedSequence!=null)recordSequenceById[id]=expectedSequence
            recordCache[file.absolutePath]=encoded to jsonText
            true
        }
        if(!committed)return null
        SecureStorage.recordMigrated(c,aad)
        return encoded
    }

    fun record(
        c:Context,
        state:JSONObject,
        status:String=state.optString("status"),
        allowCap:Boolean=true,
        expectedSequence:Long?=null,
    ):Boolean {
        val value=buildRecordPayload(state,status) ?: return false
        val id=value.getString("id")
        val jsonText=value.toString()
        val file=File(catalog(c),"$id.json")
        if(writeEncryptedRecordAtomic(c,file,id,jsonText,expectedSequence)==null)return false
        if(allowCap && status !in listOf("running","stopping") && !AppSettings.settingsLoadBlocked(c) && AppSettings.historyCapEnabled(c) && (catalog(c).list{_,name->name.endsWith(".json")}?.size ?: 0)>HISTORY_CAP_PER_DIRECTION){
            capHistory(c)
        }
        return true
    }

    private fun isUnsavedReceiveExport(entry:JSONObject):Boolean {
        val receiving=entry.optString("action")=="receive"
        if(!receiving || entry.optBoolean("isText") || entry.optBoolean("workingCleaned"))return false
        return entry.optBoolean("crocReadyToSave") || entry.optBoolean("nativeReadyToSave") || entry.has("published") || entry.optString("status")=="complete"
    }

    fun overflowIdsToPrune(entriesDescending:List<JSONObject>,limit:Int,protectedId:String?=null):List<String> =
        entriesDescending.drop(limit).filter { entry->
            val id=entry.optString("id")
            validId.matches(id) && id!=protectedId && !isUnsavedReceiveExport(entry)
        }.map { it.getString("id") }

    private fun blobsOf(entry:JSONObject,blobRoot:File):Set<String> = buildSet {
        entry.optString("id").takeIf(validId::matches)?.let(::add)
        entry.optString("cacheBase").takeIf(String::isNotBlank)?.let { path->
            val candidate=File(path).absoluteFile
            if(candidate.parentFile==blobRoot && validId.matches(candidate.name))add(candidate.name)
        }
    }

    private fun discardDirectCroc(c:Context,entry:JSONObject,ignoreErrors:Boolean=false) {
        if(entry.optString("status")!="complete" && entry.optBoolean("crocDirect") && entry.optString("crocWrapper").isNotEmpty()){
            val action={CrocDownloads.discard(c,entry.getString("crocWrapper"),entry.optJSONObject("crocPending") ?: JSONObject())}
            if(ignoreErrors)runCatching(action) else action()
        }
    }

    private fun deleteRecordsKeepingBlobs(
        c:Context,
        saved:Map<String,JSONObject>,
        unreadableBlobs:Set<String>,
        targetEntries:Map<String,JSONObject>,
        current:JSONObject,
        stopIfBusy:Boolean=false,
    ):Long {
        val currentId=current.optString("id")
        val blobRoot=File(c.filesDir.canonicalFile,"blobs")
        val keptBlobs=saved.filterKeys{it !in targetEntries}.values.flatMapTo(mutableSetOf()){blobsOf(it,blobRoot)}
            .apply{addAll(unreadableBlobs)}
        if(currentId !in targetEntries)keptBlobs.addAll(blobsOf(current,blobRoot))
        var reclaimed=0L
        for((id,entry) in targetEntries){
            if(stopIfBusy && TransferService.isBusy())break
            reclaimed+=runCatching{deleteRecordArtifacts(c,id,entry,keptBlobs,currentId)}.getOrDefault(0L)
        }
        return reclaimed
    }

    private fun deleteRecordArtifacts(c:Context,id:String,entry:JSONObject,keptBlobs:Set<String>,currentId:String):Long {
        if(entry.optString("mode")=="Croc" && entry.optString("action")=="receive" && !entry.optBoolean("isText")){
            discardDirectCroc(c,entry)
            CrocBatchReview.clear(c,id)
        }
        var removed=remove(c.filesDir,"received/$id")+remove(c.filesDir,"outgoing/$id")
        val blobRoot=File(c.filesDir.canonicalFile,"blobs")
        for(blob in blobsOf(entry,blobRoot)-keptBlobs)removed+=remove(c.filesDir,"blobs/$blob")
        deleteCatalogFiles(c,id,requireDeleted=true)
        if(id==currentId)TransferService.clearState(c,sync=true)
        return removed
    }

    fun capHistory(c:Context,limit:Int=HISTORY_CAP_PER_DIRECTION):Long {
        if(AppSettings.settingsLoadBlocked(c) || !AppSettings.historyCapEnabled(c) || !lock.tryLock())return 0L
        try {
            val loaded=readRecordsWithUnreadable(c)
            val saved=loaded.first
            val current=TransferService.state(c)
            val currentId=current.optString("id")
            val activeId=if(TransferService.isBusy() || current.optBoolean("connectionRetained") || current.optString("status") in listOf("running","stopping")) currentId.takeIf(String::isNotBlank) else null
            val sendEntries=saved.values.filter{it.optString("action")=="send" && (TransferLabels.hasSendPayload(it) || (it.optJSONArray("paths")?.length() ?: 0)>0 || (it.optJSONArray("payloadNames")?.length() ?: 0)>0)}
                .sortedByDescending{it.optLong("updatedAt")}
            val receiveEntries=saved.values.filter{it.optString("action")=="receive" && includeInReceiveHistory(c,it)}.sortedByDescending{it.optLong("updatedAt")}
            val pruneIds=(overflowIdsToPrune(sendEntries,limit,activeId)+overflowIdsToPrune(receiveEntries,limit,activeId)).toSet()
            if(pruneIds.isEmpty())return 0L
            return deleteRecordsKeepingBlobs(c,saved,loaded.second,saved.filterKeys{it in pruneIds},current)
        }finally{lock.unlock()}
    }

    fun clearAgedTransfers(c:Context):Long {
        if(AppSettings.settingsLoadBlocked(c))return 0L
        var reclaimed=0L
        val days=AppSettings.cleanupDays(c)
        if(days!=0 && !TransferService.isBusy() && lock.tryLock()){
            try {
                if(!TransferService.isBusy()){
                    val cutoff=System.currentTimeMillis()-days*DAY_MS
                    val loaded=readRecordsWithUnreadable(c)
                    val saved=loaded.first
                    val current=TransferService.state(c)
                    val expired=saved.filter { (id,entry)->
                        val age=entry.optLong("completedAt",entry.optLong("updatedAt"))
                        validId.matches(id) && age>0L && age<=cutoff && !isUnsavedReceiveExport(entry)
                    }
                    if(expired.isNotEmpty()){
                        reclaimed+=deleteRecordsKeepingBlobs(c,saved,loaded.second,expired,current,stopIfBusy=true)
                    }
                }
            }finally{lock.unlock()}
        }
        reclaimed+=capHistory(c)
        return reclaimed
    }
    private fun readRecordsWithUnreadable(c:Context):Pair<Map<String,JSONObject>,Set<String>> {
        val files=catalog(c).listFiles()?.filter{it.extension=="json"} ?: return emptyMap<String,JSONObject>() to emptySet()
        synchronized(this){if(recordCache.size>128)recordCache.clear()}
        val valid=LinkedHashMap<String,JSONObject>()
        val unreadable=LinkedHashSet<String>()
        for(file in files){
            val id=file.nameWithoutExtension
            val raw=runCatching{file.readText()}.getOrNull()
            if(raw==null){
                if(validId.matches(id))unreadable.add(id)
                continue
            }
            val cacheKey=file.absolutePath
            val cached=synchronized(this){recordCache[cacheKey]}
            var migrated=false
            val json=if(cached!=null && cached.first==raw){
                cached.second
            } else {
                val decrypted=runCatching{SecureStorage.decryptIfEnvelope(c,"databeam:transfer-record:$id:v1",raw)}.getOrNull()
                if(decrypted==null){
                    if(validId.matches(id))unreadable.add(id)
                    continue
                }
                val (text,wasEncrypted)=decrypted
                if(!wasEncrypted){
                    migrated=true
                } else {
                    synchronized(this){recordCache[cacheKey]=raw to text}
                }
                text
            }
            val parsed=runCatching{JSONObject(json)}.getOrNull()?.takeIf{it.optString("id")==id}
            if(parsed==null){
                if(validId.matches(id))unreadable.add(id)
                continue
            }
            if(migrated && lock.tryLock()){
                try{runCatching{writeEncryptedRecordAtomic(c,file,id,parsed.toString())}}finally{lock.unlock()}
            }
            valid[id]=parsed
        }
        return valid to unreadable
    }

    private fun records(c:Context):Map<String,JSONObject> = readRecordsWithUnreadable(c).first

    private fun clearSasTokensLocked(c:Context,action:String) {
        for(entry in records(c).values){
            val id=entry.optString("id")
            if(entry.optString("action")==action && entry.has("crocSasResumeToken") && validId.matches(id)){
                val preservedTs=entry.optLong("updatedAt",System.currentTimeMillis())
                entry.remove("crocSasResumeToken")
                val payload=buildRecordPayload(entry,entry.optString("status"),nowMs=preservedTs) ?: continue
                writeEncryptedRecordAtomic(c,File(catalog(c),"$id.json"),id,payload.toString())
            }
        }
    }

    fun clearSasTokens(c:Context,action:String) {
        lock.lock()
        try {
            if(TransferService.isBusy())return
            clearSasTokensLocked(c,action)
        } finally {
            lock.unlock()
        }
    }

    fun updateSasAndClearTokens(c:Context,snapshot:JSONObject,action:String) {
        lock.lock()
        try {
            if(TransferService.isBusy())return
            val id=snapshot.optString("id")
            if(validId.matches(id)){
                val receipt=File(catalog(c),"$id.json")
                if(receipt.exists()){
                    val preservedTs=snapshot.optLong("updatedAt",System.currentTimeMillis())
                    buildRecordPayload(snapshot,snapshot.optString("status"),nowMs=preservedTs)?.let{payload->
                        writeEncryptedRecordAtomic(c,receipt,id,payload.toString())
                    }
                }
            }
            clearSasTokensLocked(c,action)
        } finally {
            lock.unlock()
        }
    }

    fun ensureCompatEpoch(c:Context):Boolean {
        val epochFile=File(c.filesDir,"compat-epoch")
        fun readEpoch():Int? = runCatching{if(epochFile.isFile)epochFile.readText().trim().toInt() else null}.getOrNull()
        val existing=readEpoch()
        if(existing!=null && existing>=CURRENT_STORAGE_COMPAT_EPOCH)return false
        if(TransferService.isBusy())return false
        fun writeEpoch() = writeAtomicUtf8(epochFile,CURRENT_STORAGE_COMPAT_EPOCH.toString())
        lock.lock()
        try {
            val lockedExisting=readEpoch()
            if(lockedExisting!=null && lockedExisting>=CURRENT_STORAGE_COMPAT_EPOCH)return false
            if(TransferService.isBusy())return false
            val hasPriorState=epochFile.exists() ||
                catalog(c).listFiles()?.isNotEmpty()==true ||
                (namespaces+listOf("croc-resume")).any{File(c.filesDir,it).listFiles()?.isNotEmpty()==true} ||
                c.getSharedPreferences("transfer",0).contains("state") ||
                c.getSharedPreferences("settings",0).all.isNotEmpty()
            if(!hasPriorState){
                writeEpoch()
                return false
            }
            for(entry in runCatching{records(c).values}.getOrDefault(emptyList())){
                if(entry.optString("action")=="receive")discardDirectCroc(c,entry,ignoreErrors=true)
            }
            val canonicalBase=c.filesDir.canonicalFile
            for(kind in namespaces){
                val parent=File(canonicalBase,kind)
                if(!parent.isDirectory || parent.canonicalFile!=parent)continue
                for(child in parent.listFiles().orEmpty()){
                    if(child.toPath().parent==parent.toPath())runCatching{deleteTreeNoFollow(child)}
                }
            }
            runCatching{File(c.filesDir,"croc-resume").deleteRecursively()}
            synchronized(this){
                recordCache.clear()
                catalog(c).listFiles()?.forEach{runCatching{it.delete()}}
            }
            runCatching{
                c.cacheDir.listFiles { _, name -> name.startsWith("croc-") }?.forEach { it.delete() }
            }
            runCatching{
                val staleCutoff = System.currentTimeMillis() - 5L * 60L * 1000L
                File(c.cacheDir,"start-config").listFiles { _, name -> name.endsWith(".json") }
                    ?.filter { it.lastModified() < staleCutoff }
                    ?.forEach { it.delete() }
            }
            TransferService.clearState(c,sync=true)
            AppSettings.clearForCompatBreak(c)
            writeEpoch()
            return true
        } finally {
            lock.unlock()
        }
    }
    fun recoverEasyReceive(c:Context,state:JSONObject):JSONObject {
        if(state.optString("action")!="receive" || state.optString("mode")!="EasySendMe" ||
            EasyReceive.hasSavedTicket(state,NativeBridge::hash))return state
        val code=state.optString("code")
        if(code.isBlank())return state
        val matches=records(c).values.filter{record->
            record.optString("mode")=="EasySendMe" && record.optString("code")==code &&
                isSavedNativeReceive(c,record)
        }.groupBy{NativeBridge.hash(it.getString("ticket"))}
        // A custom code can be reused for different files. The storage chooser
        // can select a specific record when the code alone is ambiguous.
        return matches.values.singleOrNull()?.maxByOrNull{it.optLong("updatedAt")} ?: state
    }

    fun savedReceive(c:Context,id:String):JSONObject? {
        val current=TransferService.state(c)
        val saved=if(current.optString("id")==id)current else records(c)[id]
        return saved?.takeIf{isSavedNativeReceive(c,it)}?.let{JSONObject(it.toString())}?.also{
            if(it.optString("status")!="paused")it.put("status","interrupted")
            it.put("connectionRetained",false)
        }
    }

    private fun isSavedNativeReceive(c:Context,state:JSONObject):Boolean =
        state.optString("action")=="receive" && state.optString("mode") in listOf("Sendme","EasySendMe") &&
            state.optString("status") in listOf("paused","interrupted","stopped","running","stopping") &&
            ReceiveCache.hasSavedData(File(c.filesDir,"blobs"),state.optString("ticket"))
    private fun historyRecords(c:Context,action:String,include:(JSONObject)->Boolean):List<JSONObject> {
        val current=TransferService.state(c)
        val entries=records(c).toMutableMap()
        val currentId=current.optString("id")
        if(current.optString("action")==action && validId.matches(currentId) &&
            entries[currentId]?.optString("status")!="complete"){
            entries[currentId]=JSONObject(current.toString()).put("updatedAt",System.currentTimeMillis())
        }
        return entries.values.filter{it.optString("action")==action && include(it)}
            .sortedByDescending{it.optLong("updatedAt")}.map {
                if(it.optString("id")!=currentId && it.optString("status") in listOf("running","stopping")){
                    it.put("status","interrupted").put("connectionRetained",false)
                    it.put("message",TransferLabels.interruptedMessage(it))
                }
                it
            }
    }

    // Cheap stat-only signature of the record catalog (names+lengths+mtimes).
    // Lets the history panel skip the full read/decrypt/parse load when
    // nothing on disk changed (A1); any record rewrite bumps mtime/length.
    fun historyStamp(c:Context):String {
        val files=catalog(c).listFiles()?.filter{it.extension=="json"} ?: return ""
        return files.sortedBy{it.name}.joinToString(";"){"${it.name}:${it.length()}:${it.lastModified()}"}
    }

    fun receiveHistory(c:Context):List<JSONObject> = historyRecords(c,"receive"){
        includeInReceiveHistory(c,it)
    }

    fun sendHistory(c:Context):List<JSONObject> = historyRecords(c,"send"){
        TransferLabels.hasSendPayload(it) ||
            (it.optJSONArray("paths")?.length() ?: 0) > 0 ||
            (it.optJSONArray("payloadNames")?.length() ?: 0) > 0
    }

    fun crocReceiveHistory(c:Context)=historyRecords(c,"receive"){
        it.optString("mode")=="Croc" && !it.optBoolean("isText") && (it.optString("status")!="complete" || it.optBoolean("workingCleaned"))
    }

    private fun toHistoryOffer(offer:JSONObject):HistoryOffer {
        val items=offer.optJSONArray("entries")
        val parsed=List(items?.length() ?: 0){index->
            val item=items!!.getJSONObject(index)
            HistoryOfferEntry(
                path=item.optString("path"),
                size=item.optLong("size"),
                kind=item.optString("kind"),
                digest=item.optString("digest"),
            )
        }
        return HistoryOffer(
            algorithm=offer.optString("algorithm"),
            total=offer.optLong("total"),
            strong=offer.optBoolean("strong"),
            entries=parsed,
        )
    }

    fun matchingPartialCroc(c:Context,offer:JSONObject,ignoreId:String,code:String):Pair<JSONObject,Long>? {
        val incoming=toHistoryOffer(offer)
        if(!HistoryFilter.hasFullPayloadHashes(incoming))return null
        for(entry in crocReceiveHistory(c)){
            val id=entry.optString("id")
            if(id==ignoreId || entry.optString("status")=="complete")continue
            val oldOfferJson=runCatching{JSONObject(CrocBatchReview.receipt(c,id).readText())}.getOrNull() ?: continue
            val oldOffer=toHistoryOffer(oldOfferJson)
            if(!HistoryFilter.offersMatchPayload(oldOffer,incoming))continue
            if(entry.optString("receiveCode",entry.optString("code"))!=code &&
                !(oldOffer.strong && incoming.strong && incoming.algorithm=="sha256"))continue
            val savedBytes=when {
                entry.optBoolean("crocReadyToSave")->entry.optLong("total")
                entry.optBoolean("crocDirect")->StorageSpace.pendingAllocatedBytes(c,oldOfferJson,entry.optJSONObject("crocPending") ?: JSONObject())
                else->StorageSpace.stagedAllocatedBytes(File(c.filesDir,"received/$id"),oldOfferJson)
            }
            if(entry.optBoolean("crocReadyToSave") || savedBytes>0L)return entry to savedBytes
        }
        return null
    }

    fun discardProbe(c:Context,id:String) {
        if(!validId.matches(id))return
        remove(c.filesDir,"received/$id")
        CrocBatchReview.clear(c,id)
        deleteCatalogFiles(c,id)
    }

    fun discardSend(c:Context,id:String) {
        lock.lock()
        try {
            val current=TransferService.state(c)
            check(!(TransferService.isBusy() && current.optString("id")==id)){"Finish the active transfer first"}
            require(validId.matches(id)){"Invalid transfer"}
            remove(c.filesDir,"outgoing/$id")
            remove(c.filesDir,"blobs/$id")
            deleteCatalogFiles(c,id)
            if(current.optString("id")==id)TransferService.clearState(c,sync=true)
        }finally{lock.unlock()}
    }

    fun receiveWrapper(entry:JSONObject):String {
        if(entry.optString("mode")=="Croc")return entry.optString("crocWrapper")
        val saved=entry.optString("nativePublishedWrapper")
        if(saved.isNotEmpty())return saved
        // Older native history records contain the original relative paths.
        val paths=entry.optJSONObject("published")?.keys()?.asSequence().orEmpty() +
            entry.optJSONObject("publishedDirectories")?.keys()?.asSequence().orEmpty()
        return paths.map{it.substringBefore('/',"")}.distinct().toList().singleOrNull()
            ?.takeIf{it.endsWith("_databeam")}.orEmpty()
    }

    internal fun deleteUnsharedReceiveCache(c:Context,excludeId:String,ticket:String) {
        val targetHash=NativeBridge.hash(ticket)
        if(targetHash.isEmpty())return
        val shared=runCatching{records(c).values}.getOrDefault(emptyList()).any{entry->
            entry.optString("id")!=excludeId &&
                entry.optString("action")=="receive" &&
                entry.optString("status")!="complete" &&
                entry.optString("mode") in listOf("Sendme","EasySendMe") &&
                NativeBridge.hash(entry.optString("ticket"))==targetHash
        }
        if(!shared)ReceiveCache.delete(File(c.filesDir,"blobs"),ticket)
    }
    fun discardReceive(c:Context,id:String) {
        lock.lock()
        try {
            check(!TransferService.isBusy()){"Finish the active transfer first"}
            require(validId.matches(id)){"Invalid transfer"}
            val entry=receiveHistory(c).firstOrNull{it.optString("id")==id} ?: error("Transfer no longer available")
            if(entry.optString("status")!="complete"){
                discardDirectCroc(c,entry)
                remove(c.filesDir,"received/$id")
                remove(c.filesDir,"blobs/$id")
                if(entry.optString("mode")=="Croc")CrocBatchReview.clear(c,id)
                else if(EasyReceive.hasSavedTicket(entry,NativeBridge::hash))deleteUnsharedReceiveCache(c,id,entry.getString("ticket"))
            }
            deleteCatalogFiles(c,id)
            if(TransferService.state(c).optString("id")==id)TransferService.clearState(c,sync=true)
        }finally{lock.unlock()}
    }

    fun clearCompleted(c:Context,action:String):Int {
        lock.lock()
        try {
            check(!TransferService.isBusy()){"Finish the active transfer first"}
            val currentId=TransferService.state(c).optString("id")
            var removed=0
            for(entry in records(c).values){
                if(entry.optString("action")==action && entry.optString("status")=="complete" &&
                    !(action=="receive" && isUnsavedReceiveExport(entry))
                ){
                    val id=entry.optString("id")
                    val deleted=validId.matches(id) && deleteCatalogFiles(c,id)
                    if(deleted){
                        removed++
                        if(id==currentId)TransferService.clearState(c,sync=true)
                    }
                }
            }
            return removed
        }finally{lock.unlock()}
    }

    fun moveReceive(c:Context,entry:JSONObject){
        lock.lock()
        try{
            check(!TransferService.isBusy() && entry.optString("status")=="complete"){"Finish the active transfer first"}
            val croc=entry.optString("mode")=="Croc"
            val wrapper=receiveWrapper(entry)
            require(wrapper.isNotEmpty() && entry.optString("saveFolder").isEmpty()){"This folder cannot be unwrapped"}
            val targetKey=if(croc)"crocMoveTargets" else "nativeMoveTargets"
            val targets=entry.optJSONObject(targetKey) ?: JSONObject().also{entry.put(targetKey,it)}
            val prefix=if(croc)"" else entry.optString("nativeWrapper").ifBlank{wrapper}+"/"
            fun relative(key:String):JSONObject {
                val source=entry.optJSONObject(key) ?: return JSONObject()
                if(prefix.isEmpty())return source
                return JSONObject().apply{for(path in source.keys())if(path.startsWith(prefix))put(path.removePrefix(prefix),source.getString(path))}
            }
            val directories=relative("publishedDirectories")
            CrocDownloads.moveOut(c,wrapper,relative("published"),directories,targets){record(c,entry)}
            if(!croc){
                val saved=entry.optJSONObject("publishedDirectories") ?: JSONObject()
                directories.keys().forEach{saved.put(prefix+it,directories.getString(it))}
                entry.put("publishedDirectories",saved)
            }
            entry.put(if(croc)"crocMoved" else "nativeMoved",true)
            record(c,entry)
        }finally{lock.unlock()}
    }
    fun clearInactiveSenders(c:Context):Long {
        if(TransferService.isBusy() || !lock.tryLock())return 0
        try{
            if(TransferService.isBusy())return 0
            var bytes=0L
            for(directory in File(c.filesDir,"outgoing").listFiles().orEmpty()){
                if(TransferService.isBusy())return bytes
                if(validId.matches(directory.name) && runCatching{target(c.filesDir,"outgoing/${directory.name}")}.isSuccess)bytes+=remove(c.filesDir,"outgoing/${directory.name}")
            }
            for(entry in records(c).values.filter{it.optString("action")=="send"}){
                if(TransferService.isBusy())return bytes
                val id=entry.optString("id");if(validId.matches(id)){
                    bytes+=remove(c.filesDir,"blobs/$id")
                    bytes+=remove(c.filesDir,"received/$id") // Croc's sender-side temporary text/output.
                }
            }
            return bytes
        }finally{lock.unlock()}
    }
    private fun protected(c:Context,extra:List<String>,preloaded:Pair<Map<String,JSONObject>,Set<String>>?=null):Set<String> {
        val current=TransferService.state(c);val result=mutableSetOf<String>();val id=current.optString("id")
        val (known,unreadableIds)=preloaded ?: readRecordsWithUnreadable(c)
        fun keep(path:String){
            val root=c.filesDir.canonicalFile.toPath();val file=File(path).absoluteFile;val parent=file.parentFile ?: return
            val candidate=File(parent.canonicalFile,file.name).toPath().normalize()
            if(candidate.startsWith(root)){
                val relative=root.relativize(candidate).toString().replace('\\','/').split('/')
                if(relative.size>=2 && relative[0] in namespaces && validId.matches(relative[1]))result.add(relative.take(2).joinToString("/"))
            }
        }
        if(validId.matches(id)){
            if(current.optString("action")=="receive" && current.optString("status")!="complete")result.add("received/$id")
            result.add("blobs/$id")
            if(current.optString("action")=="send")result.add("outgoing/$id")
        }
        for(unreadableId in unreadableIds){
            result.add("received/$unreadableId")
            result.add("blobs/$unreadableId")
            result.add("outgoing/$unreadableId")
        }
        val protectedHashes=mutableSetOf<String>()
        for(entry in known.values){
            val savedId=entry.optString("id")
            if(!validId.matches(savedId) || entry.optString("action")!="receive")continue
            if((entry.optString("mode")=="Croc" || entry.optBoolean("nativeReadyToSave")) && !entry.optBoolean("workingCleaned")){
                result.add("received/$savedId")
            }
            if(entry.optString("status")!="complete" && entry.optString("mode") in listOf("Sendme","EasySendMe")){
                result.add("blobs/$savedId")
                NativeBridge.hash(entry.optString("ticket")).takeIf(String::isNotEmpty)?.let(protectedHashes::add)
            }
        }
        current.optJSONArray("paths")?.let{a->for(i in 0 until a.length())keep(a.getString(i))}
        current.optString("cacheBase").takeIf{it.isNotEmpty()}?.let{keep(it)}
        extra.forEach{keep(it)}
        val hash=NativeBridge.hash(current.optString("ticket"))
        if(hash.isNotEmpty() && current.optString("status")!="complete")protectedHashes.add(hash)
        if(protectedHashes.isNotEmpty()){
            File(c.filesDir,"blobs").listFiles()?.forEach{dir->
                if(protectedHashes.any{File(dir,".sendme-recv-$it").exists()})result.add("blobs/${dir.name}")
            }
        }
        return result
    }
    private fun hash(input:java.io.InputStream,check:()->Unit={}):Pair<Long,ByteArray> {
        val digest=MessageDigest.getInstance("SHA-256");var bytes=0L
        input.use{stream->val buffer=ByteArray(256*1024);while(true){check();val n=stream.read(buffer);if(n<0)break;digest.update(buffer,0,n);bytes+=n}}
        return bytes to digest.digest()
    }
    private fun isSafeDestinationUri(c:Context,uri:Uri):Boolean =
        !(uri.scheme=="file" && File(uri.path!!).canonicalFile.toPath().startsWith(File(c.applicationInfo.dataDir).canonicalFile.toPath()))
    private fun verifyDestinationDigest(
        c:Context,file:File,uri:Uri,expectedLength:Long?=null,check:()->Unit,computeExpected:()->Pair<Long,ByteArray>
    ):Pair<Long,ByteArray>? = try {
        if(!isSafeDestinationUri(c,uri))null
        else if(Files.isSymbolicLink(file.toPath()) || !file.isFile)null
        else if(expectedLength!=null && file.length()!=expectedLength)null
        else {
            val original=computeExpected()
            val saved=c.contentResolver.openInputStream(uri)?.let{hash(it,check)}
            if(saved!=null && original.first==saved.first && original.second.contentEquals(saved.second)) original else null
        }
    } catch(_:Exception){
        check()
        null
    }
    fun matchedDigest(c:Context,file:File,uri:Uri,check:()->Unit={}):Pair<Long,ByteArray>? =
        verifyDestinationDigest(c,file,uri,check=check){hash(file.inputStream(),check)}
    private fun matchesDigest(c:Context,file:File,uri:Uri,expected:Pair<Long,ByteArray>,check:()->Unit={}):Boolean =
        verifyDestinationDigest(c,file,uri,expected.first,check){expected}!=null
    fun matches(c:Context,file:File,uri:Uri,check:()->Unit={}):Boolean = matchedDigest(c,file,uri,check)!=null
    private fun verify(
        c:Context,
        directory:File,
        published:JSONObject,
        dirs:JSONObject,
        check:()->Unit,
        wrapper:String="",
        sourceDigests:Map<String,Pair<Long,ByteArray>> = emptyMap(),
    ):Boolean {
        val root=if(wrapper.isEmpty())directory else File(directory,wrapper)
        if(!root.isDirectory || (wrapper.isNotEmpty() && root.canonicalFile.parentFile!=directory.canonicalFile))return false
        for(file in root.walkTopDown()){
            check();if(Files.isSymbolicLink(file.toPath()))return false
            if(file.isFile){
                val relative=file.relativeTo(directory).invariantSeparatorsPath
                val uri=published.optString(relative)
                if(uri.isEmpty())return false
                val expected=sourceDigests[relative]
                val ok=if(expected!=null)matchesDigest(c,file,Uri.parse(uri),expected,check) else matches(c,file,Uri.parse(uri),check)
                if(!ok)return false
            }
            else if(file!=root && file.list()?.isEmpty()==true){
                val relative=file.relativeTo(directory).invariantSeparatorsPath;val uri=dirs.optString(relative)
                if(uri.isEmpty())return false
                val exists=if(uri.startsWith("file:"))File(Uri.parse(uri).path!!).isDirectory else runCatching{c.contentResolver.query(Uri.parse(uri),arrayOf(android.provider.DocumentsContract.Document.COLUMN_DOCUMENT_ID),null,null,null)?.use{it.moveToFirst()} ?: false}.getOrDefault(false)
                if(!exists)return false
            }
        }
        return true
    }
    fun saved(
        c:Context,
        state:JSONObject,
        sourceDigests:Map<String,Pair<Long,ByteArray>> = emptyMap(),
        cancelled:()->Boolean = {false},
        expectedSequence:Long? = null,
        acquireCommitSequence:(()->Long)? = null,
    ):Long {
        val id=state.getString("id");val directory=target(c.filesDir,"received/$id")
        val check:()->Unit={check(!cancelled()){"Paused"}}
        val verified=verify(c,directory,state.optJSONObject("published") ?: JSONObject(),state.optJSONObject("publishedDirectories") ?: JSONObject(),check,state.optString("nativeWrapper"),sourceDigests)
        check()
        require(verified){"Saved files could not be verified. Working copies were kept; resume to save them again."}
        val commitSequence=acquireCommitSequence?.invoke() ?: expectedSequence
        check(record(c,state,"complete",expectedSequence=commitSequence)){"Could not record completed transfer receipt. Working copies were kept."} // Durable publication receipts precede deletion.
        var reclaimed=remove(c.filesDir,"received/$id")
        if(state.optString("mode")=="Croc")CrocBatchReview.clear(c,id)
        if(state.optString("mode") in listOf("Sendme","EasySendMe") && NativeBridge.hash(state.optString("ticket")).isNotEmpty())ReceiveCache.delete(File(c.filesDir,"blobs"),state.getString("ticket"))
        reclaimed+=remove(c.filesDir,"blobs/$id")
        state.put("workingCleaned",true);record(c,state,"complete",expectedSequence=commitSequence);return reclaimed
    }
    private fun migratePublished(c:Context,directory:File,check:()->Unit):JSONObject? {
        if(android.os.Build.VERSION.SDK_INT<29)return null
        val published=JSONObject();val dirs=JSONObject()
        for(file in directory.walkTopDown()){
            check();if(Files.isSymbolicLink(file.toPath()))return null
            val relative=file.relativeTo(directory).invariantSeparatorsPath
            if(file.isFile){
                val parent="Download/DataBeam/"+relative.substringBeforeLast('/',"").let{if(it.isEmpty())"" else "$it/"}
                val candidates=mutableListOf<Uri>()
                c.contentResolver.query(MediaStore.Downloads.EXTERNAL_CONTENT_URI,arrayOf(MediaStore.Downloads._ID),"${MediaStore.Downloads.RELATIVE_PATH}=? AND ${MediaStore.Downloads.DISPLAY_NAME}=? AND ${MediaStore.Downloads.SIZE}=?",arrayOf(parent,file.name,file.length().toString()),null)?.use{cursor->while(cursor.moveToNext())candidates.add(android.content.ContentUris.withAppendedId(MediaStore.Downloads.EXTERNAL_CONTENT_URI,cursor.getLong(0)))}
                val found=candidates.firstOrNull{matches(c,file,it,check)} ?: return null;published.put(relative,found.toString())
            } else if(file!=directory && file.list()?.isEmpty()==true){
                val destination=File(Storage.downloadsRoot(),relative)
                if(!destination.isDirectory)return null;dirs.put(relative,Uri.fromFile(destination).toString())
            }
        }
        return JSONObject().put("id",directory.name).put("action","receive").put("output",directory.absolutePath).put("published",published).put("publishedDirectories",dirs)
    }
    /** Run while idle. Unknown legacy caches are offered for deletion, never silently aged out. */
    fun scan(c:Context,extra:List<String> = emptyList(),migrate:Boolean=true,runMaintenance:Boolean=true):Report {
        fun idle(){check(!TransferService.isBusy()){"Finish or pause the transfer before cleaning storage"}}
        idle()
        lock.lock()
        try {
            idle();var reclaimed=if(runMaintenance)clearAgedTransfers(c) else 0L;var kept=0L;val found=mutableListOf<Candidate>();val loaded=readRecordsWithUnreadable(c);val known=loaded.first
            // File senders now require fresh selection, so no inactive private
            // sender snapshot is reusable. Never prompt to keep these copies.
            if(runMaintenance)reclaimed+=clearInactiveSenders(c)
            for(entry in known.values.filter{it.optString("action")=="receive" && it.optString("status")=="complete" && it.optBoolean("workingCleaned")}){
                val id=entry.optString("id");if(validId.matches(id)){idle();reclaimed+=remove(c.filesDir,"blobs/$id")}
            }
            val protectedSet=protected(c,extra,loaded).toMutableSet()
            for(kind in namespaces)for(directory in File(c.filesDir,kind).listFiles().orEmpty()){
                idle();if(!validId.matches(directory.name))continue
                val relative="$kind/${directory.name}";val checked=runCatching{target(c.filesDir,relative)}.getOrNull() ?: continue
                if(!checked.isDirectory)continue
                if(relative in protectedSet){kept+=size(checked);continue}
                var entry=known[directory.name]
                if(kind=="received" && migrate){
                    if(entry==null)entry=migratePublished(c,checked,::idle)
                    if(entry!=null && entry.optString("action")=="receive" && (entry.optString("status")=="complete" || entry.has("published")) && verify(c,checked,entry.optJSONObject("published") ?: JSONObject(),entry.optJSONObject("publishedDirectories") ?: JSONObject(),::idle,entry.optString("nativeWrapper"))){
                        idle();reclaimed+=saved(c,entry);continue
                    }
                }
                val bytes=size(checked)
                // Zero allocated bytes can still mean an unsaved zero-byte file,
                // sparse file, empty folder tree or stale descriptor alias.
                if(checked.list()?.isEmpty()==true){
                    idle();reclaimed+=remove(c.filesDir,relative)
                }else found.add(Candidate(relative,bytes,kind))
            }
            return Report(reclaimed,found,kept,savedReceiveDrafts(c,known))
        } finally{lock.unlock()}
    }
    private fun savedReceiveDrafts(c:Context,known:Map<String,JSONObject>):List<ReceiveDraft> {
        val current=TransferService.state(c)
        val entries=known+(current.optString("id") to current)
        return entries.mapNotNull{(id,state)->
            val mode=state.optString("mode")
            if(!isSavedNativeReceive(c,state))return@mapNotNull null
            val ticket=state.optString("ticket")
            val input=if(mode=="Sendme")ticket else state.optString("code")
            if(input.isBlank())return@mapNotNull null
            val draft=ReceiveDraft(id,mode,input,state.optLong("updatedAt",known[id]?.optLong("updatedAt") ?: 0L))
            draft to NativeBridge.hash(ticket)
        }.sortedByDescending{it.first.updatedAt}.distinctBy{(draft,hash)->Triple(draft.mode,draft.input,hash)}.map{it.first}
    }
    fun deleteUnused(c:Context,selected:List<Candidate>,extra:List<String> = emptyList()):Long {
        lock.lock()
        try {
            check(!TransferService.isBusy()){"Finish or pause the transfer before cleaning storage"}
            val protected=protected(c,extra);var bytes=0L
            for(item in selected){check(!TransferService.isBusy()){"Transfer started; cleanup stopped"};if(item.relative !in protected)bytes+=remove(c.filesDir,item.relative)}
            return bytes
        }finally{lock.unlock()}
    }
}
