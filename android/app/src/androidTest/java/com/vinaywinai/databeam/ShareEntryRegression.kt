package com.vinaywinai.databeam

import android.app.*
import android.content.*
import android.net.Uri
import android.os.Bundle
import android.provider.MediaStore
import android.widget.*
import org.json.JSONObject
import java.io.File
import java.util.UUID

object ShareEntryRegression {
    fun run(runner:Instrumentation){
        val context=runner.targetContext;val created=mutableListOf<Uri>();val opened=mutableListOf<Activity>()
        val persistedUris=mutableListOf<Uri>()
        var internalFile:File?=null
        var resultCode=0;var result=Bundle()
        fun field(activity:Activity,name:String)=activity.mainField(name)
        fun setSasToken(activity:Activity,value:String){
            MainActivity::class.java.getDeclaredField("activeSendSasToken").apply{isAccessible=true}.set(activity,value)
        }
        fun closeOpened(){
            if(opened.isNotEmpty()){
                runner.runOnMainSync{opened.forEach{if(!it.isFinishing && !it.isDestroyed)it.finish()}}
                opened.clear()
                runner.waitForIdleSync()
            }
        }
        // startActivitySync cannot match an alias name to the instantiated target
        // class. Alias discovery and launch are checked separately via ActivityMonitor.
        fun open(intent:Intent):Activity {
            closeOpened()
            runner.sendStatus(1,Bundle().apply{putString("step","Opening ${intent.action}")})
            return runner.startActivitySync(intent.setComponent(ComponentName(context,MainActivity::class.java)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)).also{opened.add(it);runner.waitForIdleSync()}
        }
        fun openViaAlias(intent:Intent,caller:Context=context):Activity {
            closeOpened()
            val monitor=runner.addMonitor(MainActivity::class.java.name,null,false)
            try {
                caller.startActivity(intent.setComponent(ComponentName(context,MainActivity::class.java.name.substringBeforeLast('.')+".ShareActivity")).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                return (runner.waitForMonitorWithTimeout(monitor,10000) ?: error("ShareActivity alias did not launch MainActivity")).also{
                    opened.add(it);runner.waitForIdleSync()
                }
            } finally {
                runner.removeMonitor(monitor)
            }
        }
        try {
            check(TransferService.state(context).optString("status") !in listOf("running","stopping")){"A user transfer is active"}
            val savedTransfer=context.getSharedPreferences("transfer",0).getString("state",null)
            val savedSettings=PrefsBackup(context.getSharedPreferences("settings",0))
            try {
            val mainInfo=context.packageManager.getActivityInfo(ComponentName(context,MainActivity::class.java),0)
            check(mainInfo.launchMode==android.content.pm.ActivityInfo.LAUNCH_SINGLE_TASK){"MainActivity must use singleTask launchMode to reuse one Overview card, got ${mainInfo.launchMode}"}
            for(action in listOf(Intent.ACTION_SEND,Intent.ACTION_SEND_MULTIPLE,Intent.ACTION_PROCESS_TEXT)){
                val matches=context.packageManager.queryIntentActivities(Intent(action).setType(if(action==Intent.ACTION_PROCESS_TEXT)"text/plain" else "*/*").setPackage(context.packageName),0)
                check(matches.any{it.activityInfo.name.endsWith(".ShareActivity") && it.loadLabel(context.packageManager).toString()=="Send with DataBeam"}){"Share target missing for $action"}
            }
            TransferService.saveState(context,JSONObject().put("id","share-test-prior").put("action","receive").put("mode","Sendme").put("status","complete"),sync=true)
            AppSettings.applySettingsProfile(context,SettingsProfile.PRO)
            val text="Shared text\nUnicode: αβγ"
            var activity=openViaAlias(Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT,text))
            fun checkText(a:Activity,expected:String=text){runner.runOnMainSync{
                check(field(a,"tab")=="send");check((field(a,"mode") as Spinner).selectedItem=="Croc")
                check((field(a,"message") as EditText).text.toString()==expected)
                check(field(a,"sendKind")=="text")
                check((field(a,"fileSelectionPanel") as android.view.View).visibility==android.view.View.GONE)
                check((field(a,"primary") as Button).text=="Share text")
            }}
            checkText(activity)
            var helpTarget:String?=null
            val helpMonitor=object:Instrumentation.ActivityMonitor(){
                override fun onStartActivity(intent:Intent):Instrumentation.ActivityResult? {
                    if(intent.action!=Intent.ACTION_VIEW)return null
                    helpTarget=intent.dataString
                    return Instrumentation.ActivityResult(Activity.RESULT_CANCELED,null)
                }
            }
            runner.addMonitor(helpMonitor)
            runner.runOnMainSync{
                check(activity.window.decorView.findView{it.contentDescription=="Troubleshoot"}?.performClick()==true){"Bottom help button missing"}
            }
            runner.waitForIdleSync();runner.removeMonitor(helpMonitor)
            check(helpTarget=="https://github.com/vinay-winai/DataBeam/blob/main/troubleshoot.md"){"Help redirect was incorrect"}
            val monitor=runner.addMonitor(MainActivity::class.java.name,null,false)
            runner.runOnMainSync{activity.recreate()}
            activity=runner.waitForMonitorWithTimeout(monitor,10000) ?: error("Share recreation did not return")
            opened.add(activity);runner.removeMonitor(monitor);runner.waitForIdleSync();checkText(activity)
            activity=open(Intent(Intent.ACTION_PROCESS_TEXT).setType("text/plain").putExtra(Intent.EXTRA_PROCESS_TEXT,text).putExtra(Intent.EXTRA_PROCESS_TEXT_READONLY,true));checkText(activity)
            val fixtureFolder="share-entry-${UUID.randomUUID()}"
            fun document(folder:String,name:String,text:String)=context.insertDownloadsTextFixture(name,text,"Download/DataBeam/$fixtureFolder/$folder/",created)
            val first=document("first","report.txt","first source")
            val second=document("second","report.txt","second source")
            val third=document("third","report (1).txt","original suffix")
            val fourth=document("fourth","REPORT.txt","case-only name")
            activity=open(Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_STREAM,first).putExtra(Intent.EXTRA_TEXT,"caption must not replace the attachment"))
            runner.runOnMainSync{
                check((field(activity,"sources") as List<*>).size==1)
                check((field(activity,"message") as EditText).text.isEmpty())
                check(field(activity,"tab")=="send")
                val chip=field(activity,"shareSwitchChip") as Button
                check(chip.visibility==android.view.View.VISIBLE && chip.text=="Switch to text"){"Expected Switch to text chip, got vis=${chip.visibility} text='${chip.text}'"}
                chip.performClick()
                check(field(activity,"sendKind")=="text")
                check((field(activity,"message") as EditText).text.toString()=="caption must not replace the attachment")
                check(chip.text=="Switch to file(s)")
                chip.performClick()
                check(field(activity,"sendKind")=="files")
            }
            val staged=java.io.File(context.cacheDir,"share-entry-stage-${UUID.randomUUID()}").apply{mkdirs()}
            try {
                fun stageBatch(batch:List<Uri>):Map<String,String> {
                    return OutgoingSources(context,staged,{false},{error("Accessible share attachment was copied")},allowRestrictedDescriptors=true).use{sources->
                        val files=sources.addAll(batch)
                        check(sources.referenced==4 && sources.copied==0)
                        check(files.map{it.name.lowercase()}.toSet().size==4)
                        files.associate{file->
                            val text=sources.descriptor(file)?.let{fd->
                                val size=android.system.Os.fstat(fd).st_size.toInt()
                                val buf=ByteArray(size)
                                var offset=0
                                while(offset<size){
                                    val n=android.system.Os.pread(fd,buf,offset,size-offset,offset.toLong())
                                    check(n>0){"Short read from source descriptor"}
                                    offset+=n
                                }
                                String(buf,Charsets.UTF_8)
                            } ?: file.readText()
                            text to file.name
                        }
                    }
                }
                val batch=listOf(first,second,third,fourth)
                val names=stageBatch(batch)
                check(names.values.map{it.lowercase()}.toSet()==setOf("report.txt","report (1).txt","report (2).txt","report (3).txt"))
                check(names["original suffix"]=="report (1).txt")
                check(names.keys==setOf("first source","second source","original suffix","case-only name"))
                check(stageBatch(batch.reversed())==names){"Naming changed when the same files were reselected in reverse"}
                check(context.contentResolver.openInputStream(second)!!.use{String(it.readBytes())}=="second source")
            } finally{staged.delete()}
            activity=open(Intent(Intent.ACTION_SEND_MULTIPLE).setType("text/plain").putParcelableArrayListExtra(Intent.EXTRA_STREAM,arrayListOf(first,second,first)))
            runner.runOnMainSync{check((field(activity,"sources") as List<*>).size==2)}
            runner.runOnMainSync{runner.callActivityOnNewIntent(activity,Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT,text))}
            runner.waitForIdleSync();checkText(activity)
            runner.runOnMainSync{check((field(activity,"sources") as List<*>).isEmpty())}
            // Casual/hidden-Croc profile: sharing text still activates Croc temporarily.
            AppSettings.setEngineEnabled(context,"EasySendMe",true)
            AppSettings.setEngineEnabled(context,"Croc",false)
            activity=openViaAlias(Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT,text))
            runner.runOnMainSync{
                check((activity as MainActivity).selectedMode()=="Croc"){"Hidden Croc was not activated for text share"}
                check(field(activity,"sendKind")=="text")
                check((field(activity,"message") as EditText).text.toString()==text)
                check((field(activity,"primary") as Button).text=="Share text")
            }
            AppSettings.setEngineEnabled(context,"Croc",true)

