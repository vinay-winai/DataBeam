package com.vinaywinai.databeam
import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract as D
import android.provider.OpenableColumns
import java.io.File
object Storage {
    private data class Child(val name:String,val type:String,val uri:Uri)
    // A11: per-parent listing snapshot with a short TTL. createFresh used to
    // query the whole parent folder for every file (O(N^2) on bulk publish);
    // created names are added to the snapshot so a publish burst shares one
    // listing. SAF providers uniquify on createDocument conflicts, so a
    // snapshot stale by a few seconds can never overwrite an existing file.
    private val parentSnapshotLock=Any()
    private val parentSnapshots=mutableMapOf<String,Pair<Long,MutableList<Child>>>()
    private const val PARENT_SNAPSHOT_TTL_MS=5_000L
    private fun children(c:Context,parent:Uri):List<Child> {
        val list=mutableListOf<Child>()
        val query=D.buildChildDocumentsUriUsingTree(parent,D.getDocumentId(parent))
        c.contentResolver.query(query,arrayOf(D.Document.COLUMN_DOCUMENT_ID,D.Document.COLUMN_DISPLAY_NAME,D.Document.COLUMN_MIME_TYPE),null,null,null)?.use{cursor->
            while(cursor.moveToNext())list.add(Child(cursor.getString(1),cursor.getString(2),D.buildDocumentUriUsingTree(parent,cursor.getString(0))))
        } ?: error("Cannot read the selected save folder. Choose it again in Settings.")
        return list
    }
    fun uniqueName(name:String,existing:Set<String>):String = uniqueName(name){it in existing}
    fun uniqueName(name:String,isTaken:(String)->Boolean):String {
        if(!isTaken(name))return name
        val dot=name.lastIndexOf('.').takeIf{it>0} ?: name.length
        val base=name.substring(0,dot);val extension=name.substring(dot)
        var number=1
        while(isTaken("$base ($number)$extension"))number++
        return "$base ($number)$extension"
    }
    private fun createFresh(c:Context,parent:Uri,type:String,name:String):Uri {
        val key=parent.toString()
        val snapshot=synchronized(parentSnapshotLock){
            val hit=parentSnapshots[key]
            if(hit!=null && android.os.SystemClock.elapsedRealtime()-hit.first<PARENT_SNAPSHOT_TTL_MS)hit.second.toList() else null
        } ?: children(c,parent).also{listed->
            synchronized(parentSnapshotLock){
                parentSnapshots[key]=android.os.SystemClock.elapsedRealtime() to listed.toMutableList()
            }
        }
        val chosen=uniqueName(safe(name),snapshot.map{it.name}.toSet())
        val uri=D.createDocument(c.contentResolver,parent,type,chosen) ?: error("Cannot save $name in the selected folder")
        // Never open an existing document for writing, even with an unusual provider.
        check(snapshot.none{it.uri==uri}){"The folder provider returned an existing file; choose a different folder"}
        synchronized(parentSnapshotLock){
            parentSnapshots[key]?.second?.add(Child(chosen,type,uri))
        }
        return uri
    }
    private fun ensureTreeDirectory(
        c: Context,
        tree: Uri,
        dirParts: List<String>,
        dirCache: MutableMap<String, Uri>,
    ): Uri {
        val rootUri = dirCache.getOrPut("") {
            D.buildDocumentUriUsingTree(tree, D.getTreeDocumentId(tree))
        }
        var parent = rootUri
        if (dirParts.isEmpty()) return parent
        val pathKey = StringBuilder()
        for (part in dirParts) {
            val safePart = safe(part)
            if (pathKey.isNotEmpty()) pathKey.append('/')
            pathKey.append(safePart)
            val key = pathKey.toString()
            parent = dirCache.getOrPut(key) {
                val found = children(c, parent).firstOrNull {
                    it.name == safePart && it.type == D.Document.MIME_TYPE_DIR
                }
                found?.uri ?: createFresh(c, parent, D.Document.MIME_TYPE_DIR, safePart)
            }
        }
        return parent
    }

    private fun copyAndHash(
        input: java.io.InputStream,
        out: java.io.OutputStream,
        stopped: () -> Boolean,
    ): Pair<Long, ByteArray> {
        val digest = java.security.MessageDigest.getInstance("SHA-256")
        val buffer = ByteArray(256 * 1024)
        var bytes = 0L
        while (true) {
            check(!stopped()) { "Paused" }
            val n = input.read(buffer)
            if (n < 0) break
            digest.update(buffer, 0, n)
            out.write(buffer, 0, n)
            bytes += n
        }
        return bytes to digest.digest()
    }

