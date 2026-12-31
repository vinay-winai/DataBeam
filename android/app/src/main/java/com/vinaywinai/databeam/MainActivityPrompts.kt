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
                    text="- $line";textSize=13f;setTextColor(ThemeTokens.textSecondary)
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
    if(panelConfigurationLocked())return
    if(quickPanel?.isShowing==true){quickPanel?.dismiss();return}
    val dialog=Dialog(this)
    val panel=LinearLayout(this).apply{
        orientation=LinearLayout.VERTICAL
        setPadding(dp(20),dp(18),dp(20),dp(18))
        background=android.graphics.drawable.GradientDrawable().apply{
            setColor(ThemeTokens.bgPanel)
            setStroke(dp(1),ThemeTokens.borderSubtle)
            val r=dp(18).toFloat()
            cornerRadii=floatArrayOf(r,r,0f,0f,0f,0f,r,r)
        }
    }
    val heading=LinearLayout(this).apply{gravity=Gravity.CENTER_VERTICAL;panel.addView(this)}
    heading.addView(TextView(this).apply{
        text="Quick actions";textSize=19f;setTextColor(ThemeTokens.textPrimary)
        setTypeface(typeface,android.graphics.Typeface.BOLD)
    },LinearLayout.LayoutParams(0,-2,1f))
    iconActionButton(heading,R.drawable.ic_close,getString(R.string.close_quick_actions),MainActivity.ButtonTone.GHOST,sizeDp=36){dialog.dismiss()}

    fun sectionLabel(title:String)=TextView(this).apply{
        text=title;textSize=11.5f;setTextColor(ThemeTokens.textMuted)
        setTypeface(typeface,android.graphics.Typeface.BOLD)
        setPadding(0,dp(12),0,dp(4))
        panel.addView(this)
    }
    fun sheetAction(title:String,subtitle:String,iconRes:Int,tone:MainActivity.ButtonTone=MainActivity.ButtonTone.SECONDARY,onClick:()->Unit){
        val style=ThemeTokens.tone(tone)
        val row=LinearLayout(this).apply{
            orientation=LinearLayout.HORIZONTAL
            gravity=Gravity.CENTER_VERTICAL
            setPadding(dp(12),dp(10),dp(12),dp(10))
            background=rippleRounded(style.fill,radiusDp=ThemeTokens.BUTTON_RADIUS_DP,strokeColor=style.stroke)
            isClickable=true;isFocusable=true
            setSafeClick{dialog.dismiss();onClick()}
        }
        row.addView(ImageView(this).apply{
            setImageResource(iconRes)
            imageTintList=tintOf(style.ink)
            importantForAccessibility=View.IMPORTANT_FOR_ACCESSIBILITY_NO
        },LinearLayout.LayoutParams(dp(20),dp(20)).apply{marginEnd=dp(12)})
        val copy=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL}
        copy.addView(TextView(this).apply{text=title;textSize=14f;setTextColor(style.ink);setTypeface(typeface,android.graphics.Typeface.BOLD)})
        copy.addView(TextView(this).apply{text=subtitle;textSize=11.5f;setTextColor(ThemeTokens.textMuted)})
        row.addView(copy,LinearLayout.LayoutParams(0,-2,1f))
        panel.addView(row,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(6)})
    }

    val isPro=AppSettings.isProProfile(this)
    if(!isPro){
        sectionLabel("SEND")
        sheetAction("Send to web browser","Share a link anyone can open",R.drawable.ic_globe,MainActivity.ButtonTone.SECONDARY){
            runCatching{quickAction(3)}.onFailure{alert(it.message ?: "Cannot change the active transfer")}
        }
        sheetAction("Send to multiple people","Share one code with a group",R.drawable.ic_broadcast){
            runCatching{quickAction(2)}.onFailure{alert(it.message ?: "Cannot change the active transfer")}
        }
    }else if(tab=="receive"){
        sectionLabel("RECEIVE")
        sheetAction("Receive via Croc relay","Transfer code · direct or relay",R.drawable.ic_receive,MainActivity.ButtonTone.INFO){
            runCatching{quickAction(8)}.onFailure{alert(it.message ?: "Cannot change the active transfer")}
        }
        sheetAction("EasySendMe","Short -esm code · Croc + Sendme",R.drawable.ic_receive){
            runCatching{quickAction(7)}.onFailure{alert(it.message ?: "Cannot change the active transfer")}
        }
        sheetAction("Sendme ticket","Paste a Sendme ticket · P2P",R.drawable.ic_ticket){
            runCatching{quickAction(6)}.onFailure{alert(it.message ?: "Cannot change the active transfer")}
        }
    }else{
        sectionLabel("SEND")
        if(!AppSettings.engineEnabled(this,"Croc")){
            sheetAction("Send files","Fast encrypted relay (Croc)",R.drawable.ic_file){
                runCatching{quickAction(5)}.onFailure{alert(it.message ?: "Cannot change the active transfer")}
            }
        }
        sheetAction("Send text","Share notes or links quickly",R.drawable.ic_text){
            runCatching{quickAction(1)}.onFailure{alert(it.message ?: "Cannot change the active transfer")}
        }
        sheetAction("Send to browser","Share a getcroc.com link or QR",R.drawable.ic_globe,MainActivity.ButtonTone.SECONDARY){
            runCatching{quickAction(3)}.onFailure{alert(it.message ?: "Cannot change the active transfer")}
        }
        sheetAction("EasySendMe","Short code with direct P2P",R.drawable.ic_send){
            runCatching{quickAction(4)}.onFailure{alert(it.message ?: "Cannot change the active transfer")}
        }
        sheetAction("Broadcast","Keep sharing for multiple receivers",R.drawable.ic_broadcast){
            runCatching{quickAction(2)}.onFailure{alert(it.message ?: "Cannot change the active transfer")}
        }
    }

    sectionLabel("DEVICES")
    sheetAction("Show pairing QR",if(isPro)"Let another device pair with this device" else "Pair another phone or computer",R.drawable.ic_qr,MainActivity.ButtonTone.SECONDARY){openPairHostDialog()}
    sheetAction("Scan QR or enter code","Pair with a computer or phone",R.drawable.ic_scan){openPairJoinDialog()}
    refreshPairingSnapshot(force = true)
    val discoveryCfg=PairingStore.load(this)
    val isEveryone=discoveryCfg.discoveryMode==PairingStore.DiscoveryMode.EVERYONE_ON_LAN
    val discoverySub=when(discoveryCfg.discoveryMode){
        PairingStore.DiscoveryMode.OFF->"Not visible to nearby devices"
        PairingStore.DiscoveryMode.PAIRED_ONLY->if(isPro)"Paired only" else "My devices only"
        PairingStore.DiscoveryMode.EVERYONE_ON_LAN->{
            val rem=pairingState.snapshot.optLong("everyone_remaining_secs")
            if(isPro)"Everyone on LAN · reverts in ${rem/60}:%02d".format(rem%60)
            else "Everyone nearby · returns to My devices only in ${rem/60}:%02d".format(rem%60)
        }
    }
    sheetAction(
        if(isPro)"Discovery mode" else "Visible to nearby",
        discoverySub,
        if(isEveryone)R.drawable.ic_radar else R.drawable.ic_devices,
        if(isEveryone)MainActivity.ButtonTone.WARNING else MainActivity.ButtonTone.SECONDARY,
    ){
        showDiscoveryModePicker{showQuickActions()}
    }
    if(isEveryone){
        panel.addView(TextView(this).apply{
            text=everyoneOnLanWarningText()
            textSize=11.5f
            setTextColor(ThemeTokens.warningText)
            setPadding(dp(4),dp(6),dp(4),0)
        })
    }

    val sheetScroll=ScrollView(this).apply{isFillViewport=true;addView(panel)}
    sheetScroll.setOnApplyWindowInsetsListener{v,insets->
        if(android.os.Build.VERSION.SDK_INT>=30){
            val bars=insets.getInsets(android.view.WindowInsets.Type.systemBars() or android.view.WindowInsets.Type.displayCutout())
            panel.setPadding(dp(18),dp(18)+bars.top,dp(18)+bars.right,dp(18)+bars.bottom)
        }
        insets
    }
    dialog.setContentView(sheetScroll)
    dialog.setCanceledOnTouchOutside(true)
    dialog.setOnDismissListener{quickPanel=null}
    quickPanel=dialog
    dialog.show()
    dialog.window?.apply{
        setBackgroundDrawableResource(android.R.color.transparent)
        setGravity(Gravity.END or Gravity.TOP)
        setLayout(minOf(dp(300),resources.displayMetrics.widthPixels-dp(40)),ViewGroup.LayoutParams.MATCH_PARENT)
    }
}
internal fun MainActivity.showAddPayloadSheet(){
    if(panelConfigurationLocked())return
    val dialog=Dialog(this)
    val r=dp(20).toFloat()
    val panel=LinearLayout(this).apply{
        orientation=LinearLayout.VERTICAL
        setPadding(dp(20),dp(18),dp(20),dp(22))
        background=android.graphics.drawable.GradientDrawable().apply{
            setColor(ThemeTokens.bgPanel)
            setStroke(dp(1),ThemeTokens.borderSubtle)
            cornerRadii=floatArrayOf(r,r,r,r,0f,0f,0f,0f)
        }
    }
    val heading=LinearLayout(this).apply{gravity=Gravity.CENTER_VERTICAL;panel.addView(this)}
    heading.addView(TextView(this).apply{
        text="Add to send";textSize=18f;setTextColor(ThemeTokens.textPrimary)
        setTypeface(typeface,android.graphics.Typeface.BOLD)
    },LinearLayout.LayoutParams(0,-2,1f))
    iconActionButton(heading,R.drawable.ic_close,"Close",MainActivity.ButtonTone.GHOST,sizeDp=36){dialog.dismiss()}

    fun optionRow(title:String,subtitle:String,iconRes:Int,onClick:()->Unit){
        val style=ThemeTokens.tone(MainActivity.ButtonTone.SECONDARY)
        val row=LinearLayout(this).apply{
            orientation=LinearLayout.HORIZONTAL
            gravity=Gravity.CENTER_VERTICAL
            setPadding(dp(14),dp(12),dp(14),dp(12))
            background=rippleRounded(style.fill,radiusDp=ThemeTokens.BUTTON_RADIUS_DP,strokeColor=style.stroke)
            isClickable=true;isFocusable=true
            setSafeClick{dialog.dismiss();onClick()}
        }
        row.addView(ImageView(this).apply{
            setImageResource(iconRes)
            imageTintList=tintOf(style.ink)
            importantForAccessibility=View.IMPORTANT_FOR_ACCESSIBILITY_NO
        },LinearLayout.LayoutParams(dp(22),dp(22)).apply{marginEnd=dp(14)})
        val copy=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL}
        copy.addView(TextView(this).apply{text=title;textSize=15f;setTextColor(style.ink);setTypeface(typeface,android.graphics.Typeface.BOLD)})
        copy.addView(TextView(this).apply{text=subtitle;textSize=12f;setTextColor(ThemeTokens.textMuted)})
        row.addView(copy,LinearLayout.LayoutParams(0,-2,1f))
        panel.addView(row,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(10)})
    }

    optionRow("Files","Documents, archives, or any file",R.drawable.ic_file){
        startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).setType("*/*").putExtra(Intent.EXTRA_ALLOW_MULTIPLE,true).addCategory(Intent.CATEGORY_OPENABLE),10)
    }
    optionRow("Folder","Send an entire folder and its subfolders",R.drawable.ic_folder){
        startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE),11)
    }
    optionRow("Photos & videos","Choose media from your gallery",R.drawable.ic_photo){
        photoPicker.launch(androidx.activity.result.PickVisualMediaRequest(androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia.ImageAndVideo))
    }

    panel.setOnApplyWindowInsetsListener{v,insets->
        if(android.os.Build.VERSION.SDK_INT>=30){
            val bars=insets.getInsets(android.view.WindowInsets.Type.systemBars() or android.view.WindowInsets.Type.displayCutout())
            v.setPadding(dp(20)+bars.left,dp(18),dp(20)+bars.right,dp(22)+bars.bottom)
        }
        insets
    }
    val sheetScroll=ScrollView(this).apply{
        isVerticalScrollBarEnabled=false
        addView(panel,ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT,ViewGroup.LayoutParams.WRAP_CONTENT))
    }
    dialog.setContentView(sheetScroll)
    dialog.setCanceledOnTouchOutside(true)
    dialog.window?.apply{
        setBackgroundDrawableResource(android.R.color.transparent)
        setLayout(ViewGroup.LayoutParams.MATCH_PARENT,ViewGroup.LayoutParams.WRAP_CONTENT)
        setGravity(Gravity.BOTTOM)
    }
    dialog.show()
}
internal fun MainActivity.quickAction(action:Int){
    require(!panelConfigurationLocked()){"Finish or stop the active transfer first"}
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
        2->{selectMode("Sendme");sendKind="files";browserSend=false;setBroadcastCheckedQuietly(true);"send"}
        3->{if(selectedMode()!="Croc" || sendKind!="files" || !browserSend)clearSendSasToken();selectMode("Croc");sendKind="files";browserSend=true;"send"}
        4->{selectMode("EasySendMe");sendKind="files";browserSend=false;"send"}
        5->{if(selectedMode()!="Croc" || sendKind!="files" || browserSend)clearSendSasToken();selectMode("Croc");sendKind="files";browserSend=false;"send"}
        6->{selectMode("Sendme");"receive"}
        7->{selectMode("EasySendMe");"receive"}
        8->{selectMode("Croc");"receive"}
        else->error("Unknown quick action")
    }
    quickActionTargetTab=targetTab
    selectTab(targetTab)
}
internal fun MainActivity.returnFromQuickAction(){
    require(!panelConfigurationLocked()){"Finish or stop the active transfer first"}
    val saved=quickActionReturn ?: return
    quickActionReturn=null
    quickActionTargetTab=""
    val targetMode=saved.optString("mode").takeIf{it in EngineOptions.all} ?: AppSettings.modes(this).first()
    sendKind=saved.optString("sendKind","files")
    browserSend=saved.optBoolean("browserSend")
    setBroadcastCheckedQuietly(saved.optBoolean("broadcast"))
    quickCrocRelayKeepLan=saved.optBoolean("quickCrocRelayKeepLan")
    selectMode(targetMode)
    selectTab(saved.optString("tab",tab))
}

