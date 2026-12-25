package com.vinaywinai.databeam
import android.app.*
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.view.doOnNextLayout
import androidx.core.view.doOnPreDraw
import android.graphics.Bitmap
import android.content.*
import android.graphics.Color
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.Uri
import android.os.*
import android.view.*
import android.widget.*
import org.json.*
import java.io.File
import java.util.UUID


internal fun MainActivity.showEngineInfo(){
    engineInfoDialog?.dismiss()
    var showCons=false
    val container=LinearLayout(this).apply{
        orientation=LinearLayout.VERTICAL
        setPadding(dp(20),dp(10),dp(20),0)
    }
    val tabRow=LinearLayout(this).apply{
        orientation=LinearLayout.HORIZONTAL
        container.addView(this,LinearLayout.LayoutParams(-1,-2).apply{bottomMargin=dp(10)})
    }
    val prosTab=Button(this).apply{text="Pros";isAllCaps=false}
    val consTab=Button(this).apply{text="Cons";isAllCaps=false}
    tabRow.addView(prosTab,LinearLayout.LayoutParams(0,-2,1f).apply{marginEnd=dp(6)})
    tabRow.addView(consTab,LinearLayout.LayoutParams(0,-2,1f))
    val body=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL}
    val scroll=ScrollView(this).apply{
        isFillViewport=true
        addView(body)
    }
    container.addView(scroll,LinearLayout.LayoutParams(-1,dp(320)))

    fun renderTab(){
        styleTabButton(prosTab,!showCons,inactiveBg=36)
        styleTabButton(consTab,showCons,inactiveBg=36)
        body.removeAllViews()
        scroll.scrollTo(0,0)
        for(info in EngineOptions.details){
            body.addView(TextView(this).apply{
                text=info.name;textSize=15f;setTextColor(ink)
                setTypeface(typeface,android.graphics.Typeface.BOLD)
                setPadding(0,dp(6),0,dp(2))
            })
            val items=if(showCons) info.cons else info.pros
            for(line in items){
                body.addView(TextView(this).apply{
                    text="- $line";textSize=13f;setTextColor(Color.LTGRAY)
                    setPadding(dp(8),dp(2),0,dp(2))
                })
            }
        }
    }
    prosTab.setOnClickListener{if(showCons){showCons=false;renderTab()}}
    consTab.setOnClickListener{if(!showCons){showCons=true;renderTab()}}
    renderTab()
    engineInfoDialog=AlertDialog.Builder(this).setTitle("Transfer engines").setView(container)
        .setPositiveButton("Close",null).create().also{dialog->
            dialog.setOnDismissListener{if(engineInfoDialog===dialog)engineInfoDialog=null}
            dialog.show()
        }
}
internal fun MainActivity.showQuickActions(){
    if(configurationLocked())return
    if(quickPanel?.isShowing==true){quickPanel?.dismiss();return}
    val dialog=Dialog(this)
    val panel=LinearLayout(this).apply{
        orientation=LinearLayout.VERTICAL
        setPadding(dp(20),dp(20),dp(20),dp(16))
        setBackgroundColor(Color.rgb(19,22,29))
    }
    val heading=LinearLayout(this).apply{gravity=Gravity.CENTER_VERTICAL;panel.addView(this)}
    heading.addView(TextView(this).apply{text="Quick actions";textSize=20f;setTextColor(ink)},
        LinearLayout.LayoutParams(0,dp(48),1f))
    compactSymbolButton(heading,"Close quick actions",20f,ink,28,LinearLayout.LayoutParams(dp(48),dp(48))){dialog.dismiss()}
    val actions=if(tab=="receive"){
        listOf(6 to "Sendme",7 to "EasySendMe",8 to "Croc")
    }else{
        buildList{
            if(!AppSettings.engineEnabled(this@showQuickActions,"Croc"))add(5 to "Croc relay")
            addAll(listOf(1 to "Send text",4 to "EasySendMe",2 to "Broadcast",3 to "Send to browser"))
        }
    }
    for((id,title) in actions){
        panel.addView(Button(this).apply{
            stateListAnimator=null;elevation=0f;translationZ=0f
            text=title;isAllCaps=false;gravity=Gravity.CENTER_VERTICAL or Gravity.START
            setPadding(dp(14),0,dp(14),0);setTextColor(ink);background=rippleRounded(Color.rgb(34,40,51),radiusDp=10,strokeColor=Color.rgb(54,62,78))
            setOnClickListener{
                dialog.dismiss()
                runCatching{quickAction(id)}.onFailure{alert(it.message ?: "Cannot change the active transfer")}
            }
        },LinearLayout.LayoutParams(-1,dp(48)).apply{topMargin=dp(8)})
    }
    label(panel,"Pairing",12f).apply{
        setTextColor(Color.LTGRAY)
        setPadding(0,dp(14),0,0)
    }
    for((title,openAction) in listOf(
        "Show pairing QR" to { openPairHostDialog() },
        "Scan QR or enter code" to { openPairJoinDialog() },
    )){
        panel.addView(Button(this).apply{
            stateListAnimator=null;elevation=0f;translationZ=0f
            text=title;isAllCaps=false;gravity=Gravity.CENTER_VERTICAL or Gravity.START
            setPadding(dp(14),0,dp(14),0);setTextColor(ink);background=rippleRounded(Color.rgb(34,40,51),radiusDp=10,strokeColor=Color.rgb(54,62,78))
            setOnClickListener{
                dialog.dismiss()
                openAction()
            }
        },LinearLayout.LayoutParams(-1,dp(48)).apply{topMargin=dp(8)})
    }
    dialog.setContentView(ScrollView(this).apply{isFillViewport=true;addView(panel)})
    dialog.setCanceledOnTouchOutside(true)
    dialog.setOnDismissListener{quickPanel=null}
    quickPanel=dialog
    dialog.show()
    dialog.window?.apply{
        setBackgroundDrawableResource(android.R.color.transparent)
        setGravity(Gravity.START or Gravity.TOP)
        setLayout(minOf(dp(300),resources.displayMetrics.widthPixels-dp(48)),ViewGroup.LayoutParams.MATCH_PARENT)
    }
}
internal fun MainActivity.quickAction(action:Int){
    require(!configurationLocked()){"Finish or stop the active transfer first"}
    if(quickActionReturn==null){
        quickActionReturn=JSONObject()
            .put("tab",tab)
            .put("mode",selectedMode())
            .put("sendKind",sendKind)
            .put("browserSend",browserSend)
            .put("broadcast",broadcastChoice.isChecked)
            .put("quickCrocRelayKeepLan",quickCrocRelayKeepLan)
    }
    quickCrocRelayKeepLan=action==5
    val targetTab=when(action){
        1->{if(selectedMode()!="Croc" || sendKind!="text" || browserSend)clearSendSasToken();selectMode("Croc");sendKind="text";browserSend=false;"send"}
        2->{selectMode("Sendme");sendKind="files";browserSend=false;broadcastChoice.isChecked=true;"send"}
        3->{if(selectedMode()!="Croc" || sendKind!="files" || !browserSend)clearSendSasToken();selectMode("Croc");sendKind="files";browserSend=true;"send"}
        4->{selectMode("EasySendMe");sendKind="files";browserSend=false;"send"}
        5->{if(selectedMode()!="Croc" || sendKind!="files" || browserSend)clearSendSasToken();selectMode("Croc");sendKind="files";browserSend=false;"send"}
        6->{selectMode("Sendme");"receive"}
        7->{selectMode("EasySendMe");"receive"}
        8->{selectMode("Croc");"receive"}
        else->error("Unknown quick action")
    }
    selectTab(targetTab)
}
internal fun MainActivity.returnFromQuickAction(){
    require(!configurationLocked()){"Finish or stop the active transfer first"}
    val saved=quickActionReturn ?: return
    quickActionReturn=null
    val targetMode=saved.optString("mode").takeIf{it in EngineOptions.all} ?: AppSettings.modes(this).first()
    sendKind=saved.optString("sendKind","files")
    browserSend=saved.optBoolean("browserSend")
    broadcastChoice.isChecked=saved.optBoolean("broadcast")
    quickCrocRelayKeepLan=saved.optBoolean("quickCrocRelayKeepLan")
    selectMode(targetMode)
    selectTab(saved.optString("tab",tab))
}