    private fun publishTree(
        c: Context,
        file: File,
        relative: String,
        tree: Uri,
        dirCache: MutableMap<String, Uri>,
        stopped: () -> Boolean,
    ): Pair<Uri, Pair<Long, ByteArray>> {
        val dirParts = relative.substringBeforeLast('/', "").split('/').filter { it.isNotEmpty() }
        val parent = ensureTreeDirectory(c, tree, dirParts, dirCache)
        check(!stopped()) { "Paused" }
        val name = relative.substringAfterLast('/')
        val uri = createFresh(c, parent, java.net.URLConnection.guessContentTypeFromName(name) ?: "application/octet-stream", name)
        try {
            val digest = file.inputStream().use { input ->
                (c.contentResolver.openOutputStream(uri, "w") ?: error("Could not open destination for writing")).use { out ->
                    copyAndHash(input, out, stopped)
                }
            }
            return uri to digest
        } catch (e: Throwable) {
            runCatching { D.deleteDocument(c.contentResolver, uri) }
            throw e
        }
    }
    private fun safe(s:String):String {
        require(s.isNotBlank() && s!="." && s!=".." && !s.contains('/') && !s.contains('\\') && !s.contains('\u0000')) {"Unsafe file name"}
        return s
    }
    private fun destinationNames(c:Context,folder:String):Set<String> =
        if(folder.isNotEmpty()){
            val tree=Uri.parse(folder)
            val parent=D.buildDocumentUriUsingTree(tree,D.getTreeDocumentId(tree))
            children(c,parent).map{it.name}.toSet()
        }else{
            val downloads=android.os.Environment.getExternalStoragePublicDirectory(android.os.Environment.DIRECTORY_DOWNLOADS)
            File(downloads,"DataBeam").list().orEmpty().toSet()
        }

    private fun destinationTaken(c:Context,folder:String,extra:Set<String>):(String)->Boolean {
        val listed=destinationNames(c,folder)
        val downloadsDir=if(folder.isEmpty())File(android.os.Environment.getExternalStoragePublicDirectory(android.os.Environment.DIRECTORY_DOWNLOADS),"DataBeam") else null
        return { candidate ->
            candidate in listed || candidate in extra || (downloadsDir!=null && File(downloadsDir,candidate).exists())
        }
    }

    fun availableWrapper(c:Context,folder:String,name:String):String =
        uniqueName(safe(name),destinationTaken(c,folder,emptySet()))

    fun unwrappedNames(c:Context,folder:String,source:File):org.json.JSONObject {
        val names=source.list() ?: error("Received files are not ready")
        val occupied=mutableSetOf<String>()
        val isTaken=destinationTaken(c,folder,occupied)
        val result=org.json.JSONObject()
        for(name in names.sorted()){
            val target=uniqueName(safe(name),isTaken)
            result.put(name,target)
            occupied.add(target)
        }
        return result
    }
    fun folderDocument(c:Context,folder:String,wrapper:String):Uri {
        val tree=Uri.parse(folder)
        val parent=D.buildDocumentUriUsingTree(tree,D.getTreeDocumentId(tree))
        if(wrapper.isEmpty())return parent
        return children(c,parent).firstOrNull{it.name==wrapper && it.type==D.Document.MIME_TYPE_DIR}?.uri ?: parent
    }
    fun name(c:Context,u:Uri):String = c.contentResolver.query(u,arrayOf(OpenableColumns.DISPLAY_NAME),null,null,null)?.use {
        if(it.moveToFirst())it.getString(0) else null
    } ?: "shared-file"
    fun export(c:Context,source:File,tree:Uri) {
        require(source.isDirectory){"No received files available"}
        val parent=D.buildDocumentUriUsingTree(tree,D.getTreeDocumentId(tree))
        // A fresh wrapper prevents touching existing files in the selected destination.
        val wrapper=D.createDocument(c.contentResolver,parent,D.Document.MIME_TYPE_DIR,"DataBeam-${System.currentTimeMillis()}") ?: error("Cannot create destination")
        source.listFiles()?.forEach{copyOut(c,it,wrapper)}
    }
    private fun copyOut(c:Context,f:File,parent:Uri) {
        val uri=D.createDocument(c.contentResolver,parent,if(f.isDirectory)D.Document.MIME_TYPE_DIR else "application/octet-stream",safe(f.name)) ?: error("Cannot create ${f.name}")
        if(f.isDirectory) f.listFiles()?.forEach{copyOut(c,it,uri)} else f.inputStream().use{input->(c.contentResolver.openOutputStream(uri,"w") ?: error("Could not open destination for writing")).use{input.copyTo(it, 256 * 1024)}}
    }