internal fun MainActivity.isInstalledFromPlayStore():Boolean=runCatching{
    val installer=if(Build.VERSION.SDK_INT>=Build.VERSION_CODES.R){
        packageManager.getInstallSourceInfo(packageName).installingPackageName
    }else{
        @Suppress("DEPRECATION")
        packageManager.getInstallerPackageName(packageName)
    }
    installer=="com.android.vending"
}.getOrDefault(false)

internal fun MainActivity.showUpdateDialog(update:AppUpdateInfo){
    val installed=installedVersionName().ifEmpty{"unknown"}
    val fromPlay=isInstalledFromPlayStore()
    val openPlayStore={
        if(ensureOnlineForAction()){
            val market=Intent(Intent.ACTION_VIEW,Uri.parse(AppUpdateChecker.PLAY_STORE_MARKET_URI))
                .setPackage("com.android.vending")
            runCatching{startActivity(market)}.onFailure{
                openExternalUrl(AppUpdateChecker.PLAY_STORE_URL,"Could not open Play Store")
            }
        }
    }
    updateDialog?.dismiss()
    val builder=AlertDialog.Builder(this)
        .setTitle("DataBeam v${update.version} available")
        .setNegativeButton("Close",null)
    if(fromPlay){
        builder
            .setMessage("Installed version: v$installed\n\nOpen Google Play to check for updates (Play Store rollouts may lag slightly behind GitHub Releases).")
            .setPositiveButton("Open Play Store"){_,_->openPlayStore()}
    }else{
        builder
            .setMessage("Installed version: v$installed\n\nDownload the latest APK from GitHub Releases, or switch to Google Play for automatic updates.")
            .setPositiveButton("Open GitHub Releases"){_,_->
                openExternalUrl(update.url,"Could not open release page")
            }
            .setNeutralButton("Open Play Store"){_,_->openPlayStore()}
    }
    updateDialog=builder.show()
}