internal fun MainActivity.showUpdateDialog(update:AppUpdateInfo){
    val installed=installedVersionName().ifEmpty{"unknown"}
    updateDialog?.dismiss()
    updateDialog=AlertDialog.Builder(this)
        .setTitle("DataBeam v${update.version} available")
        .setMessage("Installed version: v$installed\n\nIf you installed via Google Play, check Play Store updates. Otherwise download the signed Android APK from GitHub Releases.")
        .setNegativeButton("Close",null)
        .setPositiveButton("Open GitHub Releases"){_,_->
            openExternalUrl(update.url,"Could not open release page")
        }
        .show()
}

internal fun MainActivity.showQr(){
    val saved=TransferService.state(this)
    val value=browserShareUrl(saved)
    val bitmap=if(value==cachedQrValue && cachedQrBitmap!=null) cachedQrBitmap!! else {
        val matrix=QrSharing.matrix(value)
        val pixels=IntArray(matrix.width*matrix.height){i->if(matrix[i%matrix.width,i/matrix.width])Color.BLACK else Color.WHITE}
        Bitmap.createBitmap(pixels,matrix.width,matrix.height,Bitmap.Config.ARGB_8888).also{cachedQrValue=value;cachedQrBitmap=it}
    }
    val image=ImageView(this).apply{setImageBitmap(bitmap);adjustViewBounds=true;setPadding(dp(12),dp(12),dp(12),dp(12));setBackgroundColor(Color.WHITE)}
    qrDialog?.dismiss();qrDialog=AlertDialog.Builder(this).setTitle("${TransferService.state(this).optString("mode")} sharing QR").setView(image).setPositiveButton("Close",null).show()
}

