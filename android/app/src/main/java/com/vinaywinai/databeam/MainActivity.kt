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
    private var engineInfoDialog:AlertDialog?=null
    private var qrDialog:AlertDialog?=null
    private var reconnectDialog:AlertDialog?=null
    private var resumeDialog:AlertDialog?=null
    private var crocHistoryDialog:AlertDialog?=null
    private var crocHistoryInput:EditText?=null
    private var crocHistoryId:String?=null
    private var crocReviewDialog:AlertDialog?=null
    private var shownCrocReview=""
    private var answeredCrocReview=""
    private var crocSasDialog:AlertDialog?=null
    private var shownCrocSasKey=""
    private var answeredCrocSasKey=""
    private var crocPartialDialog:AlertDialog?=null
    private var shownCrocPartialKey=""
    private var answeredCrocPartialKey=""
    private lateinit var historyPanel:LinearLayout
    private lateinit var historyReceiveTab:Button
    private lateinit var historySendTab:Button
    private lateinit var historyClearCompleted:Button
    private lateinit var historyEmpty:TextView
    private lateinit var historyList:LinearLayout
    private var historyDirection="receive"
    private var historyStatusFilter=HistoryStatusFilter.All
    private var historyEngineFilter=HistoryEngineFilter.All
    private var renderedHistorySignature=""
    private var renderedHistoryStamp=""
    private var cleanupBusy=false
    private var cleanupScanning=false
    private var cleanupScanned=false
    private var cleanupDialog:AlertDialog?=null
    private var settingsFolder:TextView?=null
    private var settingsFolderWarning:TextView?=null
    private var settingsBackground:TextView?=null
    private var batteryButton:Button?=null
    private var notificationsButton:Button?=null
    private var settingsProfileSwitch:Switch?=null
    private var settingsProfileInfo:ImageButton?=null
    private var sendmeEngineToggle:Switch?=null
    private var crocEngineToggle:Switch?=null
    private var easySendMeEngineToggle:Switch?=null
    private var defaultEngineButton:Button?=null
    private lateinit var backgroundNotice:TextView
    private lateinit var headerVpnRow:LinearLayout
    private lateinit var headerVpnBadge:TextView
    private lateinit var headerUpdateRow:LinearLayout
    private lateinit var headerUpdateBadge:TextView
    private var vpnCallbackRegistered=false
    private var lastKnownVpnActive:Boolean?=null
    private var scannedPeerVpnCode=""
    private var lastScanLaunchAtMs=0L
    private val vpnNetworkCallback=object:ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network:Network) { NetworkStatus.clearSlowPath(); runOnUiThread { if(!isDestroyed) updateVpnBadges() } }
        override fun onLost(network:Network) { NetworkStatus.clearSlowPath(); runOnUiThread { if(!isDestroyed) updateVpnBadges() } }
        override fun onCapabilitiesChanged(network:Network,caps:NetworkCapabilities) {
            runOnUiThread { if(!isDestroyed) updateVpnBadges() }
        }
    }
    private val folderPicker=registerForActivityResult(ActivityResultContracts.OpenDocumentTree()){uri->
        if(uri!=null && !configurationLocked())runCatching {
            contentResolver.takePersistableUriPermission(uri,Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
            val doc=android.provider.DocumentsContract.buildDocumentUriUsingTree(uri,android.provider.DocumentsContract.getTreeDocumentId(uri))
            val label=Storage.name(this,doc)
            AppSettings.setFolder(this,uri,label)
            updateSaveLocation()
            StorageSpace.customInternalFolderWarning(uri.toString(),StorageSpace.inspectDestination(this,uri.toString()).sameAsInternal)?.let{alert(it)}
        }.onFailure{alert(it.message ?: "Could not use this folder")}
    }
    private val scanner=registerForActivityResult(ActivityResultContracts.StartActivityForResult()){result->
        if(result.resultCode==RESULT_OK)result.data?.getStringExtra(QrScannerActivity.RESULT_CODE)?.let{raw->runCatching{
            acceptScannedCode(raw)
        }.onFailure{alert(it.message ?: "Could not read this QR")}}
    }
    private val crocHistoryScanner=registerForActivityResult(ActivityResultContracts.StartActivityForResult()){result->
        if(result.resultCode==RESULT_OK)result.data?.getStringExtra(QrScannerActivity.RESULT_CODE)?.let{raw->runCatching{
            crocHistoryInput?.setText(crocResumeCode(raw))
        }.onFailure{alert(it.message ?: "Scan the sender’s Croc code")}}
    }
    private var reconnectInput:EditText?=null
    private var reconnectTicketMode=false
    private val reconnectScanner=registerForActivityResult(ActivityResultContracts.StartActivityForResult()){result->
        if(result.resultCode==RESULT_OK)result.data?.getStringExtra(QrScannerActivity.RESULT_CODE)?.let{raw->runCatching{
            val modeName=if(reconnectTicketMode)"Sendme" else "EasySendMe"
            reconnectInput?.setText(QrSharing.reconnectValue(raw,modeName){NativeBridge.hash(it).isNotEmpty()})
        }.onFailure{alert(it.message ?: if(reconnectTicketMode)"Scan the sender’s Sendme ticket" else "Scan the sender’s EasySendMe code")}}
    }
    private lateinit var mode:Spinner
    private lateinit var code:EditText
    private lateinit var clearReceiveCode:Button
    private lateinit var receiveInputTitle:TextView
    private lateinit var sendCode:EditText
    private lateinit var sendCodeRow:LinearLayout
    private lateinit var clearSendCode:Button
    private lateinit var sendCodeActions:LinearLayout
    private lateinit var sendRecent:Button
    private lateinit var receiveRecent:Button
    private var codeMode=""
    private lateinit var message:EditText
    private lateinit var messageRow:LinearLayout
    private lateinit var clearText:Button
    private lateinit var saveLocation:TextView
    private lateinit var status:TextView
    private lateinit var ticket:TextView
    private lateinit var relayNotice:TextView
    private lateinit var sendmeFallback:Button
    private lateinit var crocFallback:Button
    private lateinit var notificationGate:LinearLayout
    private var lastReplacement=""
    private lateinit var receivedText:TextView
    private lateinit var receivedTextTitle:TextView
    private lateinit var selection:TextView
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
    private lateinit var screenScroll:ScrollView
    private lateinit var screenLayout:LinearLayout
    private var offlineToast:Toast?=null
    private fun showOfflineToast(messageText:String){
        offlineToast?.cancel()
        offlineToast=Toast.makeText(this,messageText,Toast.LENGTH_LONG).also{it.show()}
    }
    private fun ensureOnlineForTransfer(allowLanCroc:Boolean=false):Boolean{
        if(allowLanCroc || NetworkStatus.isDeviceOnline(this))return true
        showOfflineToast(NetworkStatus.OFFLINE_TRANSFER_MESSAGE)
        return false
    }
    private fun ensureOnlineForAction():Boolean{
        if(NetworkStatus.isDeviceOnline(this))return true
        showOfflineToast(NetworkStatus.OFFLINE_ACTION_MESSAGE)
        return false
    }
    private lateinit var topToast:TextView
    private val hideTopToast=Runnable{if(::topToast.isInitialized)topToast.visibility=View.GONE}
    private fun showTopToast(messageText:String){
        topToast.text=messageText
        topToast.background=rounded(Color.rgb(34,34,34)).apply{setStroke(dp(1),accent)}
        topToast.visibility=View.VISIBLE
        handler.removeCallbacks(hideTopToast)
        handler.postDelayed(hideTopToast,3_500L)
    }
    private lateinit var settingsPanel:LinearLayout
    private lateinit var selectionList:LinearLayout
    private lateinit var enginePanel:LinearLayout
    private lateinit var fileSelectionPanel:LinearLayout
    private lateinit var contentSwitch:LinearLayout
    private lateinit var filesChoice:Button
    private lateinit var textChoice:Button
    private lateinit var shareSwitchChip:Button
    private var sendKind="files"
    private var shareHasAlternate=false
    private var shareAlternateText=""
    private val shareAttachmentMimes=linkedMapOf<String,String?>()
    private var pendingStartId=""
    private var pendingStartAtMs=0L
    private var pendingCrocRestartId=""
    private val settingsConfiguration=mutableListOf<View>()
    private val sources=mutableListOf<Uri>()
    private val restartedNames=mutableMapOf<Uri,String>()
    private val handler=Handler(Looper.getMainLooper())
    private var previous=""
    private val ticker=object:Runnable {override fun run(){render();handler.postDelayed(this,500)}}
    // Debounced send-code persistence (A12): typing used to encrypt+write the
    // whole settings store per keystroke on the main thread.
    private val sendCodeSaveRunnable=object:Runnable{override fun run(){
        val mode=codeMode
        if(mode.isNotEmpty() && mode!="Sendme")AppSettings.setCode(this@MainActivity,mode,sendCode.text.toString())
    }}
    private fun flushPendingSendCodeSave(){
        if(::sendCode.isInitialized){handler.removeCallbacks(sendCodeSaveRunnable);sendCodeSaveRunnable.run()}
    }
    private val whitespaceRegex=Regex("\\s+")
    private var cachedQrValue=""
    private var cachedQrBitmap:Bitmap?=null
    private var lastHistoryTabDirection=""
    private val ink=Color.rgb(245,245,245)
    private val brandAccent=Color.rgb(255,77,0)
    private var accent=brandAccent
    private var transferAccent=brandAccent
    private lateinit var sendPanel:LinearLayout
    private lateinit var receivePanel:LinearLayout
    private lateinit var primary:Button
    private lateinit var pause:Button
    private lateinit var resumeButton:Button
    private lateinit var resend:Button
    private lateinit var openReceived:Button
    private var clearedPayloadSession=""
    private var retainedCodeSession=""
    private var showedRetainedSelection=false
    private val notificationPermission=registerForActivityResult(ActivityResultContracts.RequestPermission()){
        updateBackgroundStatus()
        if(notificationsAllowed() && !cleanupScanned)showStorageCleanup(false)
    }
    private lateinit var sharing:LinearLayout
    private lateinit var copyCode:Button
    private lateinit var copyBrowserLink:Button
    private lateinit var bar:ProgressBar
    private lateinit var detail:TextView
    private lateinit var transferPanel:LinearLayout
    private lateinit var route:TextView
    private lateinit var transferDirection:TextView
    private lateinit var newTransfer:Button
    private lateinit var clearTransferNote:TextView
    private lateinit var endPaused:Button
    private var tab="send"
    private var renderedSession=""
    private lateinit var pageTitle:TextView
    private lateinit var transferEmpty:TextView
    private lateinit var footer:LinearLayout
    private val navigationTabs=linkedMapOf<String,Button>()
    private var hasTransferCard=false
    private lateinit var engineDescription:TextView
    private lateinit var broadcastChoice:CheckBox
    private lateinit var verifySasSendChoice:CheckBox
    private lateinit var verifySasReceiveChoice:CheckBox
    private var updatingVerifySasUi=false
    private var updatingSendCodeUi=false
    private var activeSendSasToken=""
    private var capturedSendSasSession=""
    private lateinit var quickActions:Button
    private lateinit var quickActionsRow:LinearLayout
    private var quickPanel:Dialog?=null
    private var temporaryEngine:String?=null
    private lateinit var quickBack:Button
    private var quickActionReturn:JSONObject?=null
    private var quickCrocRelayKeepLan=false
    private var slowRelayDialog:AlertDialog?=null
    private var shownSlowRelayPromptId=""
    private lateinit var browserGuidance:TextView
    private lateinit var sendCodeHint:TextView
    private lateinit var receiveCodeHint:TextView
    private lateinit var sendRelayBadge:TextView
    private lateinit var receiveRelayBadge:TextView
    private lateinit var sendRelayOff:Button
    private lateinit var receiveRelayOff:Button
    private var customRelayDialog:AlertDialog?=null
    private lateinit var renderCustomRelaysList:()->Unit
    private val customRelayHealth=linkedMapOf<String,Result<Boolean>>()
    private val dynamicRelaySettingsViews=mutableListOf<View>()
    private var checkingCustomRelayId:String?=null
    private var browserSend=false
    private var updateDialog:AlertDialog?=null
    private lateinit var troubleshootButton:Button
    private lateinit var troubleshootBadge:View
    private fun dp(value:Int)=(resources.displayMetrics.density*value).toInt()
    private fun rounded(color:Int)=android.graphics.drawable.GradientDrawable().apply{setColor(color);cornerRadius=dp(14).toFloat()}
    private fun quickBackArrowIcon():android.graphics.drawable.Drawable=object:android.graphics.drawable.Drawable() {
        private val paint=android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG).apply{
            color=brandAccent
            style=android.graphics.Paint.Style.STROKE
            strokeCap=android.graphics.Paint.Cap.ROUND
            strokeJoin=android.graphics.Paint.Join.ROUND
        }
        override fun getIntrinsicWidth()=dp(22)
        override fun getIntrinsicHeight()=dp(22)
        override fun setAlpha(alpha:Int) { paint.alpha=alpha; invalidateSelf() }
        override fun setColorFilter(cf:android.graphics.ColorFilter?) { paint.colorFilter=cf; invalidateSelf() }
        @Deprecated("Deprecated in Java")
        override fun getOpacity()=android.graphics.PixelFormat.TRANSLUCENT
        override fun draw(canvas:android.graphics.Canvas) {
            val size=minOf(dp(22),bounds.width(),bounds.height()).toFloat()
            if(size<=0f) return
            val s=size/24f
            val ox=bounds.left+(bounds.width()-size)/2f
            val oy=bounds.top+(bounds.height()-size)/2f
            fun px(x:Float)=ox+x*s
            fun py(y:Float)=oy+y*s
            paint.strokeWidth=2.1f*s
            canvas.drawLine(px(18.5f),py(12f),px(5.5f),py(12f),paint)
            canvas.drawLine(px(11f),py(6.5f),px(5.5f),py(12f),paint)
            canvas.drawLine(px(11f),py(17.5f),px(5.5f),py(12f),paint)
        }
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
    override fun onCreate(savedInstanceState:Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle=SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle=SystemBarStyle.dark(Color.TRANSPARENT)
        )
        NativeBridge.initialize(applicationContext)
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
        if(savedInstanceState==null && current.optString("action")=="send" && current.optString("status") in listOf("interrupted","stopped") && !current.optBoolean("browserSend") && current.optString("mode") in listOf("Croc","EasySendMe") && current.optString("code").isNotEmpty())
            AppSettings.setCode(this,current.optString("mode"),current.optString("code"))
        clearedPayloadSession=savedInstanceState?.getString("clearedPayloadSession") ?: current.optString("id").takeIf{current.optString("status")=="complete"}.orEmpty()
        retainedCodeSession=savedInstanceState?.getString("retainedCodeSession") ?: current.optString("id").takeIf{current.optString("status") in listOf("interrupted","stopped")}.orEmpty()
        activeSendSasToken=savedInstanceState?.getString("activeSendSasToken").orEmpty()
        capturedSendSasSession=savedInstanceState?.getString("capturedSendSasSession").orEmpty()
        answeredCrocSasKey=savedInstanceState?.getString("answeredCrocSasKey").orEmpty()
        browserSend=savedInstanceState?.getBoolean("browserSend") ?: (current.optString("action")=="send" && current.optBoolean("browserSend"))
        quickCrocRelayKeepLan=savedInstanceState?.getBoolean("quickCrocRelayKeepLan") ?: false
        shownSlowRelayPromptId=savedInstanceState?.getString("shownSlowRelayPromptId").orEmpty()
        quickActionReturn=savedInstanceState?.getString("quickActionReturn")?.let{runCatching{JSONObject(it)}.getOrNull()}
        renderedSession=current.optString("id")
        hasTransferCard=renderedSession.isNotEmpty()
        tab=savedInstanceState?.getString("tab") ?: if(renderedSession.isNotEmpty() &&
            current.optString("status") !in listOf("","complete"))"transfer" else "send"
        val scroll=ScrollView(this).apply{setBackgroundColor(Color.BLACK);isFillViewport=true}
        screenScroll=scroll
        val screen=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;setBackgroundColor(Color.BLACK)}
        val layout=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;setPadding(dp(20),dp(12),dp(20),dp(24))}
        screenLayout=layout
        scroll.addView(layout);screen.addView(scroll,LinearLayout.LayoutParams(-1,0,1f))
        notificationGate=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL;gravity=Gravity.CENTER;setBackgroundColor(Color.BLACK)
            setPadding(dp(24),dp(32),dp(24),dp(32));visibility=View.GONE
            addView(ImageView(this@MainActivity).apply{setImageResource(R.drawable.databeam_logo);contentDescription="DataBeam logo"},LinearLayout.LayoutParams(dp(64),dp(64)).apply{bottomMargin=dp(16)})
            addView(TextView(this@MainActivity).apply{text="Allow notifications to continue";textSize=22f;setTextColor(ink);gravity=Gravity.CENTER;setPadding(0,0,0,dp(10))})
            addView(TextView(this@MainActivity).apply{
                text="DataBeam needs notifications enabled to keep transfers running reliably and show progress. Enable notifications to use this app."
                textSize=14f;setTextColor(Color.LTGRAY);gravity=Gravity.CENTER;setPadding(0,0,0,dp(22))
            })
            addView(Button(this@MainActivity).apply{
                text="Allow notifications";isAllCaps=false;textSize=15f;setTextColor(Color.BLACK);background=rounded(brandAccent)
                setOnClickListener{requestNotificationsAccess()}
            },LinearLayout.LayoutParams(-1,dp(48)))
        }
        screen.addView(notificationGate,LinearLayout.LayoutParams(-1,0,1f))
        val root=FrameLayout(this).apply{setBackgroundColor(Color.BLACK)}
        root.addView(screen,FrameLayout.LayoutParams(-1,-1))
        topToast=TextView(this).apply{
            textSize=14f;setTextColor(ink);gravity=Gravity.CENTER
            background=rounded(Color.rgb(34,34,34)).apply{setStroke(dp(1),accent)}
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
            } else {
                @Suppress("DEPRECATION")
                v.setPadding(insets.systemWindowInsetLeft,insets.systemWindowInsetTop,insets.systemWindowInsetRight,insets.systemWindowInsetBottom)
            }
            insets
        }
        fun label(parent:LinearLayout,text:String,size:Float=14f)=TextView(this).apply{this.text=text;textSize=size;setTextColor(ink);setPadding(0,dp(6),0,dp(6));parent.addView(this)}
        fun row(parent:LinearLayout)=LinearLayout(this).apply{orientation=LinearLayout.HORIZONTAL;parent.addView(this)}
        fun card(parent:LinearLayout)=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;background=rounded(Color.rgb(10,10,10));setPadding(dp(16),dp(10),dp(16),dp(12));parent.addView(this,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(12)})}
        fun button(parent:LinearLayout,text:String,emphasized:Boolean=false,action:()->Unit)=Button(this).apply{
            this.text=text;isAllCaps=false;textSize=14f;minHeight=0;minimumHeight=0
            setTextColor(if(emphasized)Color.BLACK else ink);background=rounded(if(emphasized)accent else Color.rgb(28,28,28))
            val params=if(parent.orientation==LinearLayout.HORIZONTAL)LinearLayout.LayoutParams(0,dp(46),1f).apply{marginEnd=dp(6)} else LinearLayout.LayoutParams(-1,dp(48)).apply{topMargin=dp(8)}
            parent.addView(this,params);setOnClickListener{runCatching(action).onFailure{alert(it.message ?: "Operation failed")}}
        }
        fun input(parent:LinearLayout,hint:String)=EditText(this).apply{this.hint=hint;setTextColor(ink);setHintTextColor(Color.rgb(150,150,150));textSize=15f;setSingleLine();parent.addView(this,LinearLayout.LayoutParams(-1,dp(52)))}
        val header=row(layout).apply{gravity=Gravity.CENTER_VERTICAL}
        header.addView(ImageView(this).apply{setImageResource(R.drawable.databeam_logo);contentDescription="DataBeam logo"},LinearLayout.LayoutParams(dp(44),dp(48)).apply{marginEnd=dp(10)})
        pageTitle=label(header,"",26f).apply{setTypeface(typeface,android.graphics.Typeface.BOLD);layoutParams=LinearLayout.LayoutParams(0,-2,1f)}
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
            minimumHeight=dp(28)
            gravity=Gravity.CENTER_VERTICAL
            isClickable=true;isFocusable=true
            headerUpdateRow.addView(this,LinearLayout.LayoutParams(-2,-2))
        }
        backgroundNotice=label(layout,"",12f).apply{
            setTextColor(Color.rgb(255,205,110));visibility=View.GONE;minHeight=dp(48)
            setOnClickListener{showSettings("background")}
        }
        quickActionsRow=row(layout).apply{
            gravity=Gravity.CENTER_VERTICAL;weightSum=1f
            layoutParams=LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(10);bottomMargin=dp(14)}
        }
        quickActions=Button(this).apply{
            text="☰  Quick actions";isAllCaps=false;textSize=14f;minHeight=0;minimumHeight=0
            setTextColor(ink);background=rounded(Color.rgb(28,28,28))
            setOnClickListener{runCatching{showQuickActions()}.onFailure{alert(it.message ?: "Operation failed")}}
            quickActionsRow.addView(this,LinearLayout.LayoutParams(0,dp(48),0.6f))
        }
        val quickBackSpacer=LinearLayout(this).apply{
            orientation=LinearLayout.HORIZONTAL;gravity=Gravity.END or Gravity.CENTER_VERTICAL
            quickActionsRow.addView(this,LinearLayout.LayoutParams(0,-2,0.4f))
        }
        quickBack=Button(this).apply{
            text="";isAllCaps=false;includeFontPadding=false;gravity=Gravity.CENTER
            minWidth=0;minimumWidth=0;minHeight=0;minimumHeight=0;setPadding(0,0,0,0)
            stateListAnimator=null;elevation=0f;translationZ=0f
            background=android.graphics.drawable.LayerDrawable(arrayOf(rounded(Color.rgb(28,28,28)),quickBackArrowIcon()))
            contentDescription="Return from quick action";visibility=View.GONE
            setOnClickListener{runCatching{returnFromQuickAction()}.onFailure{alert(it.message ?: "Cannot change the active transfer")}}
            quickBackSpacer.addView(this,LinearLayout.LayoutParams(dp(48),dp(48)))
        }
        browserGuidance=label(layout,"Share files or text with a browser (https://getcroc.com). Start sharing below, then use Copy link or Show QR.",14f).apply{
            setTextColor(accent);setLinkTextColor(accent);visibility=View.GONE
            android.text.util.Linkify.addLinks(this,android.text.util.Linkify.WEB_URLS)
            movementMethod=android.text.method.LinkMovementMethod.getInstance()
        }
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
                if(count<=1){
                    showTopToast("Only 1 engine is enabled, enable others in settings")
                    return true
                }
                return super.performClick()
            }
        }.apply{
            adapter=ArrayAdapter(this@MainActivity,android.R.layout.simple_spinner_dropdown_item,engines)
            enginePicker.addView(this,LinearLayout.LayoutParams(0,-2,1f))
        }
        ImageButton(this).apply{
            setImageResource(R.drawable.ic_info)
            imageTintList=android.content.res.ColorStateList.valueOf(ink)
            background=rounded(Color.rgb(28,28,28))
            contentDescription="About transfer engines"
            enginePicker.addView(this,LinearLayout.LayoutParams(dp(48),dp(48)))
            setOnClickListener{showEngineInfo()}
        }
        mode.setSelection(engines.indexOf(initialMode))
        engineDescription=label(engine,"",12f).apply{setTextColor(Color.LTGRAY)}
        sendPanel=card(layout)
        contentSwitch=row(sendPanel).apply{(layoutParams as LinearLayout.LayoutParams).bottomMargin=dp(10)}
        filesChoice=button(contentSwitch,"Files"){if(sendKind!="files")clearSendSasToken();sendKind="files";updatePanels()}
        textChoice=button(contentSwitch,"Text"){if(sendKind!="text")clearSendSasToken();sendKind="text";updatePanels()}.apply{(layoutParams as LinearLayout.LayoutParams).marginEnd=0}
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
            layoutParams=LinearLayout.LayoutParams(-2,dp(34)).apply{bottomMargin=dp(8)}
        }
        fileSelectionPanel=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;sendPanel.addView(this)}
        selection=label(fileSelectionPanel,"No files selected")
        clearFiles=button(fileSelectionPanel,"Clear all"){sources.clear();restartedNames.clear();clearShareAlternate();clearSendSasToken();if(!TransferService.isBusy())setVerifySasChecked(true,false);refreshSelection()}.apply{
            textSize=12f;layoutParams=LinearLayout.LayoutParams(-2,dp(36)).apply{gravity=Gravity.END;bottomMargin=dp(6)}
        }
        selectionList=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;fileSelectionPanel.addView(this)}
        val pick=row(fileSelectionPanel).apply{(layoutParams as LinearLayout.LayoutParams).bottomMargin=dp(8)}
        button(pick,"Add files"){startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).setType("*/*").putExtra(Intent.EXTRA_ALLOW_MULTIPLE,true).addCategory(Intent.CATEGORY_OPENABLE),10)}
        button(pick,"Add folder"){startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT_TREE),11)}.apply{(layoutParams as LinearLayout.LayoutParams).marginEnd=0}
        fun clearInputButton(parent:LinearLayout,description:String,gravity:Int,action:()->Unit)=Button(this).apply{
            text="×";isAllCaps=false;textSize=18f;includeFontPadding=false;this.gravity=Gravity.CENTER
            setPadding(0,0,0,0);minWidth=0;minimumWidth=0;minHeight=0;minimumHeight=0
            setTextColor(ink);background=rounded(Color.rgb(36,36,36))
            contentDescription=description;visibility=View.GONE
            val params=LinearLayout.LayoutParams(dp(34),dp(34)).apply{
                this.gravity=gravity;marginStart=dp(6)
                if((gravity and Gravity.TOP)!=0)topMargin=dp(6) else bottomMargin=dp(2)
            }
            parent.addView(this,params);setOnClickListener{runCatching(action).onFailure{alert(it.message ?: "Operation failed")}}
        }
        fun fieldWithClear(parent:LinearLayout,hint:String,clearDescription:String,multiline:Boolean=false,action:()->Unit):Triple<LinearLayout,EditText,Button>{
            val box=LinearLayout(this).apply{
                orientation=LinearLayout.HORIZONTAL
                gravity=if(multiline)Gravity.TOP else Gravity.CENTER_VERTICAL
                parent.addView(this,LinearLayout.LayoutParams(-1,-2))
            }
            val field=EditText(this).apply{
                this.hint=hint;setTextColor(ink);setHintTextColor(Color.rgb(150,150,150));textSize=15f
                if(multiline){
                    setSingleLine(false);minLines=5;maxLines=10;gravity=Gravity.TOP or Gravity.START
                    isVerticalScrollBarEnabled=true;scrollBarStyle=View.SCROLLBARS_INSIDE_INSET;overScrollMode=View.OVER_SCROLL_ALWAYS
                    background=android.graphics.drawable.GradientDrawable().apply{
                        cornerRadius=dp(8).toFloat()
                        setColor(Color.rgb(16,16,16))
                        setStroke(dp(1),Color.rgb(62,62,62))
                    }
                    setPadding(dp(12),dp(10),dp(12),dp(10))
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
                else{setSingleLine();gravity=Gravity.CENTER_VERTICAL}
            }
            box.addView(field,LinearLayout.LayoutParams(0,if(multiline)-2 else dp(52),1f))
            val clear=clearInputButton(box,clearDescription,if(multiline)Gravity.TOP else Gravity.CENTER_VERTICAL,action)
            return Triple(box,field,clear)
        }
        val (msgBox,msgInput,msgClear)=fieldWithClear(sendPanel,"Text to send","Clear text",multiline=true){clearShareAlternate();message.setText("");updateShareSwitchChip()}
        (msgBox.layoutParams as LinearLayout.LayoutParams).bottomMargin=dp(8)
        messageRow=msgBox;message=msgInput;clearText=msgClear
        message.setText(savedInstanceState?.getString("message") ?: "")
        val (sendCodeBox,sendCodeInput,sendCodeClear)=fieldWithClear(sendPanel,"Custom sharing code (optional)","Clear code"){
            clearSendSasToken();sendCode.setText("");AppSettings.setCode(this,selectedMode(),"")
        }
        sendCodeRow=sendCodeBox;sendCode=sendCodeInput;clearSendCode=sendCodeClear
        sendCodeHint=label(sendPanel,"",12f).apply{
            setTextColor(Color.rgb(255,205,110));visibility=View.GONE
        }
        sendCode.addTextChangedListener(object:android.text.TextWatcher{
            override fun beforeTextChanged(s:CharSequence?,start:Int,count:Int,after:Int){}
            override fun onTextChanged(s:CharSequence?,start:Int,before:Int,count:Int){
                if(!updatingSendCodeUi)clearSendSasToken()
                handler.removeCallbacks(sendCodeSaveRunnable)
                handler.postDelayed(sendCodeSaveRunnable,400)
            }
            override fun afterTextChanged(s:android.text.Editable?){
                clearSendCode.visibility=if(sendCodeRow.visibility==View.VISIBLE && !s.isNullOrEmpty())View.VISIBLE else View.GONE
                updateValidationAndPrimary()
            }
        })
        sendCodeActions=row(sendPanel).apply{(layoutParams as LinearLayout.LayoutParams).topMargin=dp(6);(layoutParams as LinearLayout.LayoutParams).bottomMargin=dp(4)}
        sendRecent=button(sendCodeActions,"Recent codes"){showRecent("send",sendCode)}.apply{(layoutParams as LinearLayout.LayoutParams).marginEnd=0}
        broadcastChoice=CheckBox(this).apply{
            text="Broadcast · keep sharing for multiple receivers";setTextColor(ink)
            buttonTintList=android.content.res.ColorStateList.valueOf(accent)
            isChecked=savedInstanceState?.getBoolean("broadcast") ?: if(current.optString("mode")=="Sendme" && current.optString("action")=="send" && current.optString("status") in listOf("running","stopping"))current.optBoolean("broadcast") else AppSettings.broadcast(this@MainActivity)
            setOnCheckedChangeListener{_,checked->if(!configurationLocked())AppSettings.setBroadcast(this@MainActivity,checked)}
            sendPanel.addView(this)
        }
        verifySasSendChoice=CheckBox(this).apply{
            text="Verify 2 code words before transfer (2FA)";setTextColor(ink)
            buttonTintList=android.content.res.ColorStateList.valueOf(accent)
            isChecked=AppSettings.verifySas(this@MainActivity,"send")
            setOnCheckedChangeListener{_,checked->
                if(!updatingVerifySasUi){
                    if(configurationLocked() || TransferService.isBusy()){
                        setVerifySasChecked(true,!checked,persist=false)
                        return@setOnCheckedChangeListener
                    }
                    AppSettings.setVerifySas(this@MainActivity,"send",checked)
                    if(!checked){
                        clearSendSasToken()
                        clearSavedSasToken("send")
                        TransferCleanup.enqueue{TransferCleanup.clearSasTokens(applicationContext,"send")}
                    }
                }
            }
            sendPanel.addView(this)
        }
        sendRelayBadge=label(sendPanel,"",12f).apply{
            setTextColor(Color.LTGRAY);visibility=View.GONE
        }
        sendRelayOff=button(sendPanel,"Turn off custom relay"){turnOffCustomRelay()}.apply{visibility=View.GONE}
        receivePanel=card(layout)
        receiveInputTitle=label(receivePanel,"Enter the sender’s code",17f)
        val (_,receiveInput,receiveClear)=fieldWithClear(receivePanel,"Paste a code or Sendme ticket","Clear receive code"){code.setText("")}
        code=receiveInput;clearReceiveCode=receiveClear
        receiveCodeHint=label(receivePanel,"",12f).apply{
            setTextColor(Color.rgb(255,205,110));visibility=View.GONE
        }
        code.addTextChangedListener(object:android.text.TextWatcher{
            override fun beforeTextChanged(s:CharSequence?,start:Int,count:Int,after:Int){}
            override fun onTextChanged(s:CharSequence?,start:Int,before:Int,count:Int){}
            override fun afterTextChanged(s:android.text.Editable?){
                clearReceiveCode.visibility=if(s.isNullOrEmpty())View.GONE else View.VISIBLE
                updateValidationAndPrimary()
            }
        })
        code.setText(if(savedInstanceState?.getString("modeName")==selectedMode())savedInstanceState.getString("code") else if(current.optString("action")=="receive" && current.optString("mode")==selectedMode() && current.optString("status")!="complete")receivedCodeText(current) else "")
        val receiveActions=row(receivePanel)
        button(receiveActions,"Paste"){val clipboard=getSystemService(CLIPBOARD_SERVICE) as ClipboardManager;code.setText(clipboard.primaryClip?.getItemAt(0)?.coerceToText(this));normalizeInput()}
        button(receiveActions,"Scan QR"){scan()}.apply{(layoutParams as LinearLayout.LayoutParams).marginEnd=0}
        receiveRecent=button(receivePanel,"Recent codes"){showRecent("receive",code)}
        verifySasReceiveChoice=CheckBox(this).apply{
            text="Verify 2 code words before transfer (2FA)";setTextColor(ink)
            buttonTintList=android.content.res.ColorStateList.valueOf(accent)
            isChecked=AppSettings.verifySas(this@MainActivity,"receive")
            setOnCheckedChangeListener{_,checked->
                if(!updatingVerifySasUi){
                    if(configurationLocked() || TransferService.isBusy()){
                        setVerifySasChecked(false,!checked,persist=false)
                        return@setOnCheckedChangeListener
                    }
                    AppSettings.setVerifySas(this@MainActivity,"receive",checked)
                    if(!checked){
                        clearSavedSasToken("receive")
                        TransferCleanup.enqueue{TransferCleanup.clearSasTokens(applicationContext,"receive")}
                    }
                }
            }
            receivePanel.addView(this)
        }
        saveLocation=label(receivePanel,"",12f).apply{setTextColor(accent)}
        updateSaveLocation()
        receiveRelayBadge=label(receivePanel,"",12f).apply{
            setTextColor(Color.LTGRAY);visibility=View.GONE
        }
        receiveRelayOff=button(receivePanel,"Turn off custom relay"){turnOffCustomRelay()}.apply{visibility=View.GONE}
        transferEmpty=label(layout,"No active or recent transfer").apply{setTextColor(Color.LTGRAY);visibility=View.GONE}
        val transfer=card(layout);transferPanel=transfer;transfer.visibility=View.GONE
        transferDirection=label(transfer,"",12f).apply{setTextColor(Color.LTGRAY)}
        status=label(transfer,"",20f).apply{setTextIsSelectable(true)}
        route=label(transfer,"",12f).apply{setTextColor(accent)}
        detail=label(transfer,"").apply{setTextColor(Color.LTGRAY)}
        bar=ProgressBar(this,null,android.R.attr.progressBarStyleHorizontal).apply{max=1000;transfer.addView(this,LinearLayout.LayoutParams(-1,dp(8)))}
        ticket=label(transfer,"").apply{setTextIsSelectable(true);setTextColor(accent)}
        relayNotice=label(transfer,"").apply{setTextColor(Color.rgb(255,205,110))}
        sharing=row(transfer)
        copyCode=button(sharing,"Copy code"){val value=shareValue();(getSystemService(CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText("DataBeam",value));Toast.makeText(this,"Copied",Toast.LENGTH_SHORT).show()}
            .apply{setPadding(dp(6),0,dp(6),0);gravity=Gravity.CENTER}
        copyBrowserLink=button(sharing,"Copy link"){val value=browserShareUrl();copyTextToClipboard("DataBeam link",value);Toast.makeText(this,"Browser link copied",Toast.LENGTH_SHORT).show()}
            .apply{setPadding(dp(6),0,dp(6),0);gravity=Gravity.CENTER;visibility=View.GONE}
        button(sharing,"Show QR"){showQr()}
            .apply{setPadding(dp(6),0,dp(6),0);gravity=Gravity.CENTER;(layoutParams as LinearLayout.LayoutParams).marginEnd=0}
        pause=button(transfer,"Pause"){startService(Intent(this,TransferService::class.java).setAction(if(TransferService.state(this).optString("action")=="receive")"pause" else "stop"))}
        resumeButton=button(transfer,"Resume",true){showResume()}
        resend=button(transfer,"Resend",true){restoreSendPayload()}
        openReceived=button(transfer,"Open folder",true){openReceivedFolder()}
        endPaused=button(transfer,"End transfer"){pendingCrocRestartId="";startService(Intent(this,TransferService::class.java).setAction("stop"))}
        newTransfer=button(transfer,"Clear transfer card"){val saved=TransferService.state(this);require(saved.optString("status") !in listOf("running","stopping") && !saved.optBoolean("connectionRetained")){"End the current transfer first"};pendingCrocRestartId="";TransferService.clearState(this,sync=false);previous="";renderedSession="";code.setText("");render()}
        clearTransferNote=label(transfer,"Clears this card. Saved files remain.",12f).apply{setTextColor(Color.LTGRAY)}
        sendmeFallback=button(transfer,"Use Sendme instead"){selectMode("Sendme");code.setText("");alert("Sendme selected. Ask the sender for its ticket, or select files and press Send.")}
        crocFallback=button(transfer,"Use Croc instead"){selectMode("Croc");code.setText("");alert("Croc selected. Ask the sender for a Croc code and enter it to receive.")}
        receivedTextTitle=label(transfer,"Received text",12f)
        receivedText=label(transfer,"").apply{setTextIsSelectable(true)}
        copyReceivedText=button(transfer,"Copy text"){
            copyTextToClipboard("Received text",receivedText.text.toString())
        }
        receiveTextTicket=button(transfer,"Receive with Sendme",true){
            require(detectedTextTicket.isNotEmpty()){"No valid Sendme ticket in this text"}
            val value=detectedTextTicket
            selectMode("Sendme");selectTab("receive");code.setText(value);launch("receive")
        }
        historyPanel=card(layout).apply{visibility=View.GONE}
        val historyTabsRow=row(historyPanel)
        historyReceiveTab=button(historyTabsRow,"Incoming"){historyDirection="receive";renderedHistorySignature="";refreshHistoryPanel(true)}
        historySendTab=button(historyTabsRow,"Outgoing"){historyDirection="send";renderedHistorySignature="";refreshHistoryPanel(true)}
        val historyFiltersRow=row(historyPanel).apply{(layoutParams as LinearLayout.LayoutParams).topMargin=dp(8)}
        Spinner(this).apply{
            adapter=ArrayAdapter(this@MainActivity,android.R.layout.simple_spinner_dropdown_item,HistoryStatusFilter.entries.map{it.label})
            historyFiltersRow.addView(this,LinearLayout.LayoutParams(0,-2,1f).apply{marginEnd=dp(6)})
            onItemSelectedListener=object:AdapterView.OnItemSelectedListener{
                override fun onNothingSelected(parent:AdapterView<*>?){}
                override fun onItemSelected(parent:AdapterView<*>?,view:View?,position:Int,id:Long){
                    historyStatusFilter=HistoryStatusFilter.entries[position];renderedHistorySignature="";refreshHistoryPanel(true)
                }
            }
        }
        Spinner(this).apply{
            adapter=ArrayAdapter(this@MainActivity,android.R.layout.simple_spinner_dropdown_item,HistoryEngineFilter.entries.map{it.label})
            historyFiltersRow.addView(this,LinearLayout.LayoutParams(0,-2,1f))
            onItemSelectedListener=object:AdapterView.OnItemSelectedListener{
                override fun onNothingSelected(parent:AdapterView<*>?){}
                override fun onItemSelected(parent:AdapterView<*>?,view:View?,position:Int,id:Long){
                    historyEngineFilter=HistoryEngineFilter.entries[position];renderedHistorySignature="";refreshHistoryPanel(true)
                }
            }
        }
        historyClearCompleted=button(historyPanel,"Clear completed"){
            check(!TransferService.isBusy()){"Finish the active transfer first"}
            val direction=historyDirection
            val prompt=if(direction=="send")"Remove all completed outgoing history entries? Your source files will stay." else "Remove all completed incoming history entries? Saved files will stay."
            AlertDialog.Builder(this).setMessage(prompt).setNegativeButton("Cancel",null).setPositiveButton("Clear"){_,_->
                Thread{
                    val outcome=runCatching{TransferCleanup.clearCompleted(this,direction)}
                    runOnUiThread{if(!isDestroyed){outcome.onFailure{alert(it.message ?: "Could not clear history")};refreshHistoryPanel(true);render()}}
                }.start()
            }.show()
        }.apply{
            visibility=View.GONE;textSize=13f
            (layoutParams as? LinearLayout.LayoutParams)?.apply{topMargin=dp(8);height=dp(40)}
        }
        historyEmpty=label(historyPanel,"").apply{setTextColor(Color.LTGRAY);visibility=View.GONE}
        historyList=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL
            historyPanel.addView(this,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(8)})
        }
        settingsPanel=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL;visibility=View.GONE
            layout.addView(this,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(6)})
        }
        val help=FrameLayout(this).also{header.addView(it,LinearLayout.LayoutParams(dp(48),dp(48)))}
        troubleshootButton=Button(this).apply{
            stateListAnimator=null;elevation=0f;translationZ=0f
            text="?";textSize=20f;isAllCaps=false;setTextColor(ink);setPadding(0,0,0,0);background=rounded(Color.rgb(28,28,28));contentDescription="Troubleshoot"
            help.addView(this,FrameLayout.LayoutParams(-1,-1))
            setOnClickListener{
                if(!ensureOnlineForAction())return@setOnClickListener
                runCatching{
                    startActivity(Intent(Intent.ACTION_VIEW,Uri.parse(TroubleshootNews.GUIDE_URL)))
                    TroubleshootNews.markRead(this@MainActivity);updateTroubleshootBadge()
                }.onFailure{alert("Could not open troubleshooting guidance")}
            }
        }
        troubleshootBadge=View(this).apply{
            background=rounded(accent);visibility=View.GONE;elevation=dp(4).toFloat();importantForAccessibility=View.IMPORTANT_FOR_ACCESSIBILITY_NO
            help.addView(this,FrameLayout.LayoutParams(dp(9),dp(9),Gravity.TOP or Gravity.END).apply{topMargin=dp(5);marginEnd=dp(5)})
        }
        footer=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL;setBackgroundColor(Color.rgb(13,13,13))
            setPadding(dp(12),dp(4),dp(12),dp(10))
            screen.addView(this,LinearLayout.LayoutParams(-1,-2))
        }
        primary=button(footer,"Share files",true){launch(tab)}
        val navigation=row(footer).apply{
            background=rounded(Color.rgb(28,28,28))
            setPadding(dp(3),dp(3),dp(3),dp(3))
            (layoutParams as LinearLayout.LayoutParams).topMargin=dp(8)
        }
        for((page,title) in listOf(
                "send" to "Send","receive" to "Receive","transfer" to "Transfer",
                "history" to "History","settings" to "Settings")){
            navigationTabs[page]=button(navigation,title){
                when(page){
                    "history"->openTransferHistory(if(tab=="send")"send" else "receive")
                    "settings"->showSettings()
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
        mode.onItemSelectedListener=object:AdapterView.OnItemSelectedListener{
            override fun onNothingSelected(p:AdapterView<*>?){}
            override fun onItemSelected(p:AdapterView<*>?,v:View?,position:Int,id:Long){
                if(temporaryEngine!=null && selectedMode() in AppSettings.modes(this@MainActivity)){
                    selectMode(selectedMode())
                }
                updatePanels()
            }
        }
        message.addTextChangedListener(object:android.text.TextWatcher{
            override fun beforeTextChanged(s:CharSequence?,start:Int,count:Int,after:Int){}
            override fun onTextChanged(s:CharSequence?,start:Int,before:Int,count:Int){clearSendSasToken();updatePrimaryLabel()}
            override fun afterTextChanged(s:android.text.Editable?){
                clearText.visibility=if(selectedMode()=="Croc" && sendKind=="text" && !s.isNullOrEmpty())View.VISIBLE else View.GONE
            }
        })
        if(savedInstanceState==null)acceptShare(intent)
        refreshSelection()
        if(tab=="settings")showSettings() else selectTab(tab)
        lockConfiguration(configurationLocked())
        savedInstanceState?.getString("scannedPeerVpnCode")?.let{scannedPeerVpnCode=it}
        savedInstanceState?.getString("pendingCrocRestartId")?.let{pendingCrocRestartId=it}
        savedInstanceState?.getString("crocHistoryId")?.let{id->
            if(!TransferService.isBusy())TransferCleanup.crocReceiveHistory(this).firstOrNull{it.optString("id")==id}?.let{
                showCrocResume(it,savedInstanceState.getString("crocHistoryCode"))
            }
        }
        if(savedInstanceState?.getBoolean("reconnectDialogOpen")==true && !TransferService.isBusy()){
            runCatching{resume(true,savedInstanceState.getString("reconnectInputText"))}
        }
        // Mark before launching so rotation or denial cannot produce a prompt loop.
        val permissions=getSharedPreferences("permissions",0)
        if(Build.VERSION.SDK_INT>=33 && !permissions.getBoolean("notificationsAsked",false)){
            permissions.edit().putBoolean("notificationsAsked",true).apply()
            if(checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS)!=android.content.pm.PackageManager.PERMISSION_GRANTED)
                notificationPermission.launch(android.Manifest.permission.POST_NOTIFICATIONS)
        }
        updateBackgroundStatus()
        if(compatCleared)showTopToast("Cleared previous transfers and partials after an incompatible update.")
    }
    private fun sendCodeValidationError():String? {
        val selected=selectedMode()
        if(selected=="Sendme" || (selected=="Croc" && browserSend))return null
        val raw=sendCode.text.toString().trim()
        if(raw.isEmpty())return null
        return if(selected=="Croc") {
            when {
                raw.endsWith("esm",ignoreCase=true)->"Choose a Croc code phrase that doesn’t end with esm."
                raw.codePointCount(0,raw.length)<7->"Custom Croc code must be at least 7 characters."
                else->null
            }
        } else {
            val normalized=QrSharing.newEasySendMeCode(raw)
            if(QrSharing.easySendMeCode(normalized)==null)"EasySendMe code must be at least 7 characters (and no spaces)." else null
        }
    }
    private fun receiveCodeValidationError():String? {
        val selected=selectedMode()
        if(selected !in listOf("Croc","EasySendMe"))return null
        val raw=code.text.toString().trim()
        if(raw.isEmpty() || QrSharing.looksLikeLink(raw))return null
        return if(selected=="EasySendMe") {
            val normalized=QrSharing.newEasySendMeCode(raw)
            if(QrSharing.easySendMeCode(normalized)==null)"Code must be at least 7 characters (before -esm) with no spaces." else null
        } else {
            if(raw.codePointCount(0,raw.length)<7)"Croc code must be at least 7 characters." else null
        }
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
        val blocked=(tab=="send" && sendErr!=null) || (tab=="receive" && recvErr!=null)
        primary.isEnabled=!locked && !blocked
        primary.alpha=if(locked || blocked).45f else 1f
    }
    private fun updatePrimaryLabel(){
        if(::primary.isInitialized){
            primary.visibility=if(tab in listOf("send","receive"))View.VISIBLE else View.GONE
            primary.text=if(tab=="receive")"Start download" else if(selectedMode()=="Croc" && sendKind=="text")"Share text" else "Share files"
            updateValidationAndPrimary()
        }
    }
    private fun configurationLocked(state:JSONObject=TransferService.state(this))=cleanupBusy || pendingStartId.isNotEmpty() || state.optString("status") in listOf("running","stopping")
    private fun enableTree(view:View,enabled:Boolean){
        view.isEnabled=enabled
        if(view is ViewGroup)for(index in 0 until view.childCount)enableTree(view.getChildAt(index),enabled)
    }
    private fun setSendCodeQuietly(value:String){
        updatingSendCodeUi=true
        try{sendCode.setText(value)}finally{updatingSendCodeUi=false}
    }
    private fun clearSendSasToken(){activeSendSasToken=""}
    private fun clearSavedSasToken(action:String){
        val saved=TransferService.state(this)
        if(saved.optString("action")==action && saved.has("crocSasResumeToken")){
            saved.remove("crocSasResumeToken")
            TransferService.saveState(this,saved)
            previous=""
        }
    }
    private fun setVerifySasChecked(send:Boolean,checked:Boolean,persist:Boolean=true){
        updatingVerifySasUi=true
        try{
            if(send)verifySasSendChoice.isChecked=checked else verifySasReceiveChoice.isChecked=checked
        }finally{updatingVerifySasUi=false}
        if(persist)AppSettings.setVerifySas(this,if(send)"send" else "receive",checked)
    }
    private var lastAppliedLocked:Boolean?=null
    private fun lockConfiguration(locked:Boolean,state:JSONObject?=null,force:Boolean=false){
        // The panel tree-walk is pure churn when the locked state did not
        // change (constant during a running transfer); validation still runs.
        // Rebuilt screens (e.g. showSettings) pass force=true.
        if(!force && lastAppliedLocked==locked){updateValidationAndPrimary(state);return}
        lastAppliedLocked=locked
        quickActions.isEnabled=!locked;quickActions.alpha=if(locked).45f else 1f
        quickBack.isEnabled=!locked;quickBack.alpha=if(locked).45f else 1f
        for(panel in listOf(enginePanel,sendPanel,receivePanel)){enableTree(panel,!locked);panel.alpha=if(locked).55f else 1f}
        updateValidationAndPrimary(state)
        settingsConfiguration.forEach{enableTree(it,!locked);it.alpha=if(locked).45f else 1f}
        val canChangeEngines=!locked && !TransferService.isBusy()
        verifySasSendChoice.isEnabled=canChangeEngines
        verifySasReceiveChoice.isEnabled=canChangeEngines
        listOfNotNull(sendmeEngineToggle,crocEngineToggle,easySendMeEngineToggle).forEach{it.isEnabled=canChangeEngines}
        defaultEngineButton?.isEnabled=canChangeEngines
    }
    private fun sourceName(uri:Uri):String=restartedNames.getOrPut(uri) {
        runCatching{
            if(uri.scheme=="file")File(uri.path.orEmpty()).name else {
                val document=if(android.provider.DocumentsContract.isTreeUri(uri))android.provider.DocumentsContract.buildDocumentUriUsingTree(uri,android.provider.DocumentsContract.getTreeDocumentId(uri)) else uri
                Storage.name(this,document)
            }
        }.getOrElse{uri.lastPathSegment?.substringAfterLast('/') ?: "Selected item"}
    }
    private fun refreshSelection(){
        clearFiles.visibility=if(sources.isEmpty())View.GONE else View.VISIBLE
        selection.text=if(sources.isEmpty())"No files selected" else "${sources.size} item(s) selected"
        selectionList.removeAllViews()
        sources.forEachIndexed{index,uri->
            val name=sourceName(uri)
            val row=LinearLayout(this).apply{orientation=LinearLayout.HORIZONTAL;gravity=Gravity.CENTER_VERTICAL}
            row.addView(TextView(this).apply{text=name;setTextColor(ink);textSize=14f;maxLines=3;setPadding(0,dp(6),dp(8),dp(6))},LinearLayout.LayoutParams(0,-2,1f))
            row.addView(Button(this).apply{text="×";textSize=22f;isAllCaps=false;includeFontPadding=false;gravity=Gravity.CENTER;minWidth=0;minimumWidth=0;minHeight=0;minimumHeight=0;setPadding(0,0,0,0);setTextColor(accent);background=rounded(Color.rgb(28,28,28));contentDescription="Remove $name";setOnClickListener{if(!configurationLocked()){clearSendSasToken();val removed=sources.removeAt(index);shareAttachmentMimes.remove(removed.toString());if(sources.isEmpty())clearShareAlternate();refreshSelection()}}},LinearLayout.LayoutParams(dp(48),dp(48)))
            selectionList.addView(row,LinearLayout.LayoutParams(-1,-2).apply{bottomMargin=dp(6)})
        }
        enableTree(selectionList,!configurationLocked())
        updateShareSwitchChip()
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
    private fun unrestricted()=(getSystemService(POWER_SERVICE) as PowerManager).isIgnoringBatteryOptimizations(packageName)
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
    private fun updateBackgroundStatus(){
        val battery=unrestricted();val notifications=notificationsAllowed()
        if(::screenScroll.isInitialized && ::notificationGate.isInitialized){
            screenScroll.visibility=if(notifications)View.VISIBLE else View.GONE
            notificationGate.visibility=if(notifications)View.GONE else View.VISIBLE
            if(::footer.isInitialized)footer.visibility=if(notifications)View.VISIBLE else View.GONE
        }
        settingsBackground?.text="Battery · ${if(battery)"Unrestricted enabled" else "Restricted or optimized"}\nNotifications · ${if(notifications)"Enabled" else "Disabled"}"
        batteryButton?.text=if(battery)"Manage battery settings" else "Allow unrestricted battery use"
        notificationsButton?.text=if(notifications)"Manage notifications" else "Enable transfer notifications"
        if(::backgroundNotice.isInitialized){
            val showBatteryWarning=false
            backgroundNotice.visibility=if(!showBatteryWarning && notifications)View.GONE else View.VISIBLE
            backgroundNotice.text="For better background transfers: "+listOfNotNull(if(showBatteryWarning)"allow unrestricted battery use" else null,if(!notifications)"enable notifications" else null).joinToString(" and ")+". Tap to open Settings."
        }
    }
    private fun updateSaveLocation(){
        if(::saveLocation.isInitialized)saveLocation.text="Files save automatically to ${AppSettings.folderLabel(this)}"
        settingsFolder?.text=AppSettings.folderLabel(this)
        settingsFolderWarning?.let{view->
            val note=StorageSpace.inspectFolderSpaceNote(this,AppSettings.folder(this))
            if(note==null){
                view.visibility=View.GONE
                view.text=""
            }else{
                view.text=note.first
                view.setTextColor(if(note.second)Color.rgb(255,205,110) else Color.LTGRAY)
                view.visibility=View.VISIBLE
            }
        }
    }
    private fun showSettings()=showSettings(null)

    private fun showSettings(focusSection:String?){
        settingsConfiguration.clear()
        settingsFolder=null;settingsFolderWarning=null;settingsBackground=null;batteryButton=null;notificationsButton=null
        settingsProfileSwitch=null;settingsProfileInfo=null
        sendmeEngineToggle=null;crocEngineToggle=null;easySendMeEngineToggle=null;defaultEngineButton=null
        val panel=settingsPanel
        panel.removeAllViews()
        fun label(parent:LinearLayout,value:String)=TextView(this).apply{text=value;setTextColor(ink);setPadding(0,dp(8),0,dp(6));parent.addView(this)}
        fun button(parent:LinearLayout,value:String,action:()->Unit)=Button(this).apply{text=value;isAllCaps=false;parent.addView(this);setOnClickListener{runCatching(action).onFailure{alert(it.message ?: "Operation failed")}}}
        button(panel,"How to use DataBeam"){
            if(!ensureOnlineForAction())return@button
            runCatching{startActivity(Intent(Intent.ACTION_VIEW,Uri.parse(HOW_TO_USE_URL)))}.onFailure{alert("Could not open how-to guide")}
        }.apply{(layoutParams as? LinearLayout.LayoutParams)?.bottomMargin=dp(8)}
        var resettingDefaults=false
        val profileCard=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL
            setPadding(dp(12),dp(10),dp(12),dp(10))
            background=rounded(Color.rgb(25,25,25))
            panel.addView(this,LinearLayout.LayoutParams(-1,-2).apply{bottomMargin=dp(6)})
        }
        val profileHeader=LinearLayout(this).apply{
            orientation=LinearLayout.HORIZONTAL;gravity=Gravity.CENTER_VERTICAL
            profileCard.addView(this)
        }
        profileHeader.addView(TextView(this).apply{
            text="Settings profile";textSize=15f;setTextColor(ink)
            setTypeface(typeface,android.graphics.Typeface.BOLD)
        },LinearLayout.LayoutParams(0,-2,1f))
        settingsProfileInfo=ImageButton(this).apply{
            setImageResource(R.drawable.ic_info)
            imageTintList=android.content.res.ColorStateList.valueOf(ink)
            background=rounded(Color.rgb(38,38,38))
            contentDescription="About settings profile"
            profileHeader.addView(this,LinearLayout.LayoutParams(dp(44),dp(44)))
            setOnClickListener{
                AlertDialog.Builder(this@MainActivity).setTitle("Settings profile")
                    .setMessage("Switch to Pro only if you understand all the settings.")
                    .setPositiveButton("Close",null).show()
            }
        }
        val profileRow=LinearLayout(this).apply{
            orientation=LinearLayout.HORIZONTAL;gravity=Gravity.CENTER_VERTICAL
            setPadding(0,dp(6),0,dp(2))
            profileCard.addView(this)
        }
        val isPro=AppSettings.isProProfile(this)
        val casualLabel=TextView(this).apply{
            text="Casual";textSize=15f;setTextColor(if(!isPro)accent else Color.LTGRAY)
            setPadding(0,dp(6),dp(12),dp(6))
            profileRow.addView(this)
        }
        var updatingProfile=false
        val profileSwitch=Switch(this).apply{
            isChecked=isPro
            contentDescription="Settings profile"
            profileRow.addView(this)
        }
        settingsProfileSwitch=profileSwitch
        val proLabel=TextView(this).apply{
            text="Pro";textSize=15f;setTextColor(if(isPro)accent else Color.LTGRAY)
            setPadding(dp(12),dp(6),0,dp(6))
            profileRow.addView(this)
        }
        casualLabel.setOnClickListener{if(profileSwitch.isEnabled && profileSwitch.isChecked)profileSwitch.isChecked=false}
        proLabel.setOnClickListener{if(profileSwitch.isEnabled && !profileSwitch.isChecked)profileSwitch.isChecked=true}
        profileSwitch.setOnCheckedChangeListener{_,pro->
            if(!updatingProfile){
                runCatching{
                    require(!configurationLocked() && !TransferService.isBusy()){"End the current transfer before changing settings profile"}
                    resettingDefaults=true
                    AppSettings.applySettingsProfile(this@MainActivity,if(pro)SettingsProfile.PRO else SettingsProfile.CASUAL)
                    broadcastChoice.isChecked=AppSettings.broadcast(this@MainActivity)
                    refreshEngines(selectedMode())
                    updateSaveLocation()
                    updateBackgroundStatus()
                    showSettings()
                }.onFailure{
                    resettingDefaults=false
                    Toast.makeText(this@MainActivity,it.message ?: "Could not change settings profile",Toast.LENGTH_LONG).show()
                    updatingProfile=true
                    profileSwitch.isChecked=AppSettings.isProProfile(this@MainActivity)
                    updatingProfile=false
                }
            }
        }
        settingsConfiguration.add(profileRow)
        var hasExpandedLowerSection=false
        val sectionTogglers=mutableListOf<Pair<String,(Boolean)->Unit>>()
        fun scrollToBottom(){
            screenScroll.doOnPreDraw{screenScroll.scrollTo(0,screenLayout.height)}
            screenLayout.doOnNextLayout{screenScroll.post{screenScroll.scrollTo(0,screenLayout.height)}}
        }
        fun section(id:String,title:String):LinearLayout {
            val header=Button(this).apply{
                isAllCaps=false;gravity=Gravity.START or Gravity.CENTER_VERTICAL
                setTextColor(ink);setPadding(dp(12),0,dp(12),0)
                background=rounded(Color.rgb(25,25,25))
                panel.addView(this,LinearLayout.LayoutParams(-1,dp(46)).apply{topMargin=dp(8)})
            }
            val body=LinearLayout(this).apply{
                orientation=LinearLayout.VERTICAL;setPadding(dp(8),dp(4),dp(8),dp(8))
                panel.addView(this)
            }
            fun expand(expanded:Boolean){
                body.visibility=if(expanded)View.VISIBLE else View.GONE
                header.text="${if(expanded)"▾" else "›"}  $title"
                header.contentDescription="$title, ${if(expanded)"expanded" else "collapsed"}"
            }
            sectionTogglers.add(id to ::expand)
            val initiallyExpanded=if(focusSection!=null)id==focusSection else AppSettings.settingsSectionExpanded(this,id)
            if(focusSection!=null && id==focusSection)AppSettings.setSettingsSectionExpanded(this,id,true)
            expand(initiallyExpanded)
            if(id!="transfers" && initiallyExpanded)hasExpandedLowerSection=true
            header.setOnClickListener{
                val expanded=body.visibility!=View.VISIBLE
                if(expanded){
                    for((otherId,setExpanded) in sectionTogglers){
                        if(otherId!=id)setExpanded(false)
                    }
                }
                expand(expanded)
                AppSettings.setSettingsSectionExpanded(this,id,expanded)
                if(id!="transfers" && expanded)scrollToBottom()
            }
            return body
        }
        val transfers=section("transfers","Transfers")
        var updatingEngines=false
        fun toggle(engine:String)=Switch(this).apply{
            text="Show $engine in the engine picker";isChecked=AppSettings.engineEnabled(this@MainActivity,engine);setTextColor(ink);transfers.addView(this)
            setOnCheckedChangeListener{_,enabled->
                if(!updatingEngines){
                    runCatching{
                        require(!configurationLocked() && !TransferService.isBusy()){"End the current transfer before changing engines"}
                        val selected=selectedMode()
                        AppSettings.setEngineEnabled(this@MainActivity,engine,enabled)
                        refreshEngines(selected)
                    }.onFailure{Toast.makeText(this@MainActivity,it.message ?: "Keep at least one engine enabled",Toast.LENGTH_LONG).show()}
                    updatingEngines=true
                    sendmeEngineToggle?.isChecked=AppSettings.engineEnabled(this@MainActivity,"Sendme")
                    crocEngineToggle?.isChecked=AppSettings.engineEnabled(this@MainActivity,"Croc")
                    easySendMeEngineToggle?.isChecked=AppSettings.engineEnabled(this@MainActivity,"EasySendMe")
                    defaultEngineButton?.text="Default engine · ${AppSettings.defaultEngine(this@MainActivity)}"
                    updatingEngines=false
                }
            }
        }
        sendmeEngineToggle=toggle("Sendme");crocEngineToggle=toggle("Croc")
        easySendMeEngineToggle=toggle("EasySendMe")
        label(transfers,"Quick actions, QR codes, and saved transfers can still use hidden engines.").textSize=12f
        label(transfers,"EasySendMe requires Croc and Sendme.").textSize=12f
        defaultEngineButton=button(transfers,"Default engine · ${AppSettings.defaultEngine(this)}"){
            val modes=AppSettings.modes(this)
            AlertDialog.Builder(this).setTitle("Default engine")
                .setSingleChoiceItems(modes.toTypedArray(),modes.indexOf(AppSettings.defaultEngine(this))){dialog,index->
                    runCatching{AppSettings.setDefaultEngine(this,modes[index])}
                        .onSuccess{defaultEngineButton?.text="Default engine · ${AppSettings.defaultEngine(this)}"}
                        .onFailure{alert(it.message ?: "Could not save the default engine")}
                    dialog.dismiss()
                }.setNegativeButton("Cancel",null).show()
        }.also{settingsConfiguration.add(it)}
        val crocRouteButton=Button(this).apply{
            text="Croc file routing · ${AppSettings.crocRoutePreference(this@MainActivity).label}"
            isAllCaps=false
            transfers.addView(this)
            setOnClickListener{
                val modes=CrocRoutePreference.entries
                AlertDialog.Builder(this@MainActivity).setTitle("Croc file routing")
                    .setSingleChoiceItems(modes.map{it.label}.toTypedArray(),AppSettings.crocRoutePreference(this@MainActivity).ordinal){dialog,index->
                        val mode=modes[index]
                        AppSettings.setCrocRoutePreference(this@MainActivity,mode)
                        text="Croc file routing · ${mode.label}"
                        dialog.dismiss()
                    }.setNegativeButton("Cancel",null).show()
            }
        }
        settingsConfiguration.add(crocRouteButton)
        label(transfers,"Prefer Direct tries Tailcat at any size. Prefer Relay (keep LAN) skips Tailcat remotely while keeping LAN Direct. Always Relay skips all Direct attempts.").textSize=12f
        val connectionDelayButton=Button(this).apply{
            text="Connection wait timeout · ${AppSettings.connectionDelayMode(this@MainActivity).label}"
            isAllCaps=false
            transfers.addView(this)
            setOnClickListener{
                val modes=ConnectionDelayMode.entries
                AlertDialog.Builder(this@MainActivity).setTitle("Connection wait timeout")
                    .setSingleChoiceItems(modes.map{it.label}.toTypedArray(),AppSettings.connectionDelayMode(this@MainActivity).ordinal){dialog,index->
                        val mode=modes[index]
                        AppSettings.setConnectionDelayMode(this@MainActivity,mode)
                        text="Connection wait timeout · ${mode.label}"
                        updateVpnBadges()
                        dialog.dismiss()
                    }.setNegativeButton("Cancel",null).show()
            }
        }
        settingsConfiguration.add(connectionDelayButton)
        label(transfers,"Auto uses 7s normally and 30s on VPN or slow paths. Choose 30s if the other device is on a slow or VPN connection.").textSize=12f
        settingsConfiguration.add(Switch(this).apply{
            text="Skip identical files when sending"
            isChecked=AppSettings.skipDuplicateFiles(this@MainActivity)
            setTextColor(ink);transfers.addView(this)
            setOnCheckedChangeListener{_,checked->AppSettings.setSkipDuplicateFiles(this@MainActivity,checked)}
        })
        label(transfers,"Applies to individually selected files. Folder contents are kept.").textSize=12f

        val storage=section("storage","Files and storage")
        label(storage,"Download folder")
        val locationRow=LinearLayout(this).apply{orientation=LinearLayout.HORIZONTAL;gravity=Gravity.CENTER_VERTICAL;storage.addView(this)}
        settingsFolder=TextView(this).apply{text=AppSettings.folderLabel(this@MainActivity);setTextColor(accent);setPadding(0,dp(10),dp(8),dp(8));locationRow.addView(this,LinearLayout.LayoutParams(0,-2,1f))}
        Button(this).apply{
            text="Open";isAllCaps=false;contentDescription="Open download folder"
            locationRow.addView(this,LinearLayout.LayoutParams(-2,dp(48)))
            setOnClickListener{runCatching{openDownloadFolder(AppSettings.folder(this@MainActivity))}.onFailure{alert(it.message ?: "Could not open this folder")}}
        }
        settingsConfiguration.add(button(storage,"Change folder…"){folderPicker.launch(AppSettings.folder(this).takeIf{it.isNotEmpty()}?.let(Uri::parse))})
        settingsConfiguration.add(button(storage,"Use Downloads / DataBeam"){AppSettings.setFolder(this,null);updateSaveLocation()})
        label(storage,"Folder changes apply to new transfers.").textSize=12f
        settingsFolderWarning=label(storage,"").apply{textSize=12f;visibility=View.GONE}
        updateSaveLocation()
        settingsConfiguration.add(Switch(this).apply{
            text="Always unwrap payload after download"
            isChecked=AppSettings.unwrapPayload(this@MainActivity)
            setTextColor(ink);storage.addView(this)
            setOnCheckedChangeListener{_,checked->AppSettings.setUnwrapPayload(this@MainActivity,checked)}
        })
        label(storage,"Save verified files and folders directly in the download folder.").textSize=12f
        label(storage,"Auto-clear history and partials").textSize=13f
        val cleanupOptions=listOf(0,7,30)
        settingsConfiguration.add(Spinner(this).apply{
            adapter=ArrayAdapter(this@MainActivity,android.R.layout.simple_spinner_dropdown_item,listOf("Off","After 1 week","After 1 month"))
            setSelection(cleanupOptions.indexOf(AppSettings.cleanupDays(this@MainActivity)))
            onItemSelectedListener=object:android.widget.AdapterView.OnItemSelectedListener{
                override fun onNothingSelected(parent:android.widget.AdapterView<*>?){}
                override fun onItemSelected(parent:android.widget.AdapterView<*>?,view:View?,position:Int,id:Long){
                    if(!configurationLocked())AppSettings.setCleanupDays(this@MainActivity,cleanupOptions[position])
                }
            }
            storage.addView(this)
        })
        label(storage,"Saved files are kept.").textSize=12f
        settingsConfiguration.add(Switch(this).apply{
            text="Cap transfer history (20 send, 20 receive)"
            isChecked=AppSettings.historyCapEnabled(this@MainActivity)
            setTextColor(ink);storage.addView(this)
            setOnCheckedChangeListener{_,checked->
                if(resettingDefaults || configurationLocked())return@setOnCheckedChangeListener
                AppSettings.setHistoryCapEnabled(this@MainActivity,checked)
                if(checked)Thread{
                    TransferCleanup.capHistory(applicationContext)
                    runOnUiThread{if(!isDestroyed)refreshHistoryPanel(true)}
                }.start()
            }
        })
        label(storage,"Keeps the 20 most recent send and 20 most recent receive entries.").textSize=12f
        settingsConfiguration.add(button(storage,"Review and clean transfer storage"){showStorageCleanup(true)})

        val background=section("background","Background transfers")
        settingsBackground=label(background,"").apply{setTextColor(accent)}
        batteryButton=button(background,"Battery settings"){
            // Application details is supported across vendors; Samsung exposes Battery here.
            startActivity(Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,Uri.parse("package:$packageName")))
        }
        if(!unrestricted())label(background,"Open Battery and choose Unrestricted.").textSize=12f
        notificationsButton=button(background,"Notifications"){
            val manager=getSystemService(NotificationManager::class.java)
            val channel=manager.getNotificationChannel(TransferService.CHANNEL)
            val intent=if(manager.areNotificationsEnabled() && channel?.importance==NotificationManager.IMPORTANCE_NONE)
                Intent(android.provider.Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS).putExtra(android.provider.Settings.EXTRA_CHANNEL_ID,TransferService.CHANNEL)
            else Intent(android.provider.Settings.ACTION_APP_NOTIFICATION_SETTINGS)
            startActivity(intent.putExtra(android.provider.Settings.EXTRA_APP_PACKAGE,packageName))
        }
        updateBackgroundStatus()

        val relays=section("relays","Relays")
        label(relays,"Custom Croc relays").apply{textSize=14f;setTypeface(typeface,android.graphics.Typeface.BOLD)}
        val customRelaysContainer=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL
            relays.addView(this,LinearLayout.LayoutParams(-1,-2))
        }
        fun openCustomRelayEditor(existing:AppSettings.SavedCustomCrocRelay?){
            customRelayDialog?.dismiss()
            val body=LinearLayout(this).apply{
                orientation=LinearLayout.VERTICAL
                setPadding(dp(20),dp(12),dp(20),0)
            }
            val endpointInput=EditText(this).apply{
                hint="host:port"
                setSingleLine();setText(existing?.endpoint.orEmpty())
                body.addView(this)
            }
            val howToUse=TextView(this).apply{
                text="How to use"
                setTextColor(accent);textSize=13f
                setPadding(0,dp(2),0,dp(6))
                setOnClickListener{
                    AlertDialog.Builder(this@MainActivity)
                        .setTitle("Custom relay address")
                        .setMessage("Enter the relay as host:port. The port is required; IPv6 addresses must be in brackets. Private/LAN addresses are allowed — no https://, paths, or spaces.\n\nValid examples:\n✓ relay.example.com:9009\n✓ 192.168.1.50:9009\n✓ myrelay:9009\n✓ [2001:db8::1]:9009\n✓ localhost:9009")
                        .setPositiveButton("OK",null)
                        .show()
                }
                body.addView(this)
            }
            val passwordInput=EditText(this).apply{
                hint="Relay password (required for private relays)"
                setSingleLine()
                inputType=android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD
                setText(existing?.password.orEmpty())
                body.addView(this)
            }
            val showPass=CheckBox(this).apply{
                text="Show password"
                setOnCheckedChangeListener{_,checked->
                    val sel=passwordInput.selectionEnd
                    passwordInput.inputType=if(checked)
                        android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                    else
                        android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD
                    if(sel>=0)passwordInput.setSelection(sel.coerceAtMost(passwordInput.text.length))
                }
                body.addView(this)
            }
            TextView(this).apply{
                text="Known public Croc relays allow a blank password; personal/private relays require a matching password on both devices. Saving verifies the password with the relay first."
                textSize=12f
                setPadding(0,dp(4),0,dp(4))
                body.addView(this)
            }
            val errorLabel=TextView(this).apply{
                setTextColor(Color.rgb(255,140,120));textSize=12f;visibility=View.GONE
                body.addView(this)
            }
            val dlg=AlertDialog.Builder(this)
                .setTitle(if(existing==null)"Add custom Croc relay" else "Edit custom Croc relay")
                .setView(body)
                .setNegativeButton("Cancel",null)
                .setPositiveButton("Save",null)
                .create()
            customRelayDialog=dlg
            dlg.setOnDismissListener{if(customRelayDialog===dlg)customRelayDialog=null}
            dlg.show()
            dlg.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener{
                // Save-time verification is mandatory: pre-validate locally, then
                // ask the relay to accept the entered password, and only persist
                // the entry after the relay has accepted it.
                val endpointResult=RelayRecovery.validateCustomRelayEndpoint(endpointInput.text.toString())
                if(endpointResult.isFailure){
                    errorLabel.text=endpointResult.exceptionOrNull()?.message ?: "Invalid custom relay"
                    errorLabel.visibility=View.VISIBLE
                    return@setOnClickListener
                }
                val endpoint=endpointResult.getOrThrow()
                val password=passwordInput.text.toString().trim()
                if(AppSettings.customRelayRequiresPassword(endpoint) && password.isEmpty()){
                    errorLabel.text="Password is required for custom non-public Croc relays."
                    errorLabel.visibility=View.VISIBLE
                    return@setOnClickListener
                }
                if(AppSettings.savedCustomRelays(this).any{it.endpoint.equals(endpoint,true) && existing?.id!=it.id}){
                    errorLabel.text="Relay $endpoint is already in your saved list."
                    errorLabel.visibility=View.VISIBLE
                    return@setOnClickListener
                }
                val saveButton=dlg.getButton(AlertDialog.BUTTON_POSITIVE)
                saveButton.isEnabled=false;saveButton.text="Verifying…"
                endpointInput.isEnabled=false;passwordInput.isEnabled=false;showPass.isEnabled=false;howToUse.isEnabled=false
                errorLabel.visibility=View.GONE
                Thread{
                    val verified=RelayRecovery.verifyCustomRelayPassword(
                        endpoint,password,
                        File(applicationInfo.nativeLibraryDir,"libcroc.so").absolutePath,
                        cacheDir,filesDir,
                    )
                    runOnUiThread{
                        if(isDestroyed || !dlg.isShowing)return@runOnUiThread
                        saveButton.isEnabled=true;saveButton.text="Save"
                        endpointInput.isEnabled=true;passwordInput.isEnabled=true;showPass.isEnabled=true;howToUse.isEnabled=true
                        verified.onSuccess{
                            val res=AppSettings.upsertCustomRelay(this@MainActivity,existing?.id,endpoint,password)
                            res.onSuccess{saved->
                                customRelayHealth.remove(saved.id)
                                dlg.dismiss()
                                renderCustomRelaysList()
                                updatePanels()
                            }.onFailure{err->
                                errorLabel.text=err.message ?: "Invalid custom relay"
                                errorLabel.visibility=View.VISIBLE
                            }
                        }.onFailure{err->
                            errorLabel.text=err.message ?: "Could not verify the relay password"
                            errorLabel.visibility=View.VISIBLE
                        }
                    }
                }.start()
            }
        }
        renderCustomRelaysList={
            settingsConfiguration.removeAll(dynamicRelaySettingsViews)
            dynamicRelaySettingsViews.clear()
            customRelaysContainer.removeAllViews()
            val saved=AppSettings.savedCustomRelays(this)
            val activeId=AppSettings.activeCustomRelayId(this)
            val locked=configurationLocked()
            val noneRadio=android.widget.RadioButton(this).apply{
                text="None (Auto public relays)"
                isChecked=activeId==null
                setTextColor(ink)
                buttonTintList=android.content.res.ColorStateList.valueOf(accent)
                setOnClickListener{
                    if(configurationLocked())return@setOnClickListener
                    AppSettings.selectCustomRelay(this@MainActivity,null)
                    renderCustomRelaysList()
                    updatePanels()
                }
            }
            customRelaysContainer.addView(noneRadio)
            dynamicRelaySettingsViews.add(noneRadio)
            for(entry in saved){
                val rowRadio=android.widget.RadioButton(this).apply{
                    val isPublic=RelayRecovery.isKnownPublicRelay(entry.endpoint) || RelayDns.isLoopbackEndpoint(entry.endpoint)
                    val tag=when{
                        entry.password.isNotBlank()->"(Password set)"
                        isPublic->"(Default password)"
                        else->"(Password required)"
                    }
                    text="${entry.endpoint} $tag"
                    isChecked=entry.id==activeId
                    setTextColor(if(!isPublic && entry.password.isBlank())Color.rgb(255,205,110) else ink)
                    buttonTintList=android.content.res.ColorStateList.valueOf(accent)
                    setOnClickListener{
                        if(configurationLocked())return@setOnClickListener
                        AppSettings.selectCustomRelay(this@MainActivity,entry.id)
                        renderCustomRelaysList()
                        updatePanels()
                    }
                }
                customRelaysContainer.addView(rowRadio)
                dynamicRelaySettingsViews.add(rowRadio)
                val statusLabel=label(customRelaysContainer,"").apply{textSize=12f;visibility=View.GONE}
                if(checkingCustomRelayId==entry.id){
                    statusLabel.visibility=View.VISIBLE
                    statusLabel.setTextColor(Color.LTGRAY)
                    statusLabel.text="Checking ${entry.endpoint}…"
                } else customRelayHealth[entry.id]?.let{health->
                    statusLabel.visibility=View.VISIBLE
                    health.onSuccess{ok->
                        statusLabel.text=if(ok)"Reachable" else "Unreachable"
                        statusLabel.setTextColor(if(ok)Color.rgb(115,220,130) else Color.rgb(255,205,110))
                    }.onFailure{err->
                        statusLabel.text=err.message ?: "Check failed"
                        statusLabel.setTextColor(Color.rgb(255,205,110))
                    }
                }
                val btnRow=LinearLayout(this).apply{
                    orientation=LinearLayout.HORIZONTAL
                    customRelaysContainer.addView(this,LinearLayout.LayoutParams(-1,-2).apply{bottomMargin=dp(4)})
                }
                val checkOne=button(btnRow,if(checkingCustomRelayId==entry.id)"Checking…" else "Check"){
                    val host=RelayDns.parseEndpoint(entry.endpoint)?.first ?: entry.endpoint
                    val allowOffline=NetworkStatus.isPrivateOrLocalRelayHost(host) || RelayDns.isLoopbackEndpoint(entry.endpoint)
                    if(!allowOffline && !ensureOnlineForAction())return@button
                    checkingCustomRelayId=entry.id
                    customRelayHealth.remove(entry.id)
                    renderCustomRelaysList()
                    Thread{
                        val res=RelayRecovery.checkCustomRelayForSettings(entry.endpoint,stopped={isDestroyed})
                        runOnUiThread{
                            if(isDestroyed)return@runOnUiThread
                            checkingCustomRelayId=null
                            customRelayHealth[entry.id]=res
                            renderCustomRelaysList()
                        }
                    }.start()
                }.apply{layoutParams=LinearLayout.LayoutParams(0,-2,1f).apply{marginEnd=dp(4)}}
                val editBtn=button(btnRow,"Edit"){openCustomRelayEditor(entry)}.apply{layoutParams=LinearLayout.LayoutParams(0,-2,1f).apply{marginEnd=dp(4)}}
                val delBtn=button(btnRow,"Delete"){
                    AppSettings.deleteCustomRelay(this@MainActivity,entry.id)
                    customRelayHealth.remove(entry.id)
                    renderCustomRelaysList()
                    updatePanels()
                }.apply{layoutParams=LinearLayout.LayoutParams(0,-2,1f)}
                dynamicRelaySettingsViews.addAll(listOf(checkOne,editBtn,delBtn))
            }
            val addRelay=button(customRelaysContainer,"+ Add custom relay"){openCustomRelayEditor(null)}
            dynamicRelaySettingsViews.add(addRelay)
            settingsConfiguration.addAll(dynamicRelaySettingsViews)
            for(v in dynamicRelaySettingsViews){
                v.isEnabled=!locked && !(checkingCustomRelayId!=null && v is Button && v.text=="Checking…")
                v.alpha=if(locked).45f else 1f
            }
        }
        renderCustomRelaysList()
        label(relays,"Applies strictly to non-browser Croc transfers. Send to browser and EasySendMe always use public/ESM relays.").textSize=12f
        val results=label(relays,"").apply{visibility=View.GONE;textSize=13f;setTextIsSelectable(true)}
        val check=button(relays,"Check Croc public relays"){}
        check.setOnClickListener{
            if(!ensureOnlineForAction())return@setOnClickListener
            check.isEnabled=false;results.visibility=View.VISIBLE;results.text="Checking Croc public relays…"
            Thread{
                val outcome=runCatching{
                    val healthyPublic=RelayRecovery.healthyForCheck(stopped={isDestroyed})
                    val esmList=RelayRecovery.esmRelays.filter{it !in RelayRecovery.relays}
                    val healthyEsm=RelayRecovery.healthyEsmForCheck(esmList,stopped={isDestroyed})
                    healthyPublic to healthyEsm
                }
                runOnUiThread{
                    if(isDestroyed)return@runOnUiThread
                    check.isEnabled=true
                    results.text=outcome.fold({(healthyPublic,healthyEsm)->
                        val publicLines=RelayRecovery.relays.map{"$it · ${if(it in healthyPublic)"Reachable" else "Unreachable"}"}
                        val esmLines=RelayRecovery.esmRelays.filter{it !in RelayRecovery.relays}.map{"$it (ESM) · ${if(it in healthyEsm)"Reachable" else "Unreachable"}"}
                        val allLines=publicLines+esmLines
                        allLines.joinToString("\n")+"\n\n"+
                        if(healthyPublic.isEmpty() && healthyEsm.isEmpty())"No public relay reachable. Use Sendme instead." else "Reachability from this phone; a transfer may still fail later."
                    },{"Check failed: ${it.message}"})
                    results.text=relayResultColors(results.text)
                }
            }.start()
        }
        val sendmeResults=label(relays,"").apply{visibility=View.GONE;textSize=13f;setTextIsSelectable(true)}
        val checkSendme=button(relays,"Check Sendme public relay"){}
        checkSendme.setOnClickListener{
            if(!ensureOnlineForAction())return@setOnClickListener
            checkSendme.isEnabled=false;sendmeResults.visibility=View.VISIBLE;sendmeResults.text="Connecting to a Sendme public relay…"
            Thread{
                val outcome=runCatching{JSONObject(NativeBridge.checkSendmeRelay())}
                runOnUiThread{
                    if(isDestroyed)return@runOnUiThread
                    checkSendme.isEnabled=true
                    sendmeResults.text=outcome.fold({result->
                        if(result.optBoolean("reachable"))"Reachable · ${result.getJSONArray("relays").let{a->(0 until a.length()).joinToString(", "){a.getString(it)}}}\nIroh relay connection established. Transfers may use Direct or Relay."
                        else "Unreachable · "+result.optString("message","Sendme relay could not be reached.")
                    },{"Check failed: ${it.message}"})
                    sendmeResults.setTextColor(if(outcome.getOrNull()?.optBoolean("reachable")==true)Color.rgb(115,220,130) else Color.rgb(255,205,110))
                }
            }.start()
        }
        button(panel,"Privacy policy"){
            if(!ensureOnlineForAction())return@button
            runCatching{startActivity(Intent(Intent.ACTION_VIEW,Uri.parse(PRIVACY_POLICY_URL)))}.onFailure{alert("Could not open privacy policy")}
        }.apply{(layoutParams as? LinearLayout.LayoutParams)?.topMargin=dp(12)}
        settingsConfiguration.add(button(panel,"Reset to defaults"){
            require(!configurationLocked() && !TransferService.isBusy()){"End the current transfer before resetting settings."}
            AlertDialog.Builder(this).setTitle("Reset settings?")
                .setMessage("Restore the default engines, routing, download location, and other preferences. Transfer history, saved files, and partial downloads are kept.")
                .setNegativeButton("Cancel",null).setPositiveButton("Reset"){_,_->
                    runCatching{
                        require(!configurationLocked() && !TransferService.isBusy()){"End the current transfer before resetting settings."}
                        resettingDefaults=true
                        AppSettings.resetDefaults(this)
                        clearSendSasToken()
                        clearSavedSasToken("send")
                        clearSavedSasToken("receive")
                        TransferCleanup.enqueue{
                            TransferCleanup.clearSasTokens(applicationContext,"send")
                            TransferCleanup.clearSasTokens(applicationContext,"receive")
                        }
                        broadcastChoice.isChecked=AppSettings.broadcast(this)
                        setVerifySasChecked(true,AppSettings.verifySas(this,"send"),persist=false)
                        setVerifySasChecked(false,AppSettings.verifySas(this,"receive"),persist=false)
                        refreshEngines(AppSettings.defaultEngine(this))
                        updateSaveLocation()
                        showSettings()
                    }.onFailure{resettingDefaults=false;alert(it.message ?: "Could not reset settings")}
                }.show()
        })
        @Suppress("DEPRECATION") val version=packageManager.getPackageInfo(packageName,0).versionName.orEmpty()
        label(panel,"v$version").apply{textSize=12f;contentDescription="Version $version";setTextColor(Color.LTGRAY);setPadding(0,dp(14),0,dp(4))}
        selectTab("settings")
        lockConfiguration(configurationLocked(),force=true)
        if(hasExpandedLowerSection)scrollToBottom()
    }
    private fun showStorageCleanup(manual:Boolean){
        if(configurationLocked() || TransferService.isBusy()){
            if(manual)alert("End the active or paused connection before cleaning transfer storage.");return
        }
        if(cleanupScanning || cleanupDialog?.isShowing==true)return
        val extra=sources.filter{it.scheme=="file"}.mapNotNull{it.path}
        cleanupScanning=true
        if(manual)Toast.makeText(this,"Checking transfer storage…",Toast.LENGTH_SHORT).show()
        Thread{
            val result=runCatching{TransferCleanup.scan(this,extra)}
            runOnUiThread{
                cleanupScanning=false;if(isDestroyed || isFinishing || configurationLocked() || TransferService.isBusy())return@runOnUiThread
                result.onFailure{if(manual)alert(it.message ?: "Could not check transfer storage")}.onSuccess{report->
                    if(!manual)cleanupScanned=true
                    val candidates=if(manual)report.candidates else report.candidates.filter{it.bytes>1024*1024}
                    val available=report.receives.filter{it.mode in AppSettings.modes(this)}
                    val bytes=candidates.sumOf{it.bytes}
                    if(!manual && candidates.isEmpty() && available.isEmpty()){
                        if(report.reclaimed>0)Toast.makeText(this,"Freed ${ProgressEvents.size(report.reclaimed)} of saved working copies",Toast.LENGTH_LONG).show()
                        return@onSuccess
                    }
                    val message="Freed ${ProgressEvents.size(report.reclaimed)} automatically.\nIncomplete transfer data: ${ProgressEvents.size(bytes)}.\nKept for the current resume/restart: ${ProgressEvents.size(report.protectedBytes)}.\n\nDeleting incomplete data removes older transfer caches and temporary copies. Those older transfers will need their sources again. Files saved to Downloads or your chosen folder stay intact.\n\nTo remove the current transfer's saved resume data too, clear its transfer card first, then check storage again."
                    val dialog=AlertDialog.Builder(this).setTitle("Transfer storage").setMessage(message).setNegativeButton("Keep",null)
                    if(available.isNotEmpty())dialog.setNeutralButton("Continue transfer"){_,_->continueSavedReceive(available)}
                    if(candidates.isNotEmpty())dialog.setPositiveButton("Delete incomplete data"){_,_->
                        cleanupBusy=true;lockConfiguration(true)
                        Thread{
                            val removed=runCatching{TransferCleanup.deleteUnused(this,candidates,extra)}
                            runOnUiThread{cleanupBusy=false;if(!isDestroyed){lockConfiguration(configurationLocked());removed.onSuccess{alert("Freed ${ProgressEvents.size(it)}. Saved files and current resume/restart data were kept.")}.onFailure{alert(it.message ?: "Cleanup could not finish")}}}
                        }.start()
                    }
                    cleanupDialog=dialog.create().apply{setOnDismissListener{cleanupDialog=null};show()}
                }
            }
        }.start()
    }
    private fun continueSavedReceive(receives:List<TransferCleanup.ReceiveDraft>){
        if(!ensureOnlineForTransfer(false))return
        fun populate(draft:TransferCleanup.ReceiveDraft){
            if(configurationLocked() || TransferService.isBusy())return
            val restored=TransferCleanup.savedReceive(this,draft.id)
            if(restored==null){alert("This saved transfer is no longer available.");return}
            TransferService.saveState(this,restored,sync=true)
            selectMode(draft.mode)
            selectTab("transfer")
            code.setText(draft.input)
            previous="";render()
            screenScroll.smoothScrollTo(0,0)
        }
        if(receives.size==1){populate(receives.single());return}
        val formatter=java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.MEDIUM,java.text.DateFormat.SHORT)
        val labels=receives.map{draft->
            val name=if(draft.mode=="EasySendMe")"${draft.mode} · ${draft.input}" else draft.mode
            if(draft.updatedAt>0)"$name · ${formatter.format(java.util.Date(draft.updatedAt))}" else name
        }
        AlertDialog.Builder(this).setTitle("Continue which receive?").setItems(labels.toTypedArray()){_,index->populate(receives[index])}
            .setNegativeButton("Cancel",null).show()
    }
    private fun selectTab(value:String){
        if(tab!=value)screenScroll.scrollTo(0,0)
        if(tab=="settings" && value!="settings")AppSettings.collapseSettingsSections(this)
        tab=value
        updatePanels()
        updateVpnBadges()
    }
    private fun selectedMode():String=mode.selectedItem?.toString().orEmpty()
    private fun selectMode(value:String){
        val previousMode=runCatching{selectedMode()}.getOrNull()
        val enabled=AppSettings.modes(this)
        require(value in EngineOptions.all){"Unknown transfer engine"}
        if(previousMode!=null && previousMode!=value)clearSendSasToken()
        val temporary=value.takeIf{it !in enabled}
        val engines=enabled+listOfNotNull(temporary)
        if(temporaryEngine!=temporary){
            temporaryEngine=temporary
            mode.adapter=ArrayAdapter(this,android.R.layout.simple_spinner_dropdown_item,engines)
        }
        mode.setSelection(engines.indexOf(value))
    }
    private fun refreshEngines(previousMode:String){
        val engines=AppSettings.modes(this)
        temporaryEngine=null
        mode.adapter=ArrayAdapter(this,android.R.layout.simple_spinner_dropdown_item,engines)
        selectMode(previousMode.takeIf{it in AppSettings.modes(this)} ?: AppSettings.defaultEngine(this))
        if(previousMode !in AppSettings.modes(this))code.setText("")
        quickPanel?.dismiss();updatePanels();previous="";render()
    }
    private fun acceptScannedCode(raw:String){
        val value=raw.trim()
        if(NativeBridge.hash(value).isNotEmpty()){
            scannedPeerVpnCode=""
            selectMode("Sendme");selectTab("receive");code.setText(value);return
        }
        val parsed=QrSharing.parse(raw)
        scannedPeerVpnCode=if(parsed.crocLink && parsed.peerVpn) parsed.value else ""
        selectMode(when {
            parsed.easySendMe->"EasySendMe"
            parsed.sendme || NativeBridge.hash(parsed.value).isNotEmpty()->"Sendme"
            else->"Croc"
        })
        selectTab("receive");code.setText(parsed.value)
    }
    private fun engineAccent(mode:String)=when(mode){
        "Croc"->Color.rgb(87,214,36)
        "Sendme"->Color.rgb(11,131,230)
        "EasySendMe"->Color.rgb(214,66,36)
        else->brandAccent
    }
    private fun updateTransferAccent(mode:String){
        val color=engineAccent(mode)
        if(transferAccent==color)return
        transferAccent=color
        route.setTextColor(color)
        ticket.setTextColor(color)
        val tint=android.content.res.ColorStateList.valueOf(color)
        bar.progressTintList=tint
        bar.indeterminateTintList=tint
        listOf(resumeButton,resend,openReceived,receiveTextTicket).forEach{it.background=rounded(color)}
    }
    private fun updateAccent(mode:String){
        val color=engineAccent(mode)
        if(accent==color)return
        accent=color
        val tint=android.content.res.ColorStateList.valueOf(color)
        primary.background=rounded(color)
        listOf(browserGuidance,saveLocation,settingsFolder,settingsBackground).forEach{it?.setTextColor(color)}
        browserGuidance.setLinkTextColor(color)
        broadcastChoice.buttonTintList=tint
        verifySasSendChoice.buttonTintList=tint
        verifySasReceiveChoice.buttonTintList=tint
        val highlight=Color.argb(110,Color.red(color),Color.green(color),Color.blue(color))
        listOf(code,sendCode).forEach{
            it.backgroundTintList=tint
            it.highlightColor=highlight
        }
        // Multiline message keeps its dark GradientDrawable fill; backgroundTintList would paint it solid accent.
        message.highlightColor=highlight
        refreshSelection()
    }
    private fun turnOffCustomRelay(){
        if(TransferService.isBusy()){
            Toast.makeText(this,"Finish or stop the current transfer first",Toast.LENGTH_SHORT).show();return
        }
        AppSettings.selectCustomRelay(this,null)
        if(::renderCustomRelaysList.isInitialized)renderCustomRelaysList()
        updatePanels()
        Toast.makeText(this,"Custom relay turned off — using public relays",Toast.LENGTH_SHORT).show()
    }
    private fun updatePanels(){
        val selected=selectedMode()
        updateAccent(selected)
        pageTitle.text=when(tab){"receive"->"Receive";"transfer"->"Transfer";"history"->"Transfer history";"settings"->"Settings";else->"Send"}
        val setupPage=tab in listOf("send","receive")
        quickActionsRow.visibility=if(setupPage)View.VISIBLE else View.GONE
        quickBack.visibility=if(setupPage && quickActionReturn!=null)View.VISIBLE else View.GONE
        enginePanel.visibility=if(setupPage)View.VISIBLE else View.GONE
        showTransferPage()
        if(selected!="Croc"){browserSend=false;quickCrocRelayKeepLan=false}
        browserGuidance.visibility=if(tab=="send" && selected=="Croc" && browserSend)View.VISIBLE else View.GONE
        if(codeMode!=selected){
            if(codeMode.isNotEmpty())flushPendingSendCodeSave()
            codeMode=selected;setSendCodeQuietly(AppSettings.code(this,selected))
        }
        for((page,button) in navigationTabs){
            val selectedPage=tab==page
            button.isSelected=selectedPage
            button.background=rounded(if(selectedPage)Color.rgb(12,12,12) else Color.TRANSPARENT)
            val tabColor=if(selectedPage)accent else ink
            button.setTextColor(tabColor)
            button.compoundDrawables[1]?.setTint(tabColor)
        }
        engineDescription.text=EngineOptions.summary(selected)
        receiveInputTitle.text=if(selected=="Sendme")"Enter the sender’s ticket" else "Enter the sender’s code"
        code.hint=if(selected=="Sendme")"Paste a Sendme ticket" else "Paste a $selected code"
        broadcastChoice.visibility=if(selected=="Sendme")View.VISIBLE else View.GONE
        val sasVisible=selected in listOf("Croc","EasySendMe")
        verifySasSendChoice.visibility=if(sasVisible && !(selected=="Croc" && browserSend))View.VISIBLE else View.GONE
        verifySasReceiveChoice.visibility=if(sasVisible)View.VISIBLE else View.GONE
        sendPanel.visibility=if(tab=="send")View.VISIBLE else View.GONE
        receivePanel.visibility=if(tab=="receive")View.VISIBLE else View.GONE
        historyPanel.visibility=if(tab=="history")View.VISIBLE else View.GONE
        settingsPanel.visibility=if(tab=="settings")View.VISIBLE else View.GONE
        if(tab=="history")refreshHistoryPanel(true)
        val hideSendCode=selectedMode()=="Sendme" || (selectedMode()=="Croc" && browserSend)
        sendCodeRow.visibility=if(hideSendCode)View.GONE else View.VISIBLE
        sendCode.visibility=sendCodeRow.visibility
        clearSendCode.visibility=if(!hideSendCode && sendCode.text.isNotEmpty())View.VISIBLE else View.GONE
        clearReceiveCode.visibility=if(code.text.isNotEmpty())View.VISIBLE else View.GONE
        sendCodeActions.visibility=sendCodeRow.visibility
        sendRecent.visibility=if(!hideSendCode && AppSettings.recent(this,selected,"send").isNotEmpty())View.VISIBLE else View.GONE
        receiveRecent.visibility=if(selected!="Sendme" && AppSettings.recent(this,selected,"receive").isNotEmpty())View.VISIBLE else View.GONE
        val croc=selectedMode()=="Croc"
        contentSwitch.visibility=if(croc)View.VISIBLE else View.GONE
        val textMode=croc && sendKind=="text"
        updateShareSwitchChip()
        fileSelectionPanel.visibility=if(textMode)View.GONE else View.VISIBLE
        messageRow.visibility=if(textMode)View.VISIBLE else View.GONE
        message.visibility=messageRow.visibility
        clearText.visibility=if(textMode && message.text.isNotEmpty())View.VISIBLE else View.GONE
        filesChoice.background=rounded(if(!textMode)accent else Color.rgb(28,28,28));filesChoice.setTextColor(if(!textMode)Color.BLACK else ink)
        textChoice.background=rounded(if(textMode)accent else Color.rgb(28,28,28));textChoice.setTextColor(if(textMode)Color.BLACK else ink)
        val activeCustomRelay=AppSettings.relay(this)
        if(::sendRelayBadge.isInitialized){
            val showSendRelay=selectedMode()=="Croc" && !browserSend && activeCustomRelay.isNotEmpty()
            sendRelayBadge.visibility=if(showSendRelay)View.VISIBLE else View.GONE
            sendRelayBadge.text=if(showSendRelay)"Custom relay active: $activeCustomRelay" else ""
            if(::sendRelayOff.isInitialized){
                sendRelayOff.visibility=if(showSendRelay)View.VISIBLE else View.GONE
                sendRelayOff.isEnabled=!TransferService.isBusy()
            }
        }
        if(::receiveRelayBadge.isInitialized){
            val showRecvRelay=selectedMode()=="Croc" && activeCustomRelay.isNotEmpty()
            receiveRelayBadge.visibility=if(showRecvRelay)View.VISIBLE else View.GONE
            receiveRelayBadge.text=if(showRecvRelay)"Custom relay active: $activeCustomRelay" else ""
            if(::receiveRelayOff.isInitialized){
                receiveRelayOff.visibility=if(showRecvRelay)View.VISIBLE else View.GONE
                receiveRelayOff.isEnabled=!TransferService.isBusy()
            }
        }
        updatePrimaryLabel()
    }
    private fun showEngineInfo(){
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
            prosTab.background=rounded(if(!showCons)accent else Color.rgb(36,36,36))
            prosTab.setTextColor(if(!showCons)Color.BLACK else ink)
            consTab.background=rounded(if(showCons)accent else Color.rgb(36,36,36))
            consTab.setTextColor(if(showCons)Color.BLACK else ink)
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
                dialog.setOnDismissListener{engineInfoDialog=null}
                dialog.show()
            }
    }
    private fun showQuickActions(){
        if(configurationLocked())return
        if(quickPanel?.isShowing==true){quickPanel?.dismiss();return}
        val dialog=Dialog(this)
        val panel=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL
            setPadding(dp(20),dp(20),dp(20),dp(16))
            setBackgroundColor(Color.rgb(19,19,19))
        }
        val heading=LinearLayout(this).apply{gravity=Gravity.CENTER_VERTICAL;panel.addView(this)}
        heading.addView(TextView(this).apply{text="Quick actions";textSize=20f;setTextColor(ink)},
            LinearLayout.LayoutParams(0,dp(48),1f))
        heading.addView(Button(this).apply{
            text="×";textSize=20f;isAllCaps=false;includeFontPadding=false;gravity=Gravity.CENTER;minWidth=0;minimumWidth=0;minHeight=0;minimumHeight=0;setPadding(0,0,0,0);setTextColor(ink);background=rounded(Color.rgb(28,28,28))
            contentDescription="Close quick actions";setOnClickListener{dialog.dismiss()}
        },LinearLayout.LayoutParams(dp(48),dp(48)))
        val actions=if(tab=="receive"){
            listOf(6 to "Sendme",7 to "EasySendMe",8 to "Croc")
        }else{
            buildList{
                if(!AppSettings.engineEnabled(this@MainActivity,"Croc"))add(5 to "Croc relay")
                addAll(listOf(1 to "Send text",4 to "EasySendMe",2 to "Broadcast",3 to "Send to browser"))
            }
        }
        for((id,title) in actions){
            panel.addView(Button(this).apply{
                text=title;isAllCaps=false;gravity=Gravity.CENTER_VERTICAL or Gravity.START
                setPadding(dp(14),0,dp(14),0);setTextColor(ink);background=rounded(Color.rgb(32,32,32))
                setOnClickListener{
                    dialog.dismiss()
                    runCatching{quickAction(id)}.onFailure{alert(it.message ?: "Cannot change the active transfer")}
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
    private fun quickAction(action:Int){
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
    private fun returnFromQuickAction(){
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
    private fun updateTroubleshootBadge(){
        val unread=TroubleshootNews.hasUnread(this)
        troubleshootBadge.visibility=if(unread)View.VISIBLE else View.GONE
        troubleshootButton.contentDescription=if(unread)"Troubleshoot: new guide or release news" else "Troubleshoot"
    }
    private fun installedVersionName():String=runCatching{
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
    private fun showUpdateDialog(update:AppUpdateInfo){
        val installed=installedVersionName().ifEmpty{"unknown"}
        updateDialog?.dismiss()
        updateDialog=AlertDialog.Builder(this)
            .setTitle("DataBeam v${update.version} available")
            .setMessage("Installed version: v$installed\n\nIf you installed via Google Play, check Play Store updates. Otherwise download the signed Android APK from GitHub Releases.")
            .setNegativeButton("Close",null)
            .setPositiveButton("Open GitHub Releases"){_,_->
                if(!ensureOnlineForAction())return@setPositiveButton
                runCatching{startActivity(Intent(Intent.ACTION_VIEW,Uri.parse(update.url)))}.onFailure{alert("Could not open release page")}
            }
            .show()
    }
    private fun launchQrScanner(launcher:androidx.activity.result.ActivityResultLauncher<Intent>){
        val now=android.os.SystemClock.elapsedRealtime()
        if(now-lastScanLaunchAtMs<500L)return
        lastScanLaunchAtMs=now
        launcher.launch(Intent(this,QrScannerActivity::class.java))
    }
    private fun scan(){
        require(TransferService.state(this).optString("status") !in listOf("running","stopping")){"Pause the current transfer before scanning"}
        launchQrScanner(scanner)
    }
    private fun normalizeInput(){
        val value=code.text.toString().trim()
        if(NativeBridge.hash(value).isNotEmpty()){scannedPeerVpnCode="";selectMode("Sendme");code.setText(value);return}
        QrSharing.easySendMeCode(value)?.let{wireCode->scannedPeerVpnCode="";selectMode("EasySendMe");code.setText(wireCode);return}
        if(QrSharing.looksLikeLink(value)){
            val parsed=QrSharing.parse(value)
            scannedPeerVpnCode=if(parsed.crocLink && parsed.peerVpn) parsed.value else ""
            when{parsed.sendme->selectMode("Sendme");parsed.crocLink->selectMode("Croc")}
            code.setText(parsed.value)
        }
    }
    private fun receivedCodeText(state:JSONObject):String {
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
    private fun browserShareUrl(saved:JSONObject=TransferService.state(this)):String {
        val rawValue=shareValue(saved)
        val publicRelay=saved.optString("relay").takeIf{it in RelayRecovery.relays}
        val localVpn=saved.optBoolean("vpnDetected") || NetworkStatus.isVpnActive(this)
        // A13: the URL builder hashes per call; render() calls this every
        // changed tick, so cache keyed by every input that can change it.
        val key="$rawValue|${saved.optString("mode")}|${saved.optBoolean("browserSend")}|$publicRelay|$localVpn"
        if(key==cachedBrowserUrlKey && cachedBrowserUrl.isNotEmpty())return cachedBrowserUrl
        return QrSharing.shareQrValue(rawValue,saved.optString("mode"),saved.optBoolean("browserSend"),publicRelay,localVpn)
            .also{cachedBrowserUrlKey=key;cachedBrowserUrl=it}
    }
    private fun showQr(){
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
    override fun onSaveInstanceState(out:Bundle){out.putString("clearedPayloadSession",clearedPayloadSession);out.putString("retainedCodeSession",retainedCodeSession);out.putString("activeSendSasToken",activeSendSasToken);out.putString("capturedSendSasSession",capturedSendSasSession);out.putString("answeredCrocSasKey",answeredCrocSasKey);out.putBoolean("browserSend",browserSend);out.putBoolean("quickCrocRelayKeepLan",quickCrocRelayKeepLan);out.putString("shownSlowRelayPromptId",shownSlowRelayPromptId);quickActionReturn?.let{out.putString("quickActionReturn",it.toString())};out.putBoolean("broadcast",broadcastChoice.isChecked);out.putString("sendKind",sendKind);out.putBoolean("shareHasAlternate",shareHasAlternate);out.putString("shareAlternateText",shareAlternateText);out.putStringArrayList("shareAttachmentMimeKeys",ArrayList(shareAttachmentMimes.keys));out.putStringArrayList("shareAttachmentMimeValues",ArrayList(shareAttachmentMimes.values.map{it.orEmpty()}));out.putString("tab",tab);out.putString("modeName",selectedMode());out.putString("message",message.text.toString());out.putString("code",code.text.toString());out.putString("scannedPeerVpnCode",scannedPeerVpnCode);out.putString("pendingCrocRestartId",pendingCrocRestartId);out.putBoolean("reconnectDialogOpen",reconnectDialog?.isShowing==true);out.putBoolean("reconnectTicketMode",reconnectTicketMode);out.putString("reconnectInputText",reconnectInput?.text?.toString());out.putStringArrayList("sources",ArrayList(sources.map{it.toString()}));out.putString("crocHistoryId",crocHistoryId);out.putString("crocHistoryCode",crocHistoryInput?.text?.toString());super.onSaveInstanceState(out)}
    private fun launch(action:String) {
        val state=TransferService.state(this)
        require(!configurationLocked(state)){"Stop or pause the active transfer first"}
        if(action=="receive")normalizeInput()
        val effectiveMode=selectedMode()
        val allowLanCroc=NetworkStatus.allowsOfflineLanCroc(
            mode=effectiveMode,
            browserSend=action=="send" && effectiveMode=="Croc" && browserSend,
            customRelay=AppSettings.relay(this),
        )
        if(!ensureOnlineForTransfer(allowLanCroc))return
        require(notificationsAllowed()){"Enable notifications to use DataBeam"}
        var entered=""
        if(action=="receive") {
            if(Build.VERSION.SDK_INT<=28 && AppSettings.folder(this).isEmpty() && checkSelfPermission(android.Manifest.permission.WRITE_EXTERNAL_STORAGE)!=android.content.pm.PackageManager.PERMISSION_GRANTED){requestPermissions(arrayOf(android.Manifest.permission.WRITE_EXTERNAL_STORAGE),22);return}
            entered=code.text.toString().trim()
            if(selectedMode()=="EasySendMe"){
                entered=QrSharing.newEasySendMeCode(entered)
                require(QrSharing.easySendMeCode(entered)!=null){"Enter the sender’s EasySendMe code."}
            } else if(selectedMode()=="Croc") {
                require(entered.codePointCount(0,entered.length)>=7){"Croc code must be at least 7 characters."}
            }
            if(state.optString("action")=="receive" && state.optString("mode")==selectedMode() && state.optString("status") in listOf("paused","interrupted")) {
                val old=if(selectedMode()=="Sendme")state.optString("ticket") else state.optString("code")
                val same=entered==old || (selectedMode()=="Sendme" && NativeBridge.hash(entered).isNotEmpty() && NativeBridge.hash(entered)==NativeBridge.hash(old))
                if(same){
                    val resumed=TransferCleanup.recoverEasyReceive(this,state)
                    if(selectedMode()=="Sendme")resumed.put("ticket",entered)
                    if(selectedMode()=="EasySendMe")EasyReceive.reuseSavedTicket(resumed,NativeBridge::hash)
                    if(selectedMode()=="Croc")resumed.put("resumingCroc",true)
                    if(effectiveMode in listOf("Croc","EasySendMe"))resumed.put("confirmSas",verifySasReceiveChoice.isChecked)
                    start(resumed);return
                }
            }
        }
        val sendingText=action=="send" && selectedMode()=="Croc" && sendKind=="text"
        val rawOutgoing=if(selectedMode()=="Croc" && browserSend)"" else sendCode.text.toString().trim()
        if(action=="send" && selectedMode()=="Croc"){
            require(!rawOutgoing.endsWith("esm",true)){"Choose a Croc code that ends with something other than esm."}
            if(rawOutgoing.isNotEmpty())require(rawOutgoing.codePointCount(0,rawOutgoing.length)>=7){"Custom Croc code must be at least 7 characters."}
        }
        val outgoingCode=if(selectedMode()=="EasySendMe" && rawOutgoing.isNotEmpty()){
            QrSharing.newEasySendMeCode(rawOutgoing).also{
                require(QrSharing.easySendMeCode(it)!=null){"Enter an EasySendMe code with at least 7 characters and no spaces."}
            }
        } else {
            rawOutgoing
        }
        val confirmSas=shouldConfirmSas(
            action=action,
            effectiveMode=effectiveMode,
            browserSend=browserSend,
            sendChecked=verifySasSendChoice.isChecked,
            receiveChecked=verifySasReceiveChoice.isChecked,
        )
        val customRelayConfig=if(effectiveMode=="Croc" && !(action=="send" && browserSend)){
            AppSettings.activeCustomRelayConfig(this).getOrThrow()
        } else null
        val effectiveRelay=when{
            action=="send" && effectiveMode=="Croc" && browserSend -> ""
            effectiveMode=="EasySendMe" -> AppSettings.easySendMeCrocRelay(this)
            else -> customRelayConfig?.first.orEmpty()
        }
        val effectiveRelayPassword=if(effectiveMode=="Croc" && !(action=="send" && browserSend)){
            customRelayConfig?.second.orEmpty()
        } else ""
        val c=JSONObject().put("id",UUID.randomUUID().toString()).put("mode",selectedMode()).put("action",action).put("code",if(selectedMode()=="Sendme") "" else if(action=="send")outgoingCode else entered).put("ticket",if(selectedMode()=="Sendme")entered else "").put("text",if(sendingText)message.text.toString() else "").put("uris",JSONArray(if(action=="send" && !sendingText)sources.map{it.toString()} else emptyList<String>())).put("payloadNames",JSONArray(if(action!="send")emptyList<String>() else if(sendingText)listOf("Text") else sources.map{sourceName(it)})).put("relay",effectiveRelay).put("relayPassword",effectiveRelayPassword).put("broadcast",action=="send" && selectedMode()=="Sendme" && broadcastChoice.isChecked).put("confirmSas",confirmSas)
        if(action=="send" && selectedMode()=="Croc" && !browserSend && confirmSas && activeSendSasToken.isNotEmpty()){
            c.put("crocSasResumeToken",activeSendSasToken)
        }
        if(action=="receive" && selectedMode()=="Croc" && scannedPeerVpnCode.isNotEmpty() && scannedPeerVpnCode==entered){
            c.put("peerVpnDetected",true)
            scannedPeerVpnCode=""
        }
        if(action=="receive") require(code.text.isNotBlank()){"Enter a code or ticket"}
        if(action=="receive")c.remove("payloadNames")
        if(action=="send" && !sendingText)c.put("sourceNames",c.getJSONArray("payloadNames"))
        if(action=="send")c.put("skipDuplicateFiles",AppSettings.skipDuplicateFiles(this))
        if(action=="send") require(if(sendingText)message.text.isNotBlank() else sources.isNotEmpty()){if(sendingText)"Enter text to send" else "Select files or a folder"}
        if(selectedMode()!="Croc") c.put("text","")
        if(action=="send" && selectedMode()!="Sendme" && !(selectedMode()=="Croc" && browserSend)){
            if(outgoingCode.isNotEmpty()){
                val remembered=if(selectedMode()=="EasySendMe")QrSharing.newEasySendMeCode(outgoingCode) else outgoingCode
                AppSettings.remember(this,selectedMode(),"send",remembered)
            }
            AppSettings.setCode(this,selectedMode(),outgoingCode)
        }
        start(c)
    }
    private fun canReadSendSource(uri:Uri):Boolean = runCatching {
        when(uri.scheme){
            "file"->File(requireNotNull(uri.path)).let{it.canRead() && (it.isFile || it.isDirectory)}
            "content"->if(android.provider.DocumentsContract.isTreeUri(uri)){
                val doc=android.provider.DocumentsContract.buildDocumentUriUsingTree(uri,android.provider.DocumentsContract.getTreeDocumentId(uri))
                contentResolver.query(doc,arrayOf(android.provider.DocumentsContract.Document.COLUMN_DOCUMENT_ID),null,null,null)
                    ?.use{it.moveToFirst()}==true
            } else {
                contentResolver.openAssetFileDescriptor(uri,"r")?.use{true}==true
            }
            else->false
        }
    }.getOrDefault(false)

    private fun restoreSendPayload(saved:JSONObject=TransferService.state(this),allowCompleted:Boolean=false){
        val allowLanCroc=NetworkStatus.allowsOfflineLanCroc(
            mode=saved.optString("mode"),
            browserSend=saved.optBoolean("browserSend"),
            customRelay=saved.optString("relay").ifBlank{AppSettings.relay(this)},
        )
        if(!ensureOnlineForTransfer(allowLanCroc))return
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
        broadcastChoice.isChecked=selected=="Sendme" && saved.optBoolean("broadcast")
        selectTab("send")
        setSendCodeQuietly(saved.optString("code"))
        refreshSelection()
        activeSendSasToken=if(saved.optString("status")!="complete" && selected=="Croc" && !browserSend && unavailable.isEmpty() && verifySasSendChoice.isChecked) saved.optString("crocSasResumeToken") else ""
        if(unavailable.isEmpty()){
            launch("send")
        } else {
            screenScroll.post{screenScroll.smoothScrollTo(0,0)}
            alert("Available items were restored. Select these items again before sending:\n${unavailable.joinToString("\n")}")
        }
    }
    private fun showResume(){
        val saved=TransferCleanup.recoverEasyReceive(this,TransferService.state(this))
        if(saved.optBoolean("nativeReadyToSave")){start(saved);return}
        val allowLanCroc=NetworkStatus.allowsOfflineLanCroc(
            mode=saved.optString("mode"),
            browserSend=false,
            customRelay=saved.optString("relay").ifBlank{AppSettings.relay(this)},
        )
        if(!ensureOnlineForTransfer(allowLanCroc))return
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
    private fun openTransferHistory(direction:String="receive"){
        historyDirection=direction
        renderedHistorySignature=""
        selectTab("history")
    }
    private fun showCrocHistory()=openTransferHistory("receive")
    private fun copyTextToClipboard(label:String,text:String){
        runCatching{
            (getSystemService(CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText(label,text))
            Toast.makeText(this,"Text copied",Toast.LENGTH_SHORT).show()
        }.onFailure{alert(it.message ?: "Could not copy text")}
    }
    private fun sendHistoryTitle(entry:JSONObject):String {
        TransferCleanup.textTitle(entry.optString("text"))?.let{return it}
        val names=entry.optJSONArray("payloadNames") ?: entry.optJSONArray("sourceNames")
        val first=names?.optString(0).orEmpty()
        val count=names?.length() ?: 0
        return when {
            first.isNotEmpty() && count>1->"$first + ${count-1} more"
            first.isNotEmpty()->first
            else->"${entry.optString("mode")} send"
        }
    }
    private fun refreshHistoryPanel(force:Boolean=false){
        if(!::historyPanel.isInitialized)return
        if(force || historyDirection!=lastHistoryTabDirection){
            lastHistoryTabDirection=historyDirection
            historyReceiveTab.background=rounded(if(historyDirection=="receive")accent else Color.rgb(28,28,28))
            historyReceiveTab.setTextColor(if(historyDirection=="receive")Color.BLACK else ink)
            historySendTab.background=rounded(if(historyDirection=="send")accent else Color.rgb(28,28,28))
            historySendTab.setTextColor(if(historyDirection=="send")Color.BLACK else ink)
        }
        val busy=TransferService.isBusy()
        // Stat-signature gate BEFORE the disk load (A1): unchanged catalog +
        // same direction/filters/busy means the rendered panel is current.
        val stamp=TransferCleanup.historyStamp(this)
        val stampSig="$stamp|$historyDirection|${historyStatusFilter.name}|${historyEngineFilter.name}|$busy"
        if(!force && stampSig==renderedHistoryStamp && renderedHistorySignature.isNotEmpty())return
        val all=if(historyDirection=="send")TransferCleanup.sendHistory(this) else TransferCleanup.receiveHistory(this)
        val hasCompleted=all.any{it.optString("status")=="complete"}
        historyClearCompleted.visibility=if(hasCompleted)View.VISIBLE else View.GONE
        historyClearCompleted.isEnabled=!busy
        val items=all.filter{HistoryFilter.matches(it.optString("status"),it.optString("mode"),historyStatusFilter,historyEngineFilter)}
        val signature=buildString{
            append(historyDirection).append('|').append(historyStatusFilter.name).append('|').append(historyEngineFilter.name).append('|').append(busy)
            for(item in items){
                append('|').append(item.optString("id")).append(':')
                    .append(item.optString("status")).append(':')
                    .append(item.optLong("done")).append(':')
                    .append(item.optLong("updatedAt")).append(':')
                    .append(item.optBoolean("crocMoved") || item.optBoolean("nativeMoved")).append(':')
                    .append(item.optBoolean("isText"))
            }
        }
        if(!force && signature==renderedHistorySignature){renderedHistoryStamp=stampSig;return}
        renderedHistorySignature=signature
        renderedHistoryStamp=stampSig
        historyList.removeAllViews()
        historyEmpty.visibility=if(items.isEmpty())View.VISIBLE else View.GONE
        historyList.visibility=if(items.isEmpty())View.GONE else View.VISIBLE
        historyEmpty.text=when {
            all.isEmpty() && historyDirection=="send"->"Sent files and unfinished shares will appear here."
            all.isEmpty()->"Received files, text, and unfinished downloads will appear here."
            else->"No matching transfers."
        }
        for(entry in items){
            val mode=entry.optString("mode")
            val state=TransferLabels.title(entry)
            val total=entry.optLong("total")
            val done=entry.optLong("done")
            val statusValue=entry.optString("status")
            val complete=statusValue=="complete"
            val active=statusValue in listOf("running","stopping") || (historyDirection=="receive" && entry.optBoolean("connectionRetained"))
            val details=crocHistoryDetails(entry)
            val wrapper=if(historyDirection=="receive")TransferCleanup.receiveWrapper(entry) else ""
            val availableFolder=wrapper.takeUnless{entry.optBoolean("crocMoved") || entry.optBoolean("nativeMoved")}.orEmpty()
            val isText=historyDirection=="receive" && entry.optBoolean("isText")
            val canUnwrap=historyDirection=="receive" && complete && !active && !isText && availableFolder.isNotEmpty() &&
                entry.optString("saveFolder").isEmpty() && Build.VERSION.SDK_INT>=29
            val titleText=when {
                historyDirection=="send"->sendHistoryTitle(entry)
                isText->entry.optString("textPreview").ifBlank{"Text receive"}
                else->{
                    val names=entry.optJSONArray("payloadNames")
                    wrapper.ifBlank{names?.optString(0).orEmpty().ifBlank{"$mode receive"}}
                }
            }
            val subText=when {
                historyDirection=="send"->{
                    val size=if(total>0)" · ${ProgressEvents.size(total)}" else ""
                    val broadcast=if(TransferLabels.broadcast(entry))" · Broadcast" else ""
                    "$mode$broadcast · $state$size"
                }
                isText->{
                    val size=if(total>0)" · ${ProgressEvents.size(total)}" else ""
                    val truncated=if(entry.optBoolean("textTruncated"))" · preview saved" else ""
                    "$mode · $state$size$truncated"
                }
                else->{
                    val progress=if(total>0)" · ${ProgressEvents.size(done)} of ${ProgressEvents.size(total)}" else ""
                    "$mode · $state$progress"
                }
            }
            val metaList=if(historyDirection=="send"){
                details.ifEmpty{
                    entry.optLong("updatedAt").takeIf{it>0L}?.let{
                        listOf(java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.MEDIUM,java.text.DateFormat.SHORT).format(java.util.Date(it)))
                    } ?: emptyList()
                }
            } else if(complete) details else emptyList()
            val card=LinearLayout(this).apply{
                orientation=LinearLayout.VERTICAL
                background=rounded(Color.rgb(20,20,20))
                setPadding(dp(14),dp(12),dp(14),dp(12))
                isClickable=true;isFocusable=true
                addView(TextView(this@MainActivity).apply{
                    text=titleText;textSize=15f;setTextColor(ink)
                    setTypeface(typeface,android.graphics.Typeface.BOLD)
                })
                addView(TextView(this@MainActivity).apply{
                    text=subText;textSize=13f;setTextColor(Color.LTGRAY);setPadding(0,dp(2),0,0)
                })
                if(metaList.isNotEmpty()){
                    addView(TextView(this@MainActivity).apply{
                        text=metaList.joinToString(" · ");textSize=12f
                        setTextColor(if(complete)accent else Color.rgb(180,180,180))
                        setPadding(0,dp(2),0,0)
                    })
                }
                if(!complete){
                    val msg=entry.optString("message").ifBlank{TransferLabels.interruptedMessage(entry)}
                    if(msg.isNotBlank()){
                        addView(TextView(this@MainActivity).apply{
                            text=msg;textSize=12f;maxLines=4;setTextColor(Color.rgb(255,195,110));setPadding(0,dp(2),0,0)
                        })
                    }
                }
                if(!active){
                    val actionsRow=LinearLayout(this@MainActivity).apply{
                        orientation=LinearLayout.HORIZONTAL
                        gravity=Gravity.CENTER_VERTICAL
                        setPadding(0,dp(8),0,0)
                    }
                    fun itemButton(label:String,action:()->Unit)=Button(this@MainActivity).apply{
                        text=label;isAllCaps=false;textSize=13f;setTextColor(ink);isEnabled=!busy
                        background=rounded(Color.rgb(32,32,32));setPadding(dp(12),0,dp(12),0)
                        minWidth=0;minimumWidth=0;minHeight=0;minimumHeight=0
                        actionsRow.addView(this,LinearLayout.LayoutParams(-2,dp(38)).apply{marginEnd=dp(8)})
                        setOnClickListener{runCatching(action).onFailure{alert(it.message ?: "Operation failed")}}
                    }
                    if(isText && complete)itemButton("Copy"){
                        val id=entry.optString("id")
                        Thread{
                            val text=TransferCleanup.readReceivedText(this@MainActivity,id)
                            runOnUiThread{
                                if(!isDestroyed){
                                    if(text!=null)copyTextToClipboard("Received text",text)
                                    else alert("Saved text is no longer available")
                                }
                            }
                        }.start()
                    }
                    if(canUnwrap)itemButton("Unwrap"){unwrapHistoryEntry(entry){refreshHistoryPanel(true)}}
                    if(historyDirection=="send"){
                        itemButton("Clear"){confirmRemoveSendHistory(entry){refreshHistoryPanel(true)}}
                    }else{
                        itemButton("Clear"){confirmRemoveCrocHistory(entry,complete){refreshHistoryPanel(true)}}
                    }
                    actionsRow.addView(View(this@MainActivity),LinearLayout.LayoutParams(0,0,1f))
                    actionsRow.addView(TextView(this@MainActivity).apply{
                        text="Tap for more";textSize=12f;setTextColor(Color.rgb(155,165,175))
                    })
                    addView(actionsRow)
                }else{
                    addView(TextView(this@MainActivity).apply{
                        text="Tap for more";textSize=12f;setTextColor(Color.rgb(155,165,175))
                        gravity=Gravity.END;setPadding(0,dp(6),0,0)
                    })
                }
                setOnClickListener{
                    if(historyDirection=="send")showSendHistoryEntry(entry,::sendHistoryTitle){refreshHistoryPanel(true)}
                    else showCrocHistoryEntry(entry){refreshHistoryPanel(true)}
                }
            }
            historyList.addView(card,LinearLayout.LayoutParams(-1,-2).apply{bottomMargin=dp(8)})
        }
    }
    private fun unwrapHistoryEntry(entry:JSONObject,onChanged:(()->Unit)?=null){
        check(!TransferService.isBusy()){"Finish the active transfer first"}
        Thread{
            val result=runCatching{TransferCleanup.moveReceive(this,entry)}
            runOnUiThread{
                if(!isDestroyed){
                    result.onSuccess{
                        alert("Files moved to Downloads / DataBeam")
                        onChanged?.invoke()
                        render()
                    }.onFailure{alert(it.message ?: "Could not move files")}
                }
            }
        }.start()
    }
    private fun confirmRemoveSendHistory(entry:JSONObject,onChanged:()->Unit){
        AlertDialog.Builder(this).setMessage("Remove this send history entry? Your source files will stay.")
            .setNegativeButton("Cancel",null).setPositiveButton("Remove"){_,_->
                Thread{
                    val outcome=runCatching{TransferCleanup.discardSend(this,entry.getString("id"))}
                    runOnUiThread{
                        if(!isDestroyed){
                            outcome.onFailure{alert(it.message ?: "Could not remove transfer")}
                            onChanged();render()
                        }
                    }
                }.start()
            }.show()
    }
    private fun showSendHistoryEntry(entry:JSONObject,titleOf:(JSONObject)->String,onChanged:()->Unit){
        val mode=entry.optString("mode")
        val complete=entry.optString("status")=="complete"
        val active=entry.optString("status") in listOf("running","stopping")
        val details=crocHistoryDetails(entry).ifEmpty{
            entry.optLong("updatedAt").takeIf{it>0L}?.let{
                listOf(java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.MEDIUM,java.text.DateFormat.SHORT).format(java.util.Date(it)))
            } ?: emptyList()
        }
        val summary=listOf(TransferLabels.title(entry),TransferLabels.message(entry))+details
        val dialog=AlertDialog.Builder(this).setTitle(titleOf(entry))
            .setMessage(summary.filter(String::isNotBlank).distinct().joinToString("\n"))
            .setNegativeButton("Close",null)
        if(!active && TransferLabels.hasSendPayload(entry) && mode in AppSettings.modes(this)){
            dialog.setPositiveButton("Resend"){_,_->
                runCatching{
                    check(!configurationLocked() && !TransferService.isBusy()){"Finish or end the active transfer first"}
                    restoreSendPayload(entry,allowCompleted=true)
                }.onFailure{alert(it.message ?: "Could not resend")}
            }
        }
        if(!active && !TransferService.isBusy()){
            dialog.setNeutralButton("Clear"){_,_->confirmRemoveSendHistory(entry,onChanged)}
        }
        dialog.show()
    }
    private fun crocHistoryDetails(entry:JSONObject):List<String> = buildList {
        entry.optLong("completedAt").takeIf{it>0L}?.let{
            add(java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.MEDIUM,java.text.DateFormat.SHORT).format(java.util.Date(it)))
        }
        TransferTiming.elapsedText(entry).takeIf(String::isNotBlank)?.let(::add)
        entry.optString("route").takeIf(TransferRoute::isKnown)?.let{add(TransferRoute.label(listOf(it)))}
    }

    private fun showCrocHistoryEntry(entry:JSONObject,onChanged:(()->Unit)?=null){
        val mode=entry.optString("mode")
        val complete=entry.optString("status")=="complete"
        val active=entry.optString("status") in listOf("running","stopping") || entry.optBoolean("connectionRetained")
        val wrapper=TransferCleanup.receiveWrapper(entry)
        val availableFolder=wrapper.takeUnless{entry.optBoolean("crocMoved") || entry.optBoolean("nativeMoved")}.orEmpty()
        val summary=listOf(TransferLabels.title(entry),TransferLabels.message(entry))+crocHistoryDetails(entry)
        if(entry.optBoolean("isText")){
            val id=entry.optString("id")
            Thread{
                val savedText=TransferCleanup.readReceivedText(this,id)
                runOnUiThread{
                    if(isDestroyed)return@runOnUiThread
                    val previewTitle=entry.optString("textPreview").ifBlank{"Text receive"}
                    val body=when {
                        savedText==null->"Saved text is no longer available."
                        savedText.length>4000->savedText.take(4000)+"\n… (copy for full text)"
                        else->savedText
                    }
                    val messageText=(summary.filter(String::isNotBlank).distinct()+body).joinToString("\n\n")
                    val dialog=AlertDialog.Builder(this).setTitle(previewTitle)
                        .setMessage(messageText)
                        .setNegativeButton("Close",null)
                    if(savedText!=null)dialog.setPositiveButton("Copy text"){_,_->
                        copyTextToClipboard("Received text",savedText)
                    }
                    if(!active && !TransferService.isBusy())dialog.setNeutralButton("Clear"){_,_->
                        confirmRemoveCrocHistory(entry,complete,onChanged)
                    }
                    dialog.show()
                }
            }.start()
            return
        }
        val dialog=AlertDialog.Builder(this).setTitle(wrapper.ifBlank{"$mode receive"})
            .setMessage(summary.filter(String::isNotBlank).distinct().joinToString("\n"))
            .setNegativeButton("Close",null)
        if(!active)dialog.setPositiveButton(if(complete)"Open folder" else "Resume"){_,_->
            runCatching{
                if(!complete)check(!configurationLocked() && !TransferService.isBusy()){"Finish or end the active transfer first"}
                when {
                    complete->openDownloadFolder(entry.optString("saveFolder"),availableFolder)
                    mode=="Croc"->showCrocResume(entry)
                    entry.optBoolean("nativeReadyToSave")->start(entry)
                    else->{
                        val restored=checkNotNull(TransferCleanup.savedReceive(this,entry.getString("id"))){"Saved download is no longer available"}
                        TransferService.saveState(this,restored,sync=true)
                        selectMode(mode);selectTab("transfer");code.setText(receivedCodeText(restored));previous="";render()
                        showResume()
                    }
                }
            }
                .onFailure{alert(it.message ?: "Could not open transfer")}
        }
        if(!active && !TransferService.isBusy())dialog.setNeutralButton(if(complete)"Clear" else "Discard partial files"){_,_->
            confirmRemoveCrocHistory(entry,complete,onChanged)
        }
        dialog.show()
    }

    private fun confirmRemoveCrocHistory(entry:JSONObject,complete:Boolean,onChanged:(()->Unit)?=null){
        val prompt=when {
            entry.optBoolean("isText") && complete->"Remove this received text from history?"
            complete->"Remove this history entry? Saved files will stay."
            else->"Delete the partial data for this transfer? Files already saved will stay."
        }
        AlertDialog.Builder(this).setMessage(prompt)
                .setNegativeButton("Cancel",null).setPositiveButton("Remove"){_,_->
                    Thread{
                        val outcome=runCatching{TransferCleanup.discardReceive(this,entry.getString("id"))}
                        runOnUiThread{if(!isDestroyed){outcome.onFailure{alert(it.message ?: "Could not remove transfer")};onChanged?.invoke();render()}}
                    }.start()
                }.show()
    }
    private fun crocResumeCode(raw:String):String =
        QrSharing.reconnectValue(raw,"Croc"){NativeBridge.hash(it).isNotEmpty()}

    private fun showCrocResume(entry:JSONObject,draft:String?=null){
        require(!TransferService.isBusy() && !configurationLocked()){"Finish or end the active transfer first"}
        if(entry.optBoolean("crocReadyToSave")){start(JSONObject(entry.toString()).put("resumingCroc",true));return}
        val allowLanCroc=NetworkStatus.allowsOfflineLanCroc("Croc",false,entry.optString("relay").ifBlank{AppSettings.relay(this)})
        if(!ensureOnlineForTransfer(allowLanCroc))return
        val receipt=File(filesDir,"croc-resume/${entry.getString("id")}.json")
        val canChange=runCatching{JSONObject(receipt.readText()).optBoolean("strong")}.getOrDefault(false)
        val panel=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;setPadding(dp(20),0,dp(20),0)}
        val input=EditText(this).apply{setSingleLine();setText(draft ?: entry.optString("code"));isEnabled=canChange;panel.addView(this)}
        if(canChange)Button(this).apply{
            text="Scan QR";isAllCaps=false
            panel.addView(this)
            setOnClickListener{launchQrScanner(crocHistoryScanner)}
        }
        var updatingDialogSas=false
        val sasCheckbox=CheckBox(this).apply{
            text="Verify 2 code words before transfer (2FA)"
            isEnabled=!TransferService.isBusy()
            isChecked=verifySasReceiveChoice.isChecked
            setOnCheckedChangeListener{_,checked->
                if(updatingDialogSas)return@setOnCheckedChangeListener
                if(configurationLocked() || TransferService.isBusy()){
                    updatingDialogSas=true
                    try{isChecked=!checked}finally{updatingDialogSas=false}
                    return@setOnCheckedChangeListener
                }
                setVerifySasChecked(false,checked)
                if(!checked){
                    entry.remove("crocSasResumeToken")
                    clearSavedSasToken("receive")
                    val snapshot=JSONObject(entry.toString())
                    TransferCleanup.enqueue{
                        TransferCleanup.updateSasAndClearTokens(applicationContext,snapshot,"receive")
                    }
                }
            }
            panel.addView(this)
        }
        crocHistoryId=entry.getString("id");crocHistoryInput=input
        crocHistoryDialog=AlertDialog.Builder(this).setTitle("Resume Croc receive")
            .setMessage(if(canChange)"Enter the sender’s current code. You’ll review any changes to the file list." else "Ask the sender to share the original files with the original code.")
            .setView(panel).setNegativeButton("Cancel",null).setPositiveButton("Resume"){_,_->
                if(!ensureOnlineForTransfer(allowLanCroc))return@setPositiveButton
                runCatching{
                    val entered=crocResumeCode(input.text.toString())
                    start(JSONObject(entry.toString()).put("code",entered).put("reviewCrocChanges",canChange).put("resumingCroc",true).put("confirmSas",sasCheckbox.isChecked))
                }.onFailure{alert(it.message ?: "Could not resume")}
            }.create().also{dialog->
                dialog.setOnDismissListener{crocHistoryDialog=null;crocHistoryId=null;crocHistoryInput=null}
                dialog.show()
            }
    }

    private fun sendCrocSasDecision(decision:String){
        startService(Intent(this,TransferService::class.java).setAction("crocSasDecision").putExtra("decision",decision))
    }

    private fun renderCrocSasPrompt(state:JSONObject){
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
                dialog.setOnDismissListener{crocSasDialog=null}
                dialog.show()
            }
    }

    private fun sendCrocPartialDecision(decision:String){
        startService(Intent(this,TransferService::class.java).setAction("crocPartialDecision").putExtra("decision",decision))
    }

    private fun renderCrocPartialPrompt(state:JSONObject){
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
        val updated=prompt.optLong("updatedAt").takeIf{it>0L}?.let{
            "\nSaved "+java.text.DateFormat.getDateTimeInstance(java.text.DateFormat.MEDIUM,java.text.DateFormat.SHORT).format(java.util.Date(it))
        }.orEmpty()
        val detail=if(readyToSave)
            "$summary\n\nA completed download (${ProgressEvents.size(total)}) matching these file hashes is waiting in receive history.$updated"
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

    private fun renderCrocReview(state:JSONObject){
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
    private fun resume(replace:Boolean,draftText:String?=null) {
        val c=TransferCleanup.recoverEasyReceive(this,TransferService.state(this))
        val allowLanCroc=NetworkStatus.allowsOfflineLanCroc(c.optString("mode"),false,c.optString("relay").ifBlank{AppSettings.relay(this)})
        if(!ensureOnlineForTransfer(allowLanCroc))return
        require(c.has("id")){"No interrupted transfer"}
        require(c.optString("status") !in listOf("running","stopping")){"Transfer is still running"}
        if(replace) {
            val ticketMode=c.optString("mode")=="Sendme"
            val panel=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;setPadding(dp(20),0,dp(20),0)}
            val entry=EditText(this).apply{setSingleLine();hint=if(ticketMode)"Paste the sender’s new ticket" else "Sender’s current EasySendMe code";if(draftText!=null)setText(draftText) else if(!ticketMode)setText(c.optString("code"));panel.addView(this)}
            Button(this).apply{
                text="Scan QR";isAllCaps=false
                panel.addView(this)
                setOnClickListener{launchQrScanner(reconnectScanner)}
            }
            val guidance=if(!ticketMode && !EasyReceive.hasSavedTicket(c,NativeBridge::hash))
                "Enter the code shown by the sender. Keep the sender sharing until the ticket is received."
            else
                "Ask the sender to share the exact same files again, then enter their ${if(ticketMode)"new ticket" else "current code (it can be unchanged)"}. Matching saved data continues automatically."
            reconnectInput=entry;reconnectTicketMode=ticketMode
            reconnectDialog=AlertDialog.Builder(this).setTitle(if(ticketMode)"New Sendme ticket" else "Current EasySendMe code").setMessage(guidance).setView(panel).setNegativeButton("Cancel",null).setPositiveButton("Receive"){_,_->
                if(!ensureOnlineForTransfer(allowLanCroc))return@setPositiveButton
                if(entry.text.isNotBlank()) {
                    val next=entry.text.toString().trim()
                    if(ticketMode){
                        if(NativeBridge.hash(next).isEmpty() || NativeBridge.hash(next)!=NativeBridge.hash(c.optString("ticket"))){alert("This ticket didn’t match the saved files. Ask the sender to share the original files again, then paste their new ticket.");return@setPositiveButton}
                        c.put("ticket",next)
                    }else {
                        val wireCode=QrSharing.newEasySendMeCode(next)
                        if(QrSharing.easySendMeCode(wireCode)==null){alert("Enter the sender’s EasySendMe code.");return@setPositiveButton}
                        EasyReceive.requestLookup(c,wireCode)
                    }
                    if(selectedMode()==c.optString("mode"))code.setText(receivedCodeText(c))
                    if(c.optString("mode") in listOf("Croc","EasySendMe"))c.put("confirmSas",verifySasReceiveChoice.isChecked)
                    start(c)
                }
            }.create().also{dialog->dialog.setOnDismissListener{reconnectDialog=null;reconnectInput=null};dialog.show()}
        } else {
            if(c.optString("mode")=="EasySendMe" && !EasyReceive.reuseSavedTicket(c,NativeBridge::hash)){
                alert("This receive has no saved Sendme ticket. Enter the sender’s current EasySendMe code.")
                return
            }
            if(c.optString("mode")=="Croc")c.put("resumingCroc",true)
            if(c.optString("mode") in listOf("Croc","EasySendMe"))c.put("confirmSas",verifySasReceiveChoice.isChecked)
            start(c)
        }
    }
    private fun start(c:JSONObject){
        pendingCrocRestartId=""
        require(c.optString("mode") in EngineOptions.all){"Unknown transfer engine"}
        if(c.optString("action")=="send" && c.optString("mode")=="Croc"){
            c.put("browserSend",browserSend)
            val route=if(quickCrocRelayKeepLan)CrocRoutePreference.PREFER_RELAY_KEEP_LAN else AppSettings.crocRoutePreference(this)
            c.put("crocRoutePreference",route.name)
        }
        val current=TransferService.state(this)
        if(current.optBoolean("connectionRetained") && c.optString("mode")=="Croc" && current.optString("id")==c.optString("id") && current.optString("status")=="paused"){
            require(current.optString("code")==c.optString("code")){"Tap End transfer to close the paused connection, then tap Resume with the new code."}
            startService(Intent(this,TransferService::class.java).setAction("resume"));selectTab("transfer");return
        }
        TransferLabels.startRejectionReason(current,c,TransferService.isBusy())?.let{error(it)}
        c.remove("log");c.remove("message");pendingStartId=c.optString("id");pendingStartAtMs=android.os.SystemClock.elapsedRealtime();lockConfiguration(true)
        var handoff:File?=null
        try{
            val service=Intent(this,TransferService::class.java).putExtra("sessionId",c.optString("id")).putExtra("mode",c.optString("mode")).putExtra("action",c.optString("action"))
            if(c.optString("text").length>8192){
                handoff=File(File(cacheDir,"start-config").apply{mkdirs()},"${UUID.randomUUID()}.json").apply{writeText(c.toString(),Charsets.UTF_8)}
                service.putExtra("configFile",handoff.name)
            }else service.putExtra("config",c.toString())
            startForegroundService(service);status.text="Starting…"
            hasTransferCard=true
            selectTab("transfer")
        }catch(error:Exception){handoff?.delete();pendingStartId="";pendingStartAtMs=0L;lockConfiguration(configurationLocked());throw error}
    }
    private fun renderSlowRelayPrompt(state:JSONObject){
        val id=state.optString("id")
        if(state.has("crocSasPrompt") || !state.optBoolean("slowRelayCrocHint") || state.optString("status")!="running" || !TransferService.isBusy() || AppSettings.engineEnabled(this,"Croc")){
            slowRelayDialog?.dismiss();slowRelayDialog=null
            return
        }
        if(id.isEmpty() || id==shownSlowRelayPromptId)return
        shownSlowRelayPromptId=id
        slowRelayDialog?.dismiss()
        slowRelayDialog=AlertDialog.Builder(this).setTitle("Slow relay transfer")
            .setMessage("This relay transfer has been under 500 KiB/s for 2 minutes. If your network speed is higher than this, try Croc from Quick actions.")
            .setPositiveButton("OK",null)
            .create().also{dialog->
                dialog.setOnDismissListener{slowRelayDialog=null}
                dialog.show()
            }
    }
    private fun render() {
        val s=TransferService.state(this);renderCrocSasPrompt(s);renderCrocReview(s);renderCrocPartialPrompt(s);renderSlowRelayPrompt(s)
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
        val value=s.toString()
        if(value==previous && showedRetainedSelection==sources.isNotEmpty())return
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
                sources.clear();restartedNames.clear();message.setText("")
                clearSendSasToken()
                setVerifySasChecked(true,false)
                refreshSelection()
            } else {
                setVerifySasChecked(false,false)
                code.setText("")
            }
            if(!receiving && !s.optBoolean("browserSend") && s.optString("mode") in listOf("Croc","EasySendMe")) {
                val finishedMode=s.optString("mode")
                AppSettings.setCode(this,finishedMode,"")
                if(selectedMode()==finishedMode)setSendCodeQuietly("")
            }
            updatePanels()
        }
        if(!receiving && s.optString("mode")=="Croc" && !s.optBoolean("browserSend") && s.optString("status")!="complete" && s.has("crocSasResumeToken") && s.optString("id")!=capturedSendSasSession){
            capturedSendSasSession=s.optString("id")
            activeSendSasToken=s.optString("crocSasResumeToken")
        }
        if(!receiving && s.optString("status") in listOf("interrupted","stopped") && retainedCodeSession!=s.optString("id")){
            retainedCodeSession=s.optString("id")
            restartedNames.clear()
            if(!s.optBoolean("browserSend") && s.optString("mode")!="Sendme" && selectedMode()==s.optString("mode") && s.optString("code").isNotEmpty())setSendCodeQuietly(s.optString("code"))
        }
        showedRetainedSelection=sources.isNotEmpty()
        setTextIfChanged(transferDirection,"${s.optString("mode")} · ${if(receiving)"Receive on this phone" else "Send from this phone"}")
        sendCode.isEnabled=!running && !stopping;clearSendCode.isEnabled=!running && !stopping;clearReceiveCode.isEnabled=!running && !stopping;sendCodeActions.isEnabled=!running && !stopping
        for(index in 0 until sendCodeActions.childCount)sendCodeActions.getChildAt(index).isEnabled=!running && !stopping
        val hideSendCode=selectedMode()=="Sendme" || (selectedMode()=="Croc" && browserSend)
        sendRecent.visibility=if(!hideSendCode && AppSettings.recent(this,selectedMode(),"send").isNotEmpty())View.VISIBLE else View.GONE
        receiveRecent.visibility=if(selectedMode()!="Sendme" && AppSettings.recent(this,selectedMode(),"receive").isNotEmpty())View.VISIBLE else View.GONE
        status.text=TransferLabels.title(s)
        val connectionText=TransferRoute.connectionSummary(s)
        route.text=connectionText.orEmpty()
        route.visibility=if(connectionText!=null)View.VISIBLE else View.GONE
        updateVpnBadges()
        val m=ProgressEvents.metrics(s)
        val progress=if(m.total>0 || s.optInt("filesTotal")>0)"${m.percentText} · ${ProgressEvents.size(m.done)} of ${ProgressEvents.size(m.total)}" else if(s.has("percent"))"${m.percentText} · ${s.optString("progress")}" else s.optString("progress")
        val rate=if(running && m.speed>0)"${ProgressEvents.size(m.speed.toLong())}/s"+ (ProgressEvents.eta(m.done,m.total,m.speed)?.let{" · $it left"} ?: "") else ""
        val files=if(s.optInt("filesTotal")>0)"${s.optInt("filesDone")} / ${s.optInt("filesTotal")} files" else ""
        // A13: bound the detail text (was every payload name, unbounded).
        val names=s.optJSONArray("payloadNames")?.let{a->
            val shown=(0 until minOf(a.length(),6)).joinToString("\n"){a.optString(it)}
            if(a.length()>6)"$shown\n… and ${a.length()-6} more" else shown
        }.orEmpty()
        val skipped=s.optInt("skippedDuplicateFiles").takeIf{it>0}?.let{if(it==1)"Skipped 1 identical file" else "Skipped $it identical files"}.orEmpty()
        setTextIfChanged(detail,if(s.optString("status")=="complete")listOf(names,skipped,TransferLabels.message(s),TransferTiming.elapsedText(s)).filter{it.isNotEmpty()}.joinToString("\n")
            else listOf(TransferLabels.message(s,showedRetainedSelection),names,skipped,progress,files,rate,TransferTiming.elapsedText(s),TransferTiming.averageText(s)).filter{it.isNotEmpty()}.joinToString("\n"))
        bar.isIndeterminate=running && m.total==0L && !s.has("percent") && s.optInt("filesTotal")==0
        bar.progress=m.permille
        bar.visibility=if(running || paused || stopping || s.optString("status")=="stopped")View.VISIBLE else View.GONE
        val locked=configurationLocked(s)
        lockConfiguration(locked,s)
        pause.visibility=if(running || stopping)View.VISIBLE else View.GONE;pause.isEnabled=!stopping;pause.text=if(receiving)"Pause" else "Stop sharing"
        resumeButton.visibility=if(paused && receiving)View.VISIBLE else View.GONE
        resend.visibility=if(TransferLabels.canResend(s))View.VISIBLE else View.GONE
        endPaused.visibility=if(paused && s.optBoolean("connectionRetained"))View.VISIBLE else View.GONE
        newTransfer.visibility=if(!running && !stopping && !s.optBoolean("connectionRetained"))View.VISIBLE else View.GONE
        clearTransferNote.visibility=newTransfer.visibility
        clearTransferNote.text="Clears this card. Saved files and history remain."
        val browserSendActive=running && !receiving && s.optString("mode")=="Croc" && s.optBoolean("browserSend")
        setTextIfChanged(ticket,if(running && !receiving && !s.optBoolean("troubleshooting")) {
            if(browserSendActive) s.optString("code").takeIf{it.isNotEmpty()}?.let{browserShareUrl(s)}.orEmpty()
            else s.optString(if(s.optString("mode")=="Sendme")"ticket" else "code")
        } else "")
        ticket.visibility=if(ticket.text.isNotEmpty())View.VISIBLE else View.GONE
        sharing.visibility=if(running && !receiving && ticket.text.isNotEmpty())View.VISIBLE else View.GONE
        copyCode.visibility=if(browserSendActive)View.GONE else View.VISIBLE
        copyBrowserLink.visibility=if(browserSendActive && !s.optBoolean("troubleshooting"))View.VISIBLE else View.GONE
        if(s.optBoolean("troubleshooting")){qrDialog?.dismiss()}
        relayNotice.text=s.optString("relayNotice");relayNotice.visibility=if(relayNotice.text.isEmpty())View.GONE else View.VISIBLE
        sendmeFallback.visibility=if(s.optBoolean("suggestSendme"))View.VISIBLE else View.GONE;sendmeFallback.isEnabled=!locked
        crocFallback.visibility=if(s.optBoolean("suggestCroc"))View.VISIBLE else View.GONE;crocFallback.isEnabled=!locked
        val replacement=s.optString("codeRevision");if(replacement.isNotEmpty() && replacement!=lastReplacement){qrDialog?.dismiss();if(!s.optBoolean("browserSend"))setSendCodeQuietly(replacement);lastReplacement=replacement}
        openReceived.visibility=if(receiving && s.optString("status")=="complete" && ((s.optJSONObject("published")?.length() ?: 0)>0 || (s.optJSONObject("publishedDirectories")?.length() ?: 0)>0))View.VISIBLE else View.GONE
        setTextIfChanged(receivedText,if(receiving)s.optString("text") else "");receivedText.visibility=if(receivedText.text.isEmpty())View.GONE else View.VISIBLE;receivedTextTitle.visibility=receivedText.visibility
        copyReceivedText.visibility=receivedText.visibility
        val receivedTextValue=s.optString("text")
        detectedTextTicket=if(receiving && receivedTextValue!=lastScannedReceivedText){
            lastScannedReceivedText=receivedTextValue
            receivedTextValue.splitToSequence(whitespaceRegex).map{it.trim('"','\'','`')}.firstOrNull{it.startsWith("blob") && NativeBridge.hash(it).isNotEmpty()}.orEmpty()
        } else if(receiving)detectedTextTicket else {lastScannedReceivedText="";""}
        receiveTextTicket.visibility=if(detectedTextTicket.isNotEmpty() && !running && !stopping)View.VISIBLE else View.GONE
    }

    private fun showTransferPage(){
        transferPanel.visibility=if(tab=="transfer" && hasTransferCard)View.VISIBLE else View.GONE
        transferEmpty.visibility=if(tab=="transfer" && !hasTransferCard)View.VISIBLE else View.GONE
    }
    private val relayResultLineRegex=Regex("(?m)^.*(?:Reachable|Unreachable|Check failed|No public relay).*$")
    private fun relayResultColors(value:CharSequence):CharSequence {
        val colored=android.text.SpannableString(value)
        relayResultLineRegex.findAll(value).forEach{match->
            val good=match.value.contains("Reachable") && !match.value.contains("Unreachable")
            colored.setSpan(android.text.style.ForegroundColorSpan(if(good)Color.rgb(115,220,130) else Color.rgb(255,205,110)),match.range.first,match.range.last+1,android.text.Spanned.SPAN_EXCLUSIVE_EXCLUSIVE)
        }
        return colored
    }
    private fun openReceivedFolder(){
        openDownloadFolder(TransferService.state(this).optString("saveFolder"))
    }
    private fun openDownloadFolder(folder:String,wrapper:String=""){
        val uri=if(folder.isNotEmpty())Storage.folderDocument(this,folder,wrapper)
            else android.provider.DocumentsContract.buildDocumentUri("com.android.externalstorage.documents","primary:Download/DataBeam"+if(wrapper.isEmpty())"" else "/$wrapper")
        val reuse=Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP
        val grant=if(folder.isNotEmpty())Intent.FLAG_GRANT_READ_URI_PERMISSION else 0
        try{startActivity(Intent(Intent.ACTION_VIEW).setDataAndType(uri,android.provider.DocumentsContract.Document.MIME_TYPE_DIR).addFlags(reuse or grant))}
        catch(_:ActivityNotFoundException){startActivity(Intent(android.app.DownloadManager.ACTION_VIEW_DOWNLOADS).addFlags(reuse))}
    }
    private fun alert(s:String){AlertDialog.Builder(this).setMessage(s).setPositiveButton("OK",null).show()}
    @Deprecated("Legacy result API") override fun onActivityResult(request:Int,result:Int,data:Intent?){
        super.onActivityResult(request,result,data);if(request !in listOf(10,11,12) || result!=RESULT_OK || data==null)return
        if(request==12){val source=File(TransferService.state(this).optString("output"));val uri=data.data ?: return
            Thread {runCatching{Storage.export(this,source,uri)}.onSuccess{runOnUiThread{alert("Saved received files")}}.onFailure{runOnUiThread{alert(it.message ?: "Export failed")}}}.start();return}
        if(configurationLocked()){Toast.makeText(this,"Finish or pause the transfer before changing files",Toast.LENGTH_SHORT).show();return}
        val incoming=mutableListOf<Uri>()
        data.clipData?.let{for(i in 0 until it.itemCount)incoming.add(it.getItemAt(i).uri)} ?: data.data?.let{incoming.add(it)}
        if(incoming.isNotEmpty()){clearSendSasToken();clearShareAlternate()}
        sources.addAll(incoming.distinct().filter{it !in sources})
        incoming.forEach{restartedNames.remove(it)}
        sources.forEach{runCatching{contentResolver.takePersistableUriPermission(it,Intent.FLAG_GRANT_READ_URI_PERMISSION)}}
        refreshSelection()
    }
    private fun isInternalAppFileUri(uri:Uri):Boolean {
        if(!"file".equals(uri.scheme,ignoreCase=true))return false
        val path=uri.path ?: return true
        val targetPath=runCatching{File(path).canonicalFile.toPath()}.getOrElse{File(path).absoluteFile.toPath()}
        val roots=listOfNotNull(
            applicationInfo?.dataDir?.let(::File),
            filesDir.parentFile,
            cacheDir,
        ).map{root->runCatching{root.canonicalFile.toPath()}.getOrElse{root.absoluteFile.toPath()}}
        return roots.any{targetPath.startsWith(it)}
    }
    @Suppress("DEPRECATION") private fun acceptShare(i:Intent){
        if(i.action !in listOf(Intent.ACTION_SEND,Intent.ACTION_SEND_MULTIPLE,Intent.ACTION_PROCESS_TEXT))return
        val rawIncoming=mutableListOf<Uri>()
        if(i.action==Intent.ACTION_SEND_MULTIPLE)rawIncoming.addAll(i.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM) ?: arrayListOf())
        else i.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)?.let{rawIncoming.add(it)}
        if(rawIncoming.isEmpty())i.clipData?.let{clip->for(index in 0 until clip.itemCount)clip.getItemAt(index).uri?.let{rawIncoming.add(it)}}
        val incoming=rawIncoming.filterNot(::isInternalAppFileUri).distinct()
        val text=i.getCharSequenceExtra(if(i.action==Intent.ACTION_PROCESS_TEXT)Intent.EXTRA_PROCESS_TEXT else Intent.EXTRA_TEXT)?.toString()
            ?: if(rawIncoming.isEmpty())i.clipData?.getItemAt(0)?.text?.toString().orEmpty() else ""
        if(incoming.isEmpty() && text.isBlank())return
        if(configurationLocked()){Toast.makeText(this,"Finish or pause the transfer before changing files",Toast.LENGTH_LONG).show();return}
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
        if(decision.defaultKind=="text"){
            sendKind="text";selectMode("Croc");message.setText(decision.textValue)
        } else {
            sendKind="files";message.setText("")
        }
        refreshSelection();selectTab("send")
    }
    override fun onNewIntent(intent:Intent){
        super.onNewIntent(intent);setIntent(intent)
        renderedSession=TransferService.state(this).optString("id")
        render()
        acceptShare(intent)
    }
    private fun updateVpnBadges(){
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
        val baseWaitSeconds=delayMode.waitSeconds(
            vpnDetected=liveVpn || (peerVpn && delayMode!=ConnectionDelayMode.SEVEN_SEC),
            slowPath=!liveVpn && NetworkStatus.isSlowPathRecent(),
        )
        val effectiveWaitSeconds=when {
            running -> maxOf(baseWaitSeconds,(s.optLong("connectionWaitMs",7_000L)/1_000L).toInt())
            remaining>0 && delayMode!=ConnectionDelayMode.THIRTY_SEC -> maxOf(baseWaitSeconds,30)
            else -> baseWaitSeconds
        }
        val headerBadge=NetworkStatus.vpnBadgeText(
            localVpnDetected=liveVpn,
            delayMode=delayMode,
            peerVpnDetected=peerVpn,
            effectiveWaitSeconds=effectiveWaitSeconds,
            extendedActive=extendedActive,
            extendedRemainingCount=remaining,
        )
        val nextText=headerBadge.orEmpty()
        if(headerVpnBadge.text.toString()!=nextText)headerVpnBadge.text=nextText
        val nextVis=if(headerBadge!=null)View.VISIBLE else View.GONE
        if(headerVpnRow.visibility!=nextVis)headerVpnRow.visibility=nextVis
    }
    override fun onStart(){
        super.onStart()
        val cm=getSystemService(ConnectivityManager::class.java)
        if(cm!=null && !vpnCallbackRegistered){
            vpnCallbackRegistered=runCatching{cm.registerDefaultNetworkCallback(vpnNetworkCallback)}.isSuccess
        }
        updateVpnBadges()
    }
    override fun onStop(){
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
        updateBackgroundStatus();updateVpnBadges();render();handler.removeCallbacks(ticker);handler.postDelayed(ticker,500);updateTroubleshootBadge();updateAppUpdateBadge()
        TroubleshootNews.check(applicationContext){runOnUiThread{if(!isDestroyed)updateTroubleshootBadge()}}
        AppUpdateChecker.check(applicationContext,installedVersionName()){runOnUiThread{if(!isDestroyed)updateAppUpdateBadge()}}
        RelayRecovery.refreshRelaysAsync(applicationContext)
        // The first scan also clears inactive senders and expired transfer data.
        if(notificationsAllowed()){
            if(!cleanupScanned)showStorageCleanup(false)
            else Thread{runCatching{TransferCleanup.clearInactiveSenders(applicationContext);TransferCleanup.clearAgedTransfers(applicationContext)}}.start()
        }
    }
    override fun onPause(){flushPendingSendCodeSave();handler.removeCallbacks(ticker);super.onPause()}
    override fun onDestroy(){handler.removeCallbacks(ticker);handler.removeCallbacks(hideTopToast);updateDialog?.dismiss();updateDialog=null;engineInfoDialog?.dismiss();engineInfoDialog=null;cleanupDialog?.dismiss();quickPanel?.dismiss();quickPanel=null;resumeDialog?.dismiss();resumeDialog=null;reconnectDialog?.dismiss();reconnectDialog=null;customRelayDialog?.dismiss();customRelayDialog=null;crocHistoryDialog?.dismiss();crocSasDialog?.dismiss();crocReviewDialog?.dismiss();crocPartialDialog?.dismiss();super.onDestroy()}
}