internal fun MainActivity.showQr(){
    val saved=TransferService.state(this)
    if(TransferLabels.shouldAutoHideQr(saved)){qrAutoHiddenSession=saved.optString("id")}
    val value=browserShareUrl(saved)
    val bitmap=if(value==cachedQrValue && cachedQrBitmap!=null) cachedQrBitmap!! else {
        val matrix=QrSharing.matrix(value)
        val pixels=IntArray(matrix.width*matrix.height){i->if(matrix[i%matrix.width,i/matrix.width])Color.BLACK else Color.WHITE}
        Bitmap.createBitmap(pixels,matrix.width,matrix.height,Bitmap.Config.ARGB_8888).also{cachedQrValue=value;cachedQrBitmap=it}
    }
    val image=ImageView(this).apply{setImageBitmap(bitmap);adjustViewBounds=true;setPadding(dp(12),dp(12),dp(12),dp(12));setBackgroundColor(Color.WHITE)}
    val qrTitle=if(AppSettings.isBasicProfile(this))"Share QR" else "${TransferService.state(this).optString("mode")} sharing QR"
    qrDialog?.dismiss();qrDialog=AlertDialog.Builder(this).setTitle(qrTitle).setView(image).setPositiveButton("Close",null).show()
}

internal fun MainActivity.showResume(){
    val isBasic=AppSettings.isBasicProfile(this)
    val saved=TransferCleanup.recoverEasyReceive(this,TransferService.state(this))
    if(saved.optBoolean("nativeReadyToSave")){start(saved);return}
    val savedRelay=saved.optString("relay").ifBlank{AppSettings.relay(this)}
    val savedMode=saved.optString("mode")
    val allowOfflineCroc=NetworkStatus.allowsOfflineLanCroc(savedMode,false,savedRelay) ||
        (savedMode=="Croc" && LocalWifiHandoff.isJoined())
    if(!allowOfflineCroc && !NetworkStatus.isDeviceOnline(this)){
        val canLan=savedMode=="Croc" || (savedMode=="Sendme" && NativeBridge.isDirectLanTicket(saved.optString("ticket")))
        if(!canLan){
            ensureOnlineForTransfer(false)
            return
        }
        // Let Croc resume / Sendme direct-LAN resume continue via their dialogs.
    }
    if(saved.optString("mode")=="Croc"){
        if(!saved.optBoolean("connectionRetained")){showCrocResume(saved);return}
        val dialog=AlertDialog.Builder(this).setTitle(if(isBasic)"Continue download" else "Resume Croc")
            .setMessage(if(isBasic)"Choose Continue to keep going if the sender never stopped sharing. Choose Sender restarted to enter their new code." else "Choose Resume session to continue the paused connection if the sender never stopped sharing. Choose Sender restarted to close this paused connection and resume with the sender’s current code or QR.")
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
            .setNeutralButton(if(isBasic)"Continue" else "Resume session"){_,_->resume(false)}
        resumeDialog=dialog.create().also{it.setCanceledOnTouchOutside(false);it.setOnDismissListener{resumeDialog=null};it.show()}
        return
    }
    val ticketMode=saved.optString("mode")=="Sendme"
    val canReconnect=ticketMode || EasyReceive.hasSavedTicket(saved,NativeBridge::hash)
    val resumeMessage=when {
        isBasic && canReconnect->
            "Choose Continue if the sender is still sharing. Choose Sender restarted if they stopped and shared again. Saved progress continues automatically."
        isBasic->
            "Enter the sender’s current code to continue this download."
        ticketMode->
            "Choose Resume session to reconnect with the saved ticket if the sender is still sharing without restarting. Choose Sender restarted if sharing stopped and they started again. Matching saved data continues automatically."
        canReconnect->
            "Choose Resume session to reconnect with the saved ticket if the sender never stopped sharing. Choose Sender restarted if they stopped and restarted (even with the same code). Matching saved data continues automatically."
        else->
            "This receive stopped before it got a Sendme ticket. Enter the sender’s current EasySendMe code to get one."
    }
    val dialog=AlertDialog.Builder(this).setTitle(if(isBasic)"Continue download" else "Resume ${saved.optString("mode")}")
        .setMessage(resumeMessage)
        .setPositiveButton(if(canReconnect)"Sender restarted" else "Enter code"){_,_->resume(true)}
        .setNegativeButton("Cancel",null)
    if(canReconnect)dialog.setNeutralButton(if(isBasic)"Continue" else "Resume session"){_,_->resume(false)}
    resumeDialog=dialog.create().also{it.setCanceledOnTouchOutside(false);it.setOnDismissListener{resumeDialog=null};it.show()}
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
    val isBasic=AppSettings.isBasicProfile(this)
    val detail=if(isBasic){
        if(readyToSave)"$summary\n\nThis download is already finished and ready to save."
        else "$summary\n\nYou already downloaded ${ProgressEvents.size(saved)} of ${ProgressEvents.size(total)}.$updated"
    }else if(readyToSave)
        "$summary\n\nA completed download (${ProgressEvents.size(total)}) matching these file hashes is waiting in History → Incoming.$updated"
    else
        "$summary\n\nAn incomplete Croc receive matching these file hashes is in history (${ProgressEvents.size(saved)} of ${ProgressEvents.size(total)} saved).$updated"
    fun choose(choice:String){
        answeredCrocPartialKey=key
        sendCrocPartialDecision(choice)
    }
    crocPartialDialog?.dismiss()
    shownCrocPartialKey=key
    val builder=AlertDialog.Builder(this).setTitle("Continue previous transfer?").setMessage(detail)
        .setPositiveButton(if(isBasic)(if(readyToSave)"Save download" else "Continue where I left off") else if(readyToSave)"Save previous" else "Continue previous"){_,_->choose("continue")}
        .setOnCancelListener{choose("cancel")}
    if(isBasic){
        builder.setNegativeButton("Start fresh"){_,_->choose("new")}
    }else{
        builder.setNeutralButton("Start new"){_,_->choose("new")}
            .setNegativeButton("Cancel"){_,_->choose("cancel")}
    }
    crocPartialDialog=builder.show()
}