internal fun MainActivity.showResume(){
    val saved=TransferCleanup.recoverEasyReceive(this,TransferService.state(this))
    if(saved.optBoolean("nativeReadyToSave")){start(saved);return}
    if(!ensureOnlineForMode(saved.optString("mode"),false,saved.optString("relay").ifBlank{AppSettings.relay(this)}))return
    if(saved.optString("mode")=="Croc"){
        if(!saved.optBoolean("connectionRetained")){showCrocResume(saved);return}
        val dialog=AlertDialog.Builder(this).setTitle("Resume Croc")
            .setMessage("Choose Resume session to continue the paused connection if the sender never stopped sharing. Choose Sender restarted to close this paused connection and resume with the sender’s current code or QR.")
            .setPositiveButton("Sender restarted"){_,_->
                val id=saved.optString("id")
                if(!TransferService.isBusy()){
                    val cleared=JSONObject(saved.toString()).put("connectionRetained",false)
                    TransferService.saveState(this,cleared,sync=true)
                    previous="";render()
                    showCrocResume(cleared)
                } else {
                    pendingCrocRestartId=id
                    startService(Intent(this,TransferService::class.java).setAction("stop"))
                    render()
                }
            }
            .setNegativeButton("Cancel",null)
            .setNeutralButton("Resume session"){_,_->resume(false)}
        resumeDialog=dialog.create().also{it.setOnDismissListener{resumeDialog=null};it.show()}
        return
    }
    val ticketMode=saved.optString("mode")=="Sendme"
    val canReconnect=ticketMode || EasyReceive.hasSavedTicket(saved,NativeBridge::hash)
    val resumeMessage=if(ticketMode)
        "Choose Resume session to reconnect with the saved ticket if the sender is still sharing without restarting. Choose Sender restarted if sharing stopped and they started again. Matching saved data continues automatically."
    else if(canReconnect)
        "Choose Resume session to reconnect with the saved ticket if the sender never stopped sharing. Choose Sender restarted if they stopped and restarted (even with the same code). Matching saved data continues automatically."
    else
        "This receive stopped before it got a Sendme ticket. Enter the sender’s current EasySendMe code to get one."
    val dialog=AlertDialog.Builder(this).setTitle("Resume ${saved.optString("mode")}")
        .setMessage(resumeMessage)
        .setPositiveButton(if(canReconnect)"Sender restarted" else "Enter code"){_,_->resume(true)}
        .setNegativeButton("Cancel",null)
    if(canReconnect)dialog.setNeutralButton("Resume session"){_,_->resume(false)}
    resumeDialog=dialog.create().also{it.setOnDismissListener{resumeDialog=null};it.show()}
}