            // ClipData-only text and URI shares (no EXTRA_TEXT / EXTRA_STREAM).
            val clipText="ClipData-only shared text"
            activity=open(Intent(Intent.ACTION_SEND).setType("text/plain").apply{
                clipData=ClipData.newPlainText("text",clipText)
            })
            checkText(activity,clipText)
            activity=open(Intent(Intent.ACTION_SEND).setType("text/plain").apply{
                clipData=ClipData.newUri(context.contentResolver,"file",first)
            })
            runner.runOnMainSync{
                check(field(activity,"sendKind")=="files")
                check((field(activity,"sources") as List<*>).containsAll(listOf(first)) && (field(activity,"sources") as List<*>).size==1)
                check((field(activity,"message") as EditText).text.isEmpty())
            }

            // Internal app-file URIs are stripped; internal-only and blank shares are no-ops.
            internalFile=File(context.cacheDir,"share-internal-${UUID.randomUUID()}.txt").apply{writeText("private")}
            val internalUri=Uri.fromFile(internalFile!!)
            runner.runOnMainSync{
                runner.callActivityOnNewIntent(activity,Intent(Intent.ACTION_SEND_MULTIPLE).setType("*/*").putParcelableArrayListExtra(Intent.EXTRA_STREAM,arrayListOf(internalUri,first)))
            }
            runner.waitForIdleSync()
            runner.runOnMainSync{
                val sources=field(activity,"sources") as List<*>
                check(sources.size==1 && sources[0]==first){"Internal app-file URI was not filtered: $sources"}
            }
            for (noopIntent in listOf(
                Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_STREAM,internalUri),
                Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT,"   "),
            )) {
                runner.runOnMain{runner.callActivityOnNewIntent(activity,noopIntent)}
                runner.waitForIdleSync()
                runner.runOnMain{
                    check(field(activity,"sendKind")=="files"){"No-op share changed sendKind for $noopIntent"}
                    val sources=field(activity,"sources") as List<*>
                    check(sources==listOf(first)){"No-op share changed sources for $noopIntent: $sources"}
                }
            }

            // Browser link + preview thumbnail URI defaults to clean URL and toggles to image.
            val previewUri=Uri.parse("content://com.vinaywinai.databeam.test.sourcefixture/share_preview/thumb.png")
            activity=openViaAlias(
                Intent(Intent.ACTION_SEND).setType("text/plain")
                    .putExtra(Intent.EXTRA_STREAM,previewUri)
                    .putExtra(Intent.EXTRA_TEXT,"Check this out https://example.com/post?id=42.")
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION),
                caller=runner.context,
            )
            runner.runOnMainSync{
                check(field(activity,"sendKind")=="text")
                check((field(activity,"message") as EditText).text.toString()=="https://example.com/post?id=42")
                val chip=field(activity,"shareSwitchChip") as Button
                check(chip.visibility==android.view.View.VISIBLE && chip.text=="Switch to image"){"Expected Switch to image chip, got vis=${chip.visibility} text='${chip.text}'"}
                chip.performClick()
                check(field(activity,"sendKind")=="files")
                check(chip.text=="Switch to link"){"Expected Switch to link chip, got text='${chip.text}'"}
            }

            // Persistable URI permission grant is taken via .ShareActivity when flagged.
            val persistUri=Uri.parse("content://com.vinaywinai.databeam.test.sourcefixture/regular")
            persistedUris.add(persistUri)
            activity=openViaAlias(
                Intent(Intent.ACTION_SEND).setType("application/octet-stream")
                    .putExtra(Intent.EXTRA_STREAM,persistUri)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION),
                caller=runner.context,
            )
            runner.runOnMainSync{
                val sources=field(activity,"sources") as List<*>
                check(sources.size==1 && sources[0]==persistUri){"Persistable share URI not accepted: $sources"}
                check(context.contentResolver.persistedUriPermissions.any{it.uri==persistUri && it.isReadPermission}){
                    "Persistable read URI permission was not taken for $persistUri"
                }
            }

            // New share in the same mode clears activeSendSasToken; locked transfer blocks replacement.
            runner.runOnMainSync{
                runner.callActivityOnNewIntent(activity,Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT,"first"))
                setSasToken(activity,"sas-token-should-clear")
                runner.callActivityOnNewIntent(activity,Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT,text))
            }
            runner.waitForIdleSync()
            runner.runOnMainSync{
                check(field(activity,"activeSendSasToken")==""){"New share did not clear activeSendSasToken"}
            }
            checkText(activity)

            check(TransferService.state(context).optString("id")=="share-test-prior"){"Opening the share sheet started a transfer"}
            TransferService.setBusyForTests(true)
            try {
                TransferService.saveState(context,JSONObject().put("id","share-test-locked").put("action","send").put("mode","Croc").put("status","running"),sync=true)
                runner.runOnMain{
                    runner.callActivityOnNewIntent(activity,Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_STREAM,first))
                }
                runner.waitForIdleSync()
                runner.runOnMain{
                    check(field(activity,"sendKind")=="text"){"Share replaced draft while transfer was locked"}
                    check((field(activity,"message") as EditText).text.toString()==text){"Share overwrote message while transfer was locked"}
                    check((field(activity,"sources") as List<*>).isEmpty()){"Share added file while transfer was locked"}
                }
                check(TransferService.state(context).optString("id")=="share-test-locked"){"Locked share modified transfer state"}
            } finally {
                TransferService.setBusyForTests(false)
            }
            TransferService.saveState(context,JSONObject().put("id","share-test-prior").put("action","receive").put("mode","Sendme").put("status","complete"),sync=true)
            check(ProgressEvents.croc("DATABEAM_PREPARE_V1 {\"done\":50,\"total\":100,\"speed_bps\":20}")?.preparation?.done==50L)
            check(ProgressEvents.croc("DATABEAM_PREPARE_V1 {\"done\":200,\"total\":100,\"speed_bps\":20}")==null)
            check(ProgressEvents.croc("DATABEAM_RATE_V1 {\"speed_bps\":-1}")==null)
            result.putString("result","PASS share alias, Casual hidden-Croc, ClipData, internal URI filter, blank no-op, link+preview toggle, persistable URI grant, SAS reset, lock guard, duplicate filenames, referenced bytes and preparation progress")
            } finally {
                closeOpened()
                persistedUris.forEach{runCatching{context.contentResolver.releasePersistableUriPermission(it,Intent.FLAG_GRANT_READ_URI_PERMISSION)}}
                internalFile?.delete()
                restoreTransferState(context,savedTransfer,clearFirst=false)
                savedSettings.restore()
                created.forEach{runCatching{context.contentResolver.delete(it,null,null)}}
            }
        }catch(error:Throwable){resultCode=1;result.remove("result");result.putString("error",error.stackTraceToString())}
        runner.finish(resultCode,result)
    }
}