internal fun MainActivity.renderCrocReview(state:JSONObject){
    if(isFinishing || isDestroyed)return
    if(state.has("crocSasPrompt")){crocReviewDialog?.dismiss();crocReviewDialog=null;return}
    val token=state.optString("crocReview")
    if(token.isEmpty() || state.optString("status")!="running" || !TransferService.isBusy()){
        if(!shownCrocReview.startsWith("sendme:")){
            crocReviewDialog?.dismiss();crocReviewDialog=null;shownCrocReview=""
        }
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
    val isBasic=AppSettings.isBasicProfile(this)
    crocReviewDialog?.dismiss()
    shownCrocReview=token
    crocReviewDialog=AlertDialog.Builder(this).setTitle(if(isBasic)"Review updated files" else "Review updated Croc files").setMessage(message)
        .setPositiveButton(if(isBasic)"Update and continue" else "Apply changes and resume"){_,_->answer(true)}
        .setNegativeButton(if(isBasic)"Keep current" else "Keep partial files"){_,_->answer(false)}
        .setOnCancelListener{answer(false)}
        .create().also{it.setCanceledOnTouchOutside(false);it.show()}
}

internal fun MainActivity.renderSendmeReview(state:JSONObject){
    if(isFinishing || isDestroyed)return
    val review=state.optJSONObject("sendmeReview")
    val token=review?.optString("token").orEmpty()
    if(token.isEmpty() || state.optString("status")!="running" || !TransferService.isBusy()){
        if(shownCrocReview.startsWith("sendme:")){
            crocReviewDialog?.dismiss();crocReviewDialog=null;shownCrocReview=""
        }
        return
    }
    val key="sendme:$token"
    if(key==shownCrocReview || key==answeredCrocReview)return
    val storageWarning=review!!.optString("storageWarning").takeIf{it.isNotEmpty()}
    val canDeleteOldToFit=storageWarning!=null && review.optBoolean("canDeleteOldToFit")
    val oldStoreBytes=review.optLong("oldStoreBytes").coerceAtLeast(0L)
    val message=buildString{
        if(storageWarning!=null){
            append(if(canDeleteOldToFit) storageWarning.removeSuffix(" Free up space and try again.") else storageWarning)
            append("\n\n")
            if(canDeleteOldToFit){
                append("Deleting your saved partial files (${ProgressEvents.size(oldStoreBytes)}) frees enough space to download the updated files from scratch.")
            } else {
                append("Free up space first. Your saved partial files will stay untouched.")
            }
            append("\n\n")
        }
        append(
            if(canDeleteOldToFit) "Starting fresh downloads all files from 0%. Removed files are excluded when saving."
            else "Unchanged files keep their progress. Removed files are excluded when saving."
        )
        val unchangedCount=review.optInt("unchangedCount")
        val unchangedBytes=review.optLong("unchangedBytes")
        if(unchangedCount>0){
            append("\n\nUnchanged: $unchangedCount file(s) (${ProgressEvents.size(unchangedBytes)})")
        }
        for((k,label) in listOf("replaced" to "Replace","added" to "Add","removed" to "Remove")){
            val files=review.optJSONArray(k) ?: continue
            if(files.length()>0){
                append("\n\n").append(label)
                for(index in 0 until files.length())append('\n').append(files.getString(index))
            }
        }
    }
    val transferId=state.optString("id")
    fun answer(decision:String){
        answeredCrocReview=key
        runCatching{
            startService(
                Intent(this,TransferService::class.java)
                    .setAction("sendmeReviewDecision")
                    .putExtra("transferId",transferId)
                    .putExtra("token",token)
                    .putExtra("decision",decision)
                    .putExtra("apply",decision=="apply")
            )
        }.onFailure{alert(it.message ?: "Could not send the review decision")}
    }
    val isBasic=AppSettings.isBasicProfile(this)
    val positiveLabel=when{
        storageWarning==null -> if(isBasic)"Update and continue" else "Apply changes and resume"
        canDeleteOldToFit -> "Delete old & start fresh"
        else -> "Free up space"
    }
    crocReviewDialog?.dismiss()
    shownCrocReview=key
    crocReviewDialog=AlertDialog.Builder(this).setTitle(if(isBasic)"Review updated files" else "Review updated Sendme files").setMessage(message)
        .setPositiveButton(positiveLabel){_,_->
            when{
                storageWarning==null -> answer("apply")
                canDeleteOldToFit -> answer("replaceFresh")
                else -> {
                    openStorageCleanupWhenIdle=true
                    answer("keep")
                }
            }
        }
        .setNegativeButton(if(isBasic)"Keep current" else "Keep partial files"){_,_->answer("keep")}
        .setOnCancelListener{answer("keep")}
        .create().also{it.setCanceledOnTouchOutside(false);it.show()}
}

internal fun MainActivity.renderSlowRelayPrompt(state:JSONObject){
    if(isFinishing || isDestroyed)return
    if(AppSettings.isBasicProfile(this)){
        slowRelayDialog?.dismiss();slowRelayDialog=null
        return
    }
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