internal fun MainActivity.sendCrocSasDecision(decision:String){
    startService(Intent(this,TransferService::class.java).setAction("crocSasDecision").putExtra("decision",decision))
}

internal fun MainActivity.renderCrocSasPrompt(state:JSONObject){
    if(isFinishing || isDestroyed)return
    val prompt=state.optJSONObject("crocSasPrompt")
    if(prompt==null || state.optString("status")!="running" || !TransferService.isBusy()){
        crocSasDialog?.dismiss();crocSasDialog=null;shownCrocSasKey=""
        return
    }
    val key="${state.optString("id")}:${prompt.optString("session")}:${prompt.optString("w0")}:${prompt.optString("w1")}"
    if(key==shownCrocSasKey || key==answeredCrocSasKey)return
    fun respond(decision:String){
        answeredCrocSasKey=key
        sendCrocSasDecision(decision)
    }
    val session=prompt.optString("session").let{if(it.length>=12)"\n\nSession: ${it.take(12)}…" else ""}
    crocSasDialog?.dismiss()
    shownCrocSasKey=key
    crocSasDialog=AlertDialog.Builder(this).setTitle("Verify 2FA code words")
        .setMessage("Compare these two words with the other person over a trusted call or in person:\n\n${prompt.optString("w0")}   ${prompt.optString("w1")}$session\n\nOnly continue if both devices show the exact same words in the same order.")
        .setCancelable(false)
        .setPositiveButton("Words match — Continue"){_,_->respond("approve")}
        .setNegativeButton("Do not match — Reject"){_,_->respond("reject")}
        .setOnCancelListener{respond("reject")}
        .create().also{dialog->
            dialog.setCanceledOnTouchOutside(false)
            dialog.setOnDismissListener{if(crocSasDialog===dialog)crocSasDialog=null}
            dialog.show()
        }
}

internal fun MainActivity.sendCrocPartialDecision(decision:String){
    startService(Intent(this,TransferService::class.java).setAction("crocPartialDecision").putExtra("decision",decision))
}

