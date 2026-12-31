package com.vinaywinai.databeam
import android.app.Instrumentation
import android.os.Bundle
import android.content.Intent
import android.provider.DocumentsContract as Docs
import android.util.Base64
import org.json.JSONObject
import org.json.JSONArray
import java.io.File
import java.security.MessageDigest
class SmokeInstrumentation:Instrumentation(){
 private var args=Bundle()
 override fun onCreate(arguments:Bundle?){super.onCreate(arguments);args=arguments ?: Bundle();start()}
 override fun onStart(){
  try {
   if(args.getString("polish_test")=="true" || args.getString("polish_text")!=null || args.getString("polish_file")=="true"){MobilePolishRegression.run(this,args);return}
   if(args.getString("guide_badge_test")=="true"){GuideBadgeRegression.run(this);return}
   if(args.getString("easy_resume_test")=="true"){EasyResumeRegression.run(this,args);return}
   if(args.getString("settings_flow_test")=="true"){SettingsFlowRegression.run(this,args);return}
   if(args.getString("custom_iroh_relay_url")!=null && args.getString("sendme_diff_review_test")!="true" && args.getString("easy_diff_review_test")!="true"){CustomIrohRelayRegression.run(this,args);return}
   if(args.getString("sendme_diff_review_test")=="true"){SendmeDiffReviewRegression.run(this,args);return}
   if(args.getString("sendme_review_ui_test")=="true"){SendmeReviewUiRegression.runUiShots(this);return}
   if(args.getString("sendme_replace_guards_test")=="true"){SendmeReviewUiRegression.runReplaceFreshGuards(this);return}
   if(args.getString("easy_diff_review_test")=="true"){SendmeReviewUiRegression.runEasyDiffReview(this,args);return}
   if(args.getString("sender_state_test")=="true"){SenderClosureRegression.run(this);return}
   if(args.getString("source_access_test")=="true"){SourceAccessRegression.run(this);return}
   if(args.getString("cleanup_test")=="true"){CleanupRegression.run(this);return}
   if(args.getString("secure_storage_test")=="true"){SecureStorageRegression.run(this);return}
   if(args.getString("reference_probe")=="true"){ReferenceSourceProbe.run(this);return}
   args.getString("dashbeam_probe")?.let{DashBeamStorageProbe.run(this,JSONObject(String(Base64.decode(it,Base64.DEFAULT))));return}
   args.getString("restart_e2e")?.let{RestartE2eRegression.run(this,JSONObject(String(Base64.decode(it,Base64.DEFAULT))));return}
   args.getString("croc_sas_e2e")?.let{CrocSasE2eRegression.run(this,JSONObject(String(Base64.decode(it,Base64.DEFAULT))));return}
   args.getString("pairing_e2e")?.let{PairingE2eRegression.run(this,JSONObject(String(Base64.decode(it,Base64.DEFAULT))));return}
   if(args.getString("ui_controls_test")=="true"){UiControlsRegression.run(this);return}
   if(args.getString("basic_mode_test")=="true"){BasicModeRegression.run(this);return}
   if(args.getString("ui_gauntlet_test")=="true"){UiGauntletRegression.run(this);return}
   if(args.getString("storage_test")=="true"){StorageRegression.run(this);return}
   if(args.getString("share_test")=="true"){ShareEntryRegression.run(this);return}
   if(args.getString("camera_decoder_test")=="true"){CameraQrRegression.run(this);return}
   if(args.getString("croc_history_qr_test")=="true"){CrocHistoryQrRegression.run(this);return}
   if(args.getString("read_state")=="true"){
    val json=TransferService.state(targetContext).toString()
    val encoded=Base64.encodeToString(json.toByteArray(Charsets.UTF_8),Base64.NO_WRAP)
    finish(0,Bundle().apply{putString("state",json);putString("state_b64",encoded)});return
   }
   if(args.getString("clear_state")=="true"){
    TransferService.clearState(targetContext,sync=true)
    finish(0,Bundle());return
   }
   if(args.getString("relay_test")=="true"){
    NativeBridge.initialize(targetContext)
    val healthy=RelayRecovery.healthyForCheck({false})
    val sendme=JSONObject(NativeBridge.checkSendmeRelay())
    finish(0,Bundle().apply{putString("croc",healthy.joinToString());putString("sendme",sendme.toString())});return
   }
   val c=targetContext
   val config=JSONObject(String(Base64.decode(args.getString("config"),Base64.DEFAULT)))
   val runBasic=config.optBoolean("basicProfile")
   val savedSettings=if(runBasic) PrefsBackup(c.getSharedPreferences("settings",0)) else null
   val basicBanned=listOf("croc","sendme","easysendme","derp","2fa","sas","ticket","broadcast","pake")
   fun checkBasicText(surface:String,text:String){
    val lower=text.lowercase()
    for(term in basicBanned){
     check(!lower.contains(term)){"Basic $surface leaked '$term' in: $text"}
    }
   }
   var finishCode:Int?=null
   var finishResult=Bundle()
   try {
   if(runBasic){
    AppSettings.applySettingsProfile(c,SettingsProfile.CASUAL)
    check(AppSettings.isBasicProfile(c)){"Failed to enter Basic mode"}
    if(config.optString("action")=="send" && config.optString("mode")=="Croc"){
     config.put("crocRoutePreference",AppSettings.crocRoutePreference(c).name)
    }
    config.put("confirmSas",false)
   }
   val activity=launchMainActivity()
   if(config.has("revisionFixtureCollision")){
    val tree=android.net.Uri.parse(config.getString("saveFolder"))
    check(tree.authority=="com.vinaywinai.databeam.test.revisionfixture")
    val root=Docs.buildDocumentUriUsingTree(tree,Docs.getTreeDocumentId(tree))
    val wrapper=Docs.createDocument(c.contentResolver,root,Docs.Document.MIME_TYPE_DIR,config.getString("revisionFixtureCollision"))!!
    val sentinel=Docs.createDocument(c.contentResolver,wrapper,"text/plain","existing.txt")!!
    c.contentResolver.openOutputStream(sentinel)!!.use{it.write("existing destination".toByteArray())}
   }
   if(config.optBoolean("folderFixture")) {
    val folder=File(c.filesDir,"smoke-folder-${config.getString("id")}").apply{mkdirs()}
    File(folder,"nested/empty directory").mkdirs()
    File(folder,"zero.bin").writeBytes(byteArrayOf())
    File(folder,"databeam_hash.txt").writeText("user-provided file")
    File(folder,"tiny").mkdirs()
    repeat(16){index->File(folder,"tiny/small-$index.bin").writeBytes(ByteArray(4096){7})}
    val block=ByteArray(32768){i->(i%251).toByte()}
    File(folder,"nested/large.bin").outputStream().use{out->repeat(32*128){out.write(block)}}
    val extra=File(c.filesDir,"smoke-extra-${config.getString("id")}.txt").apply{writeText("second selection")}
    config.put("paths",JSONArray().put(folder.absolutePath).put(extra.absolutePath))
   } else if(config.optBoolean("fixture")) {
    val f=File(c.filesDir,"smoke-fixture.bin")
    val block=ByteArray(32768){i->(i%251).toByte()}
    f.outputStream().use{out->repeat(32*config.optInt("fixtureMiB",1).coerceIn(1,1024)){out.write(block)}}
    config.put("paths",JSONArray().put(f.absolutePath))
   }
   c.startForegroundService(Intent(c,TransferService::class.java).putExtra("config",config.toString()))
   val end=System.currentTimeMillis()+1000L*config.optInt("testTimeoutSeconds",120).coerceIn(30,600)
   var didPause=false
   var resumedFrom=-1L
   var last=""
   var lastRevision=""
   var lastNotice=""
   var lastStreamedState=""
   var backgroundAt=0L
   var backgroundBytes=0L
   var cacheReuses=0
   var reviewed=false
   var partialAnswered=false
   var sasAnswered=0
   var lastSasKey=""
   var activeId=config.getString("id")
   while(System.currentTimeMillis()<end){
    Thread.sleep(300)
    val s=TransferService.state(c)
    if(config.optBoolean("streamState")){
     val json=s.toString()
     if(json!=lastStreamedState){
      lastStreamedState=json
      sendStatus(1,Bundle().apply{putString("live_state_b64",Base64.encodeToString(json.toByteArray(Charsets.UTF_8),Base64.NO_WRAP))})
     }
    }
    if(partialAnswered && config.optString("partialDecision")=="continue" && !s.has("crocPartialPrompt") && s.optString("id").isNotEmpty() && s.optString("id")!=config.getString("id")){
        activeId=s.getString("id")
    }
    if(s.optString("id")!=activeId)continue
    if(runBasic){
     checkBasicText("live-title",TransferLabels.basicTitle(s))
     checkBasicText("live-message",TransferLabels.basicMessage(s))
     check(!s.optBoolean("confirmSas")){"Basic transfer must not enable SAS"}
     if(config.optString("action")=="send" && config.optString("mode")=="Croc"){
      check(s.optString("crocRoutePreference").let{it.isEmpty() || it==CrocRoutePreference.PREFER_RELAY_KEEP_LAN.name}){
       "Basic Croc route preference expected PREFER_RELAY_KEEP_LAN, got ${s.optString("crocRoutePreference")}"
      }
     }
    }
    if(s.has("crocSasPrompt") && config.optString("sasDecision").isNotEmpty()){
        val prompt=s.getJSONObject("crocSasPrompt")
        val promptKey=prompt.optString("session")+":"+prompt.optString("w0")+":"+prompt.optString("w1")
        if(promptKey!=lastSasKey){
            sasAnswered++
            lastSasKey=promptKey
            sendStatus(1,Bundle().apply{putString("sas_prompt",prompt.toString());putInt("sas_count",sasAnswered)})
            runOnMainSync{
                (activity as MainActivity).render()
                val dialog=MainActivity::class.java.getDeclaredField("crocSasDialog").apply{isAccessible=true}
                    .get(activity) as android.app.AlertDialog
                val button=if(config.getString("sasDecision")=="confirm")android.content.DialogInterface.BUTTON_POSITIVE
                    else android.content.DialogInterface.BUTTON_NEGATIVE
                check(dialog.getButton(button).performClick())
            }
            continue
        }
    }
    if(!partialAnswered && s.has("crocPartialPrompt") && config.optString("partialDecision").isNotEmpty()){
        sendStatus(1,Bundle().apply{putString("partial_prompt",s.getJSONObject("crocPartialPrompt").toString())})
        runOnMainSync{
            (activity as MainActivity).render()
            val dialog=MainActivity::class.java.getDeclaredField("crocPartialDialog").apply{isAccessible=true}
                .get(activity) as android.app.AlertDialog
            val button=when(config.getString("partialDecision")){
                "continue"->android.content.DialogInterface.BUTTON_POSITIVE
                "new"->android.content.DialogInterface.BUTTON_NEUTRAL
                else->android.content.DialogInterface.BUTTON_NEGATIVE
            }
            check(dialog.getButton(button).performClick())
        }
        partialAnswered=true
        if(config.optString("partialDecision")=="cancel"){
            val cancelledBy=System.currentTimeMillis()+15000
            while(System.currentTimeMillis()<cancelledBy && (TransferService.isBusy() || TransferService.state(c).optString("status")=="running")){
                Thread.sleep(50)
            }
            check(!TransferService.isBusy()){"Cancel did not stop TransferService"}
            check(!TransferService.state(c).has("crocPartialPrompt")){"Cancel left crocPartialPrompt behind"}
            finishCode=0;finishResult=Bundle().apply{putString("partial_cancelled","true")};break
        }
        continue
    }
    if(!reviewed && s.has("crocReview") && config.optString("reviewDecision").isNotEmpty()){
        val review=CrocBatchReview.read(c,s.getString("id"),s.getString("crocReview")) ?: error("Missing Croc review")
        sendStatus(1,Bundle().apply{putString("revision_review",review.toString())})
        runOnMainSync{
            (activity as MainActivity).render()
            val dialog=MainActivity::class.java.getDeclaredField("crocReviewDialog").apply{isAccessible=true}
                .get(activity) as android.app.AlertDialog
            val button=if(config.getString("reviewDecision")=="apply")android.content.DialogInterface.BUTTON_POSITIVE
                else android.content.DialogInterface.BUTTON_NEGATIVE
            check(dialog.getButton(button).performClick())
        }
        reviewed=true
    }
    check(!s.optBoolean("awaitingCacheChoice")){"Receive unexpectedly asked for cache confirmation"}
    if(s.optLong("cachedReceiveBytes")>0 && cacheReuses==0){
        cacheReuses++;sendStatus(1,Bundle().apply{putString("cached_receive_bytes",s.getLong("cachedReceiveBytes").toString())})
    }
    val currentPercent=if(s.has("total"))ProgressEvents.percent(s.optLong("done"),s.optLong("total"),s.optInt("filesDone"),s.optInt("filesTotal")) else s.optInt("percent")
    if(config.optBoolean("backgroundTest") && backgroundAt==0L && (s.optLong("done")>=config.optLong("backgroundThreshold",8*1024*1024L) || s.optInt("percent")>=5)){
        backgroundAt=System.currentTimeMillis();backgroundBytes=s.optLong("done")
        for(command in listOf("input keyevent 3","input keyevent 223")) {
            android.os.ParcelFileDescriptor.AutoCloseInputStream(uiAutomation.executeShellCommand(command)).use{it.readBytes()}
        }
        sendStatus(1,Bundle().apply{putString("background_started_bytes",backgroundBytes.toString());putString("background_started_percent",s.optInt("percent").toString())})
    }
    if(config.optBoolean("pauseTest") && !didPause && ((config.optString("mode")=="Croc" && currentPercent in 5..80) || (s.optLong("done")>=8*1024*1024 && s.optLong("done")<s.optLong("total")))) {
        c.startService(Intent(c,TransferService::class.java).setAction("pause"))
        val deadline=System.currentTimeMillis()+20000
        while(TransferService.state(c).optString("status")!="paused" && System.currentTimeMillis()<deadline)Thread.sleep(50)
        val saved=TransferService.state(c);check(saved.optString("status")=="paused"){"Pause did not finish"}
        val cache=if(saved.optBoolean("crocDirect")){
            val rows=saved.getJSONObject("crocPending")
            rows.keys().asSequence().sumOf{path->
                c.contentResolver.openFileDescriptor(android.net.Uri.parse(rows.getString(path)),"r")!!.use{it.statSize}
            }
        }else {
            val cacheDir=saved.optString("cacheBase").takeIf{it.isNotEmpty()}?.let{File(it)}
                ?: File(c.filesDir,if(config.optString("mode")=="Croc")"received/${saved.getString("id")}" else "blobs/${saved.getString("id")}")
            cacheDir.walkTopDown().filter{it.isFile}.sumOf{it.length()}
        }
        check(cache>0){"Pause discarded the partial cache"}
        sendStatus(1,Bundle().apply{putString("paused_cache_bytes",cache.toString())})
        saved.remove("log")
        if(config.optBoolean("replaceTicket")){
            val replacement=File(c.filesDir,"replacement-${saved.getString("id")}.txt")
            val until=System.currentTimeMillis()+40000
            while(!replacement.exists() && System.currentTimeMillis()<until)Thread.sleep(50)
            check(replacement.exists()){"Replacement ticket was not supplied"}
            val ticket=replacement.readText().trim()
            check(NativeBridge.hash(ticket)==NativeBridge.hash(saved.getString("ticket"))){"Replacement has different content"}
            check(ticket!=saved.getString("ticket")){"Test did not change the ticket"}
            saved.put("ticket",ticket)
        }
        if(config.optBoolean("waitBeforeResume")){
            val gate=File(c.filesDir,"resume-go-${saved.getString("id")}.txt")
            val until=System.currentTimeMillis()+25000
            while(!gate.exists() && System.currentTimeMillis()<until)Thread.sleep(50)
            check(gate.exists()){"Host resume signal missing"}
            gate.delete()
        }
        Thread.sleep(1500)
        if(config.optString("mode")=="Croc"){
            resumedFrom=currentPercent.toLong();c.startService(Intent(c,TransferService::class.java).setAction("resume"))
        } else c.startForegroundService(Intent(c,TransferService::class.java).putExtra("config",saved.toString()))
        didPause=true
        continue
    }
    if((didPause || config.optBoolean("requireCachedResume")) && resumedFrom<0){
        if(s.has("firstPayloadDone"))resumedFrom=s.getLong("firstPayloadDone")
    }
    val revision=s.optString("codeRevision")
    if(revision.isNotEmpty() && revision!=lastRevision){lastRevision=revision;sendStatus(1,Bundle().apply{putString("replacement_code",revision)})}
    val notice=s.optString("relayNotice")
    if(notice.isNotEmpty() && notice!=lastNotice){lastNotice=notice;sendStatus(1,Bundle().apply{putString("relay_notice",notice)})}
    val ticket=s.optString("ticket")
    if(ticket.isNotEmpty() && ticket!=last){last=ticket;sendStatus(1,Bundle().apply{putString("ticket",ticket)})}
    if(s.optString("status") in listOf("complete","interrupted")) {
     if(s.optString("status")=="complete") {
        val timing=s.getJSONObject("timing")
        check(timing.getLong("elapsedMs")>=0){"Invalid elapsed time"}
        if(timing.optLong("bytes")>0 && timing.optLong("payloadMs")>0)check(TransferTiming.average(s)?.let{it.isFinite() && it>0}==true){"Completion average missing"}
        else check(TransferTiming.average(s)==null){"Cached data inflated the average"}
        runOnMainSync {
            activity.renderMain()
            val detail=activity.mainField("detail") as android.widget.TextView
            if(runBasic)checkBasicText("complete-detail",detail.text.toString())
            if(AppSettings.isProProfile(c))check(detail.text.contains("Elapsed")){"Elapsed time not displayed"}
            check(!detail.text.contains("Share again")){"Completed card offered an expired payload"}
        }
     }
     if(config.optBoolean("requireAutomaticCache")){
        // The 300ms poll above can miss the cachedReceiveBytes transition when a
        // resumed transfer finishes inside one poll interval; the terminal state
        // still carries the authoritative reused-bytes count, so accept it here.
        if(cacheReuses==0 && s.optLong("cachedReceiveBytes")>0){
            cacheReuses++;sendStatus(1,Bundle().apply{putString("cached_receive_bytes",s.getLong("cachedReceiveBytes").toString())})
        }
        check(cacheReuses>0){"Saved data was not automatically reused"}
     }
     if(config.optBoolean("pauseTest") && s.optString("status")=="complete"){check(didPause){"Transfer finished before test pause"};check(resumedFrom>0){"Resume downloaded from zero: $resumedFrom"}}
     if(config.optBoolean("requireCachedResume"))check(resumedFrom>0){"Restart did not reuse cached data: $resumedFrom"}
     if(config.optBoolean("requireSasPrompt"))check(sasAnswered>0){"Expected SAS 2FA prompt, none appeared"}
     if(config.has("maxSasPrompts"))check(sasAnswered<=config.getInt("maxSasPrompts")){"Expected at most ${config.getInt("maxSasPrompts")} SAS prompts, saw $sasAnswered"}
     val stateJson=s.toString()
     val out=Bundle();out.putString("state",stateJson);out.putString("state_b64",Base64.encodeToString(stateJson.toByteArray(Charsets.UTF_8),Base64.NO_WRAP));out.putString("resumed_from",resumedFrom.toString());out.putInt("sas_count",sasAnswered)
     if(config.optBoolean("backgroundTest") && s.optString("status")=="complete"){
        check(backgroundAt>0){"Transfer completed before it could enter background"}
        out.putString("background_elapsed_ms",(System.currentTimeMillis()-backgroundAt).toString())
        val power=c.getSystemService(android.content.Context.POWER_SERVICE) as android.os.PowerManager
        check(!power.isInteractive){"Screen did not remain off"}
        out.putString("screen_off","true")
     }
     if(config.getString("action")=="receive" && s.optString("status")=="complete" && s.optString("output").isNotEmpty() && s.optString("text").isEmpty()) {
        val saved=s.optJSONObject("published") ?: error("Automatic Downloads publication missing")
        check(saved.length()>0 || (s.optJSONObject("publishedDirectories")?.length() ?: 0)>0){"No files or directories saved automatically"}
        val keys=saved.keys()
        while(keys.hasNext()){
            val name=keys.next()
            val digest=c.sha256Uri(android.net.Uri.parse(saved.getString(name)))
            out.putString("download_hash_${name.substringAfterLast('/')}",digest)
            if(s.optBoolean("workingCleaned"))out.putString("hash_${name.substringAfterLast('/')}",digest)
        }
     }
     if(config.getString("action")=="receive" && s.optString("status")=="complete" && s.optJSONObject("published")?.length()?.let{it>0}==true){
        check(s.optBoolean("workingCleaned")){"Completed working files were not cleaned"}
        check(!File(s.getString("output")).exists()){"Private received-file duplicates remain"}
     }
     val path=s.optString("output")
     if(path.isNotEmpty()) File(path).walkTopDown().filter{it.isFile}.forEach {f->
      out.putString("hash_${f.name}", f.inputStream().use(::sha256Hex))
     }
     if(runBasic)out.putString("basic_ok","true")
     finishCode=if(s.optString("status")=="complete")0 else 1;finishResult=out;break
    }
   }
   if(finishCode==null){
    c.startService(Intent(c,TransferService::class.java).setAction("stop"))
    val finalState=TransferService.state(c).toString()
    finishCode=2;finishResult=Bundle().apply{putString("error","Timeout");putString("state",finalState);putString("state_b64",Base64.encodeToString(finalState.toByteArray(Charsets.UTF_8),Base64.NO_WRAP))}
   }
  } finally {
   if(savedSettings!=null){
    savedSettings.restore()
    AppSettings.resetCacheForTests()
   }
  }
  finish(finishCode ?: 2,finishResult)
  }catch(e:Throwable){finish(3,Bundle().apply{putString("error",e.stackTraceToString())})}
 }
}