    /** Publish completed files automatically; record each URI to make export retries idempotent. */
    fun publishDownloads(c:Context,source:File,published:org.json.JSONObject,stopped:()->Boolean,folder:String="",directories:org.json.JSONObject=org.json.JSONObject(),recordDirectory:(String,String)->Unit={_,_->},wrapper:String="",topLevelNames:org.json.JSONObject?=null,stripWrapper:String="",sourceDigests:MutableMap<String,Pair<Long,ByteArray>>?=null,verifiedUris:MutableMap<String,String>?=null,record:(String,String)->Unit) {
        require(source.isDirectory){"Received files are not ready"}
        val contentRoot=if(stripWrapper.isEmpty())source else File(source,safe(stripWrapper))
        if(stripWrapper.isNotEmpty()){
            require(contentRoot.isDirectory && contentRoot.canonicalFile==File(source.canonicalFile,stripWrapper)){"The saved wrapper changed"}
        }
        fun destination(relative:String):String {
            val item=if(stripWrapper.isEmpty())relative else {
                check(relative.startsWith("$stripWrapper/")){"The saved wrapper changed"}
                relative.substring(stripWrapper.length+1)
            }
            if(wrapper.isNotEmpty())return "${safe(wrapper)}/$item"
            if(topLevelNames==null)return item
            val name=item.substringBefore('/')
            return safe(topLevelNames.getString(name))+item.substring(name.length)
        }
        val safTree=folder.takeIf{it.isNotEmpty()}?.let{Uri.parse(it)}
        val safDirCache=mutableMapOf<String,Uri>()
        contentRoot.walkTopDown().filter{it.isDirectory && it!=contentRoot && it.list()?.isEmpty()==true}.forEach{directory->
            check(!stopped()){"Paused"}
            val relative=directory.relativeTo(source).invariantSeparatorsPath
            val parts=destination(relative).split('/').map{safe(it)}
            val uri=if(safTree!=null) {
                ensureTreeDirectory(c,safTree,parts,safDirCache).toString()
            } else {
                val root=File(android.os.Environment.getExternalStoragePublicDirectory(android.os.Environment.DIRECTORY_DOWNLOADS),"DataBeam")
                val destination=File(root,parts.joinToString("/"))
                check(destination.isDirectory || destination.mkdirs()){"Cannot preserve empty folders in Downloads. Choose a save folder in Settings and export this transfer there."}
                Uri.fromFile(destination).toString()
            }
            if(directories.optString(relative)!=uri){directories.put(relative,uri);recordDirectory(relative,uri)}
        }
        // The native receiver removes its temporary signature after export.
        // A user file with that name must still be published.
        contentRoot.walkTopDown().filter{it.isFile}.forEach{file->
            check(!stopped()){ "Paused" }
            val relative=file.relativeTo(source).invariantSeparatorsPath
            val known=published.optString(relative)
            if(known.isNotEmpty()){
                val matched=TransferCleanup.matchedDigest(c,file,Uri.parse(known)){check(!stopped()){"Paused"}}
                if(matched!=null){
                    sourceDigests?.put(relative,matched)
                    verifiedUris?.put(relative,known)
                    return@forEach
                }
            }
            if(safTree!=null) {
                val (createdUri,digest)=publishTree(c,file,destination(relative),safTree,safDirCache,stopped)
                val uri=createdUri.toString()
                sourceDigests?.put(relative,digest)
                published.put(relative,uri);record(relative,uri)
            } else if(android.os.Build.VERSION.SDK_INT>=29) {
                val parent=destination(relative).substringBeforeLast('/',"")
                val values=android.content.ContentValues().apply{
                    put(android.provider.MediaStore.Downloads.DISPLAY_NAME,destination(relative).substringAfterLast('/'))
                    put(android.provider.MediaStore.Downloads.MIME_TYPE,java.net.URLConnection.guessContentTypeFromName(file.name) ?: "application/octet-stream")
                    put(android.provider.MediaStore.Downloads.RELATIVE_PATH,"Download/DataBeam/"+parent)
                    put(android.provider.MediaStore.Downloads.IS_PENDING,1)
                }
                val uri=c.contentResolver.insert(android.provider.MediaStore.Downloads.EXTERNAL_CONTENT_URI,values) ?: error("Cannot save to Downloads")
                try {
                    val digest=file.inputStream().use{input->(c.contentResolver.openOutputStream(uri,"w") ?: error("Could not open destination for writing")).use{out->
                        copyAndHash(input,out,stopped)
                    }}
                    c.contentResolver.update(uri,android.content.ContentValues().apply{put(android.provider.MediaStore.Downloads.IS_PENDING,0)},null,null)
                    sourceDigests?.put(relative,digest)
                    published.put(relative,uri.toString());record(relative,uri.toString())
                }catch(e:Throwable){c.contentResolver.delete(uri,null,null);throw e}
            } else {
                val destFolder=File(android.os.Environment.getExternalStoragePublicDirectory(android.os.Environment.DIRECTORY_DOWNLOADS),"DataBeam/"+destination(relative).substringBeforeLast('/',""));check(destFolder.exists() || destFolder.mkdirs())
                val name=destination(relative).substringAfterLast('/')
                var dest=File(destFolder,name);var suffix=1
                while(dest.exists()){dest=File(destFolder,"${suffix++}_$name")}
                val digest=file.inputStream().use{input->dest.outputStream().use{out->copyAndHash(input,out,stopped)}}
                android.media.MediaScannerConnection.scanFile(c,arrayOf(dest.absolutePath),null,null)
                val uri=Uri.fromFile(dest).toString()
                sourceDigests?.put(relative,digest)
                published.put(relative,uri);record(relative,uri)
            }
        }
    }
}