internal fun MainActivity.renderCrocPartialPrompt(state:JSONObject){
    if(isFinishing || isDestroyed)return
    if(state.has("crocSasPrompt")){crocPartialDialog?.dismiss();crocPartialDialog=null;return}
    val prompt=state.optJSONObject("crocPartialPrompt")
    if(prompt==null || state.optString("status")!="running" || !TransferService.isBusy()){
        crocPartialDialog?.dismiss();crocPartialDialog=null;shownCrocPartialKey=""
        return
    }
    val key="${state.optString("id")}:${prompt.optLong("total")}:${prompt.optLong("saved")}"
    if(key==shownCrocPartialKey || key==answeredCrocPartialKey)return
    val summary=prompt.optString("summary","Croc receive")
    val readyToSave=prompt.optBoolean("readyToSave")
    val total=prompt.optLong("total")
    val saved=prompt.optLong("saved")
    val updated=prompt.optLong("updatedAt").takeIf{it>0L}?.let{"\nSaved ${formatTimestamp(it)}"}.orEmpty()
    val detail=if(readyToSave)
        "$summary\n\nA completed download (${ProgressEvents.size(total)}) matching these file hashes is waiting in History → Incoming.$updated"
    else
        "$summary\n\nAn incomplete Croc receive matching these file hashes is in history (${ProgressEvents.size(saved)} of ${ProgressEvents.size(total)} saved).$updated"
    fun choose(choice:String){
        answeredCrocPartialKey=key
        sendCrocPartialDecision(choice)
    }
    crocPartialDialog?.dismiss()
    shownCrocPartialKey=key
    crocPartialDialog=AlertDialog.Builder(this).setTitle("Continue previous transfer?").setMessage(detail)
        .setPositiveButton(if(readyToSave)"Save previous" else "Continue previous"){_,_->choose("continue")}
        .setNeutralButton("Start new"){_,_->choose("new")}
        .setNegativeButton("Cancel"){_,_->choose("cancel")}
        .setOnCancelListener{choose("cancel")}
        .show()
}

internal fun MainActivity.renderCrocReview(state:JSONObject){
    if(isFinishing || isDestroyed)return
    if(state.has("crocSasPrompt")){crocReviewDialog?.dismiss();crocReviewDialog=null;return}
    val token=state.optString("crocReview")
    if(token.isEmpty() || state.optString("status")!="running" || !TransferService.isBusy()){
        crocReviewDialog?.dismiss();crocReviewDialog=null;shownCrocReview=""
        return
    }
    if(token==shownCrocReview || token==answeredCrocReview)return
    val transferId=state.optString("id")
    val review=CrocBatchReview.read(this,transferId,token) ?: return
    val message=buildString{
        append("Matching files keep their progress. Removed files are discarded from this unfinished receive.")
        for((key,label) in listOf("replaced" to "Replace","added" to "Add","removed" to "Remove")){
            val files=review.getJSONArray(key)
            if(files.length()>0){
                append("\n\n").append(label)
                for(index in 0 until files.length())append('\n').append(files.getString(index))
            }
        }
    }
    fun answer(apply:Boolean){
        answeredCrocReview=token
        runCatching{CrocBatchReview.respond(this,transferId,token,apply)}
            .onFailure{alert(it.message ?: "Could not send the review decision")}
    }
    crocReviewDialog?.dismiss()
    shownCrocReview=token
    crocReviewDialog=AlertDialog.Builder(this).setTitle("Review updated Croc files").setMessage(message)
        .setPositiveButton("Apply changes and resume"){_,_->answer(true)}
        .setNegativeButton("Keep partial files"){_,_->answer(false)}
        .setOnCancelListener{answer(false)}
        .show()
}

internal fun MainActivity.renderSlowRelayPrompt(state:JSONObject){
    if(isFinishing || isDestroyed)return
    val id=state.optString("id")
    if(state.has("crocSasPrompt") || !state.optBoolean("slowRelayCrocHint") || state.optString("status")!="running" || !TransferService.isBusy() || AppSettings.engineEnabled(this,"Croc")){
        slowRelayDialog?.dismiss();slowRelayDialog=null
        return
    }
    if(id.isEmpty() || id==shownSlowRelayPromptId)return
    shownSlowRelayPromptId=id
    slowRelayDialog?.dismiss()
    slowRelayDialog=AlertDialog.Builder(this).setTitle("Slow relay transfer")
        .setMessage("This relay transfer has been under 500 KiB/s for 2 minutes. If your network speed is higher than this, try Croc relay from Quick actions.")
        .setPositiveButton("OK",null)
        .create().also{dialog->
            dialog.setOnDismissListener{if(slowRelayDialog===dialog)slowRelayDialog=null}
            dialog.show()
        }
}

