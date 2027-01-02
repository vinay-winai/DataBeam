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

class MainActivity:ComponentActivity() {
    companion object {
        const val PRIVACY_POLICY_URL="https://wisesloth.pages.dev/DataBeam/privacy.html"
        const val HOW_TO_USE_URL="https://wisesloth.pages.dev/DataBeam/how-to-use.html"
        internal fun shouldConfirmSas(
            action:String,
            effectiveMode:String,
            browserSend:Boolean,
            sendChecked:Boolean,
            receiveChecked:Boolean,
        ):Boolean = effectiveMode in listOf("Croc","EasySendMe") &&
            !(action=="send" && effectiveMode=="Croc" && browserSend) &&
            if(action=="send")sendChecked else receiveChecked
    }
    internal var engineInfoDialog:AlertDialog?=null
    internal val pairingState=PairingSessionState()
    internal lateinit var pairingSendBar:LinearLayout
    internal var lastPairingBlockKey:String?=null
    internal lateinit var pairingSendList:LinearLayout
    internal var sendBarHotspotCard:LinearLayout?=null
    internal var sendBarHotspotControls:HotspotCardControls?=null
    internal var sendBarHotspotStarting=false
    internal var offlineLanDialog:Dialog?=null
    internal var enginePickerDialog:Dialog?=null
    internal var qrDialog:AlertDialog?=null
    internal var qrAutoHiddenSession=""
    internal var reconnectDialog:AlertDialog?=null
    internal var resumeDialog:AlertDialog?=null
    internal var crocHistoryDialog:AlertDialog?=null
    internal var crocHistoryInput:EditText?=null
    internal var crocHistoryId:String?=null
    internal var crocReviewDialog:AlertDialog?=null
    internal var shownCrocReview=""
    internal var answeredCrocReview=""
    internal var openStorageCleanupWhenIdle=false
    internal var crocSasDialog:AlertDialog?=null
    internal var shownCrocSasKey=""
    internal var answeredCrocSasKey=""
    internal var crocPartialDialog:AlertDialog?=null
    internal var shownCrocPartialKey=""
    internal var answeredCrocPartialKey=""
    internal lateinit var historyPanel:LinearLayout
    internal lateinit var historyFiltersRow:LinearLayout
    internal fun hasHistoryFiltersRow() = ::historyFiltersRow.isInitialized
    internal lateinit var pairingSendPairButton:Button
    internal fun hasPairingSendPairButton() = ::pairingSendPairButton.isInitialized
    internal lateinit var historyReceiveTab:Button
    internal lateinit var historySendTab:Button
    internal lateinit var historyClearCompleted:Button
    internal lateinit var historyEmpty:TextView
    internal lateinit var historyList:LinearLayout
    internal var historyDirection="receive"
    internal var historyStatusFilter=HistoryStatusFilter.All
    internal var historyEngineFilter=HistoryEngineFilter.All
    internal var renderedHistorySignature=""
    internal var renderedHistoryStamp=""
    internal var cleanupBusy=false
    internal var cleanupScanning=false
    internal var cleanupScanned=false
    internal var cleanupDialog:AlertDialog?=null
    internal var settingsFolder:TextView?=null
    internal var settingsFolderWarning:TextView?=null
    internal var settingsBackground:TextView?=null
    internal var settingsBatteryStatus:TextView?=null
    internal var settingsNotifStatus:TextView?=null
    internal var settingsBatteryDot:View?=null
    internal var settingsNotifDot:View?=null
    internal var settingsBatteryNote:TextView?=null
    internal var batteryButton:Button?=null
    internal var notificationsButton:Button?=null
    internal var settingsProfileSwitch:Switch?=null
    internal var settingsProfileInfo:ImageButton?=null
    internal var sendmeEngineToggle:Switch?=null
    internal var crocEngineToggle:Switch?=null
    internal var easySendMeEngineToggle:Switch?=null
    internal var defaultEngineButton:Button?=null
    private lateinit var backgroundNotice:TextView
    private lateinit var headerVpnRow:LinearLayout
    private lateinit var headerVpnBadge:TextView
    private lateinit var headerUpdateRow:LinearLayout
    private lateinit var headerUpdateBadge:TextView
    private var vpnCallbackRegistered=false
    private var lastKnownVpnActive:Boolean?=null
    internal var scannedPeerVpnCode=""
    internal var scannedPakeCode=""
    internal var scannedPakeMode=""
    internal var scannedRelayCode=""
    internal var scannedRelay=""
    internal var scannedRelayFromBrowser=false
    private var applyingNormalizedInput=false
    private var lastScanLaunchAtMs=0L
    private val vpnNetworkCallback=object:ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network:Network) { NetworkStatus.clearSlowPath(); runOnUiThread { if(!isDestroyed) updateVpnBadges() } }
        override fun onLost(network:Network) { NetworkStatus.clearSlowPath(); runOnUiThread { if(!isDestroyed) updateVpnBadges() } }
        override fun onCapabilitiesChanged(network:Network,caps:NetworkCapabilities) {
            runOnUiThread { if(!isDestroyed) updateVpnBadges() }
        }
    }
    internal val folderPicker=registerForActivityResult(ActivityResultContracts.OpenDocumentTree()){uri->
        if(uri!=null && !panelConfigurationLocked())runCatching {
            contentResolver.takePersistableUriPermission(uri,Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            val doc=Storage.treeRoot(uri)
            val label=Storage.name(this,doc)
            AppSettings.setFolder(this,uri,label)
            updateSaveLocation()
            StorageSpace.customInternalFolderWarning(uri.toString(),StorageSpace.inspectDestination(this,uri.toString()).sameAsInternal)?.let{alert(it)}
        }.onFailure{alert(it.message ?: "Could not use this folder")}
    }
    internal val photoPicker=registerForActivityResult(ActivityResultContracts.PickMultipleVisualMedia()){uris->
        if(uris.isNotEmpty())addPickedUris(uris)
    }
    private fun registerQrScanner(fallback:()->String,onCode:(String)->Unit)=
        registerForActivityResult(ActivityResultContracts.StartActivityForResult()){result->
            if(result.resultCode==RESULT_OK)result.data?.getStringExtra(QrScannerActivity.RESULT_CODE)?.let{raw->
                runCatching{onCode(raw)}.onFailure{alert(it.message ?: fallback())}
            }
        }
    private val scanner=registerQrScanner({if(AppSettings.isBasicProfile(this))"Could not read this code" else "Could not read this QR"}){acceptScannedCode(it)}
    internal val pairQrScanner=registerQrScanner({"Could not read pairing QR"}){startPairingJoin(it)}
    internal val crocHistoryScanner=registerQrScanner({if(AppSettings.isBasicProfile(this))"Scan the sender’s code" else "Scan the sender’s Croc code"}){crocHistoryInput?.setText(crocResumeCode(it))}
    private var reconnectInput:EditText?=null
    private var reconnectTicketMode=false
    private val reconnectScanner=registerQrScanner({if(AppSettings.isBasicProfile(this))"Scan the sender’s code" else if(reconnectTicketMode)"Scan the sender’s Sendme ticket" else "Scan the sender’s EasySendMe code"}){raw->
        val modeName=if(reconnectTicketMode)"Sendme" else "EasySendMe"
        reconnectInput?.setText(QrSharing.reconnectValueForProfile(raw,modeName,basic=AppSettings.isBasicProfile(this)){NativeBridge.hash(it).isNotEmpty()})
    }
    internal lateinit var mode:Spinner
    internal lateinit var code:EditText
    private lateinit var receiveCodeRow:LinearLayout
    private lateinit var clearReceiveCode:ImageButton
    private lateinit var receiveInputTitle:TextView
    private lateinit var sendCode:EditText
    private lateinit var sendCodeRow:LinearLayout
    private lateinit var sendCodeEsmChip:TextView
    private lateinit var clearSendCode:ImageButton
    private lateinit var sendCodeActions:LinearLayout
    private lateinit var basicCustomCodeToggle:Button
    internal var basicCustomCodeExpanded=false
    private lateinit var sendRecent:Button
    private lateinit var receiveRecent:Button
    private var codeMode=""
    private var explicitCrocInputCode=""
    internal lateinit var message:EditText
    private lateinit var messageRow:LinearLayout
    private lateinit var clearText:ImageButton
    private lateinit var saveLocation:TextView
    internal lateinit var status:TextView
    internal lateinit var ticket:TextView
    private lateinit var ticketCard:LinearLayout
    private lateinit var ticketCaption:TextView
    private lateinit var esmCodeNote:TextView
    private lateinit var copyCode:Button
    private lateinit var shareCode:Button
    private lateinit var relayNotice:TextView
    private lateinit var sendmeFallback:Button
    private lateinit var crocFallback:Button
    private lateinit var tryWithEsmHint:TextView
    private lateinit var tryWithEsmButton:Button
    private lateinit var freeSpaceButton:Button
    private lateinit var notificationGate:LinearLayout
    private var lastReplacement=""
    private lateinit var receivedText:TextView
    private lateinit var receivedTextTitle:TextView
    private lateinit var selection:TextView
    private lateinit var selectionHeader:LinearLayout
    private lateinit var emptyFileCard:LinearLayout
    private lateinit var addFilesButton:Button
    private lateinit var clearFiles:Button
    private lateinit var copyReceivedText:Button
    private lateinit var receiveTextTicket:Button
    private var detectedTextTicket=""
    // A13 tick hygiene: skip the received-text token scan + JNI hash calls
    // when the text is unchanged, and compare-before-setText on hot labels.
    private var lastScannedReceivedText=""
    private var cachedBrowserUrlKey=""
    private var cachedBrowserUrl=""
    private fun setTextIfChanged(view:TextView,value:String){
        if(view.text.toString()!=value)view.text=value
    }
    internal lateinit var screenScroll:ScrollView
    internal lateinit var screenLayout:LinearLayout
    private fun showOfflineToast(messageText:String){
        showTopToast(messageText,3_500L)
    }
    internal fun ensureOnlineForTransfer(allowLanCroc:Boolean=false):Boolean{
        if(allowLanCroc || NetworkStatus.isDeviceOnline(this))return true
        showOfflineToast(
            if(AppSettings.isBasicProfile(this))NetworkStatus.OFFLINE_TRANSFER_MESSAGE_BASIC
            else NetworkStatus.OFFLINE_TRANSFER_MESSAGE
        )
        return false
    }
    internal fun confirmOfflineLan(
        onContinue:(()->Unit)?,
        onTryOnline:(()->Unit)?=null,
    ){
        if(offlineLanDialog?.isShowing==true)return
        val isBasic=AppSettings.isBasicProfile(this)
        val unvalidatedUnderVpn=onTryOnline!=null && NetworkStatus.onlineCheck(this)==NetworkStatus.OnlineCheck.UNVALIDATED_UNDER_VPN
        if(onContinue==null && !unvalidatedUnderVpn){
            ensureOnlineForTransfer(false)
            return
        }
        val title=when{
            isBasic->"No internet detected"
            unvalidatedUnderVpn->"No validated internet connection"
            else->"Device is offline"
        }
        val body=when{
            onContinue==null && isBasic->"Your Wi-Fi doesn't seem to have internet right now. You can still try online if this network blocks connectivity checks."
            onContinue==null->"Your VPN or underlying Wi-Fi/mobile network is unvalidated. You can still try online if this network blocks connectivity checks."
            unvalidatedUnderVpn && isBasic->"Your Wi-Fi doesn't seem to have internet right now. You can continue on the same Wi-Fi without internet, or try online anyway."
            unvalidatedUnderVpn->"Your VPN or underlying Wi-Fi/mobile network is unvalidated. Continue directly over LAN, or try online anyway if your network blocks connectivity checks."
            isBasic->"If the other device is on the same Wi-Fi network, you can transfer directly without internet."
            else->"If the other device is on the same Wi-Fi/LAN network, you can continue directly over LAN."
        }
        offlineLanDialog=showPairedSheet(
            title=title,
            onCancel={pairingState.clearPendingTarget()},
            onDismiss={d->if(offlineLanDialog===d)offlineLanDialog=null},
        ){sheet,d->
            sheet.addView(TextView(this).apply{
                text=body
                textSize=14f
                setTextColor(ThemeTokens.textSecondary)
                setLineSpacing(0f,1.2f)
            },LinearLayout.LayoutParams(-1,-2).apply{bottomMargin=dp(16)})
            if(onContinue!=null){
                button(sheet,if(isBasic)"Continue on same Wi-Fi" else "Continue on LAN",emphasized=true){
                    d.dismiss()
                    if(pairingState.pendingTargetId.isNotEmpty()){
                        pairingState.pendingTargetAtMs=SystemClock.elapsedRealtime()
                    }
                    onContinue()
                }
            }
            if(unvalidatedUnderVpn && onTryOnline!=null){
                button(sheet,"Try online anyway",emphasized=(onContinue==null)){
                    d.dismiss()
                    if(pairingState.pendingTargetId.isNotEmpty()){
                        pairingState.pendingTargetAtMs=SystemClock.elapsedRealtime()
                    }
                    onTryOnline()
                }
            }
            button(sheet,"Cancel"){
                pairingState.clearPendingTarget()
                d.dismiss()
            }.apply{applyTone(ButtonTone.GHOST)}
        }
    }
    internal fun offlineLanReceiveMode(mode:String,rawCode:String):String?{
        val trimmed=rawCode.trim()
        if(trimmed.isEmpty())return null
        return when(mode){
            "Croc"->if(!trimmed.endsWith("-esm",ignoreCase=true) && trimmed.codePointCount(0,trimmed.length)>=7)"Croc" else null
            "Sendme"->if(NativeBridge.isDirectLanTicket(trimmed))"Sendme" else null
            "EasySendMe"->when{
                trimmed.endsWith("-esm",ignoreCase=true)->null
                NativeBridge.isDirectLanTicket(trimmed)->"Sendme"
                trimmed.codePointCount(0,trimmed.length)>=7->"Croc"
                else->null
            }
            else->null
        }
    }
    internal fun ensureOnlineForAction():Boolean{
        if(NetworkStatus.isDeviceOnline(this))return true
        showOfflineToast(NetworkStatus.OFFLINE_ACTION_MESSAGE)
        return false
    }
    internal var activeToastDialog:java.lang.ref.WeakReference<Dialog>?=null
    private var activeDialogToastView:TextView?=null
    private val hideDialogTopToast=Runnable{
        activeDialogToastView?.let{view->(view.parent as? android.view.ViewGroup)?.removeView(view)}
        activeDialogToastView=null
    }
    private lateinit var topToast:TextView
    private val hideTopToast=Runnable{if(::topToast.isInitialized)topToast.visibility=View.GONE}
    internal fun showTopToast(messageText:String,durationMs:Long=3_500L){
        handler.removeCallbacks(hideDialogTopToast)
        activeDialogToastView?.let{view->(view.parent as? android.view.ViewGroup)?.removeView(view)}
        activeDialogToastView=null
        val dialogDecor=(activeToastDialog?.get()?.takeIf{it.isShowing}?.window?.decorView as? FrameLayout)
        if(dialogDecor!=null){
            val topInset=if(Build.VERSION.SDK_INT>=30){
                dialogDecor.rootWindowInsets?.getInsets(WindowInsets.Type.statusBars() or WindowInsets.Type.displayCutout())?.top ?: 0
            } else {
                @Suppress("DEPRECATION")
                dialogDecor.rootWindowInsets?.systemWindowInsetTop ?: 0
            }
            val pill=TextView(this).apply{
                text=messageText;textSize=14f;setTextColor(ink);gravity=Gravity.CENTER
                accessibilityLiveRegion=View.ACCESSIBILITY_LIVE_REGION_POLITE
                background=rounded(ThemeTokens.bgCardHover).apply{setStroke(dp(1),accent)}
                setPadding(dp(16),dp(10),dp(16),dp(10))
                elevation=dp(16).toFloat()
                isClickable=false;isFocusable=false
            }
            dialogDecor.addView(pill,FrameLayout.LayoutParams(-2,-2,Gravity.TOP or Gravity.CENTER_HORIZONTAL).apply{
                topMargin=topInset+dp(12);marginStart=dp(20);marginEnd=dp(20)
            })
            activeDialogToastView=pill
            if(::topToast.isInitialized)topToast.visibility=View.GONE
            handler.postDelayed(hideDialogTopToast,durationMs)
            return
        }
        if(!::topToast.isInitialized)return
        topToast.accessibilityLiveRegion=View.ACCESSIBILITY_LIVE_REGION_POLITE
        topToast.text=messageText
        topToast.setTextColor(ink)
        topToast.background=rounded(ThemeTokens.bgCardHover).apply{setStroke(dp(1),accent)}
        topToast.visibility=View.VISIBLE
        handler.removeCallbacks(hideTopToast)
        handler.postDelayed(hideTopToast,durationMs)
    }
    internal lateinit var settingsPanel:LinearLayout
    private lateinit var selectionList:LinearLayout
    private lateinit var enginePanel:LinearLayout
    private lateinit var fileSelectionPanel:LinearLayout
    private lateinit var contentSwitch:LinearLayout
    private lateinit var filesChoice:Button
    private lateinit var textChoice:Button
    private lateinit var shareSwitchChip:Button
    internal var sendKind="files"
    private var shareHasAlternate=false
    private var shareAlternateText=""
    private val shareAttachmentMimes=linkedMapOf<String,String?>()
    internal var pendingStartId=""
    private var pendingStartAtMs=0L
    internal var pendingCrocRestartId=""
    internal val settingsConfiguration=mutableListOf<View>()
    internal val sources=mutableListOf<Uri>()
    private val restartedNames=mutableMapOf<Uri,String>()
    private val handler=Handler(Looper.getMainLooper())
    internal var previous=""
    private val ticker=object:Runnable {override fun run(){try{render();if(AppSettings.hasChosenProfile(this@MainActivity) && notificationsAllowed())runCatching{pollPairing()}}finally{handler.postDelayed(this,500)}}}
    // Debounced send-code persistence (A12): typing used to encrypt+write the
    // whole settings store per keystroke on the main thread.
    private var sendCodeDirty=false
    private val sendCodeSaveRunnable=object:Runnable{override fun run(){
        if(!sendCodeDirty)return
        sendCodeDirty=false
        val mode=codeMode
        if(mode.isNotEmpty() && mode!="Sendme")AppSettings.setCode(this@MainActivity,mode,sendCode.text.toString())
    }}
    private fun flushPendingSendCodeSave(){
        if(::sendCode.isInitialized){handler.removeCallbacks(sendCodeSaveRunnable);sendCodeSaveRunnable.run()}
    }
    private val whitespaceRegex=Regex("\\s+")
    internal var cachedQrValue=""
    internal var cachedQrBitmap:Bitmap?=null
    internal var lastHistoryTabDirection=""
    internal val ink:Int get()=ThemeTokens.textPrimary
    private val brandAccent=ThemeTokens.brandAccent
    internal var accent=brandAccent
    private var appliedAccent:Int?=null
    private var transferAccent:Int?=null
    private lateinit var sendPanel:LinearLayout
    private lateinit var receivePanel:LinearLayout
    private lateinit var primary:Button
    private lateinit var pause:Button
    private lateinit var resumeButton:Button
    internal lateinit var resend:Button
    private lateinit var openReceived:Button
    private var clearedPayloadSession=""
    private var hapticCompletedSession=""
    private var initialStateRendered=false
    private var retainedCodeSession=""
    private var showedRetainedSelection=false
    private val notificationPermission=registerForActivityResult(ActivityResultContracts.RequestPermission()){
        updateBackgroundStatus()
        if(notificationsAllowed() && !cleanupScanned)showStorageCleanup(false)
    }
    internal fun promptNotificationsIfNeeded(){
        val permissions=getSharedPreferences("permissions",0)
        if(Build.VERSION.SDK_INT>=33 && !permissions.getBoolean("notificationsAsked",false)){
            permissions.edit().putBoolean("notificationsAsked",true).apply()
            if(checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)!=android.content.pm.PackageManager.PERMISSION_GRANTED)
                notificationPermission.launch(android.Manifest.permission.POST_NOTIFICATIONS)
        }
    }
    internal val legacyStoragePermission=registerForActivityResult(ActivityResultContracts.RequestPermission()){granted->
        if(granted){
            runCatching{launch("receive")}.onFailure{alert(it.message ?: "Could not start download")}
        }else{
            showTopToast("Storage permission is needed to save to Downloads.")
        }
    }
    internal var onLocalWifiPermissionGranted:(()->Unit)?=null
    internal var onLocalWifiPermissionDenied:(()->Unit)?=null
    internal val localWifiPermission=registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()){results->
        val onGranted=onLocalWifiPermissionGranted
        val onDenied=onLocalWifiPermissionDenied
        onLocalWifiPermissionGranted=null
        onLocalWifiPermissionDenied=null
        if(results.values.all{it}){
            onGranted?.invoke()
        }else{
            onDenied?.invoke()
            showTopToast("Nearby Wi-Fi permission is needed for direct hotspot handoff.")
        }
    }
    internal lateinit var sharing:LinearLayout
    private lateinit var copyBrowserLink:Button
    private lateinit var sendToPairedDevice:Button
    private lateinit var bar:ProgressBar
    internal lateinit var detail:TextView
    private lateinit var transferPanel:LinearLayout
    private lateinit var transferCard:LinearLayout
    private lateinit var basicTransferActions:LinearLayout
    private var transferActionsExternal:Boolean?=null
    private var newTransferToneKey=""
    internal lateinit var route:TextView
    private lateinit var peerVpnBadge:TextView
    private lateinit var transferDirection:TextView
    private lateinit var newTransfer:Button
    private lateinit var clearTransferNote:TextView
    private lateinit var endPaused:Button
    internal var tab="send"
    private var renderedSession=""
    private lateinit var pageTitle:TextView
    private lateinit var transferEmpty:TextView
    private lateinit var footer:LinearLayout
    private val navigationTabs=linkedMapOf<String,Button>()
    private var hasTransferCard=false
    private var inlineTransferDismissedSession=""
    private lateinit var engineDescription:TextView
    internal lateinit var broadcastChoice:CheckBox
    private lateinit var verifySasSendChoice:CheckBox
    internal lateinit var verifySasReceiveChoice:CheckBox
    private var updatingVerifySasUi=false
    private var updatingSendCodeUi=false
    private var updatingBroadcastUi=false
    private var lastBasicPanelsKey=""
    internal fun setBroadcastCheckedQuietly(checked:Boolean){
        updatingBroadcastUi=true
        try { broadcastChoice.isChecked=checked } finally { updatingBroadcastUi=false }
    }
    private var activeSendSasToken=""
    private var capturedSendSasSession=""
    private var autoCrocFallbackSession=""
    private var pendingBasicCrocSwitch:JSONObject?=null
    private var pendingBasicCrocSwitchToast:String="Trying backup route…"
    private lateinit var onboardingGate:LinearLayout
    private lateinit var notificationGateMessage:TextView
    private lateinit var helpHeaderFrame:FrameLayout
    private lateinit var slowRelayCard:LinearLayout
    private lateinit var slowRelayText:TextView
    private lateinit var slowRelayButton:Button
    private lateinit var quickEdgeHandle:FrameLayout
    private lateinit var quickEdgeBar:View
    private var imeVisible=false
    internal var quickPanel:Dialog?=null
    private var temporaryEngine:String?=null
    private lateinit var quickBack:Button
    internal var quickActionReturn:JSONObject?=null
    internal var quickActionTargetTab=""
    internal var quickCrocRelayKeepLan=false
    internal var slowRelayDialog:AlertDialog?=null
    internal var slowRelaySwitchDialog:AlertDialog?=null
    internal var shownSlowRelayPromptId=""
    private lateinit var browserGuidance:TextView
    private lateinit var browserExitButton:Button
    private lateinit var historyStatusSpinner:Spinner
    private lateinit var historyEngineSpinner:Spinner
    private lateinit var sendCodeHint:TextView
    private lateinit var receiveCodeHint:TextView
    private lateinit var sendRelayBadge:TextView
    private lateinit var receiveRelayBadge:TextView
    private lateinit var sendRelayOff:Button
    private lateinit var receiveRelayOff:Button
    internal var customRelayDialog:AlertDialog?=null
    internal lateinit var renderCustomRelaysList:()->Unit
    internal val customRelayHealth=linkedMapOf<String,Result<Long?>>()
    internal val dynamicRelaySettingsViews=mutableListOf<View>()
    internal var checkingCustomRelayId:String?=null
    internal var browserSend=false
    internal var updateDialog:AlertDialog?=null
    private lateinit var troubleshootButton:Button
    private lateinit var troubleshootBadge:View
    internal fun tintOf(color:Int=accent)=android.content.res.ColorStateList.valueOf(color)
    internal fun formatTimestamp(ms:Long):String=java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.MEDIUM,java.text.DateFormat.SHORT).format(java.util.Date(ms))
    internal fun View.setSafeClick(fallback:String="Operation failed",action:()->Unit)=
        setOnClickListener{runCatching(action).onFailure{alert(it.message ?: fallback)}}
    internal fun styleTabButton(button:Button,active:Boolean,inactiveBg:Int=30){
        button.stateListAnimator=null
        val fill=if(active)accent else ThemeTokens.bgCardHover
        val stroke=if(active)accent else ThemeTokens.borderSubtle
        button.background=rippleRounded(fill,radiusDp=ThemeTokens.BUTTON_RADIUS_DP,strokeColor=stroke)
        button.setTextColor(if(active)contrastInk(fill) else ink)
    }
    internal fun contrastInk(color:Int):Int=ThemeTokens.contrastInk(color)
    internal fun spinnerAdapter(items:List<String>)=
        object:ArrayAdapter<String>(this,android.R.layout.simple_spinner_dropdown_item,items){
            override fun getDropDownView(position:Int,convertView:View?,parent:ViewGroup):View{
                val tv=(super.getDropDownView(position,convertView,parent) as TextView)
                tv.setTextColor(ink)
                tv.textSize=14.5f
                tv.setPadding(dp(16),dp(13),dp(16),dp(13))
                tv.background=rippleRounded(Color.TRANSPARENT,radiusDp=10)
                return tv
            }
        }
    internal fun styleSpinnerPopup(spinner:Spinner){
        spinner.setPopupBackgroundDrawable(cardSurface(ThemeTokens.bgCard,radiusDp=14))
        spinner.dropDownVerticalOffset=dp(4)
    }
    private fun showEnginePickerSheet(){
        if(enginePickerDialog?.isShowing==true)return
        val curIndex=mode.selectedItemPosition
        val count=mode.count
        enginePickerDialog=showPairedSheet(
            title="Transfer engine",
            onDismiss={d->if(enginePickerDialog===d)enginePickerDialog=null},
        ){sheet,d->
            for(i in 0 until count){
                val name=mode.getItemAtPosition(i)?.toString().orEmpty()
                val selected=i==curIndex
                val accent=engineAccent(name)
                val rowBg=if(selected){
                    rippleRounded(ThemeTokens.bgCardHover,radiusDp=12,strokeColor=accent)
                }else{
                    rippleRounded(ThemeTokens.bgInput,radiusDp=12,strokeColor=ThemeTokens.borderSubtle)
                }
                val itemRow=LinearLayout(this).apply{
                    orientation=LinearLayout.HORIZONTAL
                    gravity=Gravity.CENTER_VERTICAL
                    setPadding(dp(14),dp(12),dp(14),dp(12))
                    background=rowBg
                    isClickable=true
                    isFocusable=true
                    setOnClickListener{
                        if(i!=curIndex)mode.setSelection(i)
                        d.dismiss()
                    }
                }
                val dot=View(this).apply{
                    background=android.graphics.drawable.GradientDrawable().apply{
                        shape=android.graphics.drawable.GradientDrawable.OVAL
                        setColor(accent)
                    }
                }
                itemRow.addView(dot,LinearLayout.LayoutParams(dp(10),dp(10)).apply{marginEnd=dp(12)})
                val textCol=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL}
                val titleLine=LinearLayout(this).apply{
                    orientation=LinearLayout.HORIZONTAL
                    gravity=Gravity.CENTER_VERTICAL
                }
                titleLine.addView(TextView(this).apply{
                    text=name
                    textSize=15f
                    setTextColor(ink)
                    setTypeface(typeface,android.graphics.Typeface.BOLD)
                },LinearLayout.LayoutParams(-2,-2).apply{marginEnd=dp(8)})
                if(selected){
                    titleLine.addView(TextView(this).apply{
                        text="Active"
                        textSize=10.5f
                        setTextColor(ThemeTokens.accentText(accent))
                        setTypeface(typeface,android.graphics.Typeface.BOLD)
                        setPadding(dp(7),dp(2),dp(7),dp(2))
                        background=android.graphics.drawable.GradientDrawable().apply{
                            setColor((0x28 shl 24) or (accent and 0x00FFFFFF))
                            cornerRadius=dp(999).toFloat()
                        }
                    },LinearLayout.LayoutParams(-2,-2))
                }
                textCol.addView(titleLine,LinearLayout.LayoutParams(-1,-2))
                textCol.addView(TextView(this).apply{
                    text=EngineOptions.summary(name)
                    textSize=12f
                    setTextColor(ThemeTokens.textSecondary)
                },LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(3)})
                itemRow.addView(textCol,LinearLayout.LayoutParams(0,-2,1f))
                sheet.addView(itemRow,LinearLayout.LayoutParams(-1,-2).apply{bottomMargin=dp(8)})
            }
            button(sheet,"Cancel"){d.dismiss()}.apply{applyTone(ButtonTone.GHOST)}
        }
    }
    internal fun Spinner.onItemSelected(onSelect:(Int)->Unit){
        onItemSelectedListener=object:AdapterView.OnItemSelectedListener{
            override fun onNothingSelected(parent:AdapterView<*>?){}
            override fun onItemSelected(parent:AdapterView<*>?,view:View?,position:Int,id:Long)=onSelect(position)
        }
    }
    internal fun label(parent:LinearLayout,text:String,size:Float=14f,topPad:Int=6)=TextView(this).apply{
        this.text=text;textSize=size;setTextColor(ink);setPadding(0,dp(topPad),0,dp(6));parent.addView(this)
    }
    private fun row(parent:LinearLayout)=LinearLayout(this).apply{orientation=LinearLayout.HORIZONTAL;parent.addView(this)}
    internal fun wrappingActionRow(parent:LinearLayout,topMarginDp:Int=0,bottomMarginDp:Int=0):LinearLayout=
        object:LinearLayout(this){
            init{orientation=HORIZONTAL;gravity=Gravity.CENTER_VERTICAL}
            override fun onMeasure(widthMeasureSpec:Int,heightMeasureSpec:Int){
                val widthMode=MeasureSpec.getMode(widthMeasureSpec)
                val maxWidth=if(widthMode==MeasureSpec.UNSPECIFIED)Int.MAX_VALUE else MeasureSpec.getSize(widthMeasureSpec)
                val availW=(maxWidth-paddingLeft-paddingRight).coerceAtLeast(0)
                var lineW=0;var lineH=0;var totalH=paddingTop+paddingBottom;var maxLineW=0
                for(i in 0 until childCount){
                    val child=getChildAt(i)
                    if(child.visibility==View.GONE)continue
                    val lp=child.layoutParams as MarginLayoutParams
                    val childWSpec=if(availW==Int.MAX_VALUE)MeasureSpec.makeMeasureSpec(0,MeasureSpec.UNSPECIFIED)
                        else MeasureSpec.makeMeasureSpec((availW-lp.leftMargin-lp.rightMargin).coerceAtLeast(0),MeasureSpec.AT_MOST)
                    val childHSpec=if(lp.height>=0)MeasureSpec.makeMeasureSpec(lp.height,MeasureSpec.EXACTLY)
                        else MeasureSpec.makeMeasureSpec(0,MeasureSpec.UNSPECIFIED)
                    child.measure(childWSpec,childHSpec)
                    val cw=child.measuredWidth+lp.leftMargin+lp.rightMargin
                    val ch=child.measuredHeight+lp.topMargin+lp.bottomMargin
                    if(lineW>0 && lineW+cw>availW){
                        maxLineW=maxOf(maxLineW,lineW);totalH+=lineH;lineW=cw;lineH=ch
                    }else{
                        lineW+=cw;lineH=maxOf(lineH,ch)
                    }
                }
                maxLineW=maxOf(maxLineW,lineW);totalH+=lineH
                val w=resolveSize(maxLineW+paddingLeft+paddingRight,widthMeasureSpec)
                val h=resolveSize(totalH,heightMeasureSpec)
                setMeasuredDimension(w,h)
            }
            override fun onLayout(changed:Boolean,l:Int,t:Int,r:Int,b:Int){
                val availW=(r-l-paddingLeft-paddingRight).coerceAtLeast(0)
                var x=paddingLeft;var y=paddingTop;var lineH=0
                val lineChildren=mutableListOf<View>()
                fun flushLine(){
                    for(child in lineChildren){
                        val lp=child.layoutParams as MarginLayoutParams
                        val cy=y+(lineH-child.measuredHeight)/2
                        child.layout(x+lp.leftMargin,cy,x+lp.leftMargin+child.measuredWidth,cy+child.measuredHeight)
                        x+=child.measuredWidth+lp.leftMargin+lp.rightMargin
                    }
                    lineChildren.clear();y+=lineH;lineH=0;x=paddingLeft
                }
                var usedW=0
                for(i in 0 until childCount){
                    val child=getChildAt(i)
                    if(child.visibility==View.GONE)continue
                    val lp=child.layoutParams as MarginLayoutParams
                    val cw=child.measuredWidth+lp.leftMargin+lp.rightMargin
                    val ch=child.measuredHeight+lp.topMargin+lp.bottomMargin
                    if(lineChildren.isNotEmpty() && usedW+cw>availW){
                        flushLine();usedW=0
                    }
                    lineChildren.add(child);usedW+=cw;lineH=maxOf(lineH,ch)
                }
                if(lineChildren.isNotEmpty())flushLine()
            }
        }.also{
            parent.addView(it,LinearLayout.LayoutParams(-1,-2).apply{
                topMargin=dp(topMarginDp);bottomMargin=dp(bottomMarginDp)
            })
        }
    internal fun card(parent:LinearLayout)=LinearLayout(this).apply{
        orientation=LinearLayout.VERTICAL;background=cardSurface()
        setPadding(dp(16),dp(12),dp(16),dp(14))
        parent.addView(this,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(12)})
    }
    internal enum class ButtonTone { PRIMARY, SECONDARY, INFO, SUCCESS, WARNING, DESTRUCTIVE, GHOST, LINK }
    internal enum class ButtonSize { HERO, STANDARD, SMALL, ICON, LINK }
    internal fun Button.applyTone(
        tone: ButtonTone,
        accentColor: Int = accent,
        radiusDp: Int = ThemeTokens.BUTTON_RADIUS_DP,
        iconRes: Int? = null,
        iconSizeDp: Int = 18,
    ) {
        val style = ThemeTokens.tone(tone, accentColor)
        setTextColor(style.ink)
        setTypeface(typeface, if (style.bold) android.graphics.Typeface.BOLD else android.graphics.Typeface.NORMAL)
        background = if (tone == ButtonTone.LINK) {
            android.graphics.drawable.RippleDrawable(
                android.content.res.ColorStateList.valueOf(Color.argb(38, Color.red(style.ink), Color.green(style.ink), Color.blue(style.ink))),
                null,
                null,
            )
        } else {
            rippleRounded(style.fill, radiusDp = radiusDp, strokeColor = style.stroke)
        }
        if (iconRes != null) {
            val drawable = getDrawable(iconRes)?.mutate()?.apply {
                setBounds(0, 0, dp(iconSizeDp), dp(iconSizeDp))
                setTint(style.ink)
            }
            setCompoundDrawables(drawable, null, null, null)
            compoundDrawablePadding = dp(8)
        } else {
            setCompoundDrawables(null, null, null, null)
        }
    }
    internal fun actionButton(
        parent: LinearLayout,
        text: String,
        tone: ButtonTone = ButtonTone.SECONDARY,
        size: ButtonSize = ButtonSize.STANDARD,
        iconRes: Int? = null,
        singleLine: Boolean = true,
        action: () -> Unit,
    ): Button = Button(this).apply {
        this.text = text
        isAllCaps = false
        stateListAnimator = null
        elevation = 0f
        translationZ = 0f
        includeFontPadding = false
        gravity = Gravity.CENTER
        minWidth = 0
        minimumWidth = 0
        val (heightDp, textSp, padXDp, radiusDp, iconDp) = when (size) {
            ButtonSize.HERO -> intArrayOf(50, 15, 20, ThemeTokens.BUTTON_RADIUS_DP + 2, 20)
            ButtonSize.STANDARD -> intArrayOf(40, 14, 14, ThemeTokens.BUTTON_RADIUS_DP, 18)
            ButtonSize.SMALL -> intArrayOf(32, 12, 12, ThemeTokens.PILL_RADIUS_DP, 15)
            ButtonSize.ICON -> intArrayOf(40, 12, 0, ThemeTokens.BUTTON_RADIUS_DP, 20)
            ButtonSize.LINK -> intArrayOf(36, 13, 4, 0, 15)
        }
        textSize = textSp.toFloat()
        minHeight = dp(ThemeTokens.MIN_TOUCH_TARGET_DP)
        minimumHeight = dp(ThemeTokens.MIN_TOUCH_TARGET_DP)
        val insetY = dp(((ThemeTokens.MIN_TOUCH_TARGET_DP - heightDp).coerceAtLeast(0)) / 2)
        applyTone(tone, radiusDp = radiusDp, iconRes = iconRes, iconSizeDp = iconDp)
        if (size == ButtonSize.LINK) {
            background = rippleRounded(Color.TRANSPARENT, radiusDp = 8, strokeColor = null)
        }
        if (insetY > 0 && background != null) {
            background = android.graphics.drawable.InsetDrawable(background, 0, insetY, 0, insetY)
        }
        // Re-apply padding after replacing background because setBackground() resets
        // view padding from the drawable's own padding (0 left/right on InsetDrawable).
        setPadding(dp(padXDp), insetY, dp(padXDp), insetY)
        if (singleLine) {
            maxLines = 1
            ellipsize = null
        }
        val params = when (size) {
            ButtonSize.HERO -> LinearLayout.LayoutParams(-1, dp(heightDp)).apply { topMargin = dp(8) }
            else -> LinearLayout.LayoutParams(-2, if (singleLine) dp(maxOf(heightDp, ThemeTokens.MIN_TOUCH_TARGET_DP)) else -2).apply {
                if (parent.orientation == LinearLayout.HORIZONTAL) marginEnd = dp(8) else topMargin = dp(4)
            }
        }
        parent.addView(this, params)
        setSafeClick(action = action)
    }
    internal fun iconActionButton(
        parent: LinearLayout,
        iconRes: Int,
        description: String,
        tone: ButtonTone = ButtonTone.GHOST,
        sizeDp: Int = 40,
        action: () -> Unit,
    ): ImageButton = ImageButton(this).apply {
        val style = ThemeTokens.tone(tone)
        setImageResource(iconRes)
        imageTintList = tintOf(style.ink)
        contentDescription = description
        scaleType = ImageView.ScaleType.CENTER_INSIDE
        val dimDp = maxOf(sizeDp, ThemeTokens.MIN_TOUCH_TARGET_DP)
        val inset = dp(((dimDp - sizeDp).coerceAtLeast(0)) / 2)
        val iconPad = inset + dp(((sizeDp - 20) / 2).coerceAtLeast(6))
        setPadding(iconPad, iconPad, iconPad, iconPad)
        val rawBg = rippleRounded(style.fill, radiusDp = ThemeTokens.BUTTON_RADIUS_DP, strokeColor = style.stroke)
        background = if (inset > 0) android.graphics.drawable.InsetDrawable(rawBg, inset) else rawBg
        val dim = dp(dimDp)
        val params = LinearLayout.LayoutParams(dim, dim).apply {
            if (parent.orientation == LinearLayout.HORIZONTAL) marginEnd = dp(4)
        }
        parent.addView(this, params)
        setSafeClick(action = action)
    }
    internal fun button(parent:LinearLayout,text:String,emphasized:Boolean=false,styled:Boolean=true,action:()->Unit)=Button(this).apply{
        this.text=text;isAllCaps=false;stateListAnimator=null;elevation=0f;translationZ=0f
        if(styled){
            textSize=14f;minHeight=0;minimumHeight=0
            applyTone(if(emphasized) ButtonTone.PRIMARY else ButtonTone.SECONDARY, radiusDp=12)
            setPadding(dp(14),0,dp(14),0)
            val params=if(parent.orientation==LinearLayout.HORIZONTAL)LinearLayout.LayoutParams(0,dp(48),1f).apply{marginEnd=dp(6)} else LinearLayout.LayoutParams(-1,dp(48)).apply{topMargin=dp(8)}
            parent.addView(this,params)
        } else {
            textSize=13.5f;minHeight=dp(48);minimumHeight=dp(48)
            applyTone(ButtonTone.SECONDARY, radiusDp=10)
            setPadding(dp(14),dp(10),dp(14),dp(10))
            val params=if(parent.orientation==LinearLayout.HORIZONTAL)LinearLayout.LayoutParams(-2,-2).apply{marginEnd=dp(6)} else LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(6)}
            parent.addView(this,params)
        }
        setSafeClick(action=action)
    }
    internal fun infoButton(parent:LinearLayout,description:String,sizeDp:Int,bgShade:Int,onClick:()->Unit)=ImageButton(this).apply{
        setImageResource(R.drawable.ic_info)
        imageTintList=tintOf(ink)
        scaleType=ImageView.ScaleType.CENTER_INSIDE
        val pad=dp(((sizeDp-20)/2).coerceAtLeast(8))
        setPadding(pad,pad,pad,pad)
        background=rippleRounded(ThemeTokens.bgCard,radiusDp=12,strokeColor=ThemeTokens.borderSubtle)
        contentDescription=description
        parent.addView(this,LinearLayout.LayoutParams(dp(sizeDp),dp(sizeDp)))
        setOnClickListener{onClick()}
    }
    internal fun compactSymbolButton(
        parent:LinearLayout,description:String,textSizeSp:Float,textColor:Int,bgShade:Int,
        params:LinearLayout.LayoutParams,hidden:Boolean=false,action:()->Unit,
    )=Button(this).apply{
        stateListAnimator=null;elevation=0f;translationZ=0f
        text="×";isAllCaps=false;textSize=textSizeSp;includeFontPadding=false;gravity=Gravity.CENTER
        setPadding(0,0,0,0);minWidth=0;minimumWidth=0;minHeight=0;minimumHeight=0
        setTextColor(textColor);background=rippleRounded(ThemeTokens.bgCard,radiusDp=10,strokeColor=ThemeTokens.borderSubtle)
        contentDescription=description;if(hidden)visibility=View.GONE
        parent.addView(this,params);setSafeClick(action=action)
    }
    internal fun ensureOnlineForMode(mode:String,browserSend:Boolean,relay:String):Boolean=
        ensureOnlineForTransfer(NetworkStatus.allowsOfflineLanCroc(mode=mode,browserSend=browserSend,customRelay=relay))
    internal fun openExternalUrl(url:String,errorMessage:String,afterOpen:(()->Unit)?=null){
        if(!ensureOnlineForAction())return
        runCatching{startActivity(Intent(Intent.ACTION_VIEW,Uri.parse(url)));afterOpen?.invoke()}.onFailure{alert(errorMessage)}
    }
    internal fun hasHistoryPanel() = ::historyPanel.isInitialized
    internal fun hasPairingSendBar() = ::pairingSendBar.isInitialized
    internal fun runAsyncUi(work:()->Unit)=runAsyncUi<Unit>(work){}
    internal fun <T> runAsyncUi(work:()->T,onUi:(Result<T>)->Unit){
        Thread{
            val outcome=runCatching(work)
            runOnUiThread{if(!isFinishing && !isDestroyed)onUi(outcome)}
        }.start()
    }
    internal fun confirmAsyncAction(prompt:String,positiveLabel:String,errorFallback:String,work:()->Unit,onDone:()->Unit){
        AlertDialog.Builder(this).setMessage(prompt).setNegativeButton("Cancel",null).setPositiveButton(positiveLabel){_,_->
            runAsyncUi(work){outcome->
                outcome.onFailure{alert(it.message ?: errorFallback)}
                onDone()
            }
        }.show()
    }
    private fun updateRecentVisibility(selected:String=selectedMode(),hideSendCode:Boolean=selected=="Sendme" || (selected=="Croc" && browserSend)){
        sendRecent.visibility=if(!hideSendCode && AppSettings.recent(this,selected,"send").isNotEmpty())View.VISIBLE else View.GONE
        receiveRecent.visibility=if(selected!="Sendme" && AppSettings.recent(this,selected,"receive").isNotEmpty())View.VISIBLE else View.GONE
    }
    internal fun buildQrInputPanel(showScan:Boolean,onScan:()->Unit,initInput:EditText.()->Unit):Pair<LinearLayout,EditText>{
        val panel=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;setPadding(dp(20),0,dp(20),0)}
        val input=EditText(this).apply{setSingleLine();initInput();panel.addView(this)}
        if(showScan)Button(this).apply{text="Scan QR";isAllCaps=false;panel.addView(this);setOnClickListener{onScan()}}
        return panel to input
    }
    internal fun dp(value:Int)=(resources.displayMetrics.density*value).toInt()
    internal fun rounded(color:Int)=android.graphics.drawable.GradientDrawable().apply{setColor(color);cornerRadius=dp(12).toFloat()}
    internal fun cardSurface(color:Int=ThemeTokens.bgCard,radiusDp:Int=ThemeTokens.CARD_RADIUS_DP)=android.graphics.drawable.GradientDrawable().apply{
        setColor(color);cornerRadius=dp(radiusDp).toFloat();setStroke(dp(1),ThemeTokens.borderSubtle)
    }
    internal fun rippleRounded(color:Int,radiusDp:Int=12,strokeColor:Int?=null):android.graphics.drawable.Drawable{
        fun shape(strokePx:Int,stroke:Int?)=android.graphics.drawable.GradientDrawable().apply{
            setColor(color);cornerRadius=dp(radiusDp).toFloat()
            if(stroke!=null)setStroke(strokePx,stroke)
        }
        val content=android.graphics.drawable.StateListDrawable().apply{
            addState(intArrayOf(android.R.attr.state_focused),shape(dp(2).coerceAtLeast(2),ThemeTokens.textPrimary))
            addState(intArrayOf(),shape(dp(1),strokeColor))
        }
        val mask=android.graphics.drawable.GradientDrawable().apply{
            setColor(Color.WHITE);cornerRadius=dp(radiusDp).toFloat()
        }
        val rippleColor=when{
            color==Color.TRANSPARENT->if(ThemeTokens.isDark)Color.argb(38,255,255,255) else Color.argb(28,0,0,0)
            contrastInk(color)==Color.BLACK->Color.argb(46,0,0,0)
            else->Color.argb(54,255,255,255)
        }
        return android.graphics.drawable.RippleDrawable(android.content.res.ColorStateList.valueOf(rippleColor),content,mask)
    }
    private fun navTabIcon(page:String):android.graphics.drawable.Drawable=object:android.graphics.drawable.Drawable() {
        private var tintColor=ink
        private var alphaValue=255
        private val paint=android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply{
            style=android.graphics.Paint.Style.STROKE
            strokeCap=android.graphics.Paint.Cap.ROUND
            strokeJoin=android.graphics.Paint.Join.ROUND
        }
        override fun getIntrinsicWidth()=dp(22)
        override fun getIntrinsicHeight()=dp(22)
        override fun setTint(tint:Int) { tintColor=tint; invalidateSelf() }
        override fun setAlpha(alpha:Int) { alphaValue=alpha; invalidateSelf() }
        override fun setColorFilter(cf:android.graphics.ColorFilter?) { paint.colorFilter=cf; invalidateSelf() }
        @Deprecated("Deprecated in Java")
        override fun getOpacity()=android.graphics.PixelFormat.TRANSLUCENT
        override fun draw(canvas:android.graphics.Canvas) {
            val size=minOf(bounds.width(),bounds.height()).toFloat()
            if(size<=0f) return
            val s=size/24f
            val ox=bounds.left+(bounds.width()-size)/2f
            val oy=bounds.top+(bounds.height()-size)/2f
            fun px(x:Float)=ox+x*s
            fun py(y:Float)=oy+y*s
            paint.color=tintColor
            paint.alpha=alphaValue
            paint.strokeWidth=2.1f*s
            when(page){
                "send"->{
                    canvas.drawLine(px(12f),py(19f),px(12f),py(5f),paint)
                    canvas.drawLine(px(6.5f),py(10.5f),px(12f),py(5f),paint)
                    canvas.drawLine(px(17.5f),py(10.5f),px(12f),py(5f),paint)
                }
                "receive"->{
                    canvas.drawLine(px(12f),py(5f),px(12f),py(19f),paint)
                    canvas.drawLine(px(6.5f),py(13.5f),px(12f),py(19f),paint)
                    canvas.drawLine(px(17.5f),py(13.5f),px(12f),py(19f),paint)
                }
                "transfer"->{
                    canvas.drawLine(px(5f),py(8.5f),px(19f),py(8.5f),paint)
                    canvas.drawLine(px(14.5f),py(4.8f),px(19f),py(8.5f),paint)
                    canvas.drawLine(px(14.5f),py(12.2f),px(19f),py(8.5f),paint)
                    canvas.drawLine(px(19f),py(15.5f),px(5f),py(15.5f),paint)
                    canvas.drawLine(px(9.5f),py(11.8f),px(5f),py(15.5f),paint)
                    canvas.drawLine(px(9.5f),py(19.2f),px(5f),py(15.5f),paint)
                }
                "history"->{
                    canvas.drawCircle(px(12f),py(12f),8.2f*s,paint)
                    canvas.drawLine(px(12f),py(7.4f),px(12f),py(12.2f),paint)
                    canvas.drawLine(px(12f),py(12.2f),px(15.6f),py(14.3f),paint)
                }
                "settings"->{
                    canvas.drawCircle(px(12f),py(12f),3.1f*s,paint)
                    canvas.drawCircle(px(12f),py(12f),6.2f*s,paint)
                    for(i in 0 until 8){
                        val a=i*Math.PI/4.0
                        val cos=Math.cos(a).toFloat()
                        val sin=Math.sin(a).toFloat()
                        canvas.drawLine(px(12f+6.4f*cos),py(12f+6.4f*sin),px(12f+9.1f*cos),py(12f+9.1f*sin),paint)
                    }
                }
            }
        }
    }
    internal fun applyThemeMode(mode:ThemeTokens.Mode){
        AppSettings.setThemeMode(this,mode)
        val systemDark=(resources.configuration.uiMode and android.content.res.Configuration.UI_MODE_NIGHT_MASK)==android.content.res.Configuration.UI_MODE_NIGHT_YES
        ThemeTokens.apply(mode,systemDark)
        recreate()
    }
    override fun onCreate(savedInstanceState:Bundle?) {
        val systemDark=(resources.configuration.uiMode and android.content.res.Configuration.UI_MODE_NIGHT_MASK)==android.content.res.Configuration.UI_MODE_NIGHT_YES
        ThemeTokens.apply(AppSettings.themeMode(this),systemDark)
        setTheme(if(ThemeTokens.isDark)R.style.DataBeamTheme else R.style.DataBeamTheme_Light)
        super.onCreate(savedInstanceState)
        val barStyle=if(ThemeTokens.isDark)SystemBarStyle.dark(Color.TRANSPARENT) else SystemBarStyle.light(Color.TRANSPARENT,Color.TRANSPARENT)
        enableEdgeToEdge(
            statusBarStyle=barStyle,
            navigationBarStyle=barStyle
        )
        NativeBridge.initialize(applicationContext)
        initPairing()
        val compatCleared=TransferCleanup.ensureCompatEpoch(this)
        RelayRecovery.ensureInitializedAsync(applicationContext)
        sendKind=savedInstanceState?.getString("sendKind") ?: "files"
        shareHasAlternate=savedInstanceState?.getBoolean("shareHasAlternate") ?: false
        shareAlternateText=savedInstanceState?.getString("shareAlternateText") ?: ""
        shareAttachmentMimes.clear()
        val savedMimeKeys=savedInstanceState?.getStringArrayList("shareAttachmentMimeKeys")
        val savedMimeVals=savedInstanceState?.getStringArrayList("shareAttachmentMimeValues")
        if(savedMimeKeys!=null && savedMimeVals!=null && savedMimeKeys.size==savedMimeVals.size){
            savedMimeKeys.forEachIndexed{idx,key->shareAttachmentMimes[key]=savedMimeVals[idx].ifEmpty{null}}
        }
        val current=TransferService.state(this)
        if(savedInstanceState==null && current.optString("action")=="send" && current.optString("status") in listOf("interrupted","stopped") && !current.optBoolean("browserSend") && !current.optBoolean("randomCode") && current.optString("mode") in listOf("Croc","EasySendMe") && current.optString("code").isNotEmpty())
            AppSettings.setCode(this,current.optString("mode"),current.optString("code"))
        clearedPayloadSession=savedInstanceState?.getString("clearedPayloadSession") ?: current.optString("id").takeIf{current.optString("status")=="complete"}.orEmpty()
        retainedCodeSession=savedInstanceState?.getString("retainedCodeSession") ?: current.optString("id").takeIf{current.optString("status") in listOf("interrupted","stopped")}.orEmpty()
        activeSendSasToken=savedInstanceState?.getString("activeSendSasToken").orEmpty()
        capturedSendSasSession=savedInstanceState?.getString("capturedSendSasSession").orEmpty()
        answeredCrocSasKey=savedInstanceState?.getString("answeredCrocSasKey").orEmpty()
        explicitCrocInputCode=savedInstanceState?.getString("explicitCrocInputCode").orEmpty()
        qrAutoHiddenSession=savedInstanceState?.getString("qrAutoHiddenSession").orEmpty()
        browserSend=savedInstanceState?.getBoolean("browserSend") ?: (current.optString("action")=="send" && current.optBoolean("browserSend"))
        basicCustomCodeExpanded=savedInstanceState?.getBoolean("basicCustomCodeExpanded") ?: false
        quickCrocRelayKeepLan=savedInstanceState?.getBoolean("quickCrocRelayKeepLan") ?: false
        shownSlowRelayPromptId=savedInstanceState?.getString("shownSlowRelayPromptId").orEmpty()
        quickActionReturn=savedInstanceState?.getString("quickActionReturn")?.let{runCatching{JSONObject(it)}.getOrNull()}
        renderedSession=current.optString("id")
        hasTransferCard=renderedSession.isNotEmpty()
        inlineTransferDismissedSession=savedInstanceState?.getString("inlineTransferDismissedSession").orEmpty()
        pendingBasicCrocSwitch=savedInstanceState?.getString("pendingBasicCrocSwitch")?.let{runCatching{JSONObject(it)}.getOrNull()}
        pendingBasicCrocSwitchToast=savedInstanceState?.getString("pendingBasicCrocSwitchToast") ?: "Trying backup route…"
        pairingState.restoreReplacementState(savedInstanceState)
        val isBasicStart=AppSettings.isBasicProfile(this)
        val initialSavedTab=savedInstanceState?.getString("tab") ?: if(renderedSession.isNotEmpty() &&
            current.optString("status") !in listOf("","complete"))"transfer" else "send"
        tab=if(isBasicStart && initialSavedTab=="transfer"){
            if(current.optString("action")=="receive")"receive" else "send"
        } else initialSavedTab
        val scroll=ScrollView(this).apply{setBackgroundColor(ThemeTokens.bgWindow);isFillViewport=true}
        screenScroll=scroll
        val screen=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;setBackgroundColor(ThemeTokens.bgWindow)}
        val layout=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;setPadding(dp(20),dp(12),dp(20),dp(24))}
        screenLayout=layout
        scroll.addView(layout);screen.addView(scroll,LinearLayout.LayoutParams(-1,0,1f))
        notificationGate=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL;setBackgroundColor(ThemeTokens.bgWindow);visibility=View.GONE
            val gateScroll=ScrollView(this@MainActivity).apply{isFillViewport=true}
            val gateBody=LinearLayout(this@MainActivity).apply{
                orientation=LinearLayout.VERTICAL;gravity=Gravity.CENTER
                setPadding(dp(24),dp(32),dp(24),dp(32))
                addView(ImageView(this@MainActivity).apply{setImageResource(R.drawable.databeam_logo);contentDescription="DataBeam logo"},LinearLayout.LayoutParams(dp(64),dp(64)).apply{bottomMargin=dp(16)})
                addView(TextView(this@MainActivity).apply{text="Allow notifications to continue";textSize=23f;setTypeface(typeface,android.graphics.Typeface.BOLD);setTextColor(ink);gravity=Gravity.CENTER;setPadding(0,0,0,dp(10))})
                notificationGateMessage=TextView(this@MainActivity).apply{
                    text="DataBeam needs notifications enabled to keep transfers running reliably and show progress. Enable notifications to use this app."
                    textSize=14f;setTextColor(ThemeTokens.textSecondary);gravity=Gravity.CENTER;setPadding(0,0,0,dp(22))
                    addView(this)
                }
                addView(Button(this@MainActivity).apply{
                    stateListAnimator=null;elevation=0f;translationZ=0f
                    text="Allow notifications";isAllCaps=false;textSize=15f;setTextColor(contrastInk(brandAccent));background=rippleRounded(brandAccent)
                    setOnClickListener{requestNotificationsAccess()}
                },LinearLayout.LayoutParams(-1,dp(48)))
            }
            gateScroll.addView(gateBody,FrameLayout.LayoutParams(-1,-2))
            addView(gateScroll,LinearLayout.LayoutParams(-1,-1))
        }
        screen.addView(notificationGate,LinearLayout.LayoutParams(-1,0,1f))
        onboardingGate=buildOnboardingGate()
        screen.addView(onboardingGate,LinearLayout.LayoutParams(-1,0,1f))
        val root=FrameLayout(this).apply{setBackgroundColor(ThemeTokens.bgWindow)}
        root.addView(screen,FrameLayout.LayoutParams(-1,-1))
        topToast=TextView(this).apply{
            textSize=14f;setTextColor(ink);gravity=Gravity.CENTER
            background=rounded(ThemeTokens.bgCardHover).apply{setStroke(dp(1),accent)}
            setPadding(dp(16),dp(10),dp(16),dp(10))
            elevation=dp(8).toFloat();visibility=View.GONE
            setOnClickListener{handler.removeCallbacks(hideTopToast);visibility=View.GONE}
            root.addView(this,FrameLayout.LayoutParams(-2,-2,Gravity.TOP or Gravity.CENTER_HORIZONTAL).apply{
                topMargin=dp(12);marginStart=dp(20);marginEnd=dp(20)
            })
        }
        setContentView(root)
        root.setOnApplyWindowInsetsListener{v,insets->
            if(Build.VERSION.SDK_INT>=30){
                val bars=insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout() or WindowInsets.Type.ime())
                v.setPadding(bars.left,bars.top,bars.right,bars.bottom)
                val nowIme=insets.isVisible(WindowInsets.Type.ime())
                if(nowIme!=imeVisible){imeVisible=nowIme;if(::quickEdgeHandle.isInitialized)updateQuickEdgeVisibility()}
            } else {
                @Suppress("DEPRECATION")
                v.setPadding(insets.systemWindowInsetLeft,insets.systemWindowInsetTop,insets.systemWindowInsetRight,insets.systemWindowInsetBottom)
            }
            insets
        }
        val header=row(layout).apply{gravity=Gravity.CENTER_VERTICAL}
        pageTitle=label(header,"",26f).apply{setTypeface(typeface,android.graphics.Typeface.BOLD);layoutParams=LinearLayout.LayoutParams(0,-2,1f)}
        quickBack=Button(this).apply{
            text="";isAllCaps=false;includeFontPadding=false;gravity=Gravity.CENTER
            minWidth=0;minimumWidth=0;minHeight=0;minimumHeight=0;setPadding(0,0,0,0)
            stateListAnimator=null;elevation=0f;translationZ=0f
            val arrow=getDrawable(R.drawable.ic_back)?.mutate()?.apply{setTint(ThemeTokens.accentText(brandAccent))}
            background=android.graphics.drawable.LayerDrawable(listOfNotNull(
                rippleRounded(ThemeTokens.bgCard,radiusDp=ThemeTokens.BUTTON_RADIUS_DP,strokeColor=ThemeTokens.borderSubtle),
                arrow,
            ).toTypedArray()).apply{
                if(numberOfLayers>1)setLayerInset(1,dp(10),dp(10),dp(10),dp(10))
            }
            contentDescription="Return from quick action";visibility=View.GONE
            setSafeClick("Cannot change the active transfer"){returnFromQuickAction()}
            header.addView(this,LinearLayout.LayoutParams(dp(48),dp(48)).apply{marginEnd=dp(6)})
        }
        val help=FrameLayout(this).also{helpHeaderFrame=it;header.addView(it,LinearLayout.LayoutParams(dp(48),dp(48)))}
        quickEdgeHandle=FrameLayout(this).apply{
            contentDescription="Quick actions"
            isClickable=true;isFocusable=true
            elevation=dp(6).toFloat()
            val tabShape=android.graphics.drawable.GradientDrawable().apply{
                setColor(ThemeTokens.quickHandleFill)
                setStroke(dp(1),ThemeTokens.borderSubtle)
                val r=dp(12).toFloat()
                cornerRadii=floatArrayOf(r,r,0f,0f,0f,0f,r,r)
            }
            val rippleColor=if(ThemeTokens.isDark)Color.argb(46,255,255,255) else Color.argb(36,0,0,0)
            val pill=FrameLayout(this@MainActivity).apply{
                isDuplicateParentStateEnabled=true
                background=android.graphics.drawable.RippleDrawable(
                    android.content.res.ColorStateList.valueOf(rippleColor),
                    tabShape,
                    android.graphics.drawable.GradientDrawable().apply{
                        setColor(Color.WHITE)
                        val r=dp(12).toFloat()
                        cornerRadii=floatArrayOf(r,r,0f,0f,0f,0f,r,r)
                    },
                )
            }
            quickEdgeBar=View(this@MainActivity).apply{
                background=android.graphics.drawable.GradientDrawable().apply{
                    setColor(accent)
                    cornerRadius=dp(2).toFloat()
                }
            }
            pill.addView(quickEdgeBar,FrameLayout.LayoutParams(dp(4),dp(40),Gravity.CENTER))
            addView(pill,FrameLayout.LayoutParams(dp(18),dp(76),Gravity.END or Gravity.CENTER_VERTICAL))
            setSafeClick{showQuickActions()}
            root.addView(this,FrameLayout.LayoutParams(dp(48),dp(96),Gravity.END or Gravity.CENTER_VERTICAL))
            if (Build.VERSION.SDK_INT >= 29) {
                addOnLayoutChangeListener { v, _, _, _, _, _, _, _, _ ->
                    v.systemGestureExclusionRects = listOf(android.graphics.Rect(0, 0, v.width, v.height))
                }
            }
        }
        headerVpnRow=LinearLayout(this).apply{
            orientation=LinearLayout.HORIZONTAL
            gravity=Gravity.CENTER_VERTICAL
            visibility=View.GONE
            layout.addView(this,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(6)})
        }
        headerVpnBadge=TextView(this).apply{
            textSize=11.5f;setTextColor(Color.BLACK);setTypeface(typeface,android.graphics.Typeface.BOLD)
            background=rounded(Color.rgb(255,193,7)).apply{cornerRadius=dp(12).toFloat()}
            setPadding(dp(10),dp(3),dp(10),dp(3))
            headerVpnRow.addView(this,LinearLayout.LayoutParams(-2,-2))
        }
        headerUpdateRow=LinearLayout(this).apply{
            orientation=LinearLayout.HORIZONTAL
            gravity=Gravity.CENTER_VERTICAL
            visibility=View.GONE
            layout.addView(this,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(6)})
        }
        headerUpdateBadge=TextView(this).apply{
            textSize=11.5f;setTextColor(Color.BLACK);setTypeface(typeface,android.graphics.Typeface.BOLD)
            background=rounded(Color.rgb(125,211,252)).apply{cornerRadius=dp(12).toFloat()}
            setPadding(dp(10),dp(4),dp(10),dp(4))
            minimumHeight=dp(32)
            gravity=Gravity.CENTER_VERTICAL
            isClickable=true;isFocusable=true
            headerUpdateRow.addView(this,LinearLayout.LayoutParams(-2,-2))
        }
        backgroundNotice=label(layout,"",12f).apply{
            setTextColor(ThemeTokens.warningText);visibility=View.GONE;minHeight=dp(48)
            setOnClickListener{showSettings("background")}
        }
        browserGuidance=label(layout,"Share files or text with a browser (https://getcroc.com). Start sharing below, then use Copy link or Show QR. Transfers here use public relays only.",14f).apply{
            val textAccent=ThemeTokens.accentText(accent)
            setTextColor(textAccent);setLinkTextColor(textAccent);visibility=View.GONE
            android.text.util.Linkify.addLinks(this,android.text.util.Linkify.WEB_URLS)
            movementMethod=android.text.method.LinkMovementMethod.getInstance()
        }
        browserExitButton=actionButton(layout,"Back",ButtonTone.GHOST,ButtonSize.SMALL,iconRes=R.drawable.ic_back){
            browserSend=false;quickActionReturn=null;quickActionTargetTab="";quickCrocRelayKeepLan=false
            if(AppSettings.isBasicProfile(this)){
                selectMode(AppSettings.defaultEngine(this))
            }
            updatePanels()
        }.apply{visibility=View.GONE}
        val engine=card(layout);enginePanel=engine;label(engine,"Transfer engine",12f)
        val enabledEngines=AppSettings.modes(this)
        temporaryEngine=(savedInstanceState?.getString("modeName")
            ?: current.optString("mode").takeIf{current.optString("status") in listOf("running","stopping")})
            ?.takeIf{it in EngineOptions.all && it !in enabledEngines}
        val engines=enabledEngines + listOfNotNull(temporaryEngine)
        val savedMode=savedInstanceState?.getString("modeName")
            ?: current.optString("mode").takeIf{current.optString("status") in listOf("running","stopping") || current.optBoolean("connectionRetained")}
        val initialMode=temporaryEngine ?: savedMode.takeIf{it in enabledEngines} ?: AppSettings.defaultEngine(this)
        val enginePicker=row(engine).apply{gravity=Gravity.CENTER_VERTICAL}
        mode=object:Spinner(this@MainActivity){
            override fun performClick():Boolean {
                if(!isEnabled)return true
                if(count<=1){
                    showTopToast("Only 1 engine is enabled. Enable others in Settings.")
                    return true
                }
                showEnginePickerSheet()
                return true
            }
        }.apply{
            adapter=spinnerAdapter(engines)
            enginePicker.addView(this,LinearLayout.LayoutParams(0,-2,1f))
        }
        infoButton(enginePicker,"About transfer engines",48,28){showEngineInfo()}
        mode.setSelection(engines.indexOf(initialMode))
        engineDescription=label(engine,"",12f).apply{setTextColor(ThemeTokens.textSecondary)}
        sendPanel=card(layout)
        contentSwitch=row(sendPanel).apply{(layoutParams as LinearLayout.LayoutParams).bottomMargin=dp(10)}
        filesChoice=button(contentSwitch,"Files"){
            if(sendKind!="files")clearSendSasToken()
            sendKind="files"
            if(AppSettings.isBasicProfile(this) && !browserSend){selectMode(AppSettings.defaultEngine(this))}
            updatePanels()
        }
        textChoice=button(contentSwitch,"Text"){
            if(sendKind!="text")clearSendSasToken()
            sendKind="text"
            if(AppSettings.isBasicProfile(this) && !browserSend){selectMode("Croc")}
            updatePanels()
        }.apply{(layoutParams as LinearLayout.LayoutParams).marginEnd=0}
        shareSwitchChip=button(sendPanel,""){
            if(!shareHasAlternate || sources.isEmpty() || shareAlternateText.isBlank())return@button
            clearSendSasToken()
            val textMode=selectedMode()=="Croc" && sendKind=="text"
            if(textMode){
                sendKind="files"
            } else {
                // Match acceptShare() and Quick Actions: selectMode("Croc")
                // enables Croc temporarily when it is hidden in Settings.
                selectMode("Croc")
                sendKind="text"
                if(message.text.isBlank())message.setText(shareAlternateText)
            }
            updatePanels()
        }.apply{
            textSize=12f
            visibility=View.GONE
            minHeight=dp(44)
            layoutParams=LinearLayout.LayoutParams(-2,-2).apply{bottomMargin=dp(8)}
        }
        fileSelectionPanel=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;sendPanel.addView(this)}
        emptyFileCard=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL
            gravity=Gravity.CENTER
            minimumHeight=dp(156)
            setPadding(dp(20),dp(24),dp(20),dp(24))
            val shape=android.graphics.drawable.GradientDrawable().apply{
                setColor(ThemeTokens.bgInput)
                cornerRadius=dp(16).toFloat()
                val dashedBorder=Color.argb(150,Color.red(ThemeTokens.textMuted),Color.green(ThemeTokens.textMuted),Color.blue(ThemeTokens.textMuted))
                setStroke(dp(1),dashedBorder,dp(6).toFloat(),dp(5).toFloat())
            }
            val rippleColor=if(ThemeTokens.isDark)Color.argb(36,255,255,255) else Color.argb(24,0,0,0)
            background=android.graphics.drawable.RippleDrawable(android.content.res.ColorStateList.valueOf(rippleColor),shape,shape)
            isClickable=true;isFocusable=true
            contentDescription="Add files, photos, or folders"
            addView(ImageView(this@MainActivity).apply{
                setImageResource(R.drawable.ic_send)
                imageTintList=tintOf(ThemeTokens.textSecondary)
                importantForAccessibility=View.IMPORTANT_FOR_ACCESSIBILITY_NO
            },LinearLayout.LayoutParams(dp(34),dp(34)).apply{bottomMargin=dp(12)})
            addView(TextView(this@MainActivity).apply{
                text="Tap to add files, photos, or folders"
                textSize=15f;setTextColor(ink);gravity=Gravity.CENTER
                setTypeface(typeface,android.graphics.Typeface.BOLD)
            })
            addView(TextView(this@MainActivity).apply{
                text="or use the button below"
                textSize=12.5f;setTextColor(ThemeTokens.textMuted);gravity=Gravity.CENTER
                setPadding(0,dp(4),0,0)
            })
            setSafeClick{showAddPayloadSheet()}
            fileSelectionPanel.addView(this,LinearLayout.LayoutParams(-1,-2).apply{bottomMargin=dp(10)})
        }
        selectionHeader=row(fileSelectionPanel).apply{
            gravity=Gravity.CENTER_VERTICAL
            visibility=View.GONE
            (layoutParams as LinearLayout.LayoutParams).bottomMargin=dp(4)
        }
        selection=TextView(this).apply{
            text="No files selected";textSize=14f;setTextColor(ThemeTokens.textSecondary)
            setTypeface(typeface,android.graphics.Typeface.BOLD)
        }
        selectionHeader.addView(selection,LinearLayout.LayoutParams(0,-2,1f))
        clearFiles=actionButton(selectionHeader,"Clear all",ButtonTone.DESTRUCTIVE,ButtonSize.LINK,iconRes=R.drawable.ic_trash){sources.clear();restartedNames.clear();clearShareAlternate();clearSendSasToken();if(!TransferService.isBusy() && !AppSettings.isBasicProfile(this))setVerifySasChecked(true,false);refreshSelection()}.apply{
            (layoutParams as LinearLayout.LayoutParams).marginEnd=0
        }
        selectionList=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;visibility=View.GONE;fileSelectionPanel.addView(this)}
        addFilesButton=actionButton(fileSelectionPanel,"Add",ButtonTone.SECONDARY,ButtonSize.STANDARD,iconRes=R.drawable.ic_add){showAddPayloadSheet()}.apply{
            setPadding(dp(22),paddingTop,dp(22),paddingBottom)
            (layoutParams as LinearLayout.LayoutParams).apply{
                width=LinearLayout.LayoutParams.WRAP_CONTENT
                gravity=Gravity.CENTER_HORIZONTAL
                topMargin=dp(2)
                bottomMargin=dp(10)
                marginEnd=0
            }
        }
        fun clearInputButton(parent:LinearLayout,description:String,gravity:Int,action:()->Unit)=
            ImageButton(this).apply{
                setImageResource(R.drawable.ic_close)
                imageTintList=tintOf(ThemeTokens.textSecondary)
                scaleType=ImageView.ScaleType.CENTER_INSIDE
                contentDescription=description
                background=rippleRounded(Color.TRANSPARENT,radiusDp=10,strokeColor=null)
                val pad=dp(11)
                setPadding(pad,pad,pad,pad)
                visibility=View.GONE
                val lp=LinearLayout.LayoutParams(dp(48),dp(48)).apply{
                    this.gravity=gravity
                    marginEnd=dp(4)
                    if(gravity==Gravity.TOP)topMargin=dp(4)
                }
                parent.addView(this,lp)
                setSafeClick(action=action)
            }
        fun fieldWithClear(parent:LinearLayout,hint:String,clearDescription:String,multiline:Boolean=false,action:()->Unit):Triple<LinearLayout,EditText,ImageButton>{
            val box=LinearLayout(this).apply{
                orientation=LinearLayout.HORIZONTAL
                isBaselineAligned=false
                gravity=if(multiline)Gravity.TOP else Gravity.CENTER_VERTICAL
                background=cardSurface(ThemeTokens.bgInput,radiusDp=ThemeTokens.INPUT_RADIUS_DP)
                parent.addView(this,LinearLayout.LayoutParams(-1,-2))
            }
            val field=EditText(this).apply{
                this.hint=hint;setTextColor(ink);setHintTextColor(ThemeTokens.textMuted);textSize=15f
                background=null
                if(multiline){
                    setSingleLine(false);minLines=5;maxLines=10;gravity=Gravity.TOP or Gravity.START
                    isVerticalScrollBarEnabled=true;scrollBarStyle=View.SCROLLBARS_INSIDE_INSET;overScrollMode=View.OVER_SCROLL_ALWAYS
                    setPadding(dp(12),dp(10),dp(4),dp(10))
                    setOnTouchListener{v,event->
                        if(canScrollVertically(-1) || canScrollVertically(1)){
                            when(event.actionMasked){
                                android.view.MotionEvent.ACTION_DOWN,
                                android.view.MotionEvent.ACTION_MOVE->v.parent?.requestDisallowInterceptTouchEvent(true)
                                android.view.MotionEvent.ACTION_UP,
                                android.view.MotionEvent.ACTION_CANCEL->v.parent?.requestDisallowInterceptTouchEvent(false)
                            }
                        }
                        false
                    }
                }
                else{
                    setSingleLine();gravity=Gravity.CENTER_VERTICAL
                    setPadding(dp(12),0,dp(4),0)
                }
            }
            box.addView(field,LinearLayout.LayoutParams(0,if(multiline)-2 else dp(52),1f))
            val clear=clearInputButton(box,clearDescription,if(multiline)Gravity.TOP else Gravity.CENTER_VERTICAL,action)
            return Triple(box,field,clear)
        }
        val (msgBox,msgInput,msgClear)=fieldWithClear(sendPanel,"Text to send","Clear text",multiline=true){clearShareAlternate();message.setText("");updateShareSwitchChip()}
        (msgBox.layoutParams as LinearLayout.LayoutParams).bottomMargin=dp(8)
        messageRow=msgBox;message=msgInput;clearText=msgClear
        message.setText(savedInstanceState?.getString("message") ?: "")
        basicCustomCodeToggle=actionButton(sendPanel,"Use a custom code",ButtonTone.GHOST,ButtonSize.SMALL){
            if(configurationLocked())return@actionButton
            basicCustomCodeExpanded=!basicCustomCodeExpanded
            basicCustomCodeToggle.jumpDrawablesToCurrentState()
            updatePanels()
            if(basicCustomCodeExpanded)sendCode.requestFocus() else sendCode.clearFocus()
        }.apply{
            val strokeColor=ThemeTokens.tone(ButtonTone.GHOST).stroke
            val insetY=dp(((ThemeTokens.MIN_TOUCH_TARGET_DP-32).coerceAtLeast(0))/2)
            fun pill(fill:Int)=android.graphics.drawable.GradientDrawable().apply{
                setColor(fill);cornerRadius=dp(ThemeTokens.PILL_RADIUS_DP).toFloat()
                if(strokeColor!=null)setStroke(dp(1),strokeColor)
            }
            val states=android.graphics.drawable.StateListDrawable().apply{
                addState(intArrayOf(android.R.attr.state_pressed),pill(if(ThemeTokens.isDark)Color.argb(30,255,255,255) else Color.argb(22,0,0,0)))
                addState(intArrayOf(),pill(Color.TRANSPARENT))
            }
            background=android.graphics.drawable.InsetDrawable(states,0,insetY,0,insetY)
            setPadding(dp(12),insetY,dp(12),insetY)
            visibility=View.GONE
            (layoutParams as LinearLayout.LayoutParams).apply{
                width=LinearLayout.LayoutParams.WRAP_CONTENT
                gravity=Gravity.START
                topMargin=dp(4)
                bottomMargin=dp(2)
                marginEnd=0
            }
        }
        val (sendCodeBox,sendCodeInput,sendCodeClear)=fieldWithClear(sendPanel,"Custom sharing code (optional)","Clear code"){
            clearSendSasToken();sendCode.setText("");AppSettings.setCode(this,selectedMode(),"")
        }
        sendCodeRow=sendCodeBox;sendCode=sendCodeInput;clearSendCode=sendCodeClear
        sendCode.inputType=android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS or android.text.InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
        sendCodeEsmChip=TextView(this).apply{
            text="-esm"
            typeface=android.graphics.Typeface.MONOSPACE
            textSize=12f
            setTextColor(ThemeTokens.textMuted)
            setPadding(dp(6),dp(2),dp(6),dp(2))
            background=android.graphics.drawable.GradientDrawable().apply{
                setColor(ThemeTokens.bgCardHover)
                cornerRadius=dp(6).toFloat()
                setStroke(dp(1),ThemeTokens.borderSubtle)
            }
            visibility=View.GONE
        }
        sendCodeBox.addView(sendCodeEsmChip,sendCodeBox.indexOfChild(sendCodeClear),LinearLayout.LayoutParams(-2,-2).apply{
            marginStart=dp(4);marginEnd=dp(4)
        })
        sendCodeHint=label(sendPanel,"",12f).apply{
            setTextColor(ThemeTokens.warningText);visibility=View.GONE
        }
        sendCode.watchText(onChanged={
            if(!updatingSendCodeUi){
                clearSendSasToken()
                sendCodeDirty=true
                handler.removeCallbacks(sendCodeSaveRunnable)
                handler.postDelayed(sendCodeSaveRunnable,400)
            }
        }){s->
            clearSendCode.visibility=if(sendCodeRow.visibility==View.VISIBLE && !s.isNullOrEmpty())View.VISIBLE else View.GONE
            updateSendCodeEsmChip()
            updateValidationAndPrimary()
        }
        sendCodeActions=row(sendPanel).apply{gravity=Gravity.CENTER_VERTICAL;(layoutParams as LinearLayout.LayoutParams).topMargin=dp(4);(layoutParams as LinearLayout.LayoutParams).bottomMargin=dp(2)}
        sendRecent=actionButton(sendCodeActions,"Recent codes",ButtonTone.GHOST,ButtonSize.SMALL,iconRes=R.drawable.ic_history){showRecent("send",sendCode)}.apply{(layoutParams as LinearLayout.LayoutParams).marginEnd=0}
        broadcastChoice=CheckBox(this).apply{
            text="Broadcast · keep sharing for multiple receivers";setTextColor(ink)
            buttonTintList=tintOf()
            isChecked=savedInstanceState?.getBoolean("broadcast") ?: if(current.optString("mode")=="Sendme" && current.optString("action")=="send" && current.optString("status") in listOf("running","stopping"))current.optBoolean("broadcast") else AppSettings.broadcast(this@MainActivity)
            setOnCheckedChangeListener{_,checked->
                if(!updatingBroadcastUi && !configurationLocked() && !AppSettings.isBasicProfile(this@MainActivity)){
                    AppSettings.setBroadcast(this@MainActivity,checked)
                    refreshPairingSendBar()
                }
            }
            sendPanel.addView(this)
        }
        verifySasSendChoice=sasCheckBox(sendPanel,isSend=true)
        sendRelayBadge=label(sendPanel,"",12f).apply{
            setTextColor(ThemeTokens.textSecondary);visibility=View.GONE
        }
        sendRelayOff=actionButton(sendPanel,"Turn off custom relay",ButtonTone.WARNING,ButtonSize.SMALL,iconRes=R.drawable.ic_close){turnOffCustomRelay()}.apply{visibility=View.GONE}
        receivePanel=card(layout)
        receiveInputTitle=label(receivePanel,"Enter the sender’s code",17f)
        val (receiveBox,receiveInput,receiveClear)=fieldWithClear(receivePanel,"Paste a code or Sendme ticket","Clear receive code"){code.setText("")}
        receiveCodeRow=receiveBox;code=receiveInput;clearReceiveCode=receiveClear
        code.inputType=android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS or android.text.InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
        code.imeOptions=android.view.inputmethod.EditorInfo.IME_ACTION_GO
        code.setOnEditorActionListener{_,actionId,_->
            if(actionId==android.view.inputmethod.EditorInfo.IME_ACTION_GO || actionId==android.view.inputmethod.EditorInfo.IME_ACTION_DONE){
                if(tab=="receive" && primary.isEnabled)primary.performClick()
                true
            } else false
        }
        receiveCodeHint=label(receivePanel,"",12f).apply{
            setTextColor(ThemeTokens.warningText);visibility=View.GONE
        }
        code.watchText{s->
            clearReceiveCode.visibility=if(s.isNullOrEmpty())View.GONE else View.VISIBLE
            if(s.isNullOrEmpty() || !applyingNormalizedInput)clearScannedLinkMeta()
            updateReceiveRelayNotice()
            updateValidationAndPrimary()
        }
        setCodePreservingMeta(if(savedInstanceState?.getString("modeName")==selectedMode())savedInstanceState.getString("code").orEmpty() else if(current.optString("action")=="receive" && current.optString("mode")==selectedMode() && current.optString("status")!="complete")receivedCodeText(current) else "")
        val receiveActions=wrappingActionRow(receivePanel)
        actionButton(receiveActions,"Paste",ButtonTone.SECONDARY,ButtonSize.STANDARD,iconRes=R.drawable.ic_copy){
            val clipboard=getSystemService(CLIPBOARD_SERVICE) as ClipboardManager
            val clip=clipboard.primaryClip
            val pasted=if(clip!=null && clip.itemCount>0)clip.getItemAt(0).coerceToText(this)?.toString().orEmpty() else ""
            if(pasted.isBlank()){
                showTopToast("Clipboard is empty",2_200L)
            } else {
                code.setText(pasted)
                normalizeInput()
            }
        }
        actionButton(receiveActions,"Scan QR",ButtonTone.INFO,ButtonSize.STANDARD,iconRes=R.drawable.ic_scan){scan()}.apply{(layoutParams as LinearLayout.LayoutParams).marginEnd=0}
        receiveRecent=actionButton(receivePanel,"Recent codes",ButtonTone.GHOST,ButtonSize.SMALL,iconRes=R.drawable.ic_history){showRecent("receive",code)}
        verifySasReceiveChoice=sasCheckBox(receivePanel,isSend=false)
        saveLocation=label(receivePanel,"",12f).apply{setTextColor(ThemeTokens.accentText(accent))}
        updateSaveLocation()
        receiveRelayBadge=label(receivePanel,"",12f).apply{
            setTextColor(ThemeTokens.textSecondary);visibility=View.GONE
        }
        receiveRelayOff=actionButton(receivePanel,"Turn off custom relay",ButtonTone.WARNING,ButtonSize.SMALL,iconRes=R.drawable.ic_close){turnOffCustomRelay()}.apply{visibility=View.GONE}
        pairingSendBar=card(layout).apply{visibility=View.GONE}
        val pairHeader=row(pairingSendBar).apply{gravity=Gravity.CENTER_VERTICAL}
        pairHeader.addView(TextView(this).apply{text="Send to device";textSize=14f;setTextColor(ink);setTypeface(typeface,android.graphics.Typeface.BOLD)},LinearLayout.LayoutParams(0,-2,1f))
        pairingSendPairButton=actionButton(pairHeader,"Pair",ButtonTone.INFO,ButtonSize.SMALL,iconRes=R.drawable.ic_qr){openPairHostDialog()}
        pairingSendList=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;pairingSendBar.addView(this)}
        transferEmpty=label(layout,"No active or recent transfer").apply{setTextColor(ThemeTokens.textSecondary);visibility=View.GONE}
        transferPanel=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL;visibility=View.GONE
            applySubtleAppearTransition(this)
            layout.addView(this,LinearLayout.LayoutParams(-1,-2))
        }
        val transfer=card(transferPanel);transferCard=transfer
        transferDirection=label(transfer,"",12f).apply{setTextColor(ThemeTokens.textSecondary)}
        status=label(transfer,"",20f).apply{setTextIsSelectable(true)}
        route=label(transfer,"",12f).apply{setTextColor(ThemeTokens.textMuted)}
        peerVpnBadge=label(transfer,"",12f).apply{
            setTextColor(ThemeTokens.warningText);visibility=View.GONE
        }
        ticketCard=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL
            setPadding(dp(16),dp(12),dp(16),dp(12))
            background=android.graphics.drawable.GradientDrawable().apply{
                setColor(ThemeTokens.bgInput)
                cornerRadius=dp(12).toFloat()
                setStroke(dp(1.5f.toInt().coerceAtLeast(2)),accent)
            }
            visibility=View.GONE
            isClickable=true;isFocusable=true
            setSafeClick("Sharing has ended"){
                val s=TransferService.state(this@MainActivity)
                val browser=s.optString("mode")=="Croc" && s.optBoolean("browserSend")
                val value=if(browser)browserShareUrl(s) else shareValue(s)
                if(value.isNotEmpty()){
                    performHaptic(confirm=true)
                    val isLong=value.length>64 && !browser
                    val toastMsg=if(browser)"Link copied" else if(isLong && !AppSettings.isBasicProfile(this@MainActivity))"Ticket copied" else "Code copied"
                    copyTextToClipboard("DataBeam",value,toastMsg)
                }
            }
            transfer.addView(this,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(8);bottomMargin=dp(4)})
        }
        ticketCaption=label(ticketCard,"Share this code",12f).apply{
            setTypeface(typeface,android.graphics.Typeface.BOLD)
            setTextColor(ThemeTokens.accentText(accent))
        }
        ticket=label(ticketCard,"").apply{
            setTextIsSelectable(false)
            typeface=android.graphics.Typeface.MONOSPACE
            textSize=22f
            letterSpacing=0.04f
            gravity=Gravity.CENTER_HORIZONTAL
            setTextColor(ink)
            setPadding(0,dp(6),0,dp(4))
        }
        esmCodeNote=label(ticketCard,"Only works with DataBeam apps · tap to copy",11.5f).apply{
            gravity=Gravity.CENTER_HORIZONTAL
            setTextColor(ThemeTokens.textMuted);visibility=View.GONE
        }
        sharing=wrappingActionRow(transfer)
        copyCode=actionButton(sharing,"Copy code",ButtonTone.PRIMARY,ButtonSize.STANDARD,iconRes=R.drawable.ic_copy){
            val value=shareValue()
            if(value.isNotEmpty()){
                performHaptic(confirm=true)
                val isLong=value.length>64 && !value.startsWith("http")
                copyTextToClipboard("DataBeam",value,if(isLong && !AppSettings.isBasicProfile(this))"Ticket copied" else "Code copied")
            }
        }
        copyBrowserLink=actionButton(sharing,"Copy link",ButtonTone.PRIMARY,ButtonSize.STANDARD,iconRes=R.drawable.ic_globe){
            performHaptic(confirm=true)
            copyTextToClipboard("DataBeam link",browserShareUrl(),"Browser link copied")
        }.apply{visibility=View.GONE}
        shareCode=actionButton(sharing,"Share",ButtonTone.SECONDARY,ButtonSize.STANDARD,iconRes=R.drawable.ic_send){
            val s=TransferService.state(this)
            val browser=s.optString("mode")=="Croc" && s.optBoolean("browserSend")
            val value=if(browser)browserShareUrl(s) else shareValue(s)
            if(value.isNotEmpty()){
                val sendIntent=Intent(Intent.ACTION_SEND).apply{
                    type="text/plain"
                    putExtra(Intent.EXTRA_TEXT,value)
                }
                startActivity(Intent.createChooser(sendIntent,if(browser)"Share browser link" else "Share transfer code"))
            }
        }
        actionButton(sharing,"Show QR",ButtonTone.SECONDARY,ButtonSize.STANDARD,iconRes=R.drawable.ic_qr){showQr()}.apply{(layoutParams as LinearLayout.LayoutParams).marginEnd=0}
        sendToPairedDevice=actionButton(transfer,"Send to device",ButtonTone.INFO,ButtonSize.STANDARD,iconRes=R.drawable.ic_devices){openActiveOfferPeerPicker()}.apply{visibility=View.GONE}
        detail=label(transfer,"").apply{setTextColor(ThemeTokens.textSecondary)}
        bar=ProgressBar(this,null,android.R.attr.progressBarStyleHorizontal).apply{max=1000;transfer.addView(this,LinearLayout.LayoutParams(-1,dp(8)))}
        relayNotice=label(transfer,"").apply{setTextColor(ThemeTokens.warningText)}
        pause=actionButton(transfer,"Pause",ButtonTone.WARNING,ButtonSize.STANDARD,iconRes=R.drawable.ic_stop){pendingBasicCrocSwitch=null;pendingBasicCrocSwitchToast="Trying backup route…";startService(Intent(this,TransferService::class.java).setAction(if(TransferService.state(this).optString("action")=="receive")"pause" else "stop"))}
        resumeButton=actionButton(transfer,"Resume",ButtonTone.PRIMARY,ButtonSize.STANDARD,iconRes=R.drawable.ic_receive){showResume()}
        resend=actionButton(transfer,"Resend",ButtonTone.PRIMARY,ButtonSize.STANDARD,iconRes=R.drawable.ic_send){restoreSendPayload()}
        openReceived=actionButton(transfer,"Open folder",ButtonTone.SUCCESS,ButtonSize.STANDARD,iconRes=R.drawable.ic_folder){openReceivedFolder()}
        endPaused=actionButton(transfer,"End transfer",ButtonTone.DESTRUCTIVE,ButtonSize.STANDARD,iconRes=R.drawable.ic_stop){pendingCrocRestartId="";pendingBasicCrocSwitch=null;pendingBasicCrocSwitchToast="Trying backup route…";pairingState.clearActivePairedOffer();pairingState.discardPendingReplacement();startService(Intent(this,TransferService::class.java).setAction("stop"))}
        newTransfer=actionButton(transfer,"Clear transfer card",ButtonTone.LINK,ButtonSize.LINK){val saved=TransferService.state(this);require(saved.optString("status") !in listOf("running","stopping") && !saved.optBoolean("connectionRetained")){"End the current transfer first"};pendingCrocRestartId="";pendingBasicCrocSwitch=null;pendingBasicCrocSwitchToast="Trying backup route…";browserSend=false;quickActionReturn=null;quickActionTargetTab="";quickCrocRelayKeepLan=false;setBroadcastCheckedQuietly(false);if(AppSettings.isBasicProfile(this)){sendKind="files";selectMode(AppSettings.defaultEngine(this))};pairingState.clearSentPairedOffers();pairingState.clearActivePairedOffer();pairingState.discardPendingReplacement();inlineTransferDismissedSession="";TransferService.clearState(this,sync=false);previous="";renderedSession="";code.setText("");render()}
        clearTransferNote=label(transfer,"Clears this card. Saved files and history remain.",12f).apply{setTextColor(ThemeTokens.textMuted)}
        basicTransferActions=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL;visibility=View.GONE
            applySubtleAppearTransition(this)
            transferPanel.addView(this,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(4)})
        }
        sendmeFallback=actionButton(transfer,"Use Sendme instead",ButtonTone.INFO,ButtonSize.SMALL,iconRes=R.drawable.ic_globe){selectMode("Sendme");code.setText("");alert("Sendme selected. Ask the sender for its ticket, or select files and tap Share files.")}
        crocFallback=actionButton(transfer,"Use Croc instead",ButtonTone.INFO,ButtonSize.SMALL,iconRes=R.drawable.ic_send){selectMode("Croc");code.setText("");alert("Croc selected. Ask the sender for a Croc code and enter it to receive.")}
        tryWithEsmHint=label(transfer,"If the sender used DataBeam Basic, try adding -esm.",12f).apply{
            setTextColor(ThemeTokens.textMuted);visibility=View.GONE
        }
        tryWithEsmButton=actionButton(transfer,"Try with -esm",ButtonTone.INFO,ButtonSize.SMALL,iconRes=R.drawable.ic_receive){
            val raw=TransferService.state(this).optString("code").ifEmpty{code.text.toString().trim()}
            if(raw.isNotEmpty()){
                val nextCode=QrSharing.newEasySendMeCode(raw)
                selectMode("EasySendMe")
                setCodePreservingMeta(nextCode)
                launch("receive",bypassEasyCache=true)
            }
        }.apply{visibility=View.GONE}
        freeSpaceButton=actionButton(transfer,"Free up space",ButtonTone.WARNING,ButtonSize.SMALL,iconRes=R.drawable.ic_trash){showStorageCleanup(true)}.apply{visibility=View.GONE}
        slowRelayCard=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL
            setPadding(dp(12),dp(10),dp(12),dp(10))
            background=cardSurface(ThemeTokens.warningFill,radiusDp=10)
            visibility=View.GONE
            transfer.addView(this,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(8)})
        }
        slowRelayText=TextView(this).apply{
            text="Transfer is slow on this connection."
            textSize=13f;setTextColor(ThemeTokens.warningText)
            slowRelayCard.addView(this,LinearLayout.LayoutParams(-1,-2).apply{bottomMargin=dp(6)})
        }
        slowRelayButton=actionButton(slowRelayCard,"Try faster route",ButtonTone.WARNING,ButtonSize.SMALL,iconRes=R.drawable.ic_send){
            triggerBasicCrocSwitch(TransferService.state(this))
        }.apply{(layoutParams as LinearLayout.LayoutParams).marginEnd=0}
        receivedTextTitle=label(transfer,"Received text",12f)
        receivedText=label(transfer,"").apply{setTextIsSelectable(true)}
        copyReceivedText=actionButton(transfer,"Copy text",ButtonTone.SUCCESS,ButtonSize.SMALL,iconRes=R.drawable.ic_copy){
            copyTextToClipboard("Received text",receivedText.text.toString())
        }
        receiveTextTicket=actionButton(transfer,"Receive with Sendme",ButtonTone.PRIMARY,ButtonSize.STANDARD,iconRes=R.drawable.ic_receive){
            require(detectedTextTicket.isNotEmpty()){"No valid Sendme ticket in this text"}
            val value=detectedTextTicket
            selectMode("Sendme");selectTab("receive");code.setText(value);launch("receive")
        }
        historyPanel=card(layout).apply{visibility=View.GONE}
        val historyTabsRow=row(historyPanel)
        historyReceiveTab=button(historyTabsRow,"Receive"){historyDirection="receive";renderedHistorySignature="";refreshHistoryPanel(true)}
        historySendTab=button(historyTabsRow,"Send"){historyDirection="send";renderedHistorySignature="";refreshHistoryPanel(true)}
        val historyFiltersRow=row(historyPanel).apply{(layoutParams as LinearLayout.LayoutParams).topMargin=dp(8)}
        this.historyFiltersRow=historyFiltersRow
        fun filterSpinner(labels:List<String>,onSelect:(Int)->Unit)=Spinner(this).apply{
            adapter=spinnerAdapter(labels)
            styleSpinnerPopup(this)
            background=filterSpinnerBackground()
            minimumHeight=dp(44)
            setPadding(dp(12),dp(6),dp(30),dp(6))
            onItemSelected{pos->onSelect(pos);renderedHistorySignature="";refreshHistoryPanel(true)}
        }
        historyStatusSpinner=filterSpinner(HistoryStatusFilter.entries.map{it.label}){historyStatusFilter=HistoryStatusFilter.entries[it]}
        historyEngineSpinner=filterSpinner(HistoryEngineFilter.entries.map{it.label}){historyEngineFilter=HistoryEngineFilter.entries[it]}
        historyFiltersRow.addView(historyStatusSpinner,LinearLayout.LayoutParams(0,-2,1f).apply{marginEnd=dp(6)})
        historyFiltersRow.addView(historyEngineSpinner,LinearLayout.LayoutParams(0,-2,1f))
        historyClearCompleted=actionButton(historyPanel,"Clear completed",ButtonTone.DESTRUCTIVE,ButtonSize.SMALL,iconRes=R.drawable.ic_trash){
            check(!TransferService.isBusy()){"Finish the active transfer first"}
            val direction=historyDirection
            val prompt=if(direction=="send")"Remove all completed outgoing history entries? Your source files will stay." else "Remove all completed incoming history entries? Saved files will stay."
            confirmAsyncAction(prompt,"Clear","Could not clear history",{TransferCleanup.clearCompleted(this,direction)}){refreshHistoryPanel(true);render()}
        }.apply{visibility=View.GONE}
        historyEmpty=label(historyPanel,"").apply{setTextColor(ThemeTokens.textSecondary);visibility=View.GONE}
        historyList=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL
            historyPanel.addView(this,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(8)})
        }
        settingsPanel=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL;visibility=View.GONE
            layout.addView(this,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(6)})
        }
        troubleshootButton=Button(this).apply{
            stateListAnimator=null;elevation=0f;translationZ=0f
            text="?";textSize=20f;isAllCaps=false;setTextColor(ThemeTokens.textSecondary);setPadding(0,0,0,0);background=rippleRounded(ThemeTokens.bgCard,radiusDp=ThemeTokens.BUTTON_RADIUS_DP,strokeColor=ThemeTokens.borderSubtle);contentDescription="Troubleshoot"
            help.addView(this,FrameLayout.LayoutParams(-1,-1))
            setOnClickListener{
                openExternalUrl(TroubleshootNews.GUIDE_URL,"Could not open troubleshooting guidance"){
                    TroubleshootNews.markRead(this@MainActivity);updateTroubleshootBadge()
                }
            }
        }
        troubleshootBadge=View(this).apply{
            background=rounded(accent);visibility=View.GONE;elevation=dp(4).toFloat();importantForAccessibility=View.IMPORTANT_FOR_ACCESSIBILITY_NO
            help.addView(this,FrameLayout.LayoutParams(dp(9),dp(9),Gravity.TOP or Gravity.END).apply{topMargin=dp(5);marginEnd=dp(5)})
        }
        footer=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL;setBackgroundColor(ThemeTokens.bgPanel)
            setPadding(dp(12),dp(6),dp(12),dp(10))
            screen.addView(this,LinearLayout.LayoutParams(-1,-2))
        }
        primary=actionButton(footer,"Share files",ButtonTone.PRIMARY,ButtonSize.HERO){launch(tab)}
        val navigation=row(footer).apply{
            background=cardSurface(ThemeTokens.bgCard,radiusDp=ThemeTokens.CARD_RADIUS_DP)
            setPadding(dp(4),dp(4),dp(4),dp(4))
            (layoutParams as LinearLayout.LayoutParams).topMargin=dp(8)
        }
        for((page,title) in listOf(
                "send" to "Send","receive" to "Receive","transfer" to "Transfer",
                "history" to "History","settings" to "Settings")){
            navigationTabs[page]=button(navigation,title){
                when(page){
                    "history"->openTransferHistory(if(tab=="send")"send" else "receive")
                    "settings"->showSettings()
                    "send"->{
                        if(AppSettings.isBasicProfile(this) && !TransferService.isBusy() &&
                            !panelConfigurationLocked() && quickActionReturn==null &&
                            !browserSend && sendKind=="files"
                        ){
                            setBroadcastCheckedQuietly(false)
                            selectMode(AppSettings.defaultEngine(this))
                        }
                        selectTab(page)
                    }
                    else->selectTab(page)
                }
            }.apply{
                layoutParams=LinearLayout.LayoutParams(0,dp(60),1f)
                textSize=11.5f;gravity=Gravity.CENTER
                setPadding(0,dp(7),0,dp(6))
                setCompoundDrawablesWithIntrinsicBounds(null,navTabIcon(page),null,null)
                compoundDrawablePadding=dp(3)
                contentDescription=title
            }
        }
        updateTroubleshootBadge()
        updateAppUpdateBadge()
        savedInstanceState?.getStringArrayList("sources")?.forEach{sources.add(Uri.parse(it))}
        if((savedInstanceState==null || (sources.isEmpty() && current.optString("status") in listOf("running","stopping"))) && current.optString("action")=="send" && current.optString("id").isNotEmpty() && current.optString("status") in listOf("running","stopping")){
            val uris=current.optJSONArray("uris");val paths=current.optJSONArray("paths")
            if(uris!=null && uris.length()>0)for(i in 0 until uris.length()){
                val uri=Uri.parse(uris.getString(i));sources.add(uri)
                if(paths?.length()==uris.length())restartedNames[uri]=File(paths.getString(i)).name
            } else if(paths!=null)for(i in 0 until paths.length())sources.add(Uri.fromFile(File(paths.getString(i))))
            if(current.optString("mode")=="Croc" && current.optString("text").isNotEmpty()){sendKind="text";message.setText(current.getString("text"))}
        }
        mode.onItemSelected{
            if(temporaryEngine!=null && selectedMode() in AppSettings.modes(this@MainActivity)){
                selectMode(selectedMode())
            }
            updatePanels()
        }
        message.watchText(onChanged={clearSendSasToken();updatePrimaryLabel()}){s->
            clearText.visibility=if(selectedMode()=="Croc" && sendKind=="text" && !s.isNullOrEmpty())View.VISIBLE else View.GONE
        }
        savedInstanceState?.getString("autoCrocFallbackSession")?.let{autoCrocFallbackSession=it}
        savedInstanceState?.getString("quickActionTargetTab")?.let{quickActionTargetTab=it}
        savedInstanceState?.getString("historyDirection")?.let{historyDirection=it}
        savedInstanceState?.getString("historyStatusFilter")?.let{name->
            historyStatusFilter=HistoryStatusFilter.entries.firstOrNull{it.name==name} ?: HistoryStatusFilter.All
            historyStatusSpinner.setSelection(historyStatusFilter.ordinal)
        }
        savedInstanceState?.getString("historyEngineFilter")?.let{name->
            historyEngineFilter=HistoryEngineFilter.entries.firstOrNull{it.name==name} ?: HistoryEngineFilter.All
            historyEngineSpinner.setSelection(historyEngineFilter.ordinal)
        }
        if(savedInstanceState==null)acceptShare(intent)
        refreshSelection()
        if(tab=="settings")showSettings() else selectTab(tab)
        lockConfiguration(configurationLocked())
        savedInstanceState?.getString("scannedPeerVpnCode")?.let{scannedPeerVpnCode=it}
        savedInstanceState?.getString("scannedPakeCode")?.let{scannedPakeCode=it}
        savedInstanceState?.getString("scannedPakeMode")?.let{scannedPakeMode=it}
        savedInstanceState?.getString("scannedRelayCode")?.let{scannedRelayCode=it}
        savedInstanceState?.getString("scannedRelay")?.let{scannedRelay=it}
        scannedRelayFromBrowser=savedInstanceState?.getBoolean("scannedRelayFromBrowser") ?: false
        savedInstanceState?.getString("pendingCrocRestartId")?.let{pendingCrocRestartId=it}
        openStorageCleanupWhenIdle=savedInstanceState?.getBoolean("openStorageCleanupWhenIdle") ?: false
        savedInstanceState?.getString("crocHistoryId")?.let{id->
            if(!TransferService.isBusy())TransferCleanup.crocReceiveHistory(this).firstOrNull{it.optString("id")==id}?.let{
                showCrocResume(it,savedInstanceState.getString("crocHistoryCode"))
            }
        }
        if(savedInstanceState?.getBoolean("reconnectDialogOpen")==true && !TransferService.isBusy()){
            runCatching{resume(true,savedInstanceState.getString("reconnectInputText"))}
        }
        if(AppSettings.hasChosenProfile(this))promptNotificationsIfNeeded()
        updateBackgroundStatus()
        if(compatCleared)showTopToast("Cleared previous transfers and partials after an incompatible update.")
    }
    private fun validateShortCode(selected:String,raw:String,isSend:Boolean,basic:Boolean=false):String? {
        if(raw.isEmpty())return null
        return if(selected=="Croc") {
            when {
                isSend && raw.endsWith("-esm",ignoreCase=true)->if(basic)"Choose a code that doesn't end with -esm." else "Choose a Croc code that ends with something other than -esm."
                raw.codePointCount(0,raw.length)<7->if(basic)"Use at least 7 characters." else if(isSend)"Custom Croc code must be at least 7 characters." else "Croc code must be at least 7 characters."
                else->null
            }
        } else {
            val normalized=QrSharing.newEasySendMeCode(raw)
            if(QrSharing.easySendMeCode(normalized)==null){
                if(basic && isSend)"Use at least 7 characters with no spaces." else if(isSend)"EasySendMe code must be at least 7 characters (and no spaces)." else "Code must be at least 7 characters (before -esm) with no spaces."
            } else null
        }
    }
    internal fun sendCodeValidationError():String? {
        val isBasic=AppSettings.isBasicProfile(this)
        if(isBasic && !basicCustomCodeExpanded)return null
        val selected=selectedMode()
        if(selected=="Sendme" || (selected=="Croc" && browserSend))return null
        return validateShortCode(selected,sendCode.text.toString().trim(),isSend=true,basic=isBasic)
    }
    private fun receiveCodeValidationError():String? {
        val raw=code.text.toString().trim()
        val isBasic=AppSettings.isBasicProfile(this)
        if(Regex("""(^|\s)--(relay|pass)(\s|=|$)""").containsMatchIn(raw)){
            return if(isBasic)"Custom relay commands aren't supported here. Switch to Advanced mode in Settings."
                else "Custom relay CLI commands aren't supported here. Add the relay in Settings -> Relays."
        }
        if(isBasic){
            if(raw.isEmpty() || QrSharing.looksLikeLink(raw) || (raw.startsWith("blob") && NativeBridge.hash(raw).isNotEmpty()))return null
            val looksValid=QrSharing.easySendMeCode(raw)!=null || (!raw.endsWith("-esm",ignoreCase=true) && raw.codePointCount(0,raw.length)>=7)
            return if(looksValid)null else "Enter a valid code."
        }
        val selected=selectedMode()
        if(selected !in listOf("Croc","EasySendMe"))return null
        if(QrSharing.looksLikeLink(raw))return null
        return validateShortCode(selected,raw,isSend=false)
    }
    internal fun sendPayloadReady():Boolean =
        if(selectedMode()=="Croc" && sendKind=="text") message.text.isNotBlank() else sources.isNotEmpty()
    internal fun isSendReady():Boolean =
        sendCodeValidationError()==null && sendPayloadReady()
    private fun updateSendCodeEsmChip(){
        if(!::sendCodeEsmChip.isInitialized || !::sendCodeRow.isInitialized)return
        val raw=sendCode.text.toString().trim()
        val show=sendCodeRow.visibility==View.VISIBLE &&
            selectedMode()=="EasySendMe" &&
            raw.isNotEmpty() &&
            !raw.endsWith("-esm",ignoreCase=true)
        sendCodeEsmChip.visibility=if(show)View.VISIBLE else View.GONE
    }
    private fun updateValidationAndPrimary(state:JSONObject?=null){
        if(!::primary.isInitialized)return
        val sendErr=sendCodeValidationError()
        val recvErr=receiveCodeValidationError()
        if(::sendCodeHint.isInitialized){
            sendCodeHint.text=sendErr.orEmpty()
            sendCodeHint.visibility=if(tab=="send" && sendErr!=null)View.VISIBLE else View.GONE
        }
        if(::receiveCodeHint.isInitialized){
            receiveCodeHint.text=recvErr.orEmpty()
            receiveCodeHint.visibility=if(tab=="receive" && recvErr!=null)View.VISIBLE else View.GONE
        }
        val locked=if(state!=null)configurationLocked(state) else configurationLocked()
        val panelLocked=if(state!=null)panelConfigurationLocked(state) else panelConfigurationLocked()
        val sendMissingPayload=tab=="send" && !sendPayloadReady()
        val recvEmpty=tab=="receive" && code.text.isNullOrBlank()
        val blocked=(tab=="send" && sendErr!=null) || (tab=="receive" && recvErr!=null)
        primary.isEnabled=!panelLocked && !blocked && !sendMissingPayload && !recvEmpty
        primary.alpha=1f
        applyPrimaryButtonStyle()
        if(tab=="send" && !panelLocked){
            val blockKey="${sendErr==null}:${!sendMissingPayload}"
            if(lastPairingBlockKey!=blockKey){
                refreshPairingSendBar()
            }
        }
        if(panelLocked && !locked){
            updateQuickEdgeVisibility()
        }
    }
    private fun updatePrimaryLabel(){
        if(::primary.isInitialized){
            val isBasic=AppSettings.isBasicProfile(this)
            val hideForInlineCard=isBasic && isInlineTransferVisible()
            primary.visibility=if(tab in listOf("send","receive") && !hideForInlineCard)View.VISIBLE else View.GONE
            primary.text=if(isBasic){
                if(tab=="receive")"Receive" else "Send"
            }else{
                if(tab=="receive")"Start download" else if(selectedMode()=="Croc" && sendKind=="text")"Share text" else "Share files"
            }
            updateValidationAndPrimary()
        }
    }
    internal fun isInlineTransferVisible(state:JSONObject=TransferService.state(this)):Boolean {
        if(!AppSettings.isBasicProfile(this) || !hasTransferCard || tab !in listOf("send","receive"))return false
        val id=state.optString("id")
        if(id.isEmpty() || id==inlineTransferDismissedSession)return false
        val statusVal=state.optString("status")
        return state.optString("action")==tab && statusVal in listOf("running","stopping","paused","interrupted","complete")
    }
    internal fun configurationLocked(state:JSONObject=TransferService.state(this))=cleanupBusy || pendingStartId.isNotEmpty() || state.optString("status") in listOf("running","stopping")
    internal fun panelConfigurationLocked(state:JSONObject=TransferService.state(this))=configurationLocked(state) || state.optBoolean("connectionRetained")
    private fun enableTree(view:View,enabled:Boolean){
        view.isEnabled=enabled
        if(view is ViewGroup)for(index in 0 until view.childCount)enableTree(view.getChildAt(index),enabled)
    }
    private fun setSendCodeQuietly(value:String){
        updatingSendCodeUi=true
        try{sendCode.setText(value)}finally{updatingSendCodeUi=false}
    }
    internal fun clearSendSasToken(){activeSendSasToken=""}
    internal fun clearSavedSasToken(action:String){
        val saved=TransferService.state(this)
        if(saved.optString("action")==action && saved.has("crocSasResumeToken")){
            saved.remove("crocSasResumeToken")
            TransferService.saveState(this,saved)
            previous=""
        }
    }
    internal fun setVerifySasChecked(send:Boolean,checked:Boolean,persist:Boolean=true){
        updatingVerifySasUi=true
        try{
            if(send)verifySasSendChoice.isChecked=checked else verifySasReceiveChoice.isChecked=checked
        }finally{updatingVerifySasUi=false}
        if(persist)AppSettings.setVerifySas(this,if(send)"send" else "receive",checked)
    }
    private var lastAppliedLocked:Boolean?=null
    private var lastAppliedPanelLocked:Boolean?=null
    internal fun lockConfiguration(locked:Boolean,state:JSONObject?=null,force:Boolean=false){
        val currentState=state ?: TransferService.state(this)
        val panelLocked=locked || currentState.optBoolean("connectionRetained")
        // The panel tree-walk is pure churn when the locked state did not
        // change (constant during a running transfer); validation still runs.
        // Rebuilt screens (e.g. showSettings) pass force=true.
        if(!force && lastAppliedLocked==locked && lastAppliedPanelLocked==panelLocked){updateValidationAndPrimary(currentState);return}
        lastAppliedLocked=locked
        lastAppliedPanelLocked=panelLocked
        quickEdgeHandle.isEnabled=!locked
        updateQuickEdgeVisibility()
        quickBack.isEnabled=!panelLocked;quickBack.alpha=if(panelLocked).45f else 1f
        for(panel in listOf(enginePanel,sendPanel,receivePanel)){enableTree(panel,!panelLocked);panel.alpha=if(panelLocked).55f else 1f}
        refreshPairingSendBar()
        updateValidationAndPrimary(currentState)
        settingsConfiguration.forEach{enableTree(it,!panelLocked);it.alpha=if(panelLocked).45f else 1f}
        val canChangeEngines=!locked && !TransferService.isBusy()
        verifySasSendChoice.isEnabled=canChangeEngines
        verifySasReceiveChoice.isEnabled=canChangeEngines
        listOfNotNull(sendmeEngineToggle,crocEngineToggle,easySendMeEngineToggle).forEach{it.isEnabled=canChangeEngines;it.alpha=if(canChangeEngines)1f else .45f}
        defaultEngineButton?.let{it.isEnabled=canChangeEngines;it.alpha=if(canChangeEngines)1f else .45f}
    }
    private fun sourceName(uri:Uri):String=restartedNames.getOrPut(uri) {
        runCatching{
            if(uri.scheme=="file")File(uri.path.orEmpty()).name else {
                val document=if(android.provider.DocumentsContract.isTreeUri(uri))Storage.treeRoot(uri) else uri
                Storage.name(this,document)
            }
        }.getOrElse{uri.lastPathSegment?.substringAfterLast('/') ?: "Selected item"}
    }
    private fun refreshSelection(){
        val empty=sources.isEmpty()
        if(::emptyFileCard.isInitialized)emptyFileCard.visibility=if(empty)View.VISIBLE else View.GONE
        if(::selectionHeader.isInitialized)selectionHeader.visibility=if(empty)View.GONE else View.VISIBLE
        selectionList.visibility=if(empty)View.GONE else View.VISIBLE
        clearFiles.visibility=if(empty)View.GONE else View.VISIBLE
        selection.text=if(empty)"No files selected" else "${sources.size} ${if(sources.size==1)"item" else "items"} selected"
        selectionList.removeAllViews()
        sources.forEach{uri->
            val name=sourceName(uri)
            val row=LinearLayout(this).apply{orientation=LinearLayout.HORIZONTAL;gravity=Gravity.CENTER_VERTICAL}
            row.addView(TextView(this).apply{text=name;setTextColor(ink);textSize=14f;maxLines=3;setPadding(0,dp(6),dp(8),dp(6))},LinearLayout.LayoutParams(0,-2,1f))
            compactSymbolButton(row,"Remove $name",22f,ThemeTokens.accentText(accent),28,LinearLayout.LayoutParams(dp(48),dp(48))){
                if(!panelConfigurationLocked() && sources.remove(uri)){
                    clearSendSasToken();shareAttachmentMimes.remove(uri.toString())
                    if(sources.isEmpty())clearShareAlternate()
                    refreshSelection()
                }
            }
            selectionList.addView(row,LinearLayout.LayoutParams(-1,-2).apply{bottomMargin=dp(6)})
        }
        enableTree(selectionList,!panelConfigurationLocked())
        updateShareSwitchChip()
        updateValidationAndPrimary()
    }
    private fun clearShareAlternate(){
        shareHasAlternate=false
        shareAlternateText=""
        shareAttachmentMimes.clear()
    }
    private fun updateShareSwitchChip(){
        if(!::shareSwitchChip.isInitialized || !::mode.isInitialized)return
        val textMode=selectedMode()=="Croc" && sendKind=="text"
        val showShareSwitch=shareHasAlternate && sources.isNotEmpty() && shareAlternateText.isNotBlank()
        shareSwitchChip.visibility=if(showShareSwitch)View.VISIBLE else View.GONE
        if(showShareSwitch){
            val attachments=sources.map{uri->
                SharePayloadParser.Attachment(uri.toString(),shareAttachmentMimes[uri.toString()])
            }
            shareSwitchChip.text=SharePayloadParser.switchLabel(if(textMode)"text" else "files",attachments,shareAlternateText)
        }
    }
    private fun showRecent(action:String,target:EditText){
        val selected=selectedMode();val recent=AppSettings.recent(this,selected,action)
        AlertDialog.Builder(this).setTitle("Recent $selected codes")
            .setItems(recent.toTypedArray()){_,index->target.setText(recent[index])}
            .setNegativeButton("Cancel",null).setNeutralButton("Clear history"){_,_->AppSettings.clearRecent(this,selected,action);updatePanels()}.show()
    }
    internal fun unrestricted()=(getSystemService(POWER_SERVICE) as PowerManager).isIgnoringBatteryOptimizations(packageName)
    private fun notificationsEnabled():Boolean {
        val manager=getSystemService(NotificationManager::class.java)
        return manager.areNotificationsEnabled() && manager.getNotificationChannel(TransferService.CHANNEL)?.importance!=NotificationManager.IMPORTANCE_NONE
    }
    private fun notificationsAllowed():Boolean {
        if(Build.VERSION.SDK_INT>=33 && checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)!=android.content.pm.PackageManager.PERMISSION_GRANTED)return false
        return notificationsEnabled()
    }
    private fun requestNotificationsAccess(){
        if(Build.VERSION.SDK_INT>=33 && checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)!=android.content.pm.PackageManager.PERMISSION_GRANTED){
            val permissions=getSharedPreferences("permissions",0)
            if(!permissions.getBoolean("notificationsAsked",false) || shouldShowRequestPermissionRationale(android.Manifest.permission.POST_NOTIFICATIONS)){
                permissions.edit().putBoolean("notificationsAsked",true).apply()
                notificationPermission.launch(android.Manifest.permission.POST_NOTIFICATIONS)
                return
            }
        }
        val settings=Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(android.provider.Settings.EXTRA_APP_PACKAGE,packageName)
        runCatching{startActivity(settings)}.onFailure{
            startActivity(Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,Uri.parse("package:$packageName")))
        }
    }
    internal fun updateBackgroundStatus(){
        val chosen=AppSettings.hasChosenProfile(this)
        val battery=unrestricted();val notifications=notificationsAllowed()
        val isBasic=AppSettings.isBasicProfile(this)
        if(::onboardingGate.isInitialized){
            onboardingGate.visibility=if(!chosen)View.VISIBLE else View.GONE
        }
        if(::notificationGateMessage.isInitialized){
            notificationGateMessage.text=if(isBasic)
                "Allow notifications so transfers keep running and show progress."
            else
                "DataBeam needs notifications enabled to keep transfers running reliably and show progress. Enable notifications to use this app."
        }
        if(::screenScroll.isInitialized && ::notificationGate.isInitialized){
            val showMain=chosen && notifications
            screenScroll.visibility=if(showMain)View.VISIBLE else View.GONE
            notificationGate.visibility=if(chosen && !notifications)View.VISIBLE else View.GONE
            if(::footer.isInitialized)footer.visibility=if(showMain)View.VISIBLE else View.GONE
            if(::quickEdgeHandle.isInitialized)updateQuickEdgeVisibility()
        }
        val okInk=ThemeTokens.successText
        val warnInk=ThemeTokens.warningText
        settingsBatteryStatus?.apply{
            text=if(battery)"Unrestricted enabled" else "Restricted or optimized"
            setTextColor(if(battery)okInk else warnInk)
        }
        settingsBatteryDot?.background=android.graphics.drawable.GradientDrawable().apply{
            shape=android.graphics.drawable.GradientDrawable.OVAL
            setColor(if(battery)okInk else warnInk);setSize(dp(8),dp(8))
        }
        settingsBatteryNote?.visibility=if(battery)View.GONE else View.VISIBLE
        settingsNotifStatus?.apply{
            text=if(notifications)"Enabled" else "Disabled"
            setTextColor(if(notifications)okInk else warnInk)
        }
        settingsNotifDot?.background=android.graphics.drawable.GradientDrawable().apply{
            shape=android.graphics.drawable.GradientDrawable.OVAL
            setColor(if(notifications)okInk else warnInk);setSize(dp(8),dp(8))
        }
        batteryButton?.text=if(battery)"Manage" else "Allow"
        notificationsButton?.visibility=if(notifications)View.GONE else View.VISIBLE
        notificationsButton?.text="Enable"
        if(::backgroundNotice.isInitialized){
            val showBatteryWarning=false
            backgroundNotice.visibility=if(!showBatteryWarning && notifications)View.GONE else View.VISIBLE
            backgroundNotice.text="For better background transfers: "+listOfNotNull(if(showBatteryWarning)"allow unrestricted battery use" else null,if(!notifications)"enable notifications" else null).joinToString(" and ")+". Tap to open Settings."
        }
    }
    internal fun updateSaveLocation(){
        if(::saveLocation.isInitialized)saveLocation.text="Files save automatically to ${AppSettings.folderLabel(this)}"
        settingsFolder?.text=AppSettings.folderLabel(this)
        settingsFolderWarning?.let{view->
            val note=StorageSpace.inspectFolderSpaceNote(this,AppSettings.folder(this))
            if(note==null){
                view.visibility=View.GONE
                view.text=""
            }else{
                view.text=note.first
                view.setTextColor(if(note.second)ThemeTokens.warningText else ThemeTokens.textSecondary)
                view.visibility=View.VISIBLE
            }
        }
    }
    internal fun EditText.watchText(onChanged:(()->Unit)?=null,afterChanged:(android.text.Editable?)->Unit){
        addTextChangedListener(object:android.text.TextWatcher{
            override fun beforeTextChanged(s:CharSequence?,start:Int,count:Int,after:Int){}
            override fun onTextChanged(s:CharSequence?,start:Int,before:Int,count:Int){onChanged?.invoke()}
            override fun afterTextChanged(s:android.text.Editable?)=afterChanged(s)
        })
    }
    private fun sasCheckBox(parent:LinearLayout,isSend:Boolean)=CheckBox(this).apply{
        val key=if(isSend)"send" else "receive"
        text="Verify 2 code words before transfer (2FA)";setTextColor(ink)
        buttonTintList=tintOf()
        isChecked=AppSettings.verifySas(this@MainActivity,key)
        setOnCheckedChangeListener{_,checked->
            if(!updatingVerifySasUi){
                if(configurationLocked() || TransferService.isBusy()){
                    setVerifySasChecked(isSend,!checked,persist=false)
                    return@setOnCheckedChangeListener
                }
                AppSettings.setVerifySas(this@MainActivity,key,checked)
                if(!checked){
                    if(isSend)clearSendSasToken()
                    clearSavedSasToken(key)
                    TransferCleanup.enqueue{TransferCleanup.clearSasTokens(applicationContext,key)}
                }
            }
        }
        parent.addView(this)
    }
    internal fun selectTransferTab(action:String){
        if(AppSettings.isBasicProfile(this)){
            selectTab(if(action=="receive")"receive" else "send")
        }else{
            selectTab("transfer")
        }
    }
    internal fun selectTab(value:String){
        val target=if(AppSettings.isBasicProfile(this) && value=="transfer"){
            if(TransferService.state(this).optString("action")=="receive")"receive" else "send"
        }else value
        if(tab!=target)screenScroll.scrollTo(0,0)
        if(tab=="settings" && target!="settings")AppSettings.collapseSettingsSections(this)
        tab=target
        updatePanels()
        updateVpnBadges()
    }
    internal fun selectedMode():String=mode.selectedItem?.toString().orEmpty()
    internal fun selectMode(value:String){
        val previousMode=runCatching{selectedMode()}.getOrNull()
        val enabled=AppSettings.modes(this)
        require(value in EngineOptions.all){"Unknown transfer engine"}
        if(previousMode!=null && previousMode!=value)clearSendSasToken()
        val temporary=value.takeIf{it !in enabled}
        val engines=enabled+listOfNotNull(temporary)
        if(temporaryEngine!=temporary){
            temporaryEngine=temporary
            mode.adapter=spinnerAdapter(engines)
        }
        mode.setSelection(engines.indexOf(value))
    }
    internal fun refreshEngines(previousMode:String){
        val engines=AppSettings.modes(this)
        temporaryEngine=null
        mode.adapter=spinnerAdapter(engines)
        selectMode(previousMode.takeIf{it in AppSettings.modes(this)} ?: AppSettings.defaultEngine(this))
        if(previousMode !in AppSettings.modes(this))code.setText("")
        quickPanel?.dismiss();updatePanels();previous="";render()
    }
    private fun setCodePreservingMeta(value:String){
        applyingNormalizedInput=true
        try{code.setText(value)}finally{applyingNormalizedInput=false}
    }
    private fun clearScannedLinkMeta(){
        explicitCrocInputCode=""
        scannedPeerVpnCode=""
        scannedPakeCode="";scannedPakeMode=""
        scannedRelayCode="";scannedRelay="";scannedRelayFromBrowser=false
    }
    private fun applyParsedLinkMeta(parsed:QrSharing.Payload){
        scannedPeerVpnCode=if(parsed.crocLink && parsed.peerVpn) parsed.value else ""
        if(parsed.crocLink && parsed.pakeMode.isNotEmpty()){
            scannedPakeCode=parsed.value;scannedPakeMode=parsed.pakeMode
        } else {
            scannedPakeCode="";scannedPakeMode=""
        }
        if(parsed.crocLink && parsed.relay.isNotEmpty()){
            scannedRelayCode=parsed.value;scannedRelay=parsed.relay;scannedRelayFromBrowser=parsed.browserLink
        } else {
            scannedRelayCode="";scannedRelay="";scannedRelayFromBrowser=false
        }
    }
    private fun acceptScannedCode(raw:String){
        val value=raw.trim()
        if(NativeBridge.hash(value).isNotEmpty()){
            clearScannedLinkMeta()
            selectMode("Sendme");selectTab("receive");code.setText(value);return
        }
        val parsed=QrSharing.parse(raw,basic=AppSettings.isBasicProfile(this))
        applyParsedLinkMeta(parsed)
        selectMode(when {
            parsed.easySendMe->"EasySendMe"
            parsed.sendme || NativeBridge.hash(parsed.value).isNotEmpty()->"Sendme"
            else->"Croc"
        })
        selectTab("receive");setCodePreservingMeta(parsed.value)
    }
    private fun engineAccent(mode:String)=if(AppSettings.isBasicProfile(this))brandAccent else when(mode){
        "Croc"->Color.rgb(87,214,36)
        "Sendme"->Color.rgb(11,131,230)
        "EasySendMe"->Color.rgb(214,66,36)
        else->brandAccent
    }
    internal fun performHaptic(confirm: Boolean = true) {
        runCatching {
            val flag = if (confirm && Build.VERSION.SDK_INT >= 30) {
                android.view.HapticFeedbackConstants.CONFIRM
            } else {
                android.view.HapticFeedbackConstants.VIRTUAL_KEY
            }
            window.decorView.performHapticFeedback(flag)
        }
    }
    private fun applySubtleAppearTransition(container: LinearLayout) {
        container.layoutTransition = android.animation.LayoutTransition().apply {
            setDuration(140L)
            enableTransitionType(android.animation.LayoutTransition.APPEARING)
            disableTransitionType(android.animation.LayoutTransition.DISAPPEARING)
            disableTransitionType(android.animation.LayoutTransition.CHANGE_APPEARING)
            disableTransitionType(android.animation.LayoutTransition.CHANGE_DISAPPEARING)
            disableTransitionType(android.animation.LayoutTransition.CHANGING)
        }
    }
    private fun styleTransferActionButton(
        btn: Button,
        tone: ButtonTone,
        iconRes: Int?,
        external: Boolean,
        accentColor: Int = transferAccent ?: accent,
    ) {
        val heightDp = if (external) 48 else if (tone == ButtonTone.LINK) 36 else 40
        val radiusDp = if (external) ThemeTokens.BUTTON_RADIUS_DP + 2 else if (tone == ButtonTone.LINK) 0 else ThemeTokens.BUTTON_RADIUS_DP
        val textSp = if (external) 15f else if (tone == ButtonTone.LINK) 13f else 14f
        val padXDp = if (external) 20 else if (tone == ButtonTone.LINK) 4 else 14
        btn.textSize = textSp
        btn.minHeight = dp(ThemeTokens.MIN_TOUCH_TARGET_DP)
        btn.minimumHeight = dp(ThemeTokens.MIN_TOUCH_TARGET_DP)
        val insetY = dp(((ThemeTokens.MIN_TOUCH_TARGET_DP - heightDp).coerceAtLeast(0)) / 2)
        val effectiveIcon = if (external) null else iconRes
        btn.applyTone(tone, accentColor = accentColor, radiusDp = radiusDp, iconRes = effectiveIcon, iconSizeDp = if (tone == ButtonTone.LINK) 15 else 18)
        if (tone == ButtonTone.LINK) {
            btn.background = rippleRounded(Color.TRANSPARENT, radiusDp = 8, strokeColor = null)
        }
        if (insetY > 0 && btn.background != null) {
            btn.background = android.graphics.drawable.InsetDrawable(btn.background, 0, insetY, 0, insetY)
        }
        btn.setPadding(dp(padXDp), insetY, dp(padXDp), insetY)
        btn.layoutParams = if (external) {
            LinearLayout.LayoutParams(-1, dp(heightDp)).apply { topMargin = dp(8) }
        } else {
            LinearLayout.LayoutParams(-2, dp(maxOf(heightDp, ThemeTokens.MIN_TOUCH_TARGET_DP))).apply { topMargin = dp(4) }
        }
    }
    private fun layoutTransferActions(external: Boolean) {
        if (transferActionsExternal == external) return
        transferActionsExternal = external
        val buttons = if (external) {
            listOf(openReceived, resumeButton, resend, pause, endPaused, newTransfer)
        } else {
            listOf(pause, resumeButton, resend, openReceived, endPaused, newTransfer)
        }
        buttons.forEach { (it.parent as? ViewGroup)?.removeView(it) }
        if (external) {
            buttons.forEach { basicTransferActions.addView(it) }
            basicTransferActions.visibility = View.VISIBLE
            styleTransferActionButton(pause, ButtonTone.GHOST, R.drawable.ic_stop, true)
            styleTransferActionButton(resumeButton, ButtonTone.PRIMARY, R.drawable.ic_receive, true)
            styleTransferActionButton(resend, ButtonTone.PRIMARY, R.drawable.ic_send, true)
            styleTransferActionButton(openReceived, ButtonTone.SUCCESS, R.drawable.ic_folder, true)
            styleTransferActionButton(endPaused, ButtonTone.DESTRUCTIVE, R.drawable.ic_stop, true)
        } else {
            basicTransferActions.visibility = View.GONE
            val recoveryAnchor = listOf(sendmeFallback, crocFallback, tryWithEsmHint, tryWithEsmButton, freeSpaceButton)
                .map { transferCard.indexOfChild(it) }
                .filter { it >= 0 }
                .minOrNull() ?: transferCard.indexOfChild(clearTransferNote).coerceAtLeast(0)
            val primaryActions = listOf(pause, resumeButton, resend, openReceived, endPaused)
            primaryActions.forEachIndexed { idx, btn -> transferCard.addView(btn, recoveryAnchor + idx) }
            val clearAt = transferCard.indexOfChild(clearTransferNote).coerceAtLeast(0)
            transferCard.addView(newTransfer, clearAt)
            styleTransferActionButton(pause, ButtonTone.GHOST, R.drawable.ic_stop, false)
            styleTransferActionButton(resumeButton, ButtonTone.PRIMARY, R.drawable.ic_receive, false)
            styleTransferActionButton(resend, ButtonTone.PRIMARY, R.drawable.ic_send, false)
            styleTransferActionButton(openReceived, ButtonTone.SUCCESS, R.drawable.ic_folder, false)
            styleTransferActionButton(endPaused, ButtonTone.DESTRUCTIVE, R.drawable.ic_stop, false)
            styleTransferActionButton(newTransfer, ButtonTone.LINK, null, false)
        }
        newTransferToneKey = ""
    }
    private fun updateTransferAccent(mode:String){
        val color=engineAccent(mode)
        if(transferAccent==color)return
        transferAccent=color
        val textAccent=ThemeTokens.accentText(color)
        route.setTextColor(ThemeTokens.textMuted)
        ticket.setTextColor(ink)
        if(::ticketCaption.isInitialized)ticketCaption.setTextColor(textAccent)
        if(::ticketCard.isInitialized){
            ticketCard.background=android.graphics.drawable.GradientDrawable().apply{
                setColor(ThemeTokens.bgInput)
                cornerRadius=dp(12).toFloat()
                setStroke(dp(2),color)
            }
        }
        if(::copyCode.isInitialized)copyCode.applyTone(ButtonTone.PRIMARY,accentColor=color,iconRes=R.drawable.ic_copy,iconSizeDp=18)
        if(::copyBrowserLink.isInitialized)copyBrowserLink.applyTone(ButtonTone.PRIMARY,accentColor=color,iconRes=R.drawable.ic_globe,iconSizeDp=18)
        val tint=tintOf(color)
        bar.progressTintList=tint
        bar.indeterminateTintList=tint
        val external = transferActionsExternal == true
        styleTransferActionButton(resumeButton, ButtonTone.PRIMARY, R.drawable.ic_receive, external, accentColor = color)
        styleTransferActionButton(resend, ButtonTone.PRIMARY, R.drawable.ic_send, external, accentColor = color)
        val insetY = dp(((ThemeTokens.MIN_TOUCH_TARGET_DP - 40).coerceAtLeast(0)) / 2)
        receiveTextTicket.applyTone(ButtonTone.PRIMARY, accentColor = color, iconRes = R.drawable.ic_receive, iconSizeDp = 18)
        if (insetY > 0 && receiveTextTicket.background != null) {
            receiveTextTicket.background = android.graphics.drawable.InsetDrawable(receiveTextTicket.background, 0, insetY, 0, insetY)
        }
        receiveTextTicket.setPadding(dp(14), insetY, dp(14), insetY)
        styleTransferActionButton(openReceived, ButtonTone.SUCCESS, R.drawable.ic_folder, external, accentColor = color)
        newTransferToneKey = ""
        if(tab=="transfer")refreshBottomNavColors()
    }
    private fun refreshBottomNavColors(){
        val navAccent=if(tab=="transfer")(transferAccent ?: accent) else accent
        val navTextAccent=ThemeTokens.accentText(navAccent)
        for((page,button) in navigationTabs){
            val selectedPage=tab==page
            val bgKey=if(selectedPage)navTextAccent else 0
            if(button.isSelected!=selectedPage || button.tag!=bgKey){
                button.isSelected=selectedPage
                button.tag=bgKey
                button.background=rippleRounded(if(selectedPage)ThemeTokens.bgWindow else Color.TRANSPARENT,radiusDp=ThemeTokens.BUTTON_RADIUS_DP,strokeColor=if(selectedPage)ThemeTokens.borderSubtle else null)
            }
            val tabColor=if(selectedPage)navTextAccent else ThemeTokens.textSecondary
            button.setTextColor(tabColor)
            button.compoundDrawables[1]?.setTint(tabColor)
        }
    }
    private var primaryStyleKey=""
    private fun applyPrimaryButtonStyle(){
        if(!::primary.isInitialized)return
        val enabled=primary.isEnabled
        val key="$enabled|$accent|${ThemeTokens.isDark}"
        if(primaryStyleKey==key)return
        primaryStyleKey=key
        primary.background=if(enabled){
            rippleRounded(accent,radiusDp=ThemeTokens.BUTTON_RADIUS_DP+2)
        }else{
            rippleRounded(ThemeTokens.bgPanel,radiusDp=ThemeTokens.BUTTON_RADIUS_DP+2,strokeColor=ThemeTokens.borderSubtle)
        }
        primary.setPadding(dp(20),primary.paddingTop,dp(20),primary.paddingBottom)
        primary.setTextColor(if(enabled)contrastInk(accent) else ThemeTokens.textMuted)
    }
    private fun filterSpinnerBackground():android.graphics.drawable.Drawable {
        val bg=rippleRounded(ThemeTokens.bgInput,radiusDp=10,strokeColor=ThemeTokens.borderSubtle)
        val chevron=object:android.graphics.drawable.Drawable(){
            private val paint=android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply{
                style=android.graphics.Paint.Style.STROKE
                strokeCap=android.graphics.Paint.Cap.ROUND
                strokeJoin=android.graphics.Paint.Join.ROUND
                color=ThemeTokens.textSecondary
            }
            override fun setAlpha(alpha:Int){paint.alpha=alpha}
            override fun setColorFilter(cf:android.graphics.ColorFilter?){paint.colorFilter=cf}
            @Deprecated("Deprecated in Java")
            override fun getOpacity()=android.graphics.PixelFormat.TRANSLUCENT
            override fun draw(canvas:android.graphics.Canvas){
                val s=resources.displayMetrics.density
                val cx=bounds.right-16f*s
                val cy=bounds.exactCenterY()
                paint.strokeWidth=1.8f*s
                canvas.drawLine(cx-4.5f*s,cy-2.2f*s,cx,cy+2.5f*s,paint)
                canvas.drawLine(cx,cy+2.5f*s,cx+4.5f*s,cy-2.2f*s,paint)
            }
        }
        return android.graphics.drawable.LayerDrawable(arrayOf(bg,chevron))
    }
    private fun updateAccent(mode:String){
        val color=engineAccent(mode)
        if(appliedAccent==color)return
        appliedAccent=color
        accent=color
        val textAccent=ThemeTokens.accentText(color)
        val strokeAccent=if(ThemeTokens.isDark)color else textAccent
        val strokeTint=tintOf(strokeAccent)
        applyPrimaryButtonStyle()
        listOf(browserGuidance,saveLocation,settingsFolder).forEach{it?.setTextColor(textAccent)}
        browserGuidance.setLinkTextColor(textAccent)
        broadcastChoice.buttonTintList=strokeTint
        verifySasSendChoice.buttonTintList=strokeTint
        verifySasReceiveChoice.buttonTintList=strokeTint
        val highlight=Color.argb(110,Color.red(color),Color.green(color),Color.blue(color))
        val subtleBorder=Color.argb(140,Color.red(strokeAccent),Color.green(strokeAccent),Color.blue(strokeAccent))
        listOf(receiveCodeRow,sendCodeRow).forEach{
            (it.background as? android.graphics.drawable.GradientDrawable)?.setStroke(dp(1),subtleBorder)
        }
        listOf(code,sendCode,message).forEach{
            it.highlightColor=highlight
        }
        if(::quickEdgeBar.isInitialized){
            (quickEdgeBar.background as? android.graphics.drawable.GradientDrawable)?.setColor(strokeAccent)
        }
        refreshSelection()
    }
    private fun updateQuickEdgeVisibility(){
        val gateOpen=!AppSettings.hasChosenProfile(this) || !notificationsAllowed()
        val show=!gateOpen && tab in listOf("send","receive") && !imeVisible && !panelConfigurationLocked() && !isInlineTransferVisible()
        quickEdgeHandle.visibility=if(show)View.VISIBLE else View.GONE
    }
    private fun turnOffCustomRelay(){
        if(TransferService.isBusy()){
            showTopToast("Finish or stop the current transfer first",2_200L);return
        }
        AppSettings.selectCustomRelay(this,null)
        if(::renderCustomRelaysList.isInitialized)renderCustomRelaysList()
        updatePanels()
        showTopToast("Custom relay turned off — using public relays",2_400L)
    }
    internal fun updatePanels(){
        val selected=selectedMode()
        val isBasic=AppSettings.isBasicProfile(this)
        if(isBasic && tab=="transfer"){
            tab=if(TransferService.state(this).optString("action")=="receive")"receive" else "send"
        }
        updateAccent(selected)
        pageTitle.text=when(tab){"receive"->"Receive";"transfer"->"Transfer";"history"->if(isBasic)"History" else "Transfer history";"settings"->"Settings";else->"Send"}
        val setupPage=tab in listOf("send","receive")
        val inlineTransfer=isInlineTransferVisible()
        updateQuickEdgeVisibility()
        quickBack.visibility=if(setupPage && quickActionReturn!=null && (quickActionTargetTab.isEmpty() || tab==quickActionTargetTab) && !inlineTransfer)View.VISIBLE else View.GONE
        if(::helpHeaderFrame.isInitialized)helpHeaderFrame.visibility=View.VISIBLE
        enginePanel.visibility=if(!isBasic && setupPage && (AppSettings.isProProfile(this) || temporaryEngine!=null))View.VISIBLE else View.GONE
        showTransferPage()
        if(selected!="Croc"){browserSend=false;quickCrocRelayKeepLan=false}
        val basicGroupShare=isBasic && tab=="send" && selected=="Sendme" && broadcastChoice.isChecked && !inlineTransfer
        if(isBasic){
            browserGuidance.text=if(basicGroupShare)"Share one code with multiple people. Keeps sharing until you tap Cancel."
                else "Share files or text with anyone using a web browser. Tap Send to get a link or QR code."
        }else{
            browserGuidance.text="Share files or text with a browser (https://getcroc.com). Start sharing below, then use Copy link or Show QR. Transfers here use public relays only."
            android.text.util.Linkify.addLinks(browserGuidance,android.text.util.Linkify.WEB_URLS)
        }
        browserGuidance.visibility=if(basicGroupShare || (tab=="send" && selected=="Croc" && browserSend && !inlineTransfer))View.VISIBLE else View.GONE
        if(::browserExitButton.isInitialized){
            browserExitButton.visibility=if(tab=="send" && selected=="Croc" && browserSend && !inlineTransfer && quickBack.visibility!=View.VISIBLE)View.VISIBLE else View.GONE
        }
        if(codeMode!=selected){
            if(codeMode.isNotEmpty())flushPendingSendCodeSave()
            codeMode=selected;setSendCodeQuietly(AppSettings.code(this,selected))
        }
        navigationTabs["transfer"]?.visibility=if(isBasic)View.GONE else View.VISIBLE
        refreshBottomNavColors()
        engineDescription.text=EngineOptions.summary(selected)
        receiveInputTitle.text=if(isBasic)"Enter code" else if(selected=="Sendme")"Enter the sender’s ticket" else "Enter the sender’s code"
        code.hint=if(isBasic)"Paste or type a code" else if(selected=="Sendme")"Paste a Sendme ticket" else "Paste ${if(selected=="EasySendMe")"an" else "a"} $selected code"
        broadcastChoice.visibility=if(!isBasic && selected=="Sendme")View.VISIBLE else View.GONE
        val sasVisible=!isBasic && selected in listOf("Croc","EasySendMe")
        verifySasSendChoice.visibility=if(sasVisible && !(selected=="Croc" && browserSend))View.VISIBLE else View.GONE
        verifySasReceiveChoice.visibility=if(sasVisible)View.VISIBLE else View.GONE
        sendPanel.visibility=if(tab=="send" && !inlineTransfer)View.VISIBLE else View.GONE
        receivePanel.visibility=if(tab=="receive" && !inlineTransfer)View.VISIBLE else View.GONE
        historyPanel.visibility=if(tab=="history")View.VISIBLE else View.GONE
        settingsPanel.visibility=if(tab=="settings")View.VISIBLE else View.GONE
        if(tab=="history")refreshHistoryPanel(true)
        val canUseCustomCode=selectedMode()!="Sendme" && !(selectedMode()=="Croc" && browserSend)
        if(::basicCustomCodeToggle.isInitialized){
            basicCustomCodeToggle.visibility=if(isBasic && canUseCustomCode)View.VISIBLE else View.GONE
            basicCustomCodeToggle.text=if(basicCustomCodeExpanded)"Hide custom code" else "Use a custom code"
        }
        sendCode.hint=if(isBasic)"Custom code (optional)" else "Custom sharing code (optional)"
        val hideSendCode=!canUseCustomCode || (isBasic && !basicCustomCodeExpanded)
        sendCodeRow.visibility=if(hideSendCode)View.GONE else View.VISIBLE
        sendCode.visibility=sendCodeRow.visibility
        clearSendCode.visibility=if(!hideSendCode && sendCode.text.isNotEmpty())View.VISIBLE else View.GONE
        updateSendCodeEsmChip()
        clearReceiveCode.visibility=if(code.text.isNotEmpty())View.VISIBLE else View.GONE
        sendCodeActions.visibility=if(isBasic || hideSendCode)View.GONE else View.VISIBLE
        if(isBasic){
            sendRecent.visibility=View.GONE
            receiveRecent.visibility=View.GONE
            saveLocation.visibility=View.VISIBLE
        }else{
            saveLocation.visibility=View.VISIBLE
            updateRecentVisibility(selected,hideSendCode)
        }
        val croc=selectedMode()=="Croc"
        contentSwitch.visibility=if(isBasic && !browserSend && !basicGroupShare)View.VISIBLE else if(croc)View.VISIBLE else View.GONE
        val textMode=croc && sendKind=="text"
        updateShareSwitchChip()
        fileSelectionPanel.visibility=if(textMode)View.GONE else View.VISIBLE
        messageRow.visibility=if(textMode)View.VISIBLE else View.GONE
        message.visibility=messageRow.visibility
        clearText.visibility=if(textMode && message.text.isNotEmpty())View.VISIBLE else View.GONE
        styleTabButton(filesChoice,!textMode)
        styleTabButton(textChoice,textMode)
        val activeCustomRelay=AppSettings.relay(this)
        fun updateRelayBadge(badge:TextView,offButton:Button?,show:Boolean,endpoint:String){
            badge.visibility=if(show)View.VISIBLE else View.GONE
            badge.text=if(show)"Custom relay active: $endpoint" else ""
            offButton?.visibility=if(show)View.VISIBLE else View.GONE
            offButton?.isEnabled=!TransferService.isBusy()
        }
        if(::sendRelayBadge.isInitialized){
            updateRelayBadge(sendRelayBadge,if(::sendRelayOff.isInitialized)sendRelayOff else null,!isBasic && selectedMode()=="Croc" && !browserSend && activeCustomRelay.isNotEmpty(),activeCustomRelay)
        }
        if(::receiveRelayBadge.isInitialized){
            updateReceiveRelayNotice()
        }
        refreshPairingSendBar()
        updatePrimaryLabel()
    }
    internal fun browserPublicRelayForLink(entered:String):String? {
        if(!QrSharing.looksLikeLink(entered))return null
        val parsed=runCatching{QrSharing.parse(entered)}.getOrNull() ?: return null
        return parsed.relay.takeIf{
            parsed.crocLink && parsed.browserLink && it.isNotEmpty() && RelayRecovery.isKnownPublicCrocRelay(it)
        }
    }
    private fun activeBrowserPublicRelay(entered:String=code.text.toString().trim(),allowRawLink:Boolean=false):String? {
        if(allowRawLink && QrSharing.looksLikeLink(entered)){
            return browserPublicRelayForLink(entered)
        }
        return scannedRelay.takeIf{
            selectedMode()=="Croc" &&
                scannedRelayFromBrowser &&
                scannedRelayCode==entered &&
                RelayRecovery.isKnownPublicCrocRelay(it)
        }
    }
    private fun updateReceiveRelayNotice(){
        if(!::receiveRelayBadge.isInitialized)return
        val isBasic=AppSettings.isBasicProfile(this)
        val activeCustomRelay=AppSettings.relay(this)
        val directWifiJoined=LocalWifiHandoff.isJoined()
        val directNeedsMatchingCustom=directWifiJoined && LocalWifiHandoff.joinedUsesCustomRelay() && LocalWifiHandoff.joinedRelayPass()==null
        val showDirectWifi=!isBasic && selectedMode()=="Croc" && directWifiJoined && (directNeedsMatchingCustom || activeCustomRelay.isNotEmpty() || LocalWifiHandoff.joinedRelayPass()!=null)
        val showBrowserOverride=!isBasic && !showDirectWifi && activeCustomRelay.isNotEmpty() && activeBrowserPublicRelay(allowRawLink=true)!=null
        if(showDirectWifi){
            receiveRelayBadge.visibility=View.VISIBLE
            if(directNeedsMatchingCustom){
                receiveRelayBadge.setTextColor(ThemeTokens.warningText)
                receiveRelayBadge.text="Sender uses a custom Croc relay. Select the matching relay (same password) in Settings → Relays — even for direct Wi-Fi."
            } else {
                receiveRelayBadge.setTextColor(ThemeTokens.textSecondary)
                receiveRelayBadge.text="Connects directly to the sender over Wi-Fi — no relay server used."
            }
            if(::receiveRelayOff.isInitialized)receiveRelayOff.visibility=View.GONE
        } else if(showBrowserOverride){
            receiveRelayBadge.visibility=View.VISIBLE
            receiveRelayBadge.setTextColor(ThemeTokens.warningText)
            receiveRelayBadge.text="This browser link uses public relays only. Your custom relay will be skipped for this transfer."
            if(::receiveRelayOff.isInitialized)receiveRelayOff.visibility=View.GONE
        } else {
            val show=!isBasic && selectedMode()=="Croc" && activeCustomRelay.isNotEmpty()
            receiveRelayBadge.setTextColor(ThemeTokens.textSecondary)
            receiveRelayBadge.visibility=if(show)View.VISIBLE else View.GONE
            receiveRelayBadge.text=if(show)"Custom relay active: $activeCustomRelay" else ""
            if(::receiveRelayOff.isInitialized){
                receiveRelayOff.visibility=if(show)View.VISIBLE else View.GONE
                receiveRelayOff.isEnabled=!TransferService.isBusy()
            }
        }
    }
    private fun updateTroubleshootBadge(){
        val unread=TroubleshootNews.hasUnread(this)
        troubleshootBadge.visibility=if(unread)View.VISIBLE else View.GONE
        troubleshootButton.contentDescription=if(unread)"Troubleshoot: new guide or release news" else "Troubleshoot"
    }
    internal fun installedVersionName():String=runCatching{
        @Suppress("DEPRECATION") packageManager.getPackageInfo(packageName,0).versionName.orEmpty()
    }.getOrDefault("")
    private fun updateAppUpdateBadge(){
        val update=AppUpdateChecker.availableUpdate(this,installedVersionName())
        if(update==null){
            headerUpdateBadge.text=""
            headerUpdateBadge.contentDescription="No app updates available"
            headerUpdateBadge.setOnClickListener(null)
            headerUpdateRow.visibility=View.GONE
            return
        }
        headerUpdateBadge.text="Update available · v${update.version} · Tap to view"
        headerUpdateBadge.contentDescription="App update available: v${update.version}. Tap to open update details."
        headerUpdateBadge.setOnClickListener{showUpdateDialog(update)}
        headerUpdateRow.visibility=View.VISIBLE
    }
    internal fun launchQrScanner(launcher:androidx.activity.result.ActivityResultLauncher<Intent>){
        val now=android.os.SystemClock.elapsedRealtime()
        if(now-lastScanLaunchAtMs<500L)return
        lastScanLaunchAtMs=now
        launcher.launch(Intent(this,QrScannerActivity::class.java))
    }
    internal fun scan(){
        require(TransferService.state(this).optString("status") !in listOf("running","stopping")){"Pause the current transfer before scanning"}
        launchQrScanner(scanner)
    }
    private fun normalizeInput(){
        val value=code.text.toString().trim()
        if(NativeBridge.hash(value).isNotEmpty()){clearScannedLinkMeta();selectMode("Sendme");code.setText(value);return}
        QrSharing.sendmeCommandTicket(value)?.let{ticket->clearScannedLinkMeta();selectMode("Sendme");code.setText(ticket);return}
        QrSharing.crocCommandCode(value)?.let{crocCode->clearScannedLinkMeta();explicitCrocInputCode=crocCode;selectMode("Croc");setCodePreservingMeta(crocCode);return}
        QrSharing.easySendMeCode(value)?.let{wireCode->clearScannedLinkMeta();selectMode("EasySendMe");code.setText(wireCode);return}
        if(QrSharing.looksLikeLink(value)){
            val parsed=QrSharing.parse(value,basic=AppSettings.isBasicProfile(this))
            applyParsedLinkMeta(parsed)
            when{parsed.sendme->selectMode("Sendme");parsed.crocLink->selectMode("Croc")}
            setCodePreservingMeta(parsed.value)
            return
        }
        if(AppSettings.isBasicProfile(this) && value.codePointCount(0,value.length)>=7){
            if(scannedPeerVpnCode!=value)scannedPeerVpnCode=""
            if(scannedPakeCode!=value){scannedPakeCode="";scannedPakeMode=""}
            if(scannedRelayCode!=value){scannedRelayCode="";scannedRelay="";scannedRelayFromBrowser=false}
            if(value.endsWith("-esm",ignoreCase=true)){
                selectMode("EasySendMe")
            }else{
                selectMode("Croc")
            }
        }
    }
    internal fun receivedCodeText(state:JSONObject):String {
        val mode=state.optString("mode")
        return state.optString(if(mode=="Sendme")"ticket" else "code")
    }
    private fun shareValue(saved:JSONObject=TransferService.state(this)):String {
        require(saved.optString("action")=="send" && saved.optString("status")=="running" && !saved.optBoolean("troubleshooting")){"Start sharing first"}
        val mode=saved.optString("mode")
        val value=if(mode=="Sendme")saved.optString("ticket") else saved.optString("code")
        require(value.isNotEmpty()){"Preparing sharing code…"}
        return value
    }
    internal fun browserShareUrl(saved:JSONObject=TransferService.state(this)):String {
        val rawValue=shareValue(saved)
        val publicRelay=saved.optString("publicRelay").ifBlank{saved.optString("relay")}.takeIf{it in RelayRecovery.relays}
        val localVpn=saved.optBoolean("vpnDetected") || NetworkStatus.isVpnActive(this)
        // A13: the URL builder hashes per call; render() calls this every
        // changed tick, so cache keyed by every input that can change it.
        val key="$rawValue|${saved.optString("mode")}|${saved.optBoolean("browserSend")}|$publicRelay|$localVpn"
        if(key==cachedBrowserUrlKey && cachedBrowserUrl.isNotEmpty())return cachedBrowserUrl
        return QrSharing.shareQrValue(rawValue,saved.optString("mode"),saved.optBoolean("browserSend"),publicRelay,localVpn)
            .also{cachedBrowserUrlKey=key;cachedBrowserUrl=it}
    }
    override fun onSaveInstanceState(out:Bundle){out.putString("autoCrocFallbackSession",autoCrocFallbackSession);out.putString("quickActionTargetTab",quickActionTargetTab);out.putString("historyDirection",historyDirection);out.putString("historyStatusFilter",historyStatusFilter.name);out.putString("historyEngineFilter",historyEngineFilter.name);out.putString("clearedPayloadSession",clearedPayloadSession);out.putString("retainedCodeSession",retainedCodeSession);out.putString("activeSendSasToken",activeSendSasToken);out.putString("capturedSendSasSession",capturedSendSasSession);out.putString("answeredCrocSasKey",answeredCrocSasKey);out.putString("explicitCrocInputCode",explicitCrocInputCode);out.putString("qrAutoHiddenSession",qrAutoHiddenSession);out.putBoolean("browserSend",browserSend);out.putBoolean("basicCustomCodeExpanded",basicCustomCodeExpanded);out.putString("inlineTransferDismissedSession",inlineTransferDismissedSession);pendingBasicCrocSwitch?.let{out.putString("pendingBasicCrocSwitch",it.toString());out.putString("pendingBasicCrocSwitchToast",pendingBasicCrocSwitchToast)};pairingState.saveReplacementState(out);out.putBoolean("quickCrocRelayKeepLan",quickCrocRelayKeepLan);out.putString("shownSlowRelayPromptId",shownSlowRelayPromptId);quickActionReturn?.let{out.putString("quickActionReturn",it.toString())};out.putBoolean("broadcast",broadcastChoice.isChecked);out.putString("sendKind",sendKind);out.putBoolean("shareHasAlternate",shareHasAlternate);out.putString("shareAlternateText",shareAlternateText);out.putStringArrayList("shareAttachmentMimeKeys",ArrayList(shareAttachmentMimes.keys));out.putStringArrayList("shareAttachmentMimeValues",ArrayList(shareAttachmentMimes.values.map{it.orEmpty()}));out.putString("tab",tab);out.putString("modeName",selectedMode());out.putString("message",message.text.toString());out.putString("code",code.text.toString());out.putString("scannedPeerVpnCode",scannedPeerVpnCode);out.putString("scannedPakeCode",scannedPakeCode);out.putString("scannedPakeMode",scannedPakeMode);out.putString("scannedRelayCode",scannedRelayCode);out.putString("scannedRelay",scannedRelay);out.putBoolean("scannedRelayFromBrowser",scannedRelayFromBrowser);out.putString("pendingCrocRestartId",pendingCrocRestartId);out.putBoolean("openStorageCleanupWhenIdle",openStorageCleanupWhenIdle);out.putBoolean("reconnectDialogOpen",reconnectDialog?.isShowing==true);out.putBoolean("reconnectTicketMode",reconnectTicketMode);out.putString("reconnectInputText",reconnectInput?.text?.toString());out.putStringArrayList("sources",ArrayList(sources.map{it.toString()}));out.putString("crocHistoryId",crocHistoryId);out.putString("crocHistoryCode",crocHistoryInput?.text?.toString());super.onSaveInstanceState(out)}
    internal fun launch(
        action:String,
        overrideCode:String?=null,
        persistCode:Boolean=true,
        preserveRandom:Boolean=false,
        keepPairedReplacements:Boolean=false,
        replaceFromSessionId:String?=null,
        bypassEasyCache:Boolean=false,
        overrideMode:String?=null,
        localOnly:Boolean=false,
        directLanIp:String?=null,
        bypassOfflineCheck:Boolean=false,
    ) {
        val state=TransferService.state(this)
        require(!configurationLocked(state)){"Stop or pause the active transfer first"}
        val rawEnteredBeforeNormalize=if(action=="receive")code.text.toString().trim() else ""
        if(action=="receive")normalizeInput()
        val isBasic=AppSettings.isBasicProfile(this)
        val isBroadcastSend=selectedMode()=="Sendme" && broadcastChoice.isChecked
        val hotspotCrocSwitch=overrideMode==null && action=="send" && !browserSend && !isBroadcastSend &&
            LocalWifiHandoff.isHosting() && selectedMode()!="Croc"
        val effectiveMode=overrideMode ?: if(hotspotCrocSwitch)"Croc" else selectedMode()
        val browserPublicRelay=if(action=="receive" && effectiveMode=="Croc")activeBrowserPublicRelay() else null
        val directHotspotJoin=action=="receive" && effectiveMode=="Croc" && LocalWifiHandoff.isJoined()
        val hasDirectLanIp=action=="receive" && effectiveMode=="Croc" && !directLanIp.isNullOrBlank()
        val directHotspotRelayPass=if(directHotspotJoin)LocalWifiHandoff.joinedRelayPass() else null
        val directHotspotUsesCustomRelay=directHotspotJoin && directHotspotRelayPass==null && LocalWifiHandoff.joinedUsesCustomRelay()
        val sendingText=action=="send" && effectiveMode=="Croc" && sendKind=="text" && selectedMode()=="Croc"
        val rawOutgoing=when{
            effectiveMode=="Croc" && browserSend && !localOnly -> ""
            action=="send" && (localOnly || hotspotCrocSwitch) && effectiveMode=="Croc" && selectedMode()!="Croc" -> ""
            action=="send" && overrideCode!=null -> overrideCode.trim()
            isBasic && !basicCustomCodeExpanded -> ""
            else -> sendCode.text.toString().trim()
        }
        var entered=""
        val willOfferEasyLan=action=="receive" && effectiveMode=="EasySendMe" && !localOnly &&
            !bypassOfflineCheck && browserPublicRelay==null && !NetworkStatus.isDeviceOnline(this) &&
            offlineLanReceiveMode("EasySendMe",code.text.toString())!=null
        if(action=="send"){
            require(if(sendingText)message.text.isNotBlank() else sources.isNotEmpty()){if(sendingText)"Enter text to send" else "Select files or a folder"}
            if(effectiveMode=="Croc"){
                require(!rawOutgoing.endsWith("-esm",true)){if(isBasic)"Choose a code that doesn't end with -esm." else "Choose a Croc code that ends with something other than -esm."}
                if(rawOutgoing.isNotEmpty())require(rawOutgoing.codePointCount(0,rawOutgoing.length)>=7){if(isBasic)"Use at least 7 characters." else "Custom Croc code must be at least 7 characters."}
            }
            if(effectiveMode=="EasySendMe" && rawOutgoing.isNotEmpty()){
                val candidate=QrSharing.newEasySendMeCode(rawOutgoing)
                require(QrSharing.easySendMeCode(candidate)!=null){if(isBasic)"Use at least 7 characters with no spaces." else "Enter an EasySendMe code with at least 7 characters and no spaces."}
            }
        } else {
            entered=code.text.toString().trim()
            require(entered.isNotEmpty()){if(isBasic)"Enter a code" else "Enter a code or ticket"}
            if(effectiveMode=="EasySendMe" && !willOfferEasyLan){
                entered=QrSharing.newEasySendMeCode(entered)
                require(QrSharing.easySendMeCode(entered)!=null){if(isBasic)"Enter a valid code." else "Enter the sender’s EasySendMe code."}
            } else if(effectiveMode=="Croc"){
                require(!entered.endsWith("-esm",true)){if(isBasic)"Enter a valid code." else "That is an EasySendMe code (-esm). Switch to EasySendMe to receive it."}
                require(entered.codePointCount(0,entered.length)>=7){if(isBasic)"Enter a valid code." else "Croc code must be at least 7 characters."}
            }
        }
        val customRelayForOffline=if(browserPublicRelay!=null || directHotspotJoin || hasDirectLanIp || localOnly)"" else AppSettings.relay(this)
        val allowOfflineHotspot=directHotspotJoin || hasDirectLanIp || localOnly
        if(!allowOfflineHotspot && !bypassOfflineCheck && !NetworkStatus.allowsOfflineLanCroc(effectiveMode,action=="send" && effectiveMode=="Croc" && browserSend,customRelayForOffline) && !NetworkStatus.isDeviceOnline(this)){
            val retryOnline={
                runCatching{
                    launch(action,overrideCode,persistCode,preserveRandom,keepPairedReplacements,replaceFromSessionId,bypassEasyCache,overrideMode,localOnly,directLanIp,bypassOfflineCheck=true)
                }.onFailure{alert(it.message ?: "Could not start transfer")}
                Unit
            }
            if(action=="send" && effectiveMode=="Croc" && !browserSend && LocalWifiHandoff.isHosting()){
                return launch(action,overrideCode,persistCode,preserveRandom,keepPairedReplacements,replaceFromSessionId,bypassEasyCache,overrideMode="Croc",localOnly=true)
            }
            if(action=="send" && !(effectiveMode=="Croc" && browserSend)){
                val targetMode=if(effectiveMode=="EasySendMe")"Croc" else effectiveMode
                confirmOfflineLan(
                    onContinue={
                        runCatching{
                            launch(action,overrideCode,persistCode,preserveRandom,keepPairedReplacements,replaceFromSessionId,bypassEasyCache,overrideMode=targetMode,localOnly=true)
                        }.onFailure{alert(it.message ?: "Could not start transfer")}
                    },
                    onTryOnline=retryOnline,
                )
                return
            }
            if(action=="receive" && browserPublicRelay==null){
                val lanMode=offlineLanReceiveMode(effectiveMode,code.text.toString())
                if(lanMode!=null){
                    confirmOfflineLan(
                        onContinue={
                            runCatching{
                                launch(action,overrideCode,persistCode,preserveRandom,keepPairedReplacements,replaceFromSessionId,bypassEasyCache,overrideMode=lanMode,localOnly=true)
                            }.onFailure{alert(it.message ?: "Could not start receive")}
                        },
                        onTryOnline=retryOnline,
                    )
                    return
                }
            }
            confirmOfflineLan(onContinue=null,onTryOnline=retryOnline)
            return
        }
        require(notificationsAllowed()){"Enable notifications to use DataBeam"}
        if(action=="receive") {
            if(Build.VERSION.SDK_INT<=28 && AppSettings.folder(this).isEmpty() && checkSelfPermission(android.Manifest.permission.WRITE_EXTERNAL_STORAGE)!=android.content.pm.PackageManager.PERMISSION_GRANTED){legacyStoragePermission.launch(android.Manifest.permission.WRITE_EXTERNAL_STORAGE);return}
            if(!bypassEasyCache && !localOnly && !hasDirectLanIp && !(keepPairedReplacements && effectiveMode=="EasySendMe") && state.optString("action")=="receive" && state.optString("mode")==effectiveMode && state.optString("status") in listOf("paused","interrupted")) {
                val old=if(effectiveMode=="Sendme")state.optString("ticket") else state.optString("code")
                val same=entered==old || (effectiveMode=="Sendme" && NativeBridge.hash(entered).isNotEmpty() && NativeBridge.hash(entered)==NativeBridge.hash(old))
                val changedSendme=effectiveMode=="Sendme" && !same &&
                    !state.optBoolean("nativeReadyToSave") &&
                    NativeBridge.hash(entered).isNotEmpty() && NativeBridge.hash(old).isNotEmpty()
                if(same || changedSendme){
                    val resumed=TransferCleanup.recoverEasyReceive(this,state)
                    if(effectiveMode=="Sendme"){
                        if(changedSendme){
                            resumed.put("ticket",old)
                            resumed.put("candidateTicket",entered)
                        } else {
                            resumed.put("ticket",entered)
                        }
                    }
                    if(effectiveMode=="EasySendMe")EasyReceive.reuseSavedTicket(resumed,NativeBridge::hash)
                    if(effectiveMode=="Croc"){
                        val activeRelay=AppSettings.relay(this)
                        val requestedPublicRelay=browserPublicRelay ?: scannedRelay.takeIf{it.isNotEmpty() && scannedRelayCode==entered}
                        if(state.optBoolean("connectionRetained") && requestedPublicRelay!=null){
                            val actualPublic=RelayRecovery.normalizeRelayForMatch(state.optString("publicRelay"))
                            val desiredPublic=RelayRecovery.normalizeRelayForMatch(requestedPublicRelay)
                            if(state.optString("relay").isNotEmpty() || actualPublic==null || actualPublic!=desiredPublic){
                                error(if(isBasic)"Tap Stop to close the paused connection, then tap Continue." else "Tap End transfer to close the paused connection, then tap Receive again.")
                            }
                        }
                        if(directHotspotJoin){
                            if(state.optBoolean("connectionRetained") && state.optString("relay").isNotEmpty()){
                                error(if(isBasic)"Tap Stop to close the paused connection, then tap Continue." else "Tap End transfer to close the paused connection, then tap Receive again.")
                            }
                            val directRelayPassword=when{
                                directHotspotRelayPass!=null -> directHotspotRelayPass
                                directHotspotUsesCustomRelay -> AppSettings.activeCustomRelayConfig(this).getOrThrow()?.second.orEmpty()
                                else -> ""
                            }
                            resumed.put("relay","")
                            resumed.put("relayPassword",directRelayPassword)
                            resumed.put("directWifiUsesCustomRelay",directHotspotUsesCustomRelay)
                        } else if(browserPublicRelay==null){
                            val savedNorm=RelayRecovery.normalizeRelayForMatch(resumed.optString("relay"))
                            val activeNorm=RelayRecovery.normalizeRelayForMatch(activeRelay)
                            if(savedNorm!=activeNorm){
                                val savedLabel=resumed.optString("relay").ifBlank{"public relays"}
                                val activeLabel=activeRelay.ifBlank{"public relays"}
                                error(if(isBasic)"This download needs a different connection setting. Ask the sender to send again." else "This partial transfer used $savedLabel, which does not match your current relay ($activeLabel). Switch your relay in Settings → Relays to resume it.")
                            }
                        }
                        resumed.put("resumingCroc",true)
                        if(scannedPakeMode.isNotEmpty() && scannedPakeCode==entered){
                            resumed.put("pakeMode",scannedPakeMode)
                            scannedPakeCode="";scannedPakeMode=""
                        }
                        if(scannedRelay.isNotEmpty() && scannedRelayCode==entered){
                            if(browserPublicRelay!=null){
                                resumed.put("relay","")
                                resumed.put("relayPassword","")
                            }
                            resumed.put("preferredPublicRelay",scannedRelay)
                            scannedRelayCode="";scannedRelay="";scannedRelayFromBrowser=false
                        }
                    }
                    if(effectiveMode in listOf("Croc","EasySendMe"))resumed.put("confirmSas",!AppSettings.isBasicProfile(this) && verifySasReceiveChoice.isChecked)
                    start(resumed);return
                }
            }
        }
        val outgoingCode=if(effectiveMode=="EasySendMe" && rawOutgoing.isNotEmpty()){
            QrSharing.newEasySendMeCode(rawOutgoing)
        } else {
            rawOutgoing
        }
        val confirmSas=!AppSettings.isBasicProfile(this) && shouldConfirmSas(
            action=action,
            effectiveMode=effectiveMode,
            browserSend=browserSend && !localOnly,
            sendChecked=verifySasSendChoice.isChecked,
            receiveChecked=verifySasReceiveChoice.isChecked,
        )
        val customRelayConfig=if(effectiveMode=="Croc" && !localOnly && !hasDirectLanIp && !(action=="send" && browserSend) && browserPublicRelay==null && (!directHotspotJoin || directHotspotUsesCustomRelay)){
            AppSettings.activeCustomRelayConfig(this).getOrThrow()
        } else null
        val effectiveRelay=when{
            action=="send" && effectiveMode=="Croc" && browserSend -> ""
            localOnly || hasDirectLanIp || browserPublicRelay!=null || directHotspotJoin -> ""
            effectiveMode=="EasySendMe" -> AppSettings.easySendMeCrocRelay(this)
            else -> customRelayConfig?.first.orEmpty()
        }
        val effectiveRelayPassword=when{
            effectiveMode!="Croc" || localOnly || hasDirectLanIp || (action=="send" && browserSend) || browserPublicRelay!=null -> ""
            directHotspotRelayPass!=null -> directHotspotRelayPass
            directHotspotJoin && !directHotspotUsesCustomRelay -> ""
            else -> customRelayConfig?.second.orEmpty()
        }
        val c=JSONObject().put("id",UUID.randomUUID().toString()).put("mode",effectiveMode).put("action",action).put("code",if(effectiveMode=="Sendme") "" else if(action=="send")outgoingCode else entered).put("ticket",if(effectiveMode=="Sendme")entered else "").put("text",if(sendingText)message.text.toString() else "").put("uris",JSONArray(if(action=="send" && !sendingText)sources.map{it.toString()} else emptyList<String>())).put("payloadNames",JSONArray(if(action!="send")emptyList<String>() else if(sendingText)listOf("Text") else sources.map{sourceName(it)})).put("relay",effectiveRelay).put("relayPassword",effectiveRelayPassword).put("directWifiUsesCustomRelay",directHotspotUsesCustomRelay).put("localOnly",localOnly && !hasDirectLanIp).put("broadcast",action=="send" && effectiveMode=="Sendme" && broadcastChoice.isChecked).put("confirmSas",confirmSas)
        val allowEsmProbe=action=="receive" &&
            effectiveMode=="Croc" &&
            !localOnly &&
            !hasDirectLanIp &&
            !directHotspotJoin &&
            browserPublicRelay==null &&
            effectiveRelay.isEmpty() &&
            !(scannedRelay.isNotEmpty() && scannedRelayCode==entered) &&
            explicitCrocInputCode!=entered &&
            rawEnteredBeforeNormalize==entered &&
            QrSharing.crocCommandCode(rawEnteredBeforeNormalize)==null &&
            CrocResumeTimeout.canProbeEsmFallback(entered,RelayRecovery.esmRelays)
        if(allowEsmProbe)c.put("allowEsmProbe",true)
        if(hasDirectLanIp)c.put("directLanIp",directLanIp)
        if(action=="send" && effectiveMode=="Croc" && !browserSend && !localOnly && confirmSas && activeSendSasToken.isNotEmpty()){
            c.put("crocSasResumeToken",activeSendSasToken)
        }
        if(action=="receive" && effectiveMode=="Croc" && scannedPeerVpnCode.isNotEmpty() && scannedPeerVpnCode==entered){
            c.put("peerVpnDetected",true)
            scannedPeerVpnCode=""
        }
        if(action=="receive" && effectiveMode=="Croc" && scannedPakeMode.isNotEmpty() && scannedPakeCode==entered){
            c.put("pakeMode",scannedPakeMode)
            scannedPakeCode="";scannedPakeMode=""
        }
        if(action=="receive" && effectiveMode=="Croc" && scannedRelay.isNotEmpty() && scannedRelayCode==entered){
            if(!localOnly && !hasDirectLanIp)c.put("preferredPublicRelay",scannedRelay)
            scannedRelayCode="";scannedRelay="";scannedRelayFromBrowser=false
        }
        if(action=="receive") require(code.text.isNotBlank()){if(isBasic)"Enter a code" else "Enter a code or ticket"}
        if(action=="receive")c.remove("payloadNames")
        if(action=="send" && (preserveRandom || (localOnly && outgoingCode.isEmpty()))) c.put("randomCode",true)
        if(action=="send" && !sendingText)c.put("sourceNames",c.getJSONArray("payloadNames"))
        if(action=="send")c.put("skipDuplicateFiles",AppSettings.skipDuplicateFiles(this))
        if(action=="send") require(if(sendingText)message.text.isNotBlank() else sources.isNotEmpty()){if(sendingText)"Enter text to send" else "Select files or a folder"}
        if(effectiveMode!="Croc") c.put("text","")
        if(action=="send" && !localOnly && effectiveMode!="Sendme" && !(effectiveMode=="Croc" && browserSend) && persistCode && outgoingCode.isNotEmpty()){
            val remembered=if(effectiveMode=="EasySendMe")QrSharing.newEasySendMeCode(outgoingCode) else outgoingCode
            AppSettings.remember(this,effectiveMode,"send",remembered)
            AppSettings.setCode(this,effectiveMode,outgoingCode)
        }
        val replacementBackup=if(action=="send" && keepPairedReplacements && !replaceFromSessionId.isNullOrBlank()){
            promotePairedOffersForReplacement(replaceFromSessionId)
        } else {
            if(action=="send" && !keepPairedReplacements)pairingState.clearSentPairedOffers()
            else if(action!="send" && !keepPairedReplacements){
                pairingState.clearActivePairedOffer()
                pairingState.discardPendingReplacement()
            }
            null
        }
        try {
            start(c)
        } catch (err: Exception) {
            replacementBackup?.let { restorePairedReplacementBackup(it) }
            throw err
        }
    }
    private fun canReadSendSource(uri:Uri):Boolean = runCatching {
        when(uri.scheme){
            "file"->File(requireNotNull(uri.path)).let{it.canRead() && (it.isFile || it.isDirectory)}
            "content"->if(android.provider.DocumentsContract.isTreeUri(uri)){
                val doc=Storage.treeRoot(uri)
                contentResolver.query(doc,arrayOf(android.provider.DocumentsContract.Document.COLUMN_DOCUMENT_ID),null,null,null)
                    ?.use{it.moveToFirst()}==true
            } else {
                contentResolver.openAssetFileDescriptor(uri,"r")?.use{true}==true
            }
            else->false
        }
    }.getOrDefault(false)

    internal fun restoreSendPayload(saved:JSONObject=TransferService.state(this),allowCompleted:Boolean=false,localOnly:Boolean=false,bypassOfflineCheck:Boolean=false){
        val isBasic=AppSettings.isBasicProfile(this)
        if(isBasic && saved.optString("relay").isNotEmpty()){
            alert("This send used a custom relay. Switch to Advanced in Settings to resend it.")
            return
        }
        val effectiveRelay=if(isBasic)"" else saved.optString("relay").ifBlank{AppSettings.relay(this)}
        val savedMode=saved.optString("mode")
        val savedBrowser=saved.optBoolean("browserSend")
        val allowLanResend=localOnly || bypassOfflineCheck || NetworkStatus.allowsOfflineLanCroc(savedMode,savedBrowser,effectiveRelay)
        if(!allowLanResend && !NetworkStatus.isDeviceOnline(this)){
            confirmOfflineLan(
                onContinue=if(!(savedMode=="Croc" && savedBrowser)) ({restoreSendPayload(saved,allowCompleted,localOnly=true)}) else null,
                onTryOnline={restoreSendPayload(saved,allowCompleted,localOnly=false,bypassOfflineCheck=true)},
            )
            return
        }
        require(!configurationLocked()){"Stop the active transfer first"}
        if(allowCompleted)require(saved.optString("action")=="send" && TransferLabels.hasSendPayload(saved)){"There is no send payload to restore."}
        else require(TransferLabels.canResend(saved)){"There is no interrupted send to restore."}
        val selected=saved.optString("mode")
        val text=if(selected=="Croc")saved.optString("text") else ""
        val previousSources=saved.optJSONArray("uris") ?: JSONArray()
        val previousNames=saved.optJSONArray("sourceNames") ?: saved.optJSONArray("payloadNames")
        val available=mutableListOf<Uri>()
        val unavailable=mutableListOf<String>()
        for(index in 0 until previousSources.length()){
            val uri=Uri.parse(previousSources.getString(index))
            if(canReadSendSource(uri))available.add(uri)
            else unavailable.add(previousNames?.optString(index).orEmpty().ifBlank{"Item ${index+1}"})
        }
        if(text.isEmpty() && available.isEmpty()){
            alert("Select these files or folders again to resend them:\n${unavailable.joinToString("\n")}")
            return
        }
        selectMode(selected)
        browserSend=selected=="Croc" && saved.optBoolean("browserSend")
        sendKind=if(text.isNotEmpty())"text" else "files"
        sources.clear();sources.addAll(available);restartedNames.clear()
        message.setText(text)
        setBroadcastCheckedQuietly(selected=="Sendme" && saved.optBoolean("broadcast"))
        if(unavailable.isNotEmpty())inlineTransferDismissedSession=TransferService.state(this).optString("id")
        selectTab("send")
        val restoredCode=saved.optString("code")
        val restoredIsRandom=saved.optBoolean("randomCode")
        if(!restoredIsRandom || restoredCode.isEmpty())setSendCodeQuietly(restoredCode)
        refreshSelection()
        activeSendSasToken=if(!isBasic && saved.optString("status")!="complete" && selected=="Croc" && !browserSend && unavailable.isEmpty() && verifySasSendChoice.isChecked) saved.optString("crocSasResumeToken") else ""
        if(unavailable.isEmpty()){
            val overrideMode=if(localOnly && selected=="EasySendMe")"Croc" else null
            launch(
                "send",
                overrideCode=restoredCode.takeIf{overrideMode==null && it.isNotEmpty() && selected in listOf("Croc","EasySendMe") && !browserSend},
                persistCode=!restoredIsRandom && overrideMode==null,
                preserveRandom=restoredIsRandom || overrideMode!=null,
                keepPairedReplacements=!allowCompleted,
                replaceFromSessionId=saved.optString("id").takeIf{!allowCompleted},
                overrideMode=overrideMode,
                localOnly=localOnly,
                bypassOfflineCheck=bypassOfflineCheck,
            )
        } else {
            screenScroll.post{screenScroll.smoothScrollTo(0,0)}
            alert("Available items were restored. Select these items again before sending:\n${unavailable.joinToString("\n")}")
        }
    }
    internal fun resume(replace:Boolean,draftText:String?=null,localOnly:Boolean=false,bypassOfflineCheck:Boolean=false) {
        val c=TransferCleanup.recoverEasyReceive(this,TransferService.state(this))
        val resumeRelay=c.optString("relay").ifBlank{AppSettings.relay(this)}
        val resumeMode=c.optString("mode")
        val allowLanCroc=localOnly || bypassOfflineCheck ||
            NetworkStatus.allowsOfflineLanCroc(resumeMode,false,resumeRelay) ||
            (resumeMode=="Croc" && LocalWifiHandoff.isJoined())
        if(!allowLanCroc && !NetworkStatus.isDeviceOnline(this)){
            val canLan=resumeMode=="Croc" || (resumeMode=="Sendme" && NativeBridge.isDirectLanTicket(c.optString("ticket")))
            confirmOfflineLan(
                onContinue=if(canLan) ({resume(replace,draftText,localOnly=true)}) else null,
                onTryOnline={resume(replace,draftText,localOnly=false,bypassOfflineCheck=true)},
            )
            return
        }
        if(localOnly)c.put("localOnly",true).put("relay","").put("relayPassword","")
        require(c.has("id")){"No interrupted transfer"}
        require(c.optString("status") !in listOf("running","stopping")){"Transfer is still running"}
        val isBasic=AppSettings.isBasicProfile(this)
        if(replace) {
            val ticketMode=c.optString("mode")=="Sendme"
            val (panel,entry)=buildQrInputPanel(true,{launchQrScanner(reconnectScanner)}){
                hint=if(isBasic)"Enter the sender’s current code" else if(ticketMode)"Paste the sender’s new ticket" else "Sender’s current EasySendMe code"
                if(draftText!=null)setText(draftText) else if(!ticketMode)setText(c.optString("code"))
            }
            val guidance=when {
                isBasic && !ticketMode && !EasyReceive.hasSavedTicket(c,NativeBridge::hash)->
                    "Enter the code shown by the sender. Keep the sender sharing until the transfer starts."
                isBasic->
                    "Ask the sender to share the same files again, then enter their current code. Matching saved data continues automatically."
                !ticketMode && !EasyReceive.hasSavedTicket(c,NativeBridge::hash)->
                    "Enter the code shown by the sender. Keep the sender sharing until the ticket is received."
                else->
                    "Ask the sender to share the exact same files again, then enter their ${if(ticketMode)"new ticket" else "current code (it can be unchanged)"}. Matching saved data continues automatically."
            }
            reconnectInput=entry;reconnectTicketMode=ticketMode
            val dialogTitle=if(isBasic)"Current code" else if(ticketMode)"New Sendme ticket" else "Current EasySendMe code"
            reconnectDialog=AlertDialog.Builder(this).setTitle(dialogTitle).setMessage(guidance).setView(panel).setNegativeButton("Cancel",null).setPositiveButton(if(isBasic)"Continue" else "Receive"){_,_->
                if(!ensureOnlineForTransfer(allowLanCroc))return@setPositiveButton
                if(entry.text.isNotBlank()) {
                    val next=entry.text.toString().trim()
                    if(ticketMode){
                        val normalized=QrSharing.sendmeCommandTicket(next)
                            ?: runCatching{QrSharing.reconnectValueForProfile(next,"Sendme",basic=isBasic){NativeBridge.hash(it).isNotEmpty()}}.getOrDefault(next)
                        if(NativeBridge.hash(normalized).isEmpty() || NativeBridge.hash(normalized)!=NativeBridge.hash(c.optString("ticket"))){
                            alert(if(isBasic)"This code didn’t match the saved files. Ask the sender to share the same files again, then enter their new code." else "This ticket didn’t match the saved files. Ask the sender to share the original files again, then paste their new ticket.")
                            return@setPositiveButton
                        }
                        val nextLocalOnly=localOnly && NativeBridge.isDirectLanTicket(normalized)
                        if(!nextLocalOnly && !NetworkStatus.isDeviceOnline(this)){
                            ensureOnlineForTransfer(false)
                            return@setPositiveButton
                        }
                        c.put("ticket",normalized).put("localOnly",nextLocalOnly)
                    }else {
                        val wireCode=QrSharing.newEasySendMeCode(next)
                        if(QrSharing.easySendMeCode(wireCode)==null){
                            alert(if(isBasic)"Enter a valid code." else "Enter the sender’s EasySendMe code.")
                            return@setPositiveButton
                        }
                        EasyReceive.requestLookup(c,wireCode)
                    }
                    if(selectedMode()==c.optString("mode"))code.setText(receivedCodeText(c))
                    if(c.optString("mode") in listOf("Croc","EasySendMe"))c.put("confirmSas",!isBasic && verifySasReceiveChoice.isChecked)
                    start(c)
                }
            }.create().also{dialog->dialog.setCanceledOnTouchOutside(false);dialog.setOnDismissListener{reconnectDialog=null;reconnectInput=null};dialog.show()}
        } else {
            if(c.optString("mode")=="EasySendMe" && !EasyReceive.reuseSavedTicket(c,NativeBridge::hash)){
                alert(if(isBasic)"This download needs the sender’s current code." else "This receive has no saved Sendme ticket. Enter the sender’s current EasySendMe code.")
                return
            }
            if(c.optString("mode")=="Croc")c.put("resumingCroc",true)
            if(c.optString("mode") in listOf("Croc","EasySendMe"))c.put("confirmSas",!isBasic && verifySasReceiveChoice.isChecked)
            start(c)
        }
    }
    internal fun start(c:JSONObject){
        pendingCrocRestartId=""
        require(c.optString("mode") in EngineOptions.all){"Unknown transfer engine"}
        if(c.optString("action")=="send" && c.optString("mode")=="Croc"){
            c.put("browserSend",browserSend)
            val savedRoute=AppSettings.crocRoutePreference(this)
            // Never weaken an explicit Always Relay pin from the Quick Actions Croc shortcut.
            val route=if(quickCrocRelayKeepLan && savedRoute!=CrocRoutePreference.ALWAYS_RELAY) CrocRoutePreference.PREFER_RELAY_KEEP_LAN else savedRoute
            c.put("crocRoutePreference",route.name)
        }
        val current=TransferService.state(this)
        if(current.optBoolean("connectionRetained") && c.optString("mode")=="Croc" && current.optString("id")==c.optString("id") && current.optString("status")=="paused"){
            val basic=AppSettings.isBasicProfile(this)
            require(current.optString("code")==c.optString("code")){if(basic)"Tap Stop to close the paused connection, then tap Continue." else "Tap End transfer to close the paused connection, then tap Resume with the new code."}
            require(current.optString("relay")==c.optString("relay")){if(basic)"Tap Stop to close the paused connection, then tap Continue." else "Tap End transfer to close the paused connection, then tap Receive again."}
            val preferredPublic=c.optString("preferredPublicRelay").trim()
            if(preferredPublic.isNotEmpty()){
                val actual=RelayRecovery.normalizeRelayForMatch(current.optString("publicRelay"))
                val desired=RelayRecovery.normalizeRelayForMatch(preferredPublic)
                require(actual!=null && actual==desired){if(basic)"Tap Stop to close the paused connection, then tap Continue." else "Tap End transfer to close the paused connection, then tap Receive again."}
            }
            startService(Intent(this,TransferService::class.java).setAction("resume"));selectTransferTab(c.optString("action"));return
        }
        TransferLabels.startRejectionReason(current,c,TransferService.isBusy(),basic=AppSettings.isBasicProfile(this))?.let{error(it)}
        c.remove("log");c.remove("message");pendingStartId=c.optString("id");pendingStartAtMs=android.os.SystemClock.elapsedRealtime();lockConfiguration(true)
        var handoff:File?=null
        try{
            val service=Intent(this,TransferService::class.java).putExtra("sessionId",c.optString("id")).putExtra("mode",c.optString("mode")).putExtra("action",c.optString("action"))
            val serializedConfig=c.toString()
            if(serializedConfig.length>8192){
                handoff=File(File(cacheDir,"start-config").apply{mkdirs()},"${UUID.randomUUID()}.json").apply{writeText(serializedConfig,Charsets.UTF_8)}
                service.putExtra("configFile",handoff.name)
            }else service.putExtra("config",serializedConfig)
            startForegroundService(service);status.text="Starting…"
            hasTransferCard=true
            inlineTransferDismissedSession=""
            selectTransferTab(c.optString("action"))
        }catch(error:Exception){handoff?.delete();pendingStartId="";pendingStartAtMs=0L;lockConfiguration(configurationLocked());throw error}
    }
    internal fun triggerBasicCrocSwitch(s:JSONObject){
        val saved=JSONObject(s.toString())
        if(s.optBoolean("broadcast"))return
        if(s.optString("action")!="send"){
            showTopToast("Ask the sender to tap Try faster route and share the new code.",3_500L)
            return
        }
        val m=ProgressEvents.metrics(s)
        if(s.optString("status")=="running" && !m.preparing && m.done>0L){
            if(SlowRelayAdvisor.isHighProgress(s)){
                showTopToast("Transfer is more than halfway done — keeping current route.",3_000L)
                return
            }
            slowRelaySwitchDialog?.dismiss()
            slowRelaySwitchDialog=AlertDialog.Builder(this)
                .setTitle("Start over on another route?")
                .setMessage("Switching stops this transfer and restarts from the beginning. The other device will need your new code.")
                .setPositiveButton("Start over"){_,_->
                    val cur=TransferService.state(this)
                    if(AppSettings.isBasicProfile(this) && cur.optString("id")==saved.optString("id") && cur.optString("status")=="running" && !cur.optBoolean("broadcast")){
                        if(SlowRelayAdvisor.isHighProgress(cur)){
                            showTopToast("Transfer is more than halfway done — keeping current route.",3_000L)
                        }else{
                            executeBasicCrocSwitch(cur,"Trying faster route…")
                        }
                    }
                }
                .setNegativeButton("Keep current",null)
                .create().also{dialog->
                    dialog.setCanceledOnTouchOutside(false)
                    dialog.setOnDismissListener{if(slowRelaySwitchDialog===dialog)slowRelaySwitchDialog=null}
                    dialog.show()
                }
            return
        }
        executeBasicCrocSwitch(saved,if(s.optString("status")=="running")"Trying faster route…" else "Trying backup route…")
    }
    private fun executeBasicCrocSwitch(saved:JSONObject,toast:String="Trying backup route…"){
        if(TransferService.isBusy()){
            pendingBasicCrocSwitch=saved
            pendingBasicCrocSwitchToast=toast
            slowRelayButton.isEnabled=false
            slowRelayText.text="Switching to a faster route…"
            startService(Intent(this,TransferService::class.java).setAction("stop"))
            return
        }
        launchBasicCrocFallback(saved,toast)
    }
    private fun launchBasicCrocFallback(saved:JSONObject,toast:String="Trying backup route…"):Boolean{
        if(!AppSettings.hasChosenProfile(this) || !notificationsAllowed())return false
        if(!ensureOnlineForMode("Croc",false,""))return false
        val previousSources=saved.optJSONArray("uris") ?: JSONArray()
        val available=mutableListOf<Uri>()
        val unavailable=mutableListOf<String>()
        val previousNames=saved.optJSONArray("sourceNames") ?: saved.optJSONArray("payloadNames")
        for(i in 0 until previousSources.length()){
            val uri=Uri.parse(previousSources.getString(i))
            if(canReadSendSource(uri))available.add(uri)
            else unavailable.add(previousNames?.optString(i).orEmpty().ifBlank{"Item ${i+1}"})
        }
        if(available.isEmpty() || unavailable.isNotEmpty()){
            showTopToast("Some files are no longer available. Select your files again to send.",3_500L)
            return false
        }
        val names=if(previousNames!=null && previousNames.length()==available.size)previousNames
            else JSONArray(available.map{sourceName(it)})
        val next=JSONObject()
            .put("id",UUID.randomUUID().toString())
            .put("mode","Croc")
            .put("action","send")
            .put("code","")
            .put("ticket","")
            .put("text","")
            .put("uris",JSONArray(available.map{it.toString()}))
            .put("payloadNames",names)
            .put("sourceNames",names)
            .put("relay","")
            .put("relayPassword","")
            .put("broadcast",false)
            .put("confirmSas",false)
            .put("skipDuplicateFiles",AppSettings.skipDuplicateFiles(this))
        val replacementBackup=promotePairedOffersForReplacement(saved.optString("id"))
        val prevMode=selectedMode()
        val prevBrowserSend=browserSend
        return runCatching{
            browserSend=false
            selectMode("Croc")
            start(next)
            showTopToast(toast,3_500L)
            true
        }.getOrElse{err->
            browserSend=prevBrowserSend
            selectMode(prevMode)
            restorePairedReplacementBackup(replacementBackup)
            showTopToast(err.message ?: "Could not start backup route.",3_500L)
            false
        }
    }
    internal fun render() {
        drainPendingReplacementOffer()
        val s=TransferService.state(this);renderCrocSasPrompt(s);renderCrocReview(s);renderSendmeReview(s);renderCrocPartialPrompt(s);renderSlowRelayPrompt(s)
        if(TransferLabels.isPendingStartStale(pendingStartId,s,TransferService.isBusy(),android.os.SystemClock.elapsedRealtime()-pendingStartAtMs)){
            pendingStartId="";pendingStartAtMs=0L;previous=""
        }
        if(pendingCrocRestartId.isNotEmpty()){
            when(TransferLabels.evaluatePendingCrocRestart(pendingCrocRestartId,s,TransferService.isBusy())){
                TransferLabels.CrocRestartAction.CLEAR->{pendingCrocRestartId=""}
                TransferLabels.CrocRestartAction.KEEP_WAITING->{}
                TransferLabels.CrocRestartAction.OPEN_PROMPT->{
                    pendingCrocRestartId=""
                    if(!isFinishing && !isDestroyed && crocHistoryDialog==null){
                        runCatching{showCrocResume(TransferCleanup.recoverEasyReceive(this,s))}
                            .onFailure{alert(it.message ?: "Could not resume")}
                    }
                }
            }
        }
        val isBusy=TransferService.isBusy()
        if(openStorageCleanupWhenIdle && cleanupDialog?.isShowing==true){
            openStorageCleanupWhenIdle=false
        }
        val canOpenStorageCleanup=openStorageCleanupWhenIdle && !isBusy && !configurationLocked() && !cleanupScanning
        if(canOpenStorageCleanup){
            openStorageCleanupWhenIdle=false
            showStorageCleanup(true)
        }
        val isBasic=AppSettings.isBasicProfile(this)
        val pendingSwitch=pendingBasicCrocSwitch
        val canRunPendingSwitch=pendingSwitch!=null && !isBusy && s.optString("status") !in listOf("running","stopping","complete")
        val canAutoCrocFallback=isBasic && AppSettings.hasChosenProfile(this) && notificationsAllowed() && tab=="send" &&
            s.optString("status")=="interrupted" && s.optBoolean("suggestCroc") &&
            s.optString("action")=="send" && s.optString("mode") in listOf("EasySendMe","Sendme") &&
            !s.optBoolean("broadcast") && !s.optBoolean("ticketAdvertised") &&
            s.optString("ticket").isEmpty() && !s.optBoolean("peerJoined") &&
            !isBusy && s.optString("id")!=inlineTransferDismissedSession &&
            autoCrocFallbackSession!=s.optString("id")
        val value=s.toString()
        if(value==previous && showedRetainedSelection==sources.isNotEmpty() && !canRunPendingSwitch && !canAutoCrocFallback)return
        previous=value
        if(tab=="history")refreshHistoryPanel(false)
        updateTransferAccent(s.optString("mode"))
        if(s.optString("id")==pendingStartId){pendingStartId="";pendingStartAtMs=0L}
        hasTransferCard=s.optString("id").isNotEmpty()
        showTransferPage()
        if(s.optString("id").isNotEmpty() && s.optString("id")!=renderedSession){
            renderedSession=s.optString("id")
            if(s.optString("mode") in EngineOptions.all){
                selectMode(s.optString("mode"))
                if(s.optString("action")=="receive" && s.optString("status")!="complete")code.setText(receivedCodeText(s))
            }
            updatePanels()
        }
        val running=s.optString("status")=="running";val stopping=s.optString("status")=="stopping"
        val paused=s.optString("status") in listOf("paused","interrupted")
        val receiving=s.optString("action")=="receive"
        if(s.optString("status")=="complete" && clearedPayloadSession!=s.optString("id")){
            clearedPayloadSession=s.optString("id")
            if(!receiving){
                pairingState.clearSentPairedOffers()
                sources.clear();restartedNames.clear();message.setText("")
                clearSendSasToken()
                if(!isBasic)setVerifySasChecked(true,false)
                refreshSelection()
            } else {
                val completedId=s.optString("id")
                if(pairingState.activePairedOffer?.sessionId==completedId)pairingState.clearActivePairedOffer()
                if(pairingState.pendingReplacementPrevSessionId==completedId)pairingState.discardPendingReplacement()
                if(!isBasic)setVerifySasChecked(false,false)
                code.setText("")
            }
            if(initialStateRendered && hapticCompletedSession!=s.optString("id")){
                hapticCompletedSession=s.optString("id")
                performHaptic(confirm=true)
            }
            updatePanels()
        }
        initialStateRendered=true
        if(!receiving && s.optString("mode")=="Croc" && !s.optBoolean("browserSend") && s.optString("status")!="complete" && s.has("crocSasResumeToken") && s.optString("id")!=capturedSendSasSession){
            capturedSendSasSession=s.optString("id")
            activeSendSasToken=s.optString("crocSasResumeToken")
        }
        if(!receiving && s.optString("status") in listOf("interrupted","stopped") && retainedCodeSession!=s.optString("id")){
            retainedCodeSession=s.optString("id")
            restartedNames.clear()
            if(!s.optBoolean("browserSend") && !s.optBoolean("randomCode") && s.optString("mode")!="Sendme" && selectedMode()==s.optString("mode") && s.optString("code").isNotEmpty())setSendCodeQuietly(s.optString("code"))
        }
        if(pendingSwitch!=null && (s.optString("status")=="complete" || (pendingSwitch.optString("id").isNotEmpty() && s.optString("id")!=pendingSwitch.optString("id")))){
            pendingBasicCrocSwitch=null
            pendingBasicCrocSwitchToast="Trying backup route…"
        }
        if(canRunPendingSwitch && pendingSwitch!=null){
            val switchToast=pendingBasicCrocSwitchToast
            pendingBasicCrocSwitch=null
            pendingBasicCrocSwitchToast="Trying backup route…"
            val matchesSource=pendingSwitch.optString("id").isEmpty() || s.optString("id")==pendingSwitch.optString("id")
            if(matchesSource && launchBasicCrocFallback(pendingSwitch,switchToast))return
        }
        if(canAutoCrocFallback){
            autoCrocFallbackSession=s.optString("id")
            if(launchBasicCrocFallback(s))return
        }
        showedRetainedSelection=sources.isNotEmpty()
        transferDirection.visibility=if(isBasic)View.GONE else View.VISIBLE
        if(!isBasic)setTextIfChanged(transferDirection,"${s.optString("mode")} · ${if(receiving)"Receive on this device" else "Send from this device"}")
        val canEditConfig=!panelConfigurationLocked(s)
        sendCode.isEnabled=canEditConfig;clearSendCode.isEnabled=canEditConfig;clearReceiveCode.isEnabled=canEditConfig;sendCodeActions.isEnabled=canEditConfig
        if(::basicCustomCodeToggle.isInitialized)basicCustomCodeToggle.isEnabled=canEditConfig
        for(index in 0 until sendCodeActions.childCount)sendCodeActions.getChildAt(index).isEnabled=canEditConfig
        if(!isBasic)updateRecentVisibility()
        status.text=if(isBasic)TransferLabels.basicTitle(s) else TransferLabels.title(s)
        val connectionText=TransferRoute.connectionSummary(s)
        route.text=connectionText.orEmpty()
        route.visibility=if(connectionText!=null)View.VISIBLE else View.GONE
        updateVpnBadges()
        val m=ProgressEvents.metrics(s)
        val progress=if(m.total>0 || s.optInt("filesTotal")>0)"${m.percentText} · ${ProgressEvents.size(m.done)} of ${ProgressEvents.size(m.total)}" else if(s.has("percent"))"${m.percentText} · ${s.optString("progress")}" else s.optString("progress")
        val rate=if(running && m.speed>0)"${ProgressEvents.size(m.speed.toLong())}/s"+ (ProgressEvents.eta(m.done,m.total,m.speed)?.let{" · $it left"} ?: "") else ""
        val files=if(s.optInt("filesTotal")>0)"${s.optInt("filesDone")} / ${s.optInt("filesTotal")} files" else ""
        val waitingForReceiver=running && !receiving && s.optString("phase")=="Waiting for receiver" && !s.optBoolean("troubleshooting")
        // A13: bound the detail text (was every payload name, unbounded).
        val names=s.optJSONArray("payloadNames")?.let{a->
            if(waitingForReceiver && a.length()>1){
                val first=a.optString(0)
                if(m.total>0)"$first + ${a.length()-1} more · ${ProgressEvents.size(m.total)}" else "$first + ${a.length()-1} more"
            } else {
                val shown=(0 until minOf(a.length(),6)).joinToString("\n"){a.optString(it)}
                if(a.length()>6)"$shown\n… and ${a.length()-6} more" else shown
            }
        }.orEmpty()
        val skipped=if(isBasic)"" else s.optInt("skippedDuplicateFiles").takeIf{it>0}?.let{if(it==1)"Skipped 1 identical file" else "Skipped $it identical files"}.orEmpty()
        val batteryHint=if(
            !isBasic &&
            s.optString("status")=="interrupted" &&
            s.optString("mode")=="Croc" &&
            s.optInt("crocExit")==1 &&
            s.optString("phase") in listOf("Waiting for receiver","Waiting for sender","Finding sender") &&
            !unrestricted()
        )"If the screen turned off, open Settings → Battery and choose Unrestricted." else ""
        val esmFallbackTip=TransferLabels.esmFallbackNotice(s).orEmpty()
        setTextIfChanged(detail,if(isBasic){
            if(s.optString("status")=="complete")listOf(names,TransferLabels.basicMessage(s),esmFallbackTip,TransferTiming.elapsedText(s),TransferTiming.averageText(s)).filter{it.isNotEmpty()}.joinToString("\n")
            else if(waitingForReceiver)listOf(TransferLabels.basicMessage(s),names).filter{it.isNotEmpty()}.joinToString("\n")
            else listOf(TransferLabels.basicMessage(s),names,progress,rate).filter{it.isNotEmpty()}.joinToString("\n")
        }else if(s.optString("status")=="complete")listOf(names,skipped,TransferLabels.message(s),esmFallbackTip,TransferTiming.elapsedText(s),TransferTiming.averageText(s)).filter{it.isNotEmpty()}.joinToString("\n")
            else if(waitingForReceiver)listOf(TransferLabels.message(s,showedRetainedSelection),names,skipped).filter{it.isNotEmpty()}.joinToString("\n")
            else listOf(TransferLabels.message(s,showedRetainedSelection),batteryHint,names,skipped,progress,files,rate,TransferTiming.elapsedText(s),TransferTiming.averageText(s)).filter{it.isNotEmpty()}.joinToString("\n"))
        bar.isIndeterminate=running && m.total==0L && !s.has("percent") && s.optInt("filesTotal")==0
        bar.progress=m.permille
        bar.visibility=if(!waitingForReceiver && (running || paused || stopping || s.optString("status")=="stopped"))View.VISIBLE else View.GONE
        val locked=configurationLocked(s)
        lockConfiguration(locked,s)
        layoutTransferActions(isBasic)
        pause.visibility=if(running || stopping)View.VISIBLE else View.GONE;pause.isEnabled=!stopping
        pause.text=if(stopping){if(receiving)"Pausing…" else if(isBasic)"Cancelling…" else "Stopping…"} else {if(receiving)"Pause" else if(isBasic)"Cancel" else "Stop sharing"}
        resumeButton.visibility=if(paused && receiving && (!isBasic || s.optString("status")=="paused" || TransferLabels.isResumableBasicError(s)))View.VISIBLE else View.GONE
        resumeButton.text=if(isBasic)"Continue" else "Resume"
        resend.visibility=if(TransferLabels.canResend(s))View.VISIBLE else View.GONE
        resend.text=if(isBasic)"Send again" else "Resend"
        endPaused.visibility=if(paused && s.optBoolean("connectionRetained"))View.VISIBLE else View.GONE
        endPaused.text=if(isBasic)"Stop" else "End transfer"
        newTransfer.visibility=if(!running && !stopping && !s.optBoolean("connectionRetained"))View.VISIBLE else View.GONE
        newTransfer.text=if(isBasic)"New transfer" else "Clear transfer card"
        clearTransferNote.visibility=if(isBasic)View.GONE else newTransfer.visibility
        clearTransferNote.text="Clears this card. Saved files and history remain."
        val browserSendActive=running && !receiving && s.optString("mode")=="Croc" && s.optBoolean("browserSend")
        val showShareHero=running && !receiving && !s.optBoolean("troubleshooting") && (waitingForReceiver || TransferLabels.broadcast(s) || browserSendActive)
        val rawShareValue=if(showShareHero) {
            if(browserSendActive) s.optString("code").takeIf{it.isNotEmpty()}?.let{browserShareUrl(s)}.orEmpty()
            else s.optString(if(s.optString("mode")=="Sendme")"ticket" else "code")
        } else ""
        val isLongShare=rawShareValue.length>64 && !browserSendActive
        setTextIfChanged(ticket,if(isLongShare)rawShareValue.take(28)+"…"+rawShareValue.takeLast(14) else rawShareValue)
        if(rawShareValue.isNotEmpty()){
            ticket.typeface=android.graphics.Typeface.MONOSPACE
            ticket.textSize=when{
                browserSendActive -> 13f
                isLongShare -> 13f
                rawShareValue.length<=22 -> 22f
                rawShareValue.length<=30 -> 18f
                else -> 15f
            }
            ticket.letterSpacing=if(browserSendActive || isLongShare)0f else 0.04f
            ticket.gravity=if(browserSendActive || isLongShare)Gravity.START else Gravity.CENTER_HORIZONTAL
            ticketCaption.text=when{
                browserSendActive -> "Share this link"
                isLongShare && !isBasic -> "Share this ticket"
                isLongShare -> "Share this code (long — tap Copy or QR)"
                else -> "Share this code"
            }
        }
        ticketCard.visibility=if(rawShareValue.isNotEmpty())View.VISIBLE else View.GONE
        ticket.visibility=ticketCard.visibility
        val browserCode=s.optString("code").takeIf{browserSendActive && it.isNotEmpty()}
        esmCodeNote.text=when{
            browserCode!=null -> "Code: $browserCode · tap to copy"
            s.optString("mode")=="EasySendMe" -> "Only works with DataBeam apps · tap to copy"
            else -> "Tap to copy"
        }
        esmCodeNote.gravity=if(browserCode!=null)Gravity.START else Gravity.CENTER_HORIZONTAL
        esmCodeNote.visibility=if(rawShareValue.isNotEmpty())View.VISIBLE else View.GONE
        esmCodeNote.setOnClickListener{
            if(browserCode!=null)copyTextToClipboard("DataBeam code",browserCode,"Code copied")
            else ticketCard.performClick()
        }
        sharing.visibility=if(rawShareValue.isNotEmpty())View.VISIBLE else View.GONE
        sendToPairedDevice.visibility=if(rawShareValue.isNotEmpty() && !browserSendActive && PairingStore.load(this).discoveryMode!=PairingStore.DiscoveryMode.OFF)View.VISIBLE else View.GONE
        copyCode.visibility=if(browserSendActive)View.GONE else View.VISIBLE
        copyBrowserLink.visibility=if(browserSendActive)View.VISIBLE else View.GONE
        shareCode.visibility=if(rawShareValue.isNotEmpty())View.VISIBLE else View.GONE
        if(!running || receiving || rawShareValue.isEmpty() || s.optBoolean("troubleshooting")){
            qrDialog?.dismiss();qrDialog=null
        } else if(TransferLabels.shouldAutoHideQr(s) && qrAutoHiddenSession!=s.optString("id")){
            qrAutoHiddenSession=s.optString("id")
            qrDialog?.dismiss();qrDialog=null
        }
        relayNotice.text=if(isBasic || esmFallbackTip.isNotEmpty())"" else s.optString("relayNotice");relayNotice.visibility=if(relayNotice.text.isEmpty())View.GONE else View.VISIBLE
        sendmeFallback.visibility=if(!isBasic && s.optBoolean("suggestSendme"))View.VISIBLE else View.GONE;sendmeFallback.isEnabled=!locked
        crocFallback.visibility=if(!isBasic && s.optBoolean("suggestCroc"))View.VISIBLE else View.GONE;crocFallback.isEnabled=!locked
        val hasCustomRelay=AppSettings.relay(this).isNotEmpty()
        val enteredForEsm=s.optString("code").ifEmpty{code.text.toString().trim()}
        val showTryWithEsm=!running && !stopping && !s.optBoolean("connectionRetained") &&
            TransferLabels.canOfferTryWithEsm(s,isBasic,hasCustomRelay,enteredForEsm) &&
            QrSharing.crocCommandCode(enteredForEsm)==null
        tryWithEsmHint.visibility=if(showTryWithEsm)View.VISIBLE else View.GONE
        tryWithEsmButton.visibility=if(showTryWithEsm)View.VISIBLE else View.GONE
        tryWithEsmButton.isEnabled=!locked
        val showLowSpace=!running && !stopping && isLowStorageError(s.optString("message"))
        freeSpaceButton.visibility=if(showLowSpace)View.VISIBLE else View.GONE;freeSpaceButton.isEnabled=!locked
        val showBasicSlow=isBasic && running && !s.optBoolean("broadcast") && s.optBoolean("slowRelayCrocHint") && !SlowRelayAdvisor.isHighProgress(s)
        val showBasicBackup=isBasic && !running && !receiving && !s.optBoolean("broadcast") && s.optBoolean("suggestCroc") && TransferLabels.hasSendPayload(s)
        if(!showBasicSlow){
            slowRelaySwitchDialog?.dismiss()
            slowRelaySwitchDialog=null
        }
        if(::slowRelayCard.isInitialized){
            val showCard=showBasicSlow || showBasicBackup
            slowRelayCard.visibility=if(showCard)View.VISIBLE else View.GONE
            if(showCard){
                if(pendingBasicCrocSwitch==null){
                    slowRelayButton.isEnabled=true
                    slowRelayText.text=if(showBasicBackup){
                        "Couldn't connect on the regular route."
                    }else if(receiving){
                        if(!m.preparing && m.done>0L)"Transfer is slow on this connection. Switching restarts from the beginning — ask the sender only if you want to start over."
                        else "Transfer is slow on this connection. Ask the sender to tap Try faster route and share the new code."
                    }else{
                        if(!m.preparing && m.done>0L)"Transfer is slow on this connection. Switching restarts from the beginning on another route."
                        else "Transfer is slow on this connection."
                    }
                    slowRelayButton.text=if(showBasicBackup)"Try backup route" else "Try faster route"
                    slowRelayButton.visibility=if(showBasicBackup || !receiving)View.VISIBLE else View.GONE
                }
            }
        }
        val replacement=s.optString("codeRevision");if(replacement.isNotEmpty() && replacement!=lastReplacement){qrDialog?.dismiss();qrDialog=null;lastReplacement=replacement}
        openReceived.visibility=if(receiving && s.optString("status")=="complete" && ((s.optJSONObject("published")?.length() ?: 0)>0 || (s.optJSONObject("publishedDirectories")?.length() ?: 0)>0))View.VISIBLE else View.GONE
        openReceived.text="Open folder"
        if(isBasic){
            val newPrimary=openReceived.visibility!=View.VISIBLE && resumeButton.visibility!=View.VISIBLE && resend.visibility!=View.VISIBLE && endPaused.visibility!=View.VISIBLE
            val toneKey="$newPrimary|$transferAccent"
            if(toneKey!=newTransferToneKey){
                newTransferToneKey=toneKey
                styleTransferActionButton(newTransfer,if(newPrimary)ButtonTone.PRIMARY else ButtonTone.SECONDARY,null,true)
            }
        }
        setTextIfChanged(receivedText,if(receiving)s.optString("text") else "");receivedText.visibility=if(receivedText.text.isEmpty())View.GONE else View.VISIBLE;receivedTextTitle.visibility=receivedText.visibility
        copyReceivedText.visibility=receivedText.visibility
        val receivedTextValue=s.optString("text")
        detectedTextTicket=if(receiving && receivedTextValue!=lastScannedReceivedText){
            lastScannedReceivedText=receivedTextValue
            receivedTextValue.splitToSequence(whitespaceRegex).map{it.trim('"','\'','`')}.firstOrNull{it.startsWith("blob") && NativeBridge.hash(it).isNotEmpty()}.orEmpty()
        } else if(receiving)detectedTextTicket else {lastScannedReceivedText="";""}
        receiveTextTicket.visibility=if(detectedTextTicket.isNotEmpty() && !running && !stopping)View.VISIBLE else View.GONE
        receiveTextTicket.text=if(isBasic)"Download files" else "Receive with Sendme"
        if(isBasic){
            val panelsKey="$tab|${s.optString("id")}|${s.optString("status")}|${isInlineTransferVisible()}"
            if(panelsKey!=lastBasicPanelsKey){
                lastBasicPanelsKey=panelsKey
                updatePanels()
            }
        }
    }

    private fun showTransferPage(){
        val isBasic=AppSettings.isBasicProfile(this)
        if(isBasic){
            val showInline=isInlineTransferVisible()
            val changed=(transferPanel.visibility==View.VISIBLE)!=showInline
            transferPanel.visibility=if(showInline)View.VISIBLE else View.GONE
            transferEmpty.visibility=View.GONE
            if(changed)refreshPairingSendBar()
        }else{
            transferPanel.visibility=if(tab=="transfer" && hasTransferCard)View.VISIBLE else View.GONE
            transferEmpty.visibility=if(tab=="transfer" && !hasTransferCard)View.VISIBLE else View.GONE
        }
    }
    private val relayResultLineRegex=Regex("(?m)^.*(?:Reachable|Unreachable|Check failed|No public relay).*$")
    internal fun relayResultColors(value:CharSequence):CharSequence {
        val colored=android.text.SpannableString(value)
        relayResultLineRegex.findAll(value).forEach{match->
            val good=match.value.contains("Reachable") && !match.value.contains("Unreachable")
            colored.setSpan(android.text.style.ForegroundColorSpan(if(good)ThemeTokens.successText else ThemeTokens.warningText),match.range.first,match.range.last+1,android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        }
        return colored
    }
    private fun openReceivedFolder(){
        openDownloadFolder(TransferService.state(this).optString("saveFolder"))
    }
    internal fun openDownloadFolder(folder:String,wrapper:String=""){
        val uri=if(folder.isNotEmpty())Storage.folderDocument(this,folder,wrapper)
            else android.provider.DocumentsContract.buildDocumentUri("com.android.externalstorage.documents","primary:Download/DataBeam"+if(wrapper.isEmpty())"" else "/$wrapper")
        val reuse=Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP
        val grant=if(folder.isNotEmpty())Intent.FLAG_GRANT_READ_URI_PERMISSION else 0
        try{startActivity(Intent(Intent.ACTION_VIEW).setDataAndType(uri,android.provider.DocumentsContract.Document.MIME_TYPE_DIR).addFlags(reuse or grant))}
        catch(_:ActivityNotFoundException){startActivity(Intent(android.app.DownloadManager.ACTION_VIEW_DOWNLOADS).addFlags(reuse))}
    }
    internal fun alert(s:String){AlertDialog.Builder(this).setMessage(s).setPositiveButton("OK",null).show()}
    private fun addPickedUris(incoming:List<Uri>){
        if(panelConfigurationLocked()){showTopToast("Finish or pause the transfer before changing files",2_400L);return}
        val fresh=incoming.distinct().filter{it !in sources}
        if(incoming.isNotEmpty()){clearSendSasToken();clearShareAlternate()}
        sources.addAll(fresh)
        fresh.forEach{restartedNames.remove(it);runCatching{contentResolver.takePersistableUriPermission(it,Intent.FLAG_GRANT_READ_URI_PERMISSION)}}
        refreshSelection()
    }
    @Deprecated("Legacy result API") override fun onActivityResult(request:Int,result:Int,data:Intent?){
        super.onActivityResult(request,result,data);if(request !in listOf(10,11) || result!=RESULT_OK || data==null)return
        val incoming=mutableListOf<Uri>()
        data.clipData?.let{for(i in 0 until it.itemCount)it.getItemAt(i).uri?.let(incoming::add)} ?: data.data?.let{incoming.add(it)}
        addPickedUris(incoming)
    }
    private fun isInternalAppFileUri(uri:Uri):Boolean {
        if(!"file".equals(uri.scheme,ignoreCase=true))return false
        val path=uri.path ?: return true
        val targetPath=runCatching{File(path).canonicalFile.toPath()}.getOrElse{runCatching{File(path).absoluteFile.toPath()}.getOrElse{return true}}
        val roots=listOfNotNull(
            applicationInfo?.dataDir?.let(::File),
            filesDir.parentFile,
            cacheDir,
        ).mapNotNull{root->runCatching{root.canonicalFile.toPath()}.getOrElse{runCatching{root.absoluteFile.toPath()}.getOrNull()}}
        return roots.any{targetPath.startsWith(it)}
    }
    @Suppress("DEPRECATION") private fun acceptShare(i:Intent){
        if(i.action !in listOf(Intent.ACTION_SEND,Intent.ACTION_SEND_MULTIPLE,Intent.ACTION_PROCESS_TEXT))return
        val rawIncoming=mutableListOf<Uri>()
        if(i.action==Intent.ACTION_SEND_MULTIPLE)i.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM)?.filterNotNull()?.let(rawIncoming::addAll)
        else i.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)?.let{rawIncoming.add(it)}
        if(rawIncoming.isEmpty())i.clipData?.let{clip->for(index in 0 until clip.itemCount)clip.getItemAt(index).uri?.let{rawIncoming.add(it)}}
        val incoming=rawIncoming.filterNot(::isInternalAppFileUri).distinct()
        val text=i.getCharSequenceExtra(if(i.action==Intent.ACTION_PROCESS_TEXT)Intent.EXTRA_PROCESS_TEXT else Intent.EXTRA_TEXT)?.toString()
            ?: if(rawIncoming.isEmpty())i.clipData?.takeIf{it.itemCount>0}?.getItemAt(0)?.text?.toString().orEmpty() else ""
        if(incoming.isEmpty() && text.isBlank())return
        if(panelConfigurationLocked()){showTopToast("Finish or pause the transfer before changing files",3_500L);return}
        clearSendSasToken()
        sources.clear();sources.addAll(incoming)
        if(i.flags and Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION!=0){
            sources.forEach{runCatching{contentResolver.takePersistableUriPermission(it,Intent.FLAG_GRANT_READ_URI_PERMISSION)}}
        }
        restartedNames.clear()
        val attachments=sources.map{uri->
            SharePayloadParser.Attachment(uri.toString(),runCatching{contentResolver.getType(uri)}.getOrNull())
        }
        val decision=SharePayloadParser.decide(i.type,attachments,text)
        shareHasAlternate=decision.hasBoth
        shareAlternateText=decision.alternateText
        shareAttachmentMimes.clear()
        attachments.forEach{shareAttachmentMimes[it.uriString]=it.resolvedMime}
        browserSend=false;quickActionReturn=null;quickActionTargetTab="";quickCrocRelayKeepLan=false;setBroadcastCheckedQuietly(false)
        if(decision.defaultKind=="text"){
            sendKind="text";selectMode("Croc");message.setText(decision.textValue)
        } else {
            sendKind="files";message.setText("")
            if(AppSettings.isBasicProfile(this)){selectMode(AppSettings.defaultEngine(this))}
        }
        inlineTransferDismissedSession=TransferService.state(this).optString("id")
        refreshSelection();selectTab("send")
    }
    override fun onNewIntent(intent:Intent){
        super.onNewIntent(intent);setIntent(intent)
        renderedSession=TransferService.state(this).optString("id")
        render()
        acceptShare(intent)
    }
    internal fun updateVpnBadges(){
        if(AppSettings.isBasicProfile(this)){
            if(::headerVpnRow.isInitialized)headerVpnRow.visibility=View.GONE
            if(::peerVpnBadge.isInitialized)peerVpnBadge.visibility=View.GONE
            return
        }
        val liveVpn=NetworkStatus.isVpnActive(this)
        if(lastKnownVpnActive!=null && lastKnownVpnActive!=liveVpn) NetworkStatus.clearSlowPath()
        lastKnownVpnActive=liveVpn
        val delayMode=AppSettings.connectionDelayMode(this)
        val s=TransferService.state(this)
        val hasCard=s.optString("id").isNotEmpty()
        val running=s.optString("status") in listOf("running","stopping")
        val peerVpn=hasCard && s.optBoolean("peerVpnDetected")
        val isSend=if(running) s.optString("action")=="send" else tab=="send"
        val actionName=if(isSend)"send" else "receive"
        val extendedActive=running && s.optBoolean("extendedThirtySecActive")
        val remaining=AppSettings.autoThirtySecRemaining(this,actionName)
        val localBase=delayMode.waitSeconds(vpnDetected=liveVpn,slowPath=!liveVpn && NetworkStatus.isSlowPathRecent())
        val headerWaitSeconds=when {
            running -> maxOf(
                localBase,
                if(liveVpn || extendedActive)(s.optLong("connectionWaitMs",7_000L)/1_000L).toInt() else 0,
            )
            remaining>0 && delayMode!=ConnectionDelayMode.THIRTY_SEC -> maxOf(localBase,30)
            else -> localBase
        }
        val headerBadge=NetworkStatus.vpnBadgeText(
            localVpnDetected=liveVpn,
            delayMode=delayMode,
            effectiveWaitSeconds=headerWaitSeconds,
            extendedActive=extendedActive,
            extendedRemainingCount=remaining,
        )
        val nextText=headerBadge.orEmpty()
        if(headerVpnBadge.text.toString()!=nextText)headerVpnBadge.text=nextText
        val nextVis=if(headerBadge!=null)View.VISIBLE else View.GONE
        if(headerVpnRow.visibility!=nextVis)headerVpnRow.visibility=nextVis
        val peerWaitSeconds=if(hasCard && s.has("connectionWaitMs")) {
            (s.optLong("connectionWaitMs",7_000L)/1_000L).toInt()
        } else {
            delayMode.waitSeconds(vpnDetected=peerVpn && delayMode!=ConnectionDelayMode.SEVEN_SEC)
        }
        val cardPeerBadge=NetworkStatus.peerVpnBadgeText(
            peerVpnDetected=peerVpn,
            delayMode=delayMode,
            effectiveWaitSeconds=peerWaitSeconds,
        )
        val nextPeerText=cardPeerBadge.orEmpty()
        if(peerVpnBadge.text.toString()!=nextPeerText)peerVpnBadge.text=nextPeerText
        val nextPeerVis=if(cardPeerBadge!=null)View.VISIBLE else View.GONE
        if(peerVpnBadge.visibility!=nextPeerVis)peerVpnBadge.visibility=nextPeerVis
    }
    override fun onStart(){
        super.onStart()
        val cm=getSystemService(ConnectivityManager::class.java)
        if(cm!=null && !vpnCallbackRegistered){
            vpnCallbackRegistered=runCatching{cm.registerDefaultNetworkCallback(vpnNetworkCallback)}.isSuccess
        }
        updateVpnBadges()
        if(pairingState.initialized && !PairingStore.load(this).loadBlocked){
            runCatching{NativeBridge.pairingSetPaused(false)}
            if(PairingStore.load(this).discoveryMode!=PairingStore.DiscoveryMode.OFF){
                pairingState.lanDiscovery?.startOrRefresh()
            }
        }
    }
    override fun onStop(){
        if(!isChangingConfigurations){
            pairingState.lanDiscovery?.stop()
            if(pairingState.initialized){
                runCatching{NativeBridge.pairingSetPaused(true)}
            }
        }
        if(vpnCallbackRegistered){
            runCatching{getSystemService(ConnectivityManager::class.java)?.unregisterNetworkCallback(vpnNetworkCallback)}
            vpnCallbackRegistered=false
        }
        super.onStop()
    }
    override fun onResume(){
        super.onResume()
        if(!configurationLocked()){
            val savedSendSas=AppSettings.verifySas(this,"send")
            if(verifySasSendChoice.isChecked!=savedSendSas)setVerifySasChecked(true,savedSendSas,persist=false)
            val savedReceiveSas=AppSettings.verifySas(this,"receive")
            if(verifySasReceiveChoice.isChecked!=savedReceiveSas)setVerifySasChecked(false,savedReceiveSas,persist=false)
        }
        previous=""
        updateBackgroundStatus();updateVpnBadges();render();handler.removeCallbacks(ticker);handler.postDelayed(ticker,500);updateTroubleshootBadge();updateAppUpdateBadge()
        TroubleshootNews.check(applicationContext){runOnUiThread{if(!isDestroyed)updateTroubleshootBadge()}}
        AppUpdateChecker.check(applicationContext,installedVersionName()){runOnUiThread{if(!isDestroyed)updateAppUpdateBadge()}}
        RelayRecovery.refreshRelaysAsync(applicationContext)
        // The first scan also clears inactive senders and expired transfer data.
        if(AppSettings.hasChosenProfile(this) && notificationsAllowed()){
            if(!cleanupScanned)showStorageCleanup(false)
            else {
                cleanupScanned=true
                Thread{runCatching{TransferCleanup.clearInactiveSenders(applicationContext);TransferCleanup.clearAgedTransfers(applicationContext)}}.start()
            }
        }
    }
    override fun onPause(){flushPendingSendCodeSave();handler.removeCallbacks(ticker);super.onPause()}
    override fun onDestroy(){handler.removeCallbacks(ticker);handler.removeCallbacks(hideTopToast);handler.removeCallbacks(hideDialogTopToast);activeDialogToastView=null;clearPairingDialogs();if(!isChangingConfigurations){pairingState.lanDiscovery?.close();if(pairingState.initialized){runCatching{NativeBridge.pairingSetPaused(true);NativeBridge.pairingCancel()}}}else{pairingState.lanDiscovery?.close()};qrDialog?.dismiss();qrDialog=null;slowRelayDialog?.dismiss();slowRelayDialog=null;slowRelaySwitchDialog?.dismiss();slowRelaySwitchDialog=null;updateDialog?.dismiss();updateDialog=null;engineInfoDialog?.dismiss();engineInfoDialog=null;cleanupDialog?.dismiss();quickPanel?.dismiss();quickPanel=null;resumeDialog?.dismiss();resumeDialog=null;reconnectDialog?.dismiss();reconnectDialog=null;customRelayDialog?.dismiss();customRelayDialog=null;crocHistoryDialog?.dismiss();crocSasDialog?.dismiss();crocReviewDialog?.dismiss();crocPartialDialog?.dismiss();super.onDestroy()}
}
