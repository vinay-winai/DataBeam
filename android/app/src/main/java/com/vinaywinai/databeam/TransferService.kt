package com.vinaywinai.databeam

import android.app.*
import android.content.*
import android.content.pm.ServiceInfo
import android.os.*
import org.json.*
import java.io.File
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

class TransferService : Service() {
    companion object {
        private val busy = AtomicBoolean(false)
        fun isBusy()=busy.get()
        internal fun setBusyForTests(active:Boolean){busy.set(active)}
        internal fun deleteOldSendmeStore(baseDir:String,previousTicket:String){
            val oldHash=NativeBridge.hash(previousTicket)
            check(oldHash.matches(Regex("[0-9a-f]{64}"))){
                "Could not verify saved partial folder. Your existing files were kept."
            }
            val baseCanonical=File(baseDir).canonicalFile
            val oldStore=File(baseCanonical,".sendme-recv-$oldHash")
            if(oldStore.exists()){
                check(oldStore.canonicalFile==File(baseCanonical,oldStore.name)){
                    "Could not verify saved partial folder. Your existing files were kept."
                }
                check(!File(oldStore,".exporting-moved").exists()){
                    "Cannot delete saved files while they are being saved. Your existing files were kept."
                }
                check(oldStore.deleteRecursively()){
                    "Could not delete old partial files completely; some partial files may have been removed."
                }
            }
        }
        internal fun resolveSendmeReviewAction(
            decision:String,
            reviewStorage:StorageSpace.ReviewStorageStatus?,
            config:JSONObject,
            baseDir:String,
            previousTicket:String,
            newTicket:String,
            isEasySendMe:Boolean,
            recheckStorage:()->StorageSpace.ReviewStorageStatus,
        ):SendmeReviewOutcome {
            if(decision=="replaceFresh" && reviewStorage?.canDeleteOldToFit==true){
                val rechecked=recheckStorage()
                if(rechecked.warning==null)return SendmeReviewOutcome.APPLY
                check(rechecked.canDeleteOldToFit){
                    "Available space changed. Your existing files were kept."
                }
                deleteOldSendmeStore(baseDir,previousTicket)
                config.put("ticket",newTicket).put("cacheBase",baseDir).remove("candidateTicket")
                if(isEasySendMe){
                    config.put("ticketCode",config.getString("code")).remove("refresh")
                }
                return SendmeReviewOutcome.REPLACE_FRESH
            }
            return if(decision=="apply" && reviewStorage?.warning==null)
                SendmeReviewOutcome.APPLY else SendmeReviewOutcome.KEEP_OLD
        }
        const val CHANNEL = "transfers"
        private const val CROC_SAME_CODE_COOLDOWN_MS=1_500L
        private val SAS_TOKEN_HEX_REGEX=Regex("[0-9a-fA-F]{64}")
        @Volatile private var lastCrocRoomCode=""
        @Volatile private var lastCrocRoomStoppedAtMs=0L
        private const val TICKET_VERIFICATION_PHASE="Checking if ticket is valid…"
        private const val TICKET_VERIFICATION_GUIDANCE="Could not verify the ticket. Ask the sender to restart sharing the same files and send their current code or ticket."
        private const val CROC_RESUME_GUIDANCE="Croc could not reconnect. Ask the sender to restart sharing the same files, then resume with their current code."
        private const val TRANSFER_STATE_AAD="databeam:transfer-state:v1"
        private val TRANSIENT_START_KEYS=listOf(
            "reviewCrocChanges","resumingCroc","crocReview","sendmeReview","crocPartialPrompt","crocSasPrompt",
            "route","senderRoutes","timingConcurrent","firstPayloadDone",
            "phase","relayNotice","suggestSendme","suggestCroc","slowRelayCrocHint","troubleshooting","codeRevision","randomCode","ticketAdvertised","esmFallbackWaitSeconds",
            "cacheInfo","awaitingCacheChoice","cachedReceiveBytes","crocExit",
        )
        private fun isDirectCrocEligible(c:JSONObject,output:File)=
            Build.VERSION.SDK_INT>=29 && c.optString("saveFolder").isEmpty() &&
                (c.optBoolean("crocDirect") || (!c.optBoolean("crocStaged") && output.list().orEmpty().isEmpty()))
        private val stateCacheLock=Any()
        @Volatile private var lastStatePrefs:SharedPreferences?=null
        @Volatile private var lastStateRaw:String?=null
        @Volatile private var lastDecryptedStateJson:String?=null
        // Parsed-template cache (A2): state() used to re-run JSONObject(text)
        // on every call (3-4x per 500 ms render tick). The template is keyed
        // by the stored ciphertext and treated as read-only by callers; the
        // interrupted/complete transitions below clone before mutating.
        @Volatile private var lastParsedStateRaw:String?=null
        @Volatile private var lastParsedState:JSONObject?=null
        // Monotonic save revision (B5): assigned when a save begins; under
        // stateCacheLock a save whose revision is older than the last
        // committed one is dropped, so a slow encrypt of a stale snapshot
        // can never overwrite a newer commit (cache or prefs).
        private val stateRevision=AtomicLong(0L)
        private var lastCommittedRevision=0L

        private fun writeState(
            c: Context,
            state: JSONObject,
            sync: Boolean,
            revision: Long,
            checkExpected: Boolean,
            expectedRaw: String?,
        ): Boolean {
            // Never persist the in-memory log tail (dead payload, A5): strip
            // a legacy "log" key from the snapshot being written.
            val jsonText=if(state.has("log")){
                val copy=JSONObject(state.toString());copy.remove("log");copy.toString()
            } else state.toString()
            val encrypted=SecureStorage.encryptString(c,TRANSFER_STATE_AAD,jsonText,markMigrated=false)
            val prefs=c.getSharedPreferences("transfer",0)
            val committed=synchronized(stateCacheLock){
                if(revision<lastCommittedRevision)return@synchronized false
                if(checkExpected && prefs.getString("state",null)!=expectedRaw)return@synchronized false
                val editor=prefs.edit().putString("state",encrypted)
                val ok=if(sync)editor.commit() else {editor.apply();true}
                if(!ok)return@synchronized false
                lastCommittedRevision=revision
                lastStatePrefs=prefs
                lastStateRaw=encrypted
                lastDecryptedStateJson=jsonText
                true
            }
            if(committed)SecureStorage.recordMigrated(c,TRANSFER_STATE_AAD)
            return committed
        }

        fun saveState(c: Context, state: JSONObject, sync: Boolean = true, revision: Long = stateRevision.incrementAndGet()): Boolean =
            writeState(c, state, sync, revision, checkExpected = false, expectedRaw = null)

        // Guarded variant for read-modify-write transitions in state(): only
        // commits if the stored raw is still the one the caller read, so a
        // newer service-written state is never replaced by a stale snapshot.
        private fun saveStateIfUnchanged(c: Context, state: JSONObject, expectedRaw: String?, sync: Boolean = true) {
            writeState(c, state, sync, stateRevision.incrementAndGet(), checkExpected = true, expectedRaw = expectedRaw)
        }
        fun clearState(c: Context, sync: Boolean = true) {
            val revision=stateRevision.incrementAndGet()
            val prefs=c.getSharedPreferences("transfer",0)
            synchronized(stateCacheLock){
                if(revision<lastCommittedRevision)return
                lastCommittedRevision=revision
                if(lastStatePrefs===prefs){
                    lastStateRaw=null
                    lastDecryptedStateJson=null
                }
                val editor=prefs.edit().remove("state")
                if(sync)editor.commit() else editor.apply()
            }
        }
        fun state(c: Context): JSONObject {
            val wasBusy=busy.get()
            val prefs=c.getSharedPreferences("transfer",0)
            val raw=prefs.getString("state",null)
            val saved=if(raw.isNullOrBlank()){
                JSONObject()
            } else {
                val template=synchronized(stateCacheLock){
                    if(prefs===lastStatePrefs && raw==lastParsedStateRaw) lastParsedState else null
                }
                if(template!=null){
                    JSONObject(template.toString())
                } else {
                    val cached=synchronized(stateCacheLock){
                        if(prefs===lastStatePrefs && raw==lastStateRaw) lastDecryptedStateJson else null
                    }
                    if(cached!=null){
                        runCatching{JSONObject(cached)}.getOrDefault(JSONObject()).also{parsed->
                            synchronized(stateCacheLock){
                                lastParsedStateRaw=raw
                                lastParsedState=JSONObject(parsed.toString())
                            }
                        }
                    } else {
                        val decrypted=runCatching{SecureStorage.decryptIfEnvelope(c,TRANSFER_STATE_AAD,raw)}.getOrNull()
                        if(decrypted==null){
                            JSONObject()
                        } else {
                            val (text,wasEncrypted)=decrypted
                            runCatching{JSONObject(text)}.getOrNull()?.also{parsed->
                                if(!wasEncrypted){
                                    saveStateIfUnchanged(c,parsed,raw,sync=true)
                                } else {
                                    synchronized(stateCacheLock){
                                        lastStatePrefs=prefs
                                        lastStateRaw=raw
                                        lastDecryptedStateJson=text
                                        lastParsedStateRaw=raw
                                        lastParsedState=JSONObject(parsed.toString())
                                    }
                                }
                            } ?: JSONObject()
                        }
                    }
                }
            }
            // Transitions clone first: `saved` may be the shared read-only
            // template above, which must never be mutated in place.
            if(!wasBusy && !busy.get() && saved.optString("status") in listOf("running","stopping","stopped","interrupted") && TransferLabels.senderFinished(saved)){
                val transitioned=JSONObject(saved.toString())
                transitioned.put("connectionRetained",false).put("status","complete").put("message","Files sent successfully. Sharing has ended. Tap Share files again to start a new session.")
                saveStateIfUnchanged(c,transitioned,raw,sync=true);return transitioned
            }
            if(!wasBusy && !busy.get() && (saved.optString("status") in listOf("running","stopping") || (saved.optString("status")=="paused" && saved.optBoolean("connectionRetained")))) {
                val transitioned=JSONObject(saved.toString())
                transitioned.put("connectionRetained",false).put("status","interrupted").put("message",TransferLabels.interruptedMessage(saved))
                saveStateIfUnchanged(c,transitioned,raw,sync=true)
                return transitioned
            }
            return saved
        }
    }
    private val networkTrackLock = Any()
    private var networkBaselineReady = false
    private var trackedNetId: String? = null
    private var trackedLinkSig: String? = null
    private var trackedVpn: Boolean? = null
    private val networkChangeSeq = AtomicLong(0L)
    @Volatile private var pausedNetworkLost = false

    private fun readNetworkSnapshot(): Triple<String?, String?, Boolean> {
        val cm = getSystemService(android.net.ConnectivityManager::class.java)
        val active = cm?.activeNetwork
        val netId = active?.toString()
        val linkSig = active?.let { runCatching { cm.getLinkProperties(it) }.getOrNull() }?.let { props ->
            val iface = props.interfaceName.orEmpty()
            val addrs = props.linkAddresses.mapNotNull { it.address?.hostAddress }.sorted().joinToString(",")
            "$iface|$addrs"
        }
        val vpn = NetworkStatus.isVpnActive(this@TransferService)
        return Triple(netId, linkSig, vpn)
    }

    private fun captureNetworkBaseline() {
        val (netId, linkSig, vpn) = readNetworkSnapshot()
        synchronized(networkTrackLock) {
            trackedNetId = netId
            trackedLinkSig = linkSig
            trackedVpn = vpn
            networkBaselineReady = true
        }
    }

    private val networkCallback=object:android.net.ConnectivityManager.NetworkCallback(){
        private fun syncNetwork(lostNetwork:android.net.Network?=null) {
            NetworkStatus.clearSlowPath()
            NativeBridge.networkChanged()
            val (netId, linkSig, vpn) = readNetworkSnapshot()
            NativeBridge.setLocalVpn(vpn)
            val changed = synchronized(networkTrackLock) {
                if (!networkBaselineReady) {
                    trackedNetId = netId
                    trackedLinkSig = linkSig
                    trackedVpn = vpn
                    networkBaselineReady = true
                    lostNetwork != null && busy.get()
                } else {
                    val didChange = (lostNetwork != null && (trackedNetId == null || lostNetwork.toString() == trackedNetId)) ||
                        netId != trackedNetId ||
                        vpn != trackedVpn ||
                        (linkSig != null && trackedLinkSig != null && linkSig != trackedLinkSig)
                    trackedNetId = netId
                    trackedLinkSig = linkSig
                    trackedVpn = vpn
                    didChange
                }
            }
            if (changed && busy.get()) {
                networkChangeSeq.incrementAndGet()
                var pausedChild: Pair<java.lang.Process, Int?>? = null
                synchronized(this@TransferService) {
                    state.put("vpnDetected", vpn)
                    if (state.optBoolean("connectionRetained") && state.optString("status") == "paused") {
                        state.put("connectionRetained", false)
                        pausedNetworkLost = true
                        pausedChild = process?.let { it to crocPid }
                    }
                }
                pausedChild?.let { (proc, pid) ->
                    if (pid != null) {
                        runCatching { android.system.Os.kill(pid, android.system.OsConstants.SIGCONT) }
                    }
                    proc.destroyForcibly()
                }
            }
        }
        override fun onAvailable(network:android.net.Network){syncNetwork()}
        override fun onLost(network:android.net.Network){syncNetwork(network)}
        override fun onLinkPropertiesChanged(network:android.net.Network,properties:android.net.LinkProperties){syncNetwork()}
    }
    override fun onCreate() {
        super.onCreate();NativeBridge.initialize(applicationContext)
        TransferCleanup.ensureCompatEpoch(this)
        RelayRecovery.ensureInitializedAsync(applicationContext)
        getSystemService(android.net.ConnectivityManager::class.java).registerDefaultNetworkCallback(networkCallback)
    }
    private val main = Handler(Looper.getMainLooper())
    @Volatile private var process: java.lang.Process? = null
    @Volatile private var activeProbeProcess: java.lang.Process? = null
    @Volatile private var activeProbeCancel: AtomicBoolean? = null
    @Volatile private var activeProbePeerJoined: AtomicBoolean? = null
    @Volatile private var activeProbeInSas: AtomicBoolean? = null
    @Volatile private var activeProbeSasLatch: java.util.concurrent.CountDownLatch? = null
    @Volatile private var esmFallbackMatch: Pair<String, String>? = null
    @Volatile private var crocPid:Int?=null
    private val stopping = AtomicBoolean(false)
    private val sentSuccessfully=AtomicBoolean(false)
    @Volatile private var sendNativeFailed=false
    @Volatile private var backgroundTimedOut=false
    private var wake: PowerManager.WakeLock? = null
    private var wifiLock: android.net.wifi.WifiManager.WifiLock? = null
    private var multicastLock: android.net.wifi.WifiManager.MulticastLock? = null
    private var state = JSONObject()
    private var job: Thread? = null
    private var lastProgressNotice=0L
    private var lastCheckpointMs=-1000L
    private var finalizingComplete=false
    @Volatile private var lastNotifiedContent:String?=null
    private val checkpointExecutor=Executors.newSingleThreadExecutor{runnable->Thread(runnable,"databeam-checkpoint").apply{isDaemon=true}}
    @Volatile private var lastSpeedAdvanceMs=0L
    private var timing=TransferTiming()
    private val crocPercentRegex=Regex("(\\d{1,3})%.*?\\(([^)]*)\\)")
    private var outgoingSources:OutgoingSources?=null
    private var reviewCrocChanges=false
    @Volatile private var resumingCroc=false
    @Volatile private var retainedCrocResumeTimedOut=false
    @Volatile private var retainedCrocResumeWatchdog:Runnable?=null
    @Volatile private var activeCrocWatchdog:Runnable?=null
    @Volatile private var activeSwitchRelayRunnable:Runnable?=null
    private var lastPolledPhase=""
    @Volatile private var partialDecision:String?=null
    @Volatile private var partialLatch:java.util.concurrent.CountDownLatch?=null
    @Volatile private var sasDecision:String?=null
    @Volatile private var sasLatch:java.util.concurrent.CountDownLatch?=null
    @Volatile private var sendmeReviewDecision:String?=null
    @Volatile private var sendmeReviewLatch:java.util.concurrent.CountDownLatch?=null
    @Volatile private var activeSendmeReviewId:String?=null
    @Volatile private var activeSendmeReviewToken:String?=null
    @Volatile private var cancelledPartialPrompt=false
    private val slowRelayAdvisor=SlowRelayAdvisor()
    private val poll = object : Runnable {
        override fun run() {
            runCatching {
                val activeMode = synchronized(this@TransferService) { state.optString("mode") }
                val events = if (activeMode == "Croc") JSONArray() else JSONArray(NativeBridge.poll())
                for (i in 0 until events.length()) {
                  // Per-event isolation (B6): the JNI queue is drained before
                  // Kotlin sees it, so one throwing event must not discard
                  // the rest of the batch (ticket/completed included).
                  runCatching {
                    val e=events.getJSONObject(i)
                    val kind=e.getString("kind"); val payload=e.getString("payload")
                    val eventNow=SystemClock.elapsedRealtime()-(System.currentTimeMillis()-e.optLong("atMs",System.currentTimeMillis())).coerceAtLeast(0)
                    if(kind=="receive-route")synchronized(this@TransferService){TransferRoute.receiveEvent(state,payload)}
                    if(kind=="peer-vpn")synchronized(this@TransferService){
                        val peerVpn=payload=="true"
                        state.put("peerVpnDetected",peerVpn)
                        if(peerVpn && AppSettings.connectionDelayMode(this@TransferService)!=ConnectionDelayMode.SEVEN_SEC){
                            state.put("connectionWaitMs",maxOf(state.optLong("connectionWaitMs",7_000L),CrocResumeTimeout.VPN_TIMEOUT_MS))
                        }
                    }
                    if(kind=="receive-paths")synchronized(this@TransferService){TransferRoute.selected(JSONArray(payload))?.let{TransferRoute.receiveEvent(state,it)}}
                    if(kind=="send-paths")synchronized(this@TransferService){
                        val event=JSONObject(payload);TransferRoute.selected(event.getJSONArray("paths"))?.let{TransferRoute.senderEvent(state,event.getString("connection"),it)}
                    }
                    if(kind=="send-route")synchronized(this@TransferService){
                        val event=JSONObject(payload);TransferRoute.senderEvent(state,event.getString("connection"),event.getString("route"))
                    }
                    if(kind=="ticket") synchronized(this@TransferService) { state.put("ticket",payload) }
                    if(kind in listOf("receive-progress","transfer-progress","preparation-progress")) {
                        ProgressEvents.native(payload)?.let{sample->synchronized(this@TransferService) {
                            if(kind=="preparation-progress")state.put("preparing",true).put("prepDone",sample.done).put("prepTotal",sample.total).put("prepSpeed",sample.speed).put("phase","Preparing files")
                            else {timing.progress(sample.done,eventNow);timing.save(state);if(!state.has("firstPayloadDone"))state.put("firstPayloadDone",sample.done);state.put("preparing",false).put("done",sample.done).put("total",sample.total).put("speed",sample.speed).put("phase","Transferring")}
                            lastSpeedAdvanceMs=SystemClock.elapsedRealtime()
                            state.put("progress","")
                        }}
                    }
                    if(kind=="ticket")synchronized(this@TransferService){markWaitingForReceiverLocked()}
                    if(kind=="active-connection-count" && payload=="0")synchronized(this@TransferService){
                        if(state.optString("action")=="send")state.put("phase","Waiting for receiver").put("speed",0)
                    }
                    if(kind=="receive-export-started")synchronized(this@TransferService){state.put("preparing",false).put("phase","Verifying and saving").put("speed",0)}
                    if(kind=="receive-started")synchronized(this@TransferService){
                        state.put("phase",TICKET_VERIFICATION_PHASE).put("message","Finding the sender")
                    }
                    if(kind=="receive-reading-metadata")synchronized(this@TransferService){
                        state.put("phase",TICKET_VERIFICATION_PHASE).put("message","Sender reached. Reading the file list")
                    }
                    if(kind=="receive-progress")synchronized(this@TransferService){state.put("message","")}
                    if(kind=="transfer-started")synchronized(this@TransferService){timing.beginPayload(eventNow);timing.save(state)}
                    if(kind=="transfer-completed"){
                        val end=synchronized(this@TransferService){timing.finishPayload(eventNow);timing.save(state);TransferLabels.autoEnd(state)}
                        if(end){sentSuccessfully.set(true);NativeBridge.cancel();process?.destroy()}
                    }
                    if(kind=="log"){
                        android.util.Log.w("DataBeamNative",payload)
                        log(payload)
                    } else if(kind=="ticket"){
                        log("ticket [redacted]")
                    } else if(kind !in listOf("receive-progress","transfer-progress","preparation-progress")) {
                        log("$kind $payload")
                    }
                  }.onFailure{android.util.Log.w("TransferService","poll event failed",it)}
                }
                val now=SystemClock.elapsedRealtime()
                if(busy.get() && now-lastProgressNotice>=1000){
                    lastProgressNotice=now
                    val crocEnabled=AppSettings.engineEnabled(this@TransferService,"Croc")
                    synchronized(this@TransferService){
                        // Clear stale rates after a >6s lull so slow ~25 KiB/s chunks do not flicker
                        // yet actual stalls or tailcat drain pauses do not freeze the last rate.
                        if(lastSpeedAdvanceMs>0L && now-lastSpeedAdvanceMs>=6_000L && state.optString("phase")=="Transferring"){
                            state.put("speed",0).put("prepSpeed",0)
                        }
                        timing.checkpoint(now);timing.save(state)
                        slowRelayAdvisor.update(now,state,crocEnabled)
                        val curPhase=state.optString("phase")
                        val largeCrocText=state.optString("mode")=="Croc" && state.optString("text").length>65_536
                        if(state.optString("mode")=="Croc" && state.optString("action")=="receive" && !cancelledPartialPrompt && !state.optBoolean("workingCleaned") &&
                            (state.optJSONArray("payloadNames")?.length() ?: 0)>0)checkpointCroc()
                        else if(!largeCrocText || curPhase!=lastPolledPhase)persist(sync = false)
                        lastPolledPhase=curPhase
                    }
                    notifyTransfer("")
                }
            }
            if(busy.get()){
                val waitingOrCroc=synchronized(this@TransferService){
                    state.optString("mode")=="Croc" || state.optString("phase").startsWith("Waiting")
                }
                main.postDelayed(this,if(waitingOrCroc)1000L else 300L)
            }
        }
    }
    override fun onBind(i: Intent?) = null
    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if(intent?.action=="resume") {
            val isPaused=synchronized(this){state.optString("status")=="paused"}
            val child=process
            val pid=crocPid
            if(isPaused && child!=null && pid!=null) {
                val resumed=runCatching{android.system.Os.kill(pid,android.system.OsConstants.SIGCONT)}.isSuccess
                if(!resumed){
                    retainedCrocResumeTimedOut=true
                    child.destroy()
                    return START_NOT_STICKY
                }
                val (initialDone,initialFilesDone)=synchronized(this){state.optLong("done") to state.optInt("filesDone")}
                var waitingSince=SystemClock.elapsedRealtime()
                retainedCrocResumeWatchdog?.let(main::removeCallbacks)
                data class RetainedResumeSnapshot(val phase:String,val done:Long,val filesDone:Int,val status:String,val hasReview:Boolean)
                retainedCrocResumeWatchdog=object:Runnable{
                    override fun run(){
                        val snap=synchronized(this@TransferService){
                            RetainedResumeSnapshot(
                                phase=state.optString("phase"),
                                done=state.optLong("done"),
                                filesDone=state.optInt("filesDone"),
                                status=state.optString("status"),
                                hasReview=state.has("crocReview"),
                            )
                        }
                        if(process!==child || !child.isAlive || snap.status!="running")return
                        val waitMs=connectionTimeoutMs()
                        when(CrocResumeTimeout.evaluateRetainedResume(
                            initialDone=initialDone,
                            initialFilesDone=initialFilesDone,
                            currentDone=snap.done,
                            currentFilesDone=snap.filesDone,
                            phase=snap.phase,
                            hasCrocReview=snap.hasReview,
                            hasPartialPrompt=partialLatch!=null || sasLatch!=null,
                            waitingDurationMs=SystemClock.elapsedRealtime()-waitingSince,
                            timeoutMs=waitMs,
                        )){
                            CrocResumeTimeout.Action.STOP_WATCHING->{retainedCrocResumeWatchdog=null}
                            CrocResumeTimeout.Action.RESET_AND_WAIT->{
                                waitingSince=SystemClock.elapsedRealtime()
                                main.postDelayed(this,500L)
                            }
                            CrocResumeTimeout.Action.TIMED_OUT->{
                                retainedCrocResumeTimedOut=true
                                retainedCrocResumeWatchdog=null
                                child.destroy()
                            }
                            CrocResumeTimeout.Action.CONTINUE_WAITING->{main.postDelayed(this,500L)}
                        }
                    }
                }.also{main.postDelayed(it,500L)}
                synchronized(this){timing.resume(SystemClock.elapsedRealtime());timing.save(state);state.put("connectionRetained",false)};update("running","Continuing transfer…")
            } else if(!busy.get()) {
                stopSelf()
            }
            return START_NOT_STICKY
        }
        if(intent?.action=="pause") {
            val child=process
            val pid=crocPid
            val paused=synchronized(this){
                val canRetainCroc=state.optString("action")=="receive" && state.optString("mode")=="Croc" &&
                    state.optString("status")=="running" && !state.has("crocReview")
                if(canRetainCroc && partialLatch==null && sasLatch==null && child!=null && pid!=null &&
                    runCatching{android.system.Os.kill(pid,android.system.OsConstants.SIGSTOP)}.isSuccess){
                    timing.pause(SystemClock.elapsedRealtime());timing.save(state);state.put("connectionRetained",true)
                    true
                } else false
            }
            if(paused) {
                activeProbeCancel?.set(true)
                activeProbeProcess?.destroy()
                activeProbeSasLatch?.countDown()
                retainedCrocResumeWatchdog?.let(main::removeCallbacks)
                activeCrocWatchdog?.let(main::removeCallbacks)
                activeSwitchRelayRunnable?.let(main::removeCallbacks)
                update("paused","Paused · connection retained")
                return START_NOT_STICKY
            }
        }
        if(intent?.action=="crocSasDecision") {
            if(!busy.get()){stopSelf();return START_NOT_STICKY}
            sasLatch?.let{latch->
                sasDecision=intent.getStringExtra("decision") ?: "reject"
                latch.countDown()
            }
            return START_NOT_STICKY
        }
        if(intent?.action=="crocPartialDecision") {
            if(!busy.get()){stopSelf();return START_NOT_STICKY}
            partialLatch?.let{latch->
                partialDecision=intent.getStringExtra("decision") ?: "cancel"
                latch.countDown()
            }
            return START_NOT_STICKY
        }
        if(intent?.action=="sendmeReviewDecision") {
            if(!busy.get()){stopSelf();return START_NOT_STICKY}
            val transferId=intent.getStringExtra("transferId").orEmpty()
            val token=intent.getStringExtra("token").orEmpty()
            val matches=synchronized(this){
                transferId.isNotEmpty() && token.isNotEmpty() &&
                    transferId==activeSendmeReviewId && token==activeSendmeReviewToken
            }
            if(matches){
                sendmeReviewLatch?.let{latch->
                    val raw=intent.getStringExtra("decision")
                    sendmeReviewDecision=when{
                        raw in listOf("apply","keep","replaceFresh") -> raw
                        intent.getBooleanExtra("apply",false) -> "apply"
                        else -> "keep"
                    }
                    latch.countDown()
                }
            }
            return START_NOT_STICKY
        }
        if(intent?.action in listOf("stop","pause")) {
            if(!busy.get()){stopSelf();return START_NOT_STICKY}
            val child=abortProcessAndLatches()
            synchronized(this){state.put("connectionRetained",false)}
            if(crocPid!=null)main.postDelayed({if(process===child && child?.isAlive==true)child.destroy()},600L)
            val actionSnapshot=synchronized(this){state.optString("action")}
            update("stopping",if(actionSnapshot=="send")"Ending sharing…" else if(intent?.action=="stop")"Ending transfer · notifying sender…" else "Pausing · saving received data…")
            return START_NOT_STICKY
        }
        if(!busy.compareAndSet(false,true)){
            intent?.getStringExtra("configFile")?.takeIf{it.matches(Regex("[0-9a-f-]{36}\\.json"))}?.let{name->
                runCatching{
                    val root=File(cacheDir,"start-config").canonicalFile
                    val cfg=File(root,name).canonicalFile
                    if(cfg.parentFile==root)cfg.delete()
                }
            }
            return START_NOT_STICKY
        }
        // Foreground status precedes loading a large text configuration. Large
        // configs are private temporary files, never large Binder extras.
        synchronized(this){state=JSONObject()}
        val nm=getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(NotificationChannel(CHANNEL,"Transfers",NotificationManager.IMPORTANCE_LOW))
        if(Build.VERSION.SDK_INT>=29)startForeground(1,notification("Preparing transfer"),ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
        else startForeground(1,notification("Preparing transfer"))
        stopping.set(false)
        sentSuccessfully.set(false)
        sendNativeFailed=false
        backgroundTimedOut=false
        lastPolledPhase=""
        NativeBridge.prepare()
        try{
            val name=intent?.getStringExtra("configFile")
            val parsed=if(name!=null){
                require(name.matches(Regex("[0-9a-f-]{36}\\.json"))){"Invalid transfer configuration"}
                val root=File(cacheDir,"start-config").canonicalFile;val config=File(root,name).canonicalFile
                require(config.parentFile==root){"Invalid transfer configuration"}
                try{JSONObject(config.readText(Charsets.UTF_8))}finally{config.delete()}
            }else JSONObject(intent?.getStringExtra("config") ?: "{}")
            synchronized(this){state=parsed}
        }catch(error:Exception){
            synchronized(this){
                state=JSONObject().put("id",intent?.getStringExtra("sessionId").orEmpty()).put("mode",intent?.getStringExtra("mode").orEmpty())
                    .put("action",intent?.getStringExtra("action").orEmpty()).put("status","interrupted").put("message","Could not open transfer settings: ${error.message}")
            }
            persist();busy.set(false);stopForeground(STOP_FOREGROUND_REMOVE);stopSelf();return START_NOT_STICKY
        }
        // A requested code lookup belongs to this attempt only. Reopening an
        // interrupted transfer must still find the last accepted code and ticket.
        val (lookupCode,priorDone,priorTotal)=synchronized(this){
            val lookup=if(state.optString("mode")=="EasySendMe" && state.optString("action")=="receive")
                EasyReceive.takeRequestedCode(state) else null
            reviewCrocChanges=state.optBoolean("reviewCrocChanges")
            resumingCroc=state.optBoolean("resumingCroc")
            val preserveRandomCode=state.optBoolean("randomCode")
            retainedCrocResumeTimedOut=false
            partialDecision=null
            partialLatch=null
            sasDecision=null
            sasLatch=null
            sendmeReviewDecision=null
            sendmeReviewLatch=null
            activeSendmeReviewId=null
            activeSendmeReviewToken=null
            cancelledPartialPrompt=false
            TRANSIENT_START_KEYS.forEach(state::remove)
            if(preserveRandomCode)state.put("randomCode",true)
            timing=TransferTiming(state.optJSONObject("timing")).apply{resume(SystemClock.elapsedRealtime());save(state)}
            if(!state.has("saveFolder"))state.put("saveFolder",AppSettings.folder(this)).put("saveFolderLabel",AppSettings.folderLabel(this))
            if(state.optString("mode")=="Croc" && state.optString("action")=="receive" && !state.has("unwrapCroc")){
                state.put("unwrapCroc",!state.optBoolean("crocReadyToSave") && AppSettings.unwrapCroc(this))
            }
            if(state.optString("mode")!="Croc" && state.optString("action")=="receive" && !state.has("unwrapSendme")){
                state.put("unwrapSendme",AppSettings.unwrapSendme(this))
            }
            clearRelayTrackingLocked()
            state.put("preparing",false).put("speed",0).put("prepSpeed",0)
            val pDone=if(state.optString("mode")=="Croc")state.optLong("done") else 0L
            val pTotal=if(state.optString("mode")=="Croc")state.optLong("total") else 0L
            if(state.optString("mode")=="Croc"){for(key in listOf("overallProgress","done","total","filesDone","filesTotal"))state.remove(key)}
            if(state.optString("action")=="send") state.remove("ticket")
            state.put("connectionRetained",false)
            slowRelayAdvisor.reset()
            finalizingComplete=false
            lastSpeedAdvanceMs=0L
            val initialPeerVpn=state.optBoolean("peerVpnDetected")
            val (localVpn,delayMode,baseWaitMs)=computeBaseWait(initialPeerVpn)
            val consumedEscalation=delayMode!=ConnectionDelayMode.THIRTY_SEC &&
                AppSettings.consumeAutoThirtySecSlot(this,state.optString("action"))
            val extendedActive=consumedEscalation && baseWaitMs<CrocResumeTimeout.VPN_TIMEOUT_MS
            val initialWaitMs=if(consumedEscalation) maxOf(baseWaitMs,CrocResumeTimeout.VPN_TIMEOUT_MS) else baseWaitMs
            state.put("vpnDetected",localVpn)
                .put("peerVpnDetected",initialPeerVpn)
                .put("extendedThirtySecActive",extendedActive)
                .put("connectionWaitMs",initialWaitMs)
            if(state.optString("action")=="send" && state.optString("mode")=="Croc" && !state.optBoolean("browserSend")){
                LocalWifiHandoff.prepareLocalRelayPassForSend(
                    state.optString("id"),
                    !state.optBoolean("localOnly") && LocalWifiHandoff.shouldUseEphemeralLocalRelayPass(
                        LocalWifiHandoff.isHosting(),
                        state.optString("relay"),
                    ),
                )
            }
            Triple(lookup,pDone,pTotal)
        }
        try {
            wake=(getSystemService(POWER_SERVICE) as PowerManager).newWakeLock(PowerManager.PARTIAL_WAKE_LOCK,"DataBeam:transfer").apply { acquire(6*60*60*1000L) }
            wifiLock=runCatching {
                val mode=if(Build.VERSION.SDK_INT>=29) android.net.wifi.WifiManager.WIFI_MODE_FULL_LOW_LATENCY
                else @Suppress("DEPRECATION") android.net.wifi.WifiManager.WIFI_MODE_FULL_HIGH_PERF
                (applicationContext.getSystemService(WIFI_SERVICE) as android.net.wifi.WifiManager).createWifiLock(mode,"DataBeam:transfer").apply {
                    setReferenceCounted(false); acquire()
                }
            }.getOrNull()
            val needsMulticast=synchronized(this){state.optBoolean("localOnly") && state.optString("mode")!="Sendme"}
            if(needsMulticast){
                multicastLock=runCatching {
                    (applicationContext.getSystemService(WIFI_SERVICE) as android.net.wifi.WifiManager).createMulticastLock("DataBeam:local-croc").apply {
                        setReferenceCounted(false); acquire()
                    }
                }.getOrNull()
            }
            update("running","Preparing…")
            main.post(poll)
            job=Thread {
            TransferCleanup.lock.lock()
            var terminal="complete"
            var terminalMessage="Complete"
            var keptOldSendmePartial=false
            try {
                val config=synchronized(this) {JSONObject(state.toString())}
                if(lookupCode!=null)EasyReceive.requestLookup(config,lookupCode)
                stageSources(config)
                synchronized(this) {
                    state.put("paths",config.optJSONArray("paths"))
                    if(config.optString("action")=="send" && !state.has("payloadNames"))state.put("payloadNames",if(config.optString("text").isNotEmpty())JSONArray().put("Text") else JSONArray((0 until (config.optJSONArray("paths")?.length() ?: 0)).map{File(config.getJSONArray("paths").getString(it)).name}))
                }
                if(config.optString("action")=="send"){
                    val sentText=config.optString("text")
                    if(sentText.isNotEmpty()){
                        val savedText=runCatching{TransferCleanup.saveReceivedText(this,config.getString("id"),sentText)}.getOrNull()
                        if(savedText!=null){
                            synchronized(this){
                                state.put("isText",true)
                                    .put("textPreview",savedText.preview)
                                    .put("textBytes",savedText.bytes)
                                    .put("textTruncated",savedText.truncated)
                                    .put("total",savedText.bytes)
                            }
                        }
                    }
                }
                persist()
                check(!stopping.get()) {"Stopped"}
                var mode=config.getString("mode")
                if(mode!="Croc" && config.optString("action")=="receive" && config.optBoolean("nativeReadyToSave")){
                    val staging=TransferCleanup.target(filesDir,"received/${config.getString("id")}")
                    check(staging.isDirectory){"The files waiting to be saved are missing"}
                    synchronized(this){state.put("output",staging.absolutePath)}
                } else if(mode=="Croc") {
                    if(!config.optBoolean("crocReadyToSave") || config.getString("action")!="receive"){
                        esmFallbackMatch=null
                        val crocAttemptStartedMs=SystemClock.elapsedRealtime()
                        val out=croc(config,config.getString("action"),null,null)
                        val fallback=esmFallbackMatch
                        esmFallbackMatch=null
                        if(fallback!=null && config.getString("action")=="receive"){
                            val (esmCode,ticket)=fallback
                            val extraWaitSecs=(((SystemClock.elapsedRealtime()-crocAttemptStartedMs)+500L)/1000L).toInt().coerceAtLeast(1)
                            mode="EasySendMe"
                            config.put("mode","EasySendMe")
                                .put("code",esmCode)
                                .put("ticket",ticket)
                                .put("ticketCode",esmCode)
                                .remove("allowEsmProbe")
                            config.remove("receiveCode")
                            EasyReceive.accept(config,ticket,NativeBridge::hash)
                            val isBasic=AppSettings.isBasicProfile(this)
                            val unwrapSendme=AppSettings.unwrapSendme(this)
                            config.put("unwrapSendme",unwrapSendme)
                            synchronized(this){
                                state.put("mode","EasySendMe")
                                    .put("code",esmCode)
                                    .put("ticket",ticket)
                                    .put("ticketCode",esmCode)
                                    .put("unwrapSendme",unwrapSendme)
                                    .put("esmFallbackWaitSeconds",extraWaitSecs)
                                    .put("phase","Starting receiver")
                                    .put("message",if(isBasic)"Found transfer — connecting…" else "Found EasySendMe transfer — connecting…")
                                if(!isBasic){
                                    state.put("relayNotice","Found EasySendMe transfer — switching to $esmCode.")
                                }
                                state.remove("receiveCode")
                                clearRelayTrackingLocked()
                            }
                            log("Found EasySendMe transfer — switching to EasySendMe (omitting -esm added ~${extraWaitSecs}s).")
                            persist()
                            runNative(config,SystemClock.elapsedRealtime()+connectionTimeoutMs())
                        } else if(config.getString("action")=="receive" && !crocReceipt(config).isFile) {
                            synchronized(this) {state.put("text",out)}
                        }
                    }
                } else if(mode=="EasySendMe") {
                    if(config.getString("action")=="send") {
                        var advertised=false
                        // Share must run concurrently with the short-code ticket exchange.
                        var nativeError: Throwable? = null
                        val nativeFailed = java.util.concurrent.atomic.AtomicBoolean(false)
                        val native=Thread {
                            try { runNative(config) }
                            catch(e:Throwable){nativeFailed.set(true);sendNativeFailed=true;nativeError=e}
                            finally {
                                if(!sentSuccessfully.get()){
                                    runCatching{process?.destroy()}
                                }
                            }
                        }
                        native.start()
                        var crocError: Throwable? = null
                        try {
                            while(!advertised && native.isAlive && !stopping.get() && !sentSuccessfully.get()) {
                                val ticket=synchronized(this){state.optString("ticket")}
                                if(ticket.isNotEmpty()) {
                                    synchronized(this){state.put("ticketAdvertised",true)};persist()
                                    try {
                                        croc(config,"send",ticket)
                                    } catch (e: Throwable) {
                                        if (nativeFailed.get()) {
                                            crocError = e
                                            break
                                        }
                                        throw e
                                    }
                                    advertised=true
                                    val stillWaiting=synchronized(this){markWaitingForReceiverLocked()}
                                    if(!sentSuccessfully.get() && stillWaiting)update("running","Waiting for receiver")
                                } else {
                                    Thread.sleep(100)
                                }
                            }
                            native.join()
                        } finally {
                            runCatching { NativeBridge.cancel() };native.join()
                        }
                        nativeError?.let { throw it }
                        crocError?.let { throw it }
                    } else {
                        // A Croc ticket handoff is one-shot. Resume the saved native
                        // ticket unless the user explicitly requests a new handoff.
                        var ticket=config.optString("ticket")
                        val previousTicket=ticket
                        if(EasyReceive.needsLookup(config)) {
                            synchronized(this){state.put("phase",TICKET_VERIFICATION_PHASE).put("message","Getting the Sendme ticket through Croc")};persist()
                            ticket=croc(config,"receive",null).split(Regex("\\s+")).firstOrNull { NativeBridge.hash(it).isNotEmpty() } ?: error("Sender did not supply a valid Sendme ticket")
                        }
                        if(previousTicket.isNotEmpty() && NativeBridge.hash(previousTicket).isNotEmpty() &&
                            NativeBridge.hash(ticket).isNotEmpty() && NativeBridge.hash(previousTicket)!=NativeBridge.hash(ticket)) {
                            when(maybeReviewChangedSendmeTicket(config,previousTicket,ticket,isEasySendMe=true)){
                                SendmeReviewOutcome.KEEP_OLD -> {
                                    // Keep the old history entry intact (do not clear saved state).
                                    keptOldSendmePartial=true
                                }
                                SendmeReviewOutcome.APPLY -> {
                                    synchronized(this){
                                        state.put("code",config.getString("code")).put("ticket",ticket)
                                            .put("ticketCode",config.getString("code"))
                                    };persist()
                                    runNative(config,SystemClock.elapsedRealtime()+connectionTimeoutMs())
                                }
                                SendmeReviewOutcome.REPLACE_FRESH -> {
                                    synchronized(this){
                                        state.put("code",config.getString("code")).put("ticket",ticket)
                                            .put("ticketCode",config.getString("code"))
                                            .put("cacheBase",config.optString("cacheBase"))
                                            .remove("candidateTicket")
                                        listOf(
                                            "cachedReceiveBytes","done","total",
                                            "nativeReadyToSave","nativeWrapper","nativeMoved",
                                            "nativeMoveTargets","published","publishedDirectories",
                                            "workingCleaned","directLinkKind",
                                        ).forEach(state::remove)
                                        timing=TransferTiming().apply{resume(SystemClock.elapsedRealtime());save(state)}
                                    };persist()
                                    runNative(config,SystemClock.elapsedRealtime()+connectionTimeoutMs())
                                }
                                SendmeReviewOutcome.START_FRESH -> error("This code didn’t provide a ticket for the saved files. Ask the sender to share the original files again, then enter their current EasySendMe code.")
                            }
                        } else {
                            EasyReceive.accept(config,ticket,NativeBridge::hash)
                            synchronized(this){
                                state.put("code",config.getString("code")).put("ticket",ticket)
                                    .put("ticketCode",config.getString("ticketCode"))
                            };persist()
                            runNative(config,SystemClock.elapsedRealtime()+connectionTimeoutMs())
                        }
                    }
                } else {
                    val prevTicket=config.optString("ticket")
                    val candidateTicket=config.optString("candidateTicket")
                    val shouldRun=if(config.optString("action")=="receive" && mode=="Sendme" &&
                        prevTicket.isNotEmpty() && NativeBridge.hash(prevTicket).isNotEmpty() &&
                        NativeBridge.hash(candidateTicket).isNotEmpty() && NativeBridge.hash(prevTicket)!=NativeBridge.hash(candidateTicket)) {
                        when(maybeReviewChangedSendmeTicket(config,prevTicket,candidateTicket,isEasySendMe=false)){
                            SendmeReviewOutcome.KEEP_OLD -> {
                                // Keep the old history entry intact (do not clear saved state).
                                keptOldSendmePartial=true
                                false
                            }
                            SendmeReviewOutcome.APPLY -> {
                                synchronized(this){
                                    state.put("ticket",candidateTicket).remove("candidateTicket")
                                };persist()
                                true
                            }
                            SendmeReviewOutcome.REPLACE_FRESH -> {
                                synchronized(this){
                                    state.put("ticket",candidateTicket)
                                        .put("cacheBase",config.optString("cacheBase"))
                                        .remove("candidateTicket")
                                    listOf(
                                        "cachedReceiveBytes","done","total",
                                        "nativeReadyToSave","nativeWrapper","nativeMoved",
                                        "nativeMoveTargets","published","publishedDirectories",
                                        "workingCleaned","directLinkKind",
                                    ).forEach(state::remove)
                                    timing=TransferTiming().apply{resume(SystemClock.elapsedRealtime());save(state)}
                                };persist()
                                true
                            }
                            SendmeReviewOutcome.START_FRESH -> {
                                // Unrelated or non-collection ticket: preserve the old paused record
                                // and receive the new ticket under a fresh transfer id/cache directory.
                                val (oldSnap,oldRev)=recordStateSnapshot{
                                    state.put("ticket",prevTicket).put("connectionRetained",false)
                                    state.remove("candidateTicket")
                                }
                                TransferCleanup.record(this,oldSnap,"paused",expectedSequence=oldRev)
                                val freshId=java.util.UUID.randomUUID().toString()
                                val currentSaveFolder=AppSettings.folder(this)
                                val currentSaveFolderLabel=AppSettings.folderLabel(this)
                                config.put("id",freshId).put("ticket",candidateTicket)
                                    .put("saveFolder",currentSaveFolder)
                                    .put("saveFolderLabel",currentSaveFolderLabel)
                                    .remove("candidateTicket")
                                config.remove("cacheBase")
                                synchronized(this){
                                    state.put("id",freshId).put("ticket",candidateTicket)
                                        .put("saveFolder",currentSaveFolder)
                                        .put("saveFolderLabel",currentSaveFolderLabel)
                                        .remove("candidateTicket")
                                    listOf(
                                        "cacheBase","cachedReceiveBytes","done","total",
                                        "nativeReadyToSave","nativeWrapper","nativeMoved",
                                        "nativeMoveTargets","published","publishedDirectories",
                                        "workingCleaned","directLinkKind",
                                    ).forEach(state::remove)
                                    timing=TransferTiming().apply{resume(SystemClock.elapsedRealtime());save(state)}
                                };persist()
                                true
                            }
                        }
                    } else true
                    if(shouldRun){
                        val nativeDeadline=if(config.optString("action")=="receive")
                            SystemClock.elapsedRealtime()+connectionTimeoutMs() else null
                        runNative(config,nativeDeadline)
                    }
                }
                check(!stopping.get()){ "Paused" }
                if(cancelledPartialPrompt){
                    terminal="stopped";terminalMessage=""
                } else if(keptOldSendmePartial){
                    terminal="paused";terminalMessage="Kept your existing partial files."
                } else {
                if(!config.optBoolean("randomCode")) {
                    AppSettings.remember(this,config.getString("mode"),config.getString("action"),config.optString("code"))
                }
                if(config.getString("action")=="receive") {
                    val (crocDirect,output)=synchronized(this){state.optBoolean("crocDirect") to state.optString("output")}
                    if(mode=="Croc" && crocDirect){
                        val offer=JSONObject(crocReceipt(config).readText())
                        val (wrapper,rows)=synchronized(this){state.getString("crocWrapper") to JSONObject(state.getJSONObject("crocPending").toString())}
                        synchronized(this){state.put("phase","Saving files").put("crocReadyToSave",true)}
                        checkpointCroc(force=true,wait=true)
                        val directories=if(synchronized(this){state.optBoolean("crocUnwrapPending")})synchronized(this){JSONObject(state.getJSONObject("publishedDirectories").toString())}
                            else CrocDownloads.publish(this,offer,wrapper,rows){stopping.get()}
                        val unwrap=config.optBoolean("unwrapCroc")
                        if(unwrap){
                            val targets=synchronized(this){state.optJSONObject("crocMoveTargets")?.let{JSONObject(it.toString())} ?: JSONObject()}
                            snapshotPublished(rows,directories,targets,includeTargets=true,unwrapPending=true,durable=true)
                            CrocDownloads.moveOut(this,wrapper,rows,directories,targets,{stopping.get()}){
                                snapshotPublished(rows,directories,targets,includeTargets=true,durable=true)
                            }
                        }
                        val recordState=synchronized(this){
                            state.put("published",JSONObject(rows.toString())).put("publishedDirectories",JSONObject(directories.toString())).put("workingCleaned",true)
                            if(unwrap)state.put("crocMoved",true).put("crocMoveTargets",state.optJSONObject("crocMoveTargets") ?: JSONObject())
                            state.remove("crocUnwrapPending")
                            JSONObject(state.toString())
                        }
                        val recordRev=acquireCommitSequence()
                        check(TransferCleanup.record(this,recordState,"complete",expectedSequence=recordRev)){"Could not record completed transfer receipt. Working copies were kept."}
                        TransferCleanup.remove(filesDir,"received/${config.getString("id")}")
                        CrocBatchReview.clear(this,config.getString("id"))
                        synchronized(this){state.remove("crocPending");state.remove("crocReadyToSave");state.remove("code");state.remove("receiveCode")}
                        persist()
                        terminalMessage=if(unwrap)"Saved to Downloads / DataBeam" else "Saved to Downloads / DataBeam / $wrapper"
                    } else if(output.isNotEmpty() && File(output).listFiles()?.isNotEmpty()==true) {
                        synchronized(this){state.put("phase","Saving files")};persist()
                        val published=synchronized(this){state.optJSONObject("published")?.let{JSONObject(it.toString())} ?: JSONObject()}
                        val directories=synchronized(this){state.optJSONObject("publishedDirectories")?.let{JSONObject(it.toString())} ?: JSONObject()}
                        val crocFiles=mode=="Croc" && crocReceipt(config).isFile
                        val nativeWrapper=if(mode!="Croc")synchronized(this){state.optString("nativeWrapper")} else ""
                        val nativeUnwrap=nativeWrapper.isNotEmpty() && config.optBoolean("unwrapSendme")
                        val unwrap=(crocFiles && config.optBoolean("unwrapCroc")) || nativeUnwrap
                        val wrapper=resolvePublishWrapper(config,crocFiles,nativeWrapper,unwrap)
                        val topLevelNames=if(unwrap){
                            val key=if(crocFiles)"crocMoveTargets" else "nativeMoveTargets"
                            val unwrappedSource=if(nativeUnwrap)File(output,nativeWrapper) else File(output)
                            (synchronized(this){state.optJSONObject(key)?.let{JSONObject(it.toString())}} ?: Storage.unwrappedNames(this,config.optString("saveFolder"),unwrappedSource)).also{
                                synchronized(this){
                                    state.put(key,it)
                                    if(crocFiles)state.put("crocReadyToSave",true)
                                }
                                checkpointCroc(force=true,wait=true)
                            }
                        }else null
                        val sourceDigests=mutableMapOf<String,Pair<Long,ByteArray>>()
                        Storage.publishDownloads(this,File(output),published,{stopping.get()},config.optString("saveFolder"),directories,{_,_->
                            checkpointJsonCopy("publishedDirectories",directories,crocFiles,durable=true)
                        },wrapper,topLevelNames,nativeWrapper,sourceDigests){_,_->
                            checkpointJsonCopy("published",published,crocFiles,durable=true)
                        }
                        if(unwrap)synchronized(this){state.put(if(crocFiles)"crocMoved" else "nativeMoved",true)}
                        val receipt=synchronized(this){JSONObject(state.toString())}
                        TransferCleanup.saved(this,receipt,sourceDigests,{stopping.get()},acquireCommitSequence=::acquireCommitSequence)
                        synchronized(this){
                            state.put("workingCleaned",true)
                            state.remove("nativeReadyToSave")
                            if(mode=="Croc"){state.remove("crocReadyToSave");state.remove("code");state.remove("receiveCode")}
                        };persist()
                        terminalMessage="Saved to ${config.optString("saveFolderLabel","Downloads / DataBeam")}${if(wrapper.isEmpty())"" else " / $wrapper"}"
                    } else {
                        if(mode=="Croc"){
                            val id=config.getString("id")
                            val rawText=synchronized(this){state.optString("text")}
                            if(rawText.isNotEmpty()){
                                val savedText=runCatching{TransferCleanup.saveReceivedText(this,id,rawText)}.getOrNull()
                                if(savedText!=null){
                                    synchronized(this){
                                        state.put("isText",true)
                                            .put("textPreview",savedText.preview)
                                            .put("textBytes",savedText.bytes)
                                            .put("textTruncated",savedText.truncated)
                                            .put("done",savedText.bytes)
                                            .put("total",savedText.bytes)
                                            .put("payloadNames",JSONArray().put(savedText.preview.ifBlank{"Text receive"}))
                                            .put("workingCleaned",true)
                                    }
                                }
                            }
                            runCatching{TransferCleanup.remove(filesDir,"received/$id")}
                        }
                        terminalMessage="Text received"
                    }
                }
                }
            } catch(e:Throwable) {
                val (curAction,senderDone,curWaitMs)=synchronized(this){
                    Triple(state.optString("action"),TransferLabels.senderFinished(state),state.optLong("connectionWaitMs",7_000L))
                }
                terminal=if(backgroundTimedOut)"interrupted" else if(stopping.get()) if(curAction=="send")"stopped" else "paused" else "interrupted"
                terminalMessage=if(backgroundTimedOut)"Android reached its background transfer time limit." else if(stopping.get()) if(curAction=="send")"Sharing ended" else "Paused · received data retained" else (e.message ?: e.javaClass.simpleName)
                if(!stopping.get() && !backgroundTimedOut) {
                    if(NetworkStatus.isSevenSecTimeoutFailure(terminalMessage,curWaitMs,AppSettings.connectionDelayMode(this))) {
                        AppSettings.setAutoThirtySecRemaining(this,curAction,3)
                    }
                    val (curMode,curTicket,curRelay)=synchronized(this){
                        Triple(state.optString("mode"),state.optString("ticket"),state.optString("relay"))
                    }
                    val (curBroadcast,curTicketAdvertised)=synchronized(this){
                        state.optBoolean("broadcast") to state.optBoolean("ticketAdvertised")
                    }
                    if(curAction=="send" &&
                        !curBroadcast &&
                        !curTicketAdvertised &&
                        curTicket.isEmpty() &&
                        curMode in listOf("EasySendMe","Sendme") &&
                        TransferLabels.isSendmeRelayDownError(terminalMessage)
                    ) {
                        synchronized(this){state.put("suggestCroc",true)}
                    }
                    if(curAction=="receive" &&
                        curRelay.isEmpty() &&
                        (curMode=="Croc" || (curMode=="EasySendMe" && curTicket.isEmpty())) &&
                        RelayRecovery.isReceiveMismatchOrNotFoundFailure(terminalMessage)
                    ) {
                        RelayRecovery.refreshRelaysOnReceiveFailureAsync(applicationContext)
                    }
                }
                if(terminal=="stopped" && senderDone){
                    terminal="complete";terminalMessage="Files sent successfully. Sharing has ended. Tap Share files again to start a new session."
                }
            } finally {
                runCatching{outgoingSources?.close()};outgoingSources=null
                val finalAction=synchronized(this){state.optString("action")}
                val finalId=synchronized(this){state.optString("id")}
                runCatching{
                    if(sentSuccessfully.get() && terminal!="complete"){
                        terminal="complete"
                        terminalMessage="Files sent successfully. Sharing ended automatically."
                    }
                    if(!cancelledPartialPrompt){
                        val (recordState,recordRev)=recordStateSnapshot{
                            state.put("connectionRetained",false)
                            if(state.optString("mode")=="Croc" && terminal!="complete" && !state.optBoolean("overallProgress") && priorTotal>0L){
                                state.put("done",priorDone).put("total",priorTotal)
                            }
                        }
                        TransferCleanup.record(this,recordState,terminal,allowCap=(terminal=="complete" && recordState.optBoolean("isText")),expectedSequence=recordRev)
                    }
                    if(finalAction=="send" && finalId.isNotEmpty())TransferCleanup.remove(filesDir,"blobs/$finalId")
                    if(finalAction=="send" && finalId.isNotEmpty() && (terminal=="complete" || sentSuccessfully.get())){
                        TransferCleanup.remove(filesDir,"outgoing/$finalId")
                        TransferCleanup.remove(filesDir,"received/$finalId")
                    }
                }
                TransferCleanup.lock.unlock()
                main.post {
                    // Drain final JNI counters before freezing the completion summary.
                    poll.run()
                    main.removeCallbacks(poll)
                    retainedCrocResumeWatchdog?.let(main::removeCallbacks)
                    if(sentSuccessfully.get()){terminal="complete";terminalMessage="Files sent successfully. Sharing ended automatically."}
                    synchronized(this){
                        state.put("connectionRetained",false)
                        state.remove("crocReview")
                        state.remove("sendmeReview")
                        state.remove("crocPartialPrompt")
                        state.remove("crocSasPrompt")
                        if(terminal=="complete"){
                            timing.finishPayload(SystemClock.elapsedRealtime())
                            state.remove("crocSasResumeToken")
                            if(!AppSettings.isBasicProfile(this@TransferService)){
                                AppSettings.setVerifySas(this@TransferService,state.optString("action"),false)
                            }
                            if(state.optString("action")=="send"){
                                state.put("text","").put("uris",JSONArray());state.remove("paths")
                            } else {
                                val unwrappedNames = when {
                                    state.optBoolean("nativeMoved") -> state.optJSONObject("nativeMoveTargets")
                                    state.optBoolean("crocMoved") -> state.optJSONObject("crocMoveTargets")
                                    else -> null
                                }?.let { targets ->
                                    targets.keys().asSequence().mapNotNull { key ->
                                        targets.optString(key).takeIf(String::isNotBlank)
                                    }.toList().takeIf { it.isNotEmpty() }
                                }
                                val displayNames = unwrappedNames ?: state.optJSONObject("published")?.keys()?.asSequence()?.toList()
                                displayNames?.let { state.put("payloadNames", JSONArray(it)) }
                            }
                        }
                        timing.pause(SystemClock.elapsedRealtime());timing.save(state)
                    }
                    releaseLocks()
                    LocalWifiHandoff.stopAll()
                    if(cancelledPartialPrompt){
                        clearState(this@TransferService,sync=true)
                    }else{
                        update(terminal,terminalMessage)
                    }
                    synchronized(this@TransferService){finalizingComplete=false}
                    busy.set(false)
                    if(!cancelledPartialPrompt)TransferCleanup.enqueue{if(!isBusy())TransferCleanup.capHistory(applicationContext)}
                    stopForeground(STOP_FOREGROUND_REMOVE)
                    stopSelfResult(startId)
                }
            }
        }.apply { name="DataBeam transfer";start() }
        } catch(error:Throwable) {
            main.removeCallbacks(poll)
            releaseLocks()
            synchronized(this){finalizingComplete=false}
            busy.set(false)
            runCatching{stopForeground(STOP_FOREGROUND_REMOVE);stopSelfResult(startId)}
            throw error
        }
        return START_NOT_STICKY
    }
    private fun stageSources(c:JSONObject) {
        if(c.getString("action")!="send" || c.optString("text").isNotEmpty()) return
        val old=c.optJSONArray("paths")
        if(old!=null && old.length()>0 && !c.optBoolean("referencedSources")) {
            for(i in 0 until old.length()) require(File(old.getString(i)).exists()) {"Original files are missing. Select them again."}
            return
        }
        val uris=c.optJSONArray("uris") ?: error("Select files or a folder")
        synchronized(this){state.put("phase","Opening selected files").put("preparing",true).put("prepDone",0).put("prepTotal",0)};persist()
        val folder=File(filesDir,"outgoing/${c.getString("id")}").apply{mkdirs()}.canonicalFile
        val useCroc=c.optString("mode")=="Croc"
        val sources=OutgoingSources(this,folder,{stopping.get()},
            {synchronized(this){state.put("phase","Copying provider file")};persist()},
            allowRestrictedDescriptors=useCroc || runCatching{NativeBridge.supportsSendmeFileDescriptors()}.getOrDefault(false),
            preferDescriptorBroker=useCroc)
        outgoingSources=sources
        val selected=sources.addAll((0 until uris.length()).map{android.net.Uri.parse(uris.getString(it))})
        val files=if(c.optBoolean("skipDuplicateFiles",AppSettings.skipDuplicateFiles(this)))
            withoutDuplicateFiles(selected,{stopping.get()},sources::descriptor){
                synchronized(this){state.put("phase","Checking for duplicate files")};persist()
            } else selected
        require(files.isNotEmpty()){"No files selected"}
        c.remove("crocSourceBroker")
        if(useCroc)sources.startCrocDescriptorBroker()?.let{c.put("crocSourceBroker",it)}
        c.put("paths",JSONArray(files.map{it.absolutePath})).put("referencedSources",sources.referenced>0).put("sourceRoot",folder.absolutePath)
        synchronized(this){
            state.put("payloadNames",JSONArray(files.map{it.name})).put("referencedSources",sources.referenced>0)
                .put("sourceRoot",folder.absolutePath).put("referencedFiles",sources.referenced).put("copiedFiles",sources.copied)
                .put("skippedDuplicateFiles",selected.size-files.size)
        };persist()
    }
    internal enum class SendmeReviewOutcome { APPLY, KEEP_OLD, REPLACE_FRESH, START_FRESH }
    private fun maybeReviewChangedSendmeTicket(
        config:JSONObject,
        previousTicket:String,
        newTicket:String,
        isEasySendMe:Boolean,
    ):SendmeReviewOutcome {
        val baseDir=config.optString("cacheBase").takeIf{it.isNotEmpty()}
            ?: ReceiveCache.inspect(File(filesDir,"blobs"),previousTicket)?.optString("base")
            ?: File(filesDir,"blobs/${config.getString("id")}").absolutePath
        val localOnly=config.optBoolean("localOnly")
        val customIrohRelay=if(!localOnly) AppSettings.activeCustomIrohRelay(this) else ""
        synchronized(this){state.put("phase",TICKET_VERIFICATION_PHASE).put("message","Checking updated files")};persist()
        val diffJson=runCatching{
            JSONObject(NativeBridge.previewSendmeDiff(previousTicket,newTicket,baseDir,customIrohRelay,localOnly,connectionTimeoutMs()))
        }.getOrElse{JSONObject().put("hasDiff",false).put("error",it.message ?: "Could not preview changes")}
        check(!stopping.get()){ "Paused" }
        if(!diffJson.optBoolean("hasDiff")){
            if(isEasySendMe){
                error("This code didn’t provide a ticket for the saved files. Ask the sender to share the original files again, then enter their current EasySendMe code.")
            }
            config.remove("candidateTicket")
            return SendmeReviewOutcome.START_FRESH
        }
        val newPayloadBytes=if(diffJson.has("newPayloadBytes") && !diffJson.isNull("newPayloadBytes"))
            diffJson.optLong("newPayloadBytes",-1L) else -1L
        val reusableBytes=if(diffJson.has("reusableBytes") && !diffJson.isNull("reusableBytes"))
            diffJson.optLong("reusableBytes").coerceAtLeast(0L)
        else
            diffJson.optLong("unchangedBytes").coerceAtLeast(0L)
        val reviewStorage=if(newPayloadBytes>=0L){
            val dest=StorageSpace.inspectDestination(this,config.optString("saveFolder"))
            StorageSpace.evaluateSendmeReviewStorage(
                internalFree=StorageSpace.internalFreeBytes(this),
                destFree=dest.freeBytes,
                destSameAsInternal=dest.sameAsInternal,
                destDirectCroc=dest.directCroc,
                downloadsDirectCroc=android.os.Build.VERSION.SDK_INT >= 29,
                payloadSize=newPayloadBytes,
                unchangedBytes=reusableBytes,
                oldStoreBytes=diffJson.optLong("oldStoreBytes").coerceAtLeast(0L),
            )
        } else null
        val token=java.util.UUID.randomUUID().toString()
        val review=JSONObject(diffJson.toString()).put("token",token).put("mode",if(isEasySendMe)"EasySendMe" else "Sendme")
        if(reviewStorage?.warning!=null){
            review.put("storageWarning",reviewStorage.warning)
            review.put("canDeleteOldToFit",reviewStorage.canDeleteOldToFit)
        }
        val latch=java.util.concurrent.CountDownLatch(1)
        sendmeReviewDecision=null
        sendmeReviewLatch=latch
        synchronized(this){
            activeSendmeReviewId=state.optString("id")
            activeSendmeReviewToken=token
            state.put("sendmeReview",review).put("phase","Review updated files").put("message","Waiting for review decision")
        };persist()
        try {
            while(!stopping.get()){
                if(latch.await(250,java.util.concurrent.TimeUnit.MILLISECONDS))break
            }
        } finally {
            sendmeReviewLatch=null
            synchronized(this){
                activeSendmeReviewId=null
                activeSendmeReviewToken=null
                state.remove("sendmeReview")
            };persist()
        }
        val decision=if(stopping.get()) "keep" else sendmeReviewDecision ?: "keep"
        val outcome=resolveSendmeReviewAction(
            decision=decision,
            reviewStorage=reviewStorage,
            config=config,
            baseDir=baseDir,
            previousTicket=previousTicket,
            newTicket=newTicket,
            isEasySendMe=isEasySendMe,
        ){
            val recheckedDest=StorageSpace.inspectDestination(this,config.optString("saveFolder"))
            StorageSpace.evaluateSendmeReviewStorage(
                internalFree=StorageSpace.internalFreeBytes(this),
                destFree=recheckedDest.freeBytes,
                destSameAsInternal=recheckedDest.sameAsInternal,
                destDirectCroc=recheckedDest.directCroc,
                downloadsDirectCroc=android.os.Build.VERSION.SDK_INT >= 29,
                payloadSize=newPayloadBytes,
                unchangedBytes=reusableBytes,
                oldStoreBytes=diffJson.optLong("oldStoreBytes").coerceAtLeast(0L),
            )
        }
        if(outcome==SendmeReviewOutcome.REPLACE_FRESH)return outcome
        val apply=outcome==SendmeReviewOutcome.APPLY
        if(!apply){
            synchronized(this){
                state.put("ticket",previousTicket)
                state.remove("candidateTicket")
                if(isEasySendMe){
                    val savedCode=config.optString("ticketCode")
                    if(savedCode.isNotEmpty())state.put("code",savedCode).put("ticketCode",savedCode)
                }
            };persist()
            return SendmeReviewOutcome.KEEP_OLD
        }
        val rekeyRes=runCatching{
            JSONObject(NativeBridge.rekeySendmeStore(previousTicket,newTicket,baseDir))
        }.getOrNull()
        val rekeyed=rekeyRes?.optBoolean("rekeyed")==true
        if(!rekeyed){
            val err=rekeyRes?.optString("error").orEmpty()
            log("sendme-rekey-failed err=$err")
            val oldHash=NativeBridge.hash(previousTicket)
            val newHash=NativeBridge.hash(newTicket)
            val oldStoreExists=oldHash.isNotEmpty() && File(baseDir,".sendme-recv-$oldHash").isDirectory
            val newStoreExists=newHash.isNotEmpty() && File(baseDir,".sendme-recv-$newHash").isDirectory
            if(oldStoreExists && !newStoreExists){
                error("Could not reuse your saved partial files${if(err.isNotEmpty())": $err" else ""}. Your existing files were kept.")
            }
        }
        config.put("ticket",newTicket).put("cacheBase",baseDir).remove("candidateTicket")
        if(isEasySendMe){
            config.put("ticketCode",config.getString("code")).remove("refresh")
        }
        return SendmeReviewOutcome.APPLY
    }
    private fun runNative(c:JSONObject,deadline:Long?=null) {
        check(!stopping.get()){ "Stopped" }
        var cache=File(filesDir,"blobs/${c.getString("id")}")
        var verificationDeadline=deadline
        if(c.optString("action")=="receive") {
            synchronized(this){state.put("phase",TICKET_VERIFICATION_PHASE).put("message","Checking saved data")};persist()
            val root=File(filesDir,"blobs")
            ReceiveCache.inspect(root,c.getString("ticket"))?.let{info->
                cache=File(info.getString("base"))
                if(info.optBoolean("complete"))verificationDeadline=null
                synchronized(this){state.put("cachedReceiveBytes",info.optLong("bytes")).put("done",info.optLong("bytes")).put("speed",0)};persist()
            }
            synchronized(this){state.put("message",if(verificationDeadline!=null)"Finding the sender" else "Using saved data")};persist()
        }
        c.put("cache",cache.apply{mkdirs()}.absolutePath)
        c.put("output",File(filesDir,"received/${c.getString("id")}").apply{mkdirs()}.absolutePath)
        val isDirectLanSendme=c.optString("mode")=="Sendme" && NativeBridge.isDirectLanTicket(c.optString("ticket"))
        val (initRecord,initRev)=recordStateSnapshot{
            state.put("output",c.getString("output")).put("cacheBase",c.getString("cache"))
            if(c.optBoolean("localOnly") || isDirectLanSendme) state.put("directLinkKind","offline_lan") else state.remove("directLinkKind")
        }
        TransferCleanup.record(this,initRecord,expectedSequence=initRev)
        val nativeConfig=JSONObject(c.toString()).apply {
            remove("log")
            remove("customIrohRelay")
            put("localVpn",synchronized(this@TransferService){state.optBoolean("vpnDetected")})
            val localOnly=c.optBoolean("localOnly")
            put("localOnly",localOnly)
            if(localOnly && c.optString("mode")=="Sendme"){
                put("localLanIps",JSONArray(LocalWifiHandoff.localLanIps()))
            }
            val customIrohRelay=if(!localOnly) AppSettings.activeCustomIrohRelay(this@TransferService) else ""
            if(customIrohRelay.isNotEmpty()){
                put("customIrohRelay",customIrohRelay)
            }
        }
        if(c.optString("action")=="receive"){
            StorageSpace.internalFreeBytes(this)?.let{nativeConfig.put("internalFreeBytes",it)}
            val dest=StorageSpace.inspectDestination(this,c.optString("saveFolder"))
            dest.freeBytes?.let{nativeConfig.put("destFreeBytes",it)}
            nativeConfig.put("destSameAsInternal",dest.sameAsInternal)
            nativeConfig.put("destDirectCroc",dest.directCroc)
            nativeConfig.put("downloadsDirectCroc",android.os.Build.VERSION.SDK_INT >= 29)
        }
        if(c.optString("action")=="send"){
            val paths=c.getJSONArray("paths")
            val selected=(0 until paths.length()).map{File(paths.getString(it))}
            val sources=outgoingSources
            nativeConfig.put("root",PayloadNaming.root(selected,{file->
                sources?.descriptor(file)?.let{android.system.Os.fstat(it).st_size} ?: file.length()
            }){stopping.get()})
            sources?.sendmeDescriptors(selected)?.takeIf{it.isNotEmpty()}?.let{
                nativeConfig.put("sourceDescriptors",JSONObject(it))
            }
        }
        verificationDeadline?.let{deadline->
            val remaining=deadline-SystemClock.elapsedRealtime()
            check(remaining>0){
                synchronized(this){timeoutReason(c.optString("mode"),state.optString("phase"),state.optString("message"),false)}
            }
            nativeConfig.put("ticketTimeoutMillis",remaining)
        }
        val (stageBeforeNative,stagePhaseBeforeNative,cacheBytesSnap,peerVpnSnap)=synchronized(this){
            listOf(state.optString("message"),state.optString("phase"),state.optLong("cachedReceiveBytes").toString(),state.optBoolean("peerVpnDetected").toString())
        }
        log("run-native action=${c.optString("action")} mode=${c.optString("mode")} timeoutMs=${nativeConfig.optLong("ticketTimeoutMillis",-1)} localVpn=${nativeConfig.optBoolean("localVpn")} cacheBytes=$cacheBytesSnap peerVpn=$peerVpnSnap")
        val result=JSONObject(NativeBridge.run(nativeConfig.toString()))
        if(result.optString("status")=="error"){
            if(result.optBoolean("recommendCroc"))synchronized(this){state.put("suggestCroc",true)}
            val rawMessage=result.optString("message")
            android.util.Log.w("DataBeamNative","sendme error: $rawMessage")
            log("sendme-error $rawMessage")
            val clarified=if(rawMessage.startsWith("Could not reach the Sendme sender: $TICKET_VERIFICATION_GUIDANCE")){
                synchronized(this){timeoutReason(c.optString("mode"),state.optString("phase").ifBlank{stagePhaseBeforeNative},state.optString("message").ifBlank{stageBeforeNative},false)}
            }else rawMessage
            error(clarified)
        }
        if(c.optString("action")=="receive"){
            val root=File(c.getString("output")).canonicalFile
            val saved=File(result.getString("path")).canonicalFile
            val wrapped=result.optBoolean("wrapped",saved.parentFile==root && saved!=root)
            check(if(wrapped)saved.parentFile==root && saved.isDirectory else saved==root){"Unexpected receive output"}
            synchronized(this){
                state.put("output",root.absolutePath).put("nativeReadyToSave",true)
                if(wrapped)state.put("nativeWrapper",saved.name) else state.remove("nativeWrapper")
            }
            // Wait for the durable staged-export checkpoint before removing
            // Sendme blobs so a crash cannot leave neither blobs nor marker.
            if(checkpointCroc(force=true,wait=true)){
                // Remove Sendme blobs once verified export is staged so publishing stays within ~2x peak space.
                // Must delete unconditionally even if another incomplete record shares the hash, because
                // TryReference moved the `.data` file out into `received/<id>`.
                runCatching {
                    val ticketValue=c.optString("ticket")
                    if(NativeBridge.hash(ticketValue).isNotEmpty())ReceiveCache.delete(File(filesDir,"blobs"),ticketValue)
                    TransferCleanup.remove(filesDir,"blobs/${c.getString("id")}")
                }
            }
        }
    }
    private fun croc(c:JSONObject,action:String,text:String?,deadline:Long?=null):String {
        return crocAttempt(c,action,text,true,deadline)
    }
    private fun crocReceipt(c:JSONObject):File {
        return CrocBatchReview.receipt(this,c.getString("id"))
    }
    private fun checkpointCroc(force:Boolean=false,wait:Boolean=false):Boolean {
        // Snapshot under the lock, persist off-thread (A3/A6): encrypt +
        // commit + record fsync must not run on the main/stderr thread.
        // Throttled to 500 ms: per-file prepare/publish callbacks land here
        // very frequently; the revision guard in saveState and
        // TransferCleanup.record drops snapshots superseded by newer commits.
        val snapshot:String
        val revision:Long
        synchronized(this){
            val now=SystemClock.elapsedRealtime()
            if(finalizingComplete || (!force && now-lastCheckpointMs<500L))return false
            lastCheckpointMs=now
            snapshot=state.toString()
            revision=stateRevision.incrementAndGet()
        }
        val task=java.util.concurrent.Callable {
            runCatching{
                val parsed=JSONObject(snapshot)
                if(!saveState(this@TransferService,parsed,true,revision)){
                    false
                } else {
                    TransferCleanup.record(this@TransferService,parsed,expectedSequence=revision)
                }
            }.getOrDefault(false)
        }
        return if(wait){
            runCatching{checkpointExecutor.submit(task).get()}.getOrDefault(false)
        } else {
            runCatching{checkpointExecutor.execute{task.call()}}.isSuccess
        }
    }

    private fun clearRelayTrackingLocked(){
        state.remove("customRelay");state.remove("customRelayJoined")
        state.remove("publicRelay");state.remove("publicRelayJoined")
    }
    private fun markWaitingForReceiverLocked():Boolean {
        val waiting=state.optString("phase")!="Transferring"
        if(waiting)state.put("preparing",false).put("phase","Waiting for receiver")
        return waiting
    }
    private fun acquireCommitSequence():Long {
        val rev=synchronized(this){
            finalizingComplete=true
            stateRevision.incrementAndGet()
        }
        runCatching{checkpointExecutor.submit{}.get()}
        return rev
    }
    private fun recordStateSnapshot(mutate:()->Unit):Pair<JSONObject,Long> = synchronized(this){
        mutate()
        JSONObject(state.toString()) to stateRevision.incrementAndGet()
    }
    private fun checkpointJsonCopy(key:String,value:JSONObject,useCheckpoint:Boolean=true,durable:Boolean=false){
        synchronized(this){state.put(key,JSONObject(value.toString()))}
        if(useCheckpoint)checkpointCroc(force=durable,wait=durable) else persist()
    }
    private fun snapshotPublished(rows:JSONObject,directories:JSONObject,targets:JSONObject,includeTargets:Boolean=false,unwrapPending:Boolean=false,durable:Boolean=false){
        synchronized(this){
            state.put("published",JSONObject(rows.toString())).put("publishedDirectories",JSONObject(directories.toString()))
            if(unwrapPending)state.put("crocUnwrapPending",true)
            if(includeTargets)state.put("crocMoveTargets",JSONObject(targets.toString()))
        }
        checkpointCroc(force=durable,wait=durable)
    }
    private fun resolvePublishWrapper(config:JSONObject,crocFiles:Boolean,nativeWrapper:String,unwrap:Boolean):String {
        if(unwrap)return ""
        val key=if(crocFiles)"crocWrapper" else if(nativeWrapper.isNotEmpty())"nativePublishedWrapper" else return ""
        return synchronized(this){state.optString(key)}.ifBlank{
            val preferred=if(crocFiles)JSONObject(crocReceipt(config).readText()).getString("wrapper") else nativeWrapper
            Storage.availableWrapper(this,config.optString("saveFolder"),preferred)
        }.also{
            synchronized(this){
                state.put(key,it)
                if(crocFiles)state.put("crocReadyToSave",true)
            }
            checkpointCroc(force=true,wait=true)
        }
    }
    private fun computeBaseWait(
        peerVpn:Boolean,
        vpnActive:Boolean=NetworkStatus.isVpnActive(this),
        slowPath:Boolean=!vpnActive && NetworkStatus.isSlowPathRecent(),
    ):Triple<Boolean,ConnectionDelayMode,Long> {
        val delayMode=AppSettings.connectionDelayMode(this)
        val effectiveVpn=vpnActive || (peerVpn && delayMode!=ConnectionDelayMode.SEVEN_SEC)
        return Triple(vpnActive,delayMode,delayMode.waitMillis(effectiveVpn,slowPath))
    }
    private fun connectionTimeoutMs(
        vpnActive:Boolean=NetworkStatus.isVpnActive(this),
        slowPath:Boolean=!vpnActive && NetworkStatus.isSlowPathRecent(),
    ):Long {
        val (peerVpn,extended)=synchronized(this){
            state.optBoolean("peerVpnDetected") to state.optBoolean("extendedThirtySecActive")
        }
        val (_,delayMode,base)=computeBaseWait(peerVpn,vpnActive,slowPath)
        return if(extended && delayMode!=ConnectionDelayMode.THIRTY_SEC) maxOf(base,CrocResumeTimeout.VPN_TIMEOUT_MS) else base
    }

    private fun tryRefreshPublicRelaysAndPickNewCandidate(
        code:String,
        triedCandidates:List<String>,
        triedResolved:Set<String>,
        lastResolved:String?,
        easySendMe:Boolean=false,
    ):Triple<Int,String,String>? {
        if(!RelayRecovery.refreshRelaysOnReceiveFailure(this) || stopping.get()) return null
        val updated=if(easySendMe) RelayRecovery.easySendMeReceiveCandidates(code) else RelayRecovery.receiveCandidates(code)
        val triedSet=triedCandidates.toHashSet()
        val newIdx=updated.indexOfFirst{it !in triedSet}
        if(newIdx<0) return null
        val resolved=RelayDns.resolveEndpoint(updated[newIdx],stopped={stopping.get()}).trim().ifEmpty{updated[newIdx]}
        if(resolved==lastResolved || resolved in triedResolved) return null
        return Triple(newIdx,updated[newIdx],resolved)
    }

    private fun timeoutReason(mode:String,phase:String,stageDetail:String,retained:Boolean,relayHost:String="",crocLookup:Boolean=false):String {
        val waitSeconds=(state.optLong("connectionWaitMs",7_000L)/1_000L).coerceAtLeast(1L)
        return TransferLabels.receiveTimeoutReason(mode,phase,stageDetail,retained,relayHost,crocLookup,TICKET_VERIFICATION_GUIDANCE,CROC_RESUME_GUIDANCE,waitSeconds)
    }
    private sealed class EsmProbeResult {
        object Miss : EsmProbeResult()
        data class Found(val esmCode: String, val ticket: String) : EsmProbeResult()
        data class SasRejected(val message: String) : EsmProbeResult()
    }

    private fun probeEsmFallbackTicket(
        c: JSONObject,
        code: String,
        crocPeerJoined: AtomicBoolean,
        probeCancel: AtomicBoolean,
        isMainAlive: () -> Boolean,
    ): EsmProbeResult {
        val esmRelaysSnapshot = RelayRecovery.esmRelays
        val probePeerJoined = AtomicBoolean(false)
        fun shouldAbort(): Boolean =
            stopping.get() ||
                probeCancel.get() ||
                crocPeerJoined.get() ||
                (!isMainAlive() && !probePeerJoined.get()) ||
                synchronized(this) { state.optBoolean("connectionRetained") && state.optString("status") == "paused" }
        if (!CrocResumeTimeout.canProbeEsmFallback(code, esmRelaysSnapshot) || shouldAbort()) {
            return EsmProbeResult.Miss
        }
        activeProbeCancel = probeCancel
        activeProbePeerJoined = probePeerJoined
        val esmCode = QrSharing.newEasySendMeCode(code)
        val esmSet = esmRelaysSnapshot.toSet()
        val orderedRelays = RelayRecovery.easySendMeSendCandidates(esmCode).filter { it in esmSet }
        if (orderedRelays.isEmpty()) return EsmProbeResult.Miss
        log("Checking EasySendMe fallback on ${orderedRelays.joinToString()}…")
        val probeDir = File(cacheDir, "esm-probe-${c.optString("id")}").apply { mkdirs() }
        try {
            val localVpnEnv = if (synchronized(this) { state.optBoolean("vpnDetected") }) "1" else "0"
            val allowPeerVpnEnv = if (AppSettings.connectionDelayMode(this) != ConnectionDelayMode.SEVEN_SEC) "1" else "0"
            val confirmSas = c.optBoolean("confirmSas")
            for (endpoint in orderedRelays) {
                if (shouldAbort()) return EsmProbeResult.Miss
                val resolved = runCatching {
                    RelayDns.resolveEndpoint(
                        endpoint,
                        stopped = { shouldAbort() },
                    ).trim()
                }.getOrDefault("").ifEmpty { endpoint }
                val args = CrocCommand.baseArgs(
                    File(applicationInfo.nativeLibraryDir, "libcroc.so").absolutePath,
                    resolved,
                    "",
                    localOnly = false,
                )
                if (confirmSas) args.add("--confirm")
                args.add("--no-local")
                val command = listOf("/system/bin/sh", "-c", "echo DATABEAM_CHILD_PID=$$; exec \"$@\"", "databeam-croc") + args
                val builder = ProcessBuilder(command).directory(probeDir)
                CrocCommand.applyBaseEnvironment(builder.environment(), esmCode, "", filesDir, cacheDir)
                builder.environment().putAll(
                    mapOf(
                        "DATABEAM_CROC_SAS_GATE" to "1",
                        "DATABEAM_CROC_RECONNECT_TIMEOUT_MS" to CrocResumeTimeout.ESM_FALLBACK_PROBE_PEER_TIMEOUT_MS.toString(),
                        "DATABEAM_LOCAL_VPN" to localVpnEnv,
                        "DATABEAM_ALLOW_PEER_VPN_WAIT" to allowPeerVpnEnv,
                    ),
                )
                val probeProc = try {
                    builder.start()
                } catch (_: Throwable) {
                    continue
                }
                activeProbeProcess = probeProc
                probePeerJoined.set(false)
                val probeWaiting = AtomicBoolean(false)
                val probeInSas = AtomicBoolean(false)
                activeProbeInSas = probeInSas
                val probeSasResetTimer = AtomicBoolean(false)
                val probeSasRejected = AtomicBoolean(false)
                val probeSasError = java.util.concurrent.atomic.AtomicReference<String?>(null)
                val probeNonText = AtomicBoolean(false)
                val stdoutOverflow = AtomicBoolean(false)
                val stdoutBuf = StringBuilder()
                val errThread = Thread {
                    runCatching {
                        probeProc.errorStream.bufferedReader().useLines { lines ->
                            lines.forEach { line ->
                                val trimmed = line.trim()
                                if (trimmed.startsWith("DATABEAM_OFFER_V1 ") ||
                                    (trimmed.startsWith("Receiving ") &&
                                        !trimmed.startsWith("Receiving (") &&
                                        !trimmed.startsWith("Receiving text message ("))
                                ) {
                                    probeNonText.set(true)
                                    probeProc.destroyForcibly()
                                    return@forEach
                                }
                                val parsedPhase = ProgressEvents.crocPhase(line)
                                if (!probePeerJoined.get()) {
                                    if (CrocResumeTimeout.isPeerJoinedSignal(line, parsedPhase)) {
                                        probePeerJoined.set(true)
                                        probeWaiting.set(false)
                                    } else if (CrocResumeTimeout.isWaitingForSenderPhase(parsedPhase)) {
                                        probeWaiting.set(true)
                                    }
                                }
                                if (RelayRecovery.isSasFailure(line)) {
                                    probeSasError.compareAndSet(null, line.trim())
                                }
                                if (line.startsWith("DATABEAM_SAS_V1 ")) {
                                    if (shouldAbort()) return@forEach
                                    val event = runCatching { JSONObject(line.substringAfter(' ').trim()) }.getOrNull() ?: return@forEach
                                    val words = event.optJSONArray("words") ?: return@forEach
                                    if (words.length() < 2) return@forEach
                                    val prompt = JSONObject()
                                        .put("w0", words.optString(0))
                                        .put("w1", words.optString(1))
                                        .put("session", event.optString("session"))
                                    val latch = java.util.concurrent.CountDownLatch(1)
                                    val claimed = synchronized(this@TransferService) {
                                        if (shouldAbort()) false else {
                                            sasDecision = null
                                            sasLatch = latch
                                            activeProbeSasLatch = latch
                                            true
                                        }
                                    }
                                    if (!claimed) return@forEach
                                    probeInSas.set(true)
                                    var installed = false
                                    try {
                                        installed = awaitPromptDecision(
                                            probeProc,
                                            "crocSasPrompt",
                                            prompt,
                                            "Verify 2FA code words",
                                            "Compare the two code words on both devices",
                                            latch,
                                            shouldInstall = { !shouldAbort() && sasLatch === latch && activeProbeSasLatch === latch },
                                        ) {
                                            synchronized(this@TransferService) {
                                                if (sasLatch === latch) sasLatch = null
                                                if (activeProbeSasLatch === latch) activeProbeSasLatch = null
                                            }
                                        }
                                    } finally {
                                        probeSasResetTimer.set(true)
                                        probeInSas.set(false)
                                    }
                                    if (!installed || shouldAbort()) {
                                        probeProc.destroy()
                                        return@forEach
                                    }
                                    if (!probeProc.isAlive && !stopping.get()) return@forEach
                                    val approved = !stopping.get() && sasDecision == "approve"
                                    if (approved) {
                                        runCatching {
                                            probeProc.outputStream.write("y\n".toByteArray(Charsets.UTF_8))
                                            probeProc.outputStream.flush()
                                        }
                                    } else {
                                        probeSasRejected.set(true)
                                        runCatching {
                                            probeProc.outputStream.write("n\n".toByteArray(Charsets.UTF_8))
                                            probeProc.outputStream.flush()
                                        }
                                        if (stopping.get()) probeProc.destroy()
                                    }
                                }
                            }
                        }
                    }
                }.apply { isDaemon = true; start() }
                val outThread = Thread {
                    runCatching {
                        probeProc.inputStream.bufferedReader(Charsets.UTF_8).use { reader ->
                            val first = reader.readLine()
                            if (first != null && !first.startsWith("DATABEAM_CHILD_PID=")) {
                                return@use
                            }
                            val chunk = CharArray(4096)
                            while (!shouldAbort()) {
                                val count = reader.read(chunk)
                                if (count < 0) break
                                if (stdoutBuf.length + count > CrocResumeTimeout.ESM_FALLBACK_PROBE_MAX_CHARS) {
                                    stdoutOverflow.set(true)
                                    probeProc.destroyForcibly()
                                    break
                                }
                                stdoutBuf.append(chunk, 0, count)
                            }
                        }
                    }
                }.apply { isDaemon = true; start() }
                val spawnedAt = SystemClock.elapsedRealtime()
                var waitingSince = 0L
                var peerJoinedAt = 0L
                val exit = try {
                    while (probeProc.isAlive) {
                        if (stdoutOverflow.get() || probeNonText.get() || shouldAbort()) {
                            log("ESM probe aborted: overflow=${stdoutOverflow.get()} nonText=${probeNonText.get()} stopping=${stopping.get()} cancel=${probeCancel.get()} mainPeer=${crocPeerJoined.get()} mainAlive=${isMainAlive()}")
                            probeProc.destroyForcibly()
                            break
                        }
                        val now = SystemClock.elapsedRealtime()
                        if (probeSasResetTimer.getAndSet(false)) {
                            peerJoinedAt = now
                        }
                        if (probePeerJoined.get()) {
                            if (peerJoinedAt == 0L) peerJoinedAt = now
                            if (!probeInSas.get() && now - peerJoinedAt >= CrocResumeTimeout.ESM_FALLBACK_PROBE_PEER_TIMEOUT_MS) {
                                probeProc.destroyForcibly()
                                break
                            }
                        } else if (probeWaiting.get()) {
                            if (waitingSince == 0L) waitingSince = now
                            if (now - waitingSince >= CrocResumeTimeout.ESM_FALLBACK_PROBE_WAIT_MS) {
                                probeProc.destroyForcibly()
                                break
                            }
                        } else if (now - spawnedAt >= CrocResumeTimeout.ESM_FALLBACK_PROBE_CONNECT_MS) {
                            probeProc.destroyForcibly()
                            break
                        }
                        Thread.sleep(30L)
                    }
                    probeProc.waitFor()
                } finally {
                    if (activeProbeProcess === probeProc) activeProbeProcess = null
                    if (activeProbeInSas === probeInSas) activeProbeInSas = null
                    runCatching { probeProc.outputStream.close() }
                    errThread.join(1_000L)
                    outThread.join(1_000L)
                }
                log("ESM probe finished on $endpoint: exit=$exit peerJoined=${probePeerJoined.get()} waiting=${probeWaiting.get()} outLen=${stdoutBuf.length} abort=${shouldAbort()}")
                if (shouldAbort()) return EsmProbeResult.Miss
                if (probeSasRejected.get() || probeSasError.get() != null) {
                    return EsmProbeResult.SasRejected(probeSasError.get() ?: "SAS verification refused")
                }
                if (exit == 0 && !probeNonText.get() && !stdoutOverflow.get() && !shouldAbort()) {
                    val ticket = CrocResumeTimeout.extractSendmeTicketFromEsmProbe(stdoutBuf.toString())
                    if (ticket != null && NativeBridge.hash(ticket).isNotEmpty()) {
                        log("ESM probe matched valid ticket on $endpoint")
                        return EsmProbeResult.Found(esmCode, ticket)
                    }
                    log("ESM probe returned non-ticket text (hasTicket=${ticket != null})")
                }
            }
            return EsmProbeResult.Miss
        } finally {
            if (activeProbeCancel === probeCancel) activeProbeCancel = null
            if (activeProbePeerJoined === probePeerJoined) activeProbePeerJoined = null
            runCatching { probeDir.deleteRecursively() }
        }
    }

    private fun crocAttempt(
        c:JSONObject,
        action:String,
        text:String?,
        allowRecovery:Boolean,
        deadline:Long?,
        candidateIndex:Int=0,
        rotationHops:Int=0,
        preResolvedRelay:String?=null,
        triedResolved:MutableSet<String> = mutableSetOf(),
        lastResolved:String?=null,
        candidatesFailed:Int=0,
        esmSendIndex:Int=0,
        failedResolved:Set<String> = emptySet(),
        eofRetries:Int=0,
        esmPreChecked:Boolean=false,
        esmFallbackTried:Boolean=false,
    ):String {
        val isEasyMode=c.optString("mode")=="EasySendMe"
        val isEasyCrocLookup=action=="receive" && isEasyMode
        val isBrowserCrocSend=action=="send" && c.optString("mode")=="Croc" && c.optBoolean("browserSend")
        val directHotspotRelay=if(action=="receive" && c.optString("mode")=="Croc") {
            LocalWifiHandoff.joinedRelayEndpoint()
        } else null
        val directLanEndpoint=if(action=="receive" && c.optString("mode")=="Croc" && directHotspotRelay==null) {
            c.optString("directLanIp").trim().takeIf{LocalWifiHandoff.isPrivateLocalIp(it)}?.let{LocalWifiHandoff.formatHostPort(it)}
        } else null
        val isLocalOnly=c.optString("mode")=="Croc" && !isBrowserCrocSend && c.optBoolean("localOnly") && directHotspotRelay==null && directLanEndpoint==null
        val directPeerRelay=directHotspotRelay ?: directLanEndpoint
        val directHotspotRelayPass=if(directHotspotRelay!=null) LocalWifiHandoff.joinedRelayPass() else null
        val directHotspotUsesCustomRelay=directHotspotRelay!=null &&
            directHotspotRelayPass==null &&
            (c.optBoolean("directWifiUsesCustomRelay") || LocalWifiHandoff.joinedUsesCustomRelay())
        val rawCustomRelay=c.optString("relay").trim()
        val customRelayInput=when {
            isBrowserCrocSend || directPeerRelay!=null || isLocalOnly -> ""
            isEasyMode && rawCustomRelay.isNotEmpty() && !RelayDns.isLoopbackEndpoint(rawCustomRelay) -> ""
            else -> rawCustomRelay
        }
        val relayPassword=if(c.optString("mode")=="Croc" && !isBrowserCrocSend && !isLocalOnly) {
            when {
                customRelayInput.isNotEmpty() ->
                    c.optString("relayPassword").ifBlank{AppSettings.activeCustomRelayPassword(this,customRelayInput)}.trim()
                directHotspotRelayPass!=null ->
                    directHotspotRelayPass
                directHotspotUsesCustomRelay ->
                    c.optString("relayPassword").trim()
                else -> ""
            }
        } else ""
        val localRelayPass=if(action=="send" && c.optString("mode")=="Croc" && !isBrowserCrocSend) {
            LocalWifiHandoff.prepareLocalRelayPassForSend(
                c.optString("id"),
                !isLocalOnly && LocalWifiHandoff.shouldUseEphemeralLocalRelayPass(
                    LocalWifiHandoff.isHosting(),
                    customRelayInput,
                ),
            )
        } else null
        if(c.optString("mode")=="Croc" && !isBrowserCrocSend && customRelayInput.isNotEmpty() &&
            AppSettings.customRelayRequiresPassword(customRelayInput) && relayPassword.isEmpty()
        ) {
            error("Custom relay $customRelayInput requires a relay password. Open Settings -> Relays to set it.")
        }
        val initialRelayHint=RelayDns.parseEndpoint(customRelayInput.ifEmpty { c.optString("code").takeIf{it.length>=7}?.let{RelayRecovery.relay(it)} ?: "" })?.first.orEmpty()
        check(deadline==null || SystemClock.elapsedRealtime()<deadline){
            synchronized(this){timeoutReason(c.optString("mode"),state.optString("phase"),state.optString("message"),false,initialRelayHint,isEasyCrocLookup)}
        }
        val oldCode=if(isBrowserCrocSend && allowRecovery) "" else c.optString("code")
        val keepRandom=c.optBoolean("randomCode")
        if(action=="send" && (oldCode.isEmpty() || keepRandom)){
            c.put("randomCode",true)
            synchronized(this){state.put("randomCode",true)}
        }
        val code=when {
            !isLocalOnly && RelayRecovery.shouldPickFastestCrocRelay(action, c.optString("mode"), customRelayInput, oldCode) -> {
                synchronized(this){state.put("message","Selecting fastest Croc relay…")};persist()
                RelayRecovery.newFastestCode(stopped={stopping.get()})
            }
            action=="send" && isEasyMode ->
                QrSharing.newEasySendMeCode(oldCode.ifEmpty { RelayRecovery.newCode() })
            else -> oldCode.ifEmpty { RelayRecovery.newCode() }
        }
        check(!stopping.get()){"Stopped"}
        if(code!=oldCode){c.put("code",code);synchronized(this){state.put("code",code)};persist()}
        if(isEasyMode)require(QrSharing.easySendMeCode(code)!=null){"Enter an EasySendMe code with at least 7 characters and no spaces."}
        require(code.length>=7){"Code must have at least 7 characters"}
        if(action=="send" && !c.optBoolean("randomCode")){
            AppSettings.remember(this,c.getString("mode"),"send",code)
        }
        val esmSendCandidates=if(!isLocalOnly && action=="send" && isEasyMode && customRelayInput.isEmpty()) RelayRecovery.easySendMeSendCandidates(code) else emptyList()
        val receiveCandidates=if(!isLocalOnly && action=="receive" && customRelayInput.isEmpty() && directPeerRelay==null) {
            val baseCandidates=if(isEasyMode) RelayRecovery.easySendMeReceiveCandidates(code) else RelayRecovery.receiveCandidates(code)
            val publicHint=if(!isEasyMode) {
                c.optString("preferredPublicRelay").trim().takeIf { hint ->
                    hint.isNotEmpty() && RelayRecovery.isKnownPublicCrocRelay(hint)
                }
            } else null
            if(publicHint!=null) {
                listOf(publicHint)+baseCandidates.filterNot{it.equals(publicHint,ignoreCase=true)}
            } else baseCandidates
        } else emptyList()
        var activeCandidateIndex=candidateIndex
        var activeEsmSendIndex=esmSendIndex
        if(!esmPreChecked && !isLocalOnly && isEasyMode && customRelayInput.isEmpty() && !stopping.get()){
            val esmRelaysSnapshot=RelayRecovery.esmRelays.toSet()
            val probeDeadlineNs=System.nanoTime()+java.util.concurrent.TimeUnit.MILLISECONDS.toNanos(RelayRecovery.ESM_QUICK_PROBE_TIMEOUT_MS)
            if(action=="receive" && receiveCandidates.size>1){
                while(activeCandidateIndex+1<receiveCandidates.size && receiveCandidates[activeCandidateIndex] in esmRelaysSnapshot){
                    check(!stopping.get()){"Stopped"}
                    if(System.nanoTime()>=probeDeadlineNs)break
                    if(RelayRecovery.quickProbeEsmRelay(receiveCandidates[activeCandidateIndex],stopped={stopping.get()},deadlineNs=probeDeadlineNs))break
                    val prev=receiveCandidates[activeCandidateIndex]
                    activeCandidateIndex++
                    val next=receiveCandidates[activeCandidateIndex]
                    log("EasySendMe relay $prev did not respond quickly; checking $next…")
                }
            } else if(action=="send" && esmSendCandidates.size>1){
                while(activeEsmSendIndex+1<esmSendCandidates.size && esmSendCandidates[activeEsmSendIndex] in esmRelaysSnapshot){
                    check(!stopping.get()){"Stopped"}
                    if(System.nanoTime()>=probeDeadlineNs)break
                    if(RelayRecovery.quickProbeEsmRelay(esmSendCandidates[activeEsmSendIndex],stopped={stopping.get()},deadlineNs=probeDeadlineNs))break
                    val prev=esmSendCandidates[activeEsmSendIndex]
                    activeEsmSendIndex++
                    val next=esmSendCandidates[activeEsmSendIndex]
                    log("EasySendMe relay $prev did not respond quickly; trying $next…")
                }
            }
        }
        val relay=if(isLocalOnly) "" else customRelayInput.ifEmpty {
            directPeerRelay ?: when {
                action=="receive" -> receiveCandidates.getOrElse(activeCandidateIndex){ RelayRecovery.relay(code) }
                esmSendCandidates.isNotEmpty() -> esmSendCandidates.getOrElse(activeEsmSendIndex){ RelayRecovery.relay(code) }
                else -> RelayRecovery.relay(code)
            }
        }
        val relayHint=RelayDns.parseEndpoint(relay)?.first ?: initialRelayHint
        val attemptId=c.getString("id")
        val attemptReceipt by lazy { CrocBatchReview.receipt(this,attemptId) }
        var output=File(filesDir,"received/$attemptId").apply{mkdirs()}
        if(action=="receive"){synchronized(this){state.put("output",output.absolutePath)};persist()}
        val sendText=if(action=="send")text ?: c.optString("text").takeIf{it.isNotEmpty()} else null
        var direct=action=="receive" && c.optString("mode")=="Croc" && isDirectCrocEligible(c,output)
        val downloadMap=if(action=="receive" && c.optString("mode")=="Croc" && android.os.Build.VERSION.SDK_INT>=29)
            File(cacheDir,"croc-downloads-${c.getString("id")}.json") else null
        val relayHost=RelayDns.parseEndpoint(relay)?.first ?: relay
        synchronized(this){
            state.put("relayHost",relayHost)
            if(directHotspotRelay!=null){
                state.put("directLinkKind","hotspot")
            } else if(directLanEndpoint!=null || isLocalOnly){
                state.put("directLinkKind","offline_lan")
            } else {
                state.remove("directLinkKind")
            }
            if(directPeerRelay!=null || isLocalOnly){
                state.remove("customRelay");state.remove("customRelayJoined")
                state.remove("publicRelay");state.remove("publicRelayJoined")
                state.put("route","direct")
            } else if(c.optString("mode")=="Croc" && customRelayInput.isNotEmpty()){
                state.put("customRelay",customRelayInput).put("customRelayJoined",false)
                state.remove("publicRelay");state.remove("publicRelayJoined")
            } else if(c.optString("mode")=="Croc"){
                state.remove("customRelay");state.remove("customRelayJoined")
                state.put("publicRelay",relay).put("publicRelayJoined",false)
            } else {
                clearRelayTrackingLocked()
            }
        }
        val allowDohForRelay=customRelayInput.isEmpty() || !RelayDns.isLikelyLocalHostname(relayHost)
        val resolvedRelay=if(isLocalOnly) "" else preResolvedRelay ?: if(RelayDns.needsDnsLookup(relayHost)){
            synchronized(this){state.put("phase","Resolving relay DNS").put("message","Looking up Croc relay $relayHost…")};persist()
            RelayDns.resolveEndpoint(relay,stopped={stopping.get()},allowDoh=allowDohForRelay){
                synchronized(this){
                    state.put("phase","Resolving relay DNS (DoH)")
                        .put("message","Local DNS timed out; resolving $relayHost via DoH (1.1.1.1 / 8.8.8.8)…")
                };persist()
            }.also{
                synchronized(this){
                    if(state.optString("phase").startsWith("Resolving relay DNS")){
                        state.put("phase","Connecting to relay").put("message","")
                    }
                };persist()
            }
        } else {
            RelayDns.resolveEndpoint(relay,stopped={stopping.get()},allowDoh=allowDohForRelay)
        }
        check(!stopping.get()){"Stopped"}
        if(resolvedRelay.isNotEmpty() && !triedResolved.add(resolvedRelay)){
            triedResolved.clear()
            triedResolved.add(resolvedRelay)
        }
        val args=CrocCommand.baseArgs(File(applicationInfo.nativeLibraryDir,"libcroc.so").absolutePath,resolvedRelay,relayPassword,localOnly=isLocalOnly)
        if(c.optBoolean("confirmSas") && !(action=="send" && c.optString("mode")=="Croc" && c.optBoolean("browserSend")))args.add("--confirm")
        if(action=="send") {
            args.add("send")
            if(c.optString("mode")=="Croc" && !c.optBoolean("browserSend") && !isLocalOnly) {
                args.addAll(CrocRoutePreference.fromStored(c.optString("crocRoutePreference")).fileArguments)
            }
            // Croc reads piped text from DATABEAM_CROC_TEXT_FILE so stdin remains
            // dedicated to DATABEAM_CROC_SAS_GATE on both file and text transfers.
            if(sendText!=null) args.addAll(listOf("--text","-")) else {
                args.add("--");val paths=c.getJSONArray("paths")
                for(i in 0 until paths.length())args.add(paths.getString(i))
            }
        } else {
            if(directPeerRelay!=null) args.add("--no-local")
            args.addAll(listOf("--out",output.absolutePath))
            if(c.optString("mode")=="Croc") {
                val pakeMode=c.optString("pakeMode")
                if(pakeMode=="pq" || pakeMode=="spake2") args.addAll(listOf("--pake",pakeMode))
                val original=c.optString("receiveCode",code)
                require(original==code || crocReceipt(c).isFile){"Use the original Croc code to resume this transfer."}
                c.put("receiveCode",original);synchronized(this){state.put("receiveCode",original)};persist()
                // This directory is private working storage for this one session.
                // --yes does not answer Croc's separate resume question. Public
                // destination conflicts remain protected by Storage.publishDownloads.
                args.add("--overwrite")
            }
        }
        runCatching {
            cacheDir.listFiles { _, name -> name.startsWith("croc-text-") && name.endsWith(".txt") }
                ?.forEach { it.delete() }
        }
        var connectionWaitMs=connectionTimeoutMs()
        val localVpnEnv=if(synchronized(this){state.optBoolean("vpnDetected")}) "1" else "0"
        val allowPeerVpnWait=AppSettings.connectionDelayMode(this)!=ConnectionDelayMode.SEVEN_SEC
        val allowPeerVpnEnv=if(allowPeerVpnWait) "1" else "0"
        synchronized(this){state.put("connectionWaitMs",maxOf(state.optLong("connectionWaitMs",connectionWaitMs),connectionWaitMs))}
        val textFile=if(sendText!=null) File(cacheDir,"croc-text-${attemptId}.txt").apply{writeText(sendText,Charsets.UTF_8)} else null
        val builder:ProcessBuilder
        try {
            val command=listOf("/system/bin/sh","-c","echo DATABEAM_CHILD_PID=$$; exec \"$@\"","databeam-croc")+args
            builder=ProcessBuilder(command).directory(output)
            CrocCommand.applyBaseEnvironment(builder.environment(),code,relayPassword,filesDir,cacheDir)
            builder.environment().putAll(mapOf("DATABEAM_CROC_SAS_GATE" to "1","DATABEAM_CROC_RECONNECT_TIMEOUT_MS" to connectionWaitMs.toString(),"DATABEAM_LOCAL_VPN" to localVpnEnv,"DATABEAM_ALLOW_PEER_VPN_WAIT" to allowPeerVpnEnv))
            LocalWifiHandoff.localMulticastInterfaces().takeIf{it.isNotEmpty()}?.let{
                builder.environment()["DATABEAM_ANDROID_LOCAL_IFACES"]=it
            }
            localRelayPass?.let{builder.environment()["DATABEAM_CROC_LOCAL_RELAY_PASS"]=it}
            textFile?.let{builder.environment()["DATABEAM_CROC_TEXT_FILE"]=it.absolutePath}
            if(c.optString("mode")=="Croc" && !c.optBoolean("browserSend") && c.optBoolean("confirmSas")){
                c.optString("crocSasResumeToken").takeIf{it.matches(SAS_TOKEN_HEX_REGEX)}?.let{
                    builder.environment()["DATABEAM_CROC_SAS_RESUME_TOKEN"]=it.lowercase()
                }
            }
            if(c.optString("mode")=="Croc"){
                if(action=="send" && sendText==null)builder.environment()["DATABEAM_CROC_FILE_DIGEST"]="1"
                if(action=="receive"){
                    CrocBatchReview.clearDraft(attemptReceipt)
                    builder.environment()["DATABEAM_CROC_RECEIPT"]=attemptReceipt.absolutePath
                    builder.environment()["DATABEAM_CROC_OFFER_GATE"]="1"
                    downloadMap?.let{builder.environment()["DATABEAM_CROC_DOWNLOAD_MAP"]=it.absolutePath}
                    if(c.optString("receiveCode")!=code)builder.environment()["DATABEAM_CROC_REPLACEMENT_CODE"]="1"
                    if(reviewCrocChanges)builder.environment()["DATABEAM_CROC_REVIEW"]="1"
                }
            }
            if(action=="send" && c.optBoolean("referencedSources")){
                builder.environment()["DATABEAM_ANDROID_SOURCE_ROOT"]=c.getString("sourceRoot")
                c.optString("crocSourceBroker").takeIf(String::isNotEmpty)?.let{
                    builder.environment()["DATABEAM_ANDROID_SOURCE_BROKER"]=it
                }
            }
            if(action=="send" && code.isNotEmpty() && code==lastCrocRoomCode) {
                // Give the Croc relay's 1s waiting-room ticker time to evict the just-stopped sender.
                while(!stopping.get() && SystemClock.elapsedRealtime()-lastCrocRoomStoppedAtMs<CROC_SAME_CODE_COOLDOWN_MS) {
                    Thread.sleep(50)
                }
                check(!stopping.get()){"Stopped"}
            }
        } catch(error:Throwable) {
            textFile?.delete();downloadMap?.delete()
            throw error
        }
        val effectiveDeadlineRef=java.util.concurrent.atomic.AtomicReference<Long?>(
            deadline ?: if(action=="receive" && (c.optString("mode")=="Croc" || isEasyCrocLookup))
                SystemClock.elapsedRealtime()+connectionWaitMs else null
        )
        val p=try{builder.start()}catch(error:Throwable){textFile?.delete();downloadMap?.delete();throw error}
        process=p;if(stopping.get())p.destroy()
        pausedNetworkLost=false
        captureNetworkBaseline()
        val waitingForSender=AtomicBoolean(true)
        val peerJoined=AtomicBoolean(false)
        val switchingRelay=AtomicBoolean(false)
        val switchScheduled=AtomicBoolean(false)
        val resumeTimedOut=AtomicBoolean(false)
        val timeoutMessage=java.util.concurrent.atomic.AtomicReference<String?>(null)
        val payloadStarted=AtomicBoolean(false)
        val explicitRoute=AtomicBoolean(false)
        val terminalPhase=AtomicBoolean(false)
        val networkFastFailed=AtomicBoolean(false)
        val attemptLastDone=AtomicLong(-1L)
        val attemptProgressAtMs=AtomicLong(SystemClock.elapsedRealtime())
        val attemptNetSeq=AtomicLong(networkChangeSeq.get())
        val networkChangedAtMs=AtomicLong(0L)
        val watchdog=Runnable{
            val retainedPaused=synchronized(this){state.optBoolean("connectionRetained") && state.optString("status")=="paused"}
            if(!retainedPaused && waitingForSender.compareAndSet(true,false) && p.isAlive && !stopping.get()){
                val reason=synchronized(this){timeoutReason(c.optString("mode"),state.optString("phase"),state.optString("message"),false,relayHint,isEasyCrocLookup)}
                timeoutMessage.set(reason)
                resumeTimedOut.set(true)
                p.destroy()
            }
        }
        val esmProbeEligible = action == "receive" &&
            c.optString("mode") == "Croc" &&
            c.optBoolean("allowEsmProbe") &&
            !resumingCroc &&
            !isLocalOnly &&
            directPeerRelay == null &&
            customRelayInput.isEmpty() &&
            !crocReceipt(c).isFile &&
            synchronized(this) { state.optLong("done") == 0L } &&
            CrocResumeTimeout.canProbeEsmFallback(code, RelayRecovery.esmRelays)
        val waitOwner = java.util.concurrent.atomic.AtomicReference("waiting")
        val esmProbeAttempted = AtomicBoolean(esmFallbackTried)
        val esmProbeCancel = AtomicBoolean(false)
        val switchingForEsmFallback = AtomicBoolean(false)
        val esmProbeSasError = java.util.concurrent.atomic.AtomicReference<String?>(null)
        val esmProbeThreadRef = java.util.concurrent.atomic.AtomicReference<Thread?>(null)
        val nextRotationTarget=java.util.concurrent.atomic.AtomicReference<Pair<Int,String>?>(null)
        fun cancelActiveEsmProbe(){
            esmProbeCancel.set(true)
            activeProbeProcess?.destroy()
            activeProbeSasLatch?.countDown()
        }
        val switchRelayRunnable=Runnable{
            val retainedPaused=synchronized(this){state.optBoolean("connectionRetained") && state.optString("status")=="paused"}
            val target=nextRotationTarget.get()
            val curDeadline=effectiveDeadlineRef.get()
            if(!retainedPaused && target!=null && !peerJoined.get() && !stopping.get() && p.isAlive && receiveCandidates.size>1 && rotationHops<CrocResumeTimeout.MAX_RELAY_ROTATION_HOPS && (curDeadline==null || SystemClock.elapsedRealtime()<curDeadline) && waitOwner.compareAndSet("waiting","rotate") && switchingRelay.compareAndSet(false,true)){
                waitingForSender.set(false)
                main.removeCallbacks(watchdog)
                log("No sender waiting on $relay yet; checking compatible relay ${receiveCandidates[target.first]}…")
                p.destroyForcibly()
            }
        }
        activeCrocWatchdog=watchdog
        activeSwitchRelayRunnable=switchRelayRunnable
        var attemptDeadline=deadline
        effectiveDeadlineRef.get()?.let{main.postDelayed(watchdog,(it-SystemClock.elapsedRealtime()).coerceAtLeast(0L))}
        val sasRejected=AtomicBoolean(false)
        val errors=StringBuffer()
        val storageError=java.util.concurrent.atomic.AtomicReference<String?>(null)
        val switchedReadyToSave=AtomicBoolean(false)
        val networkWatchRunnable = object : Runnable {
            override fun run() {
                if (process !== p || !p.isAlive || stopping.get()) return
                val now = SystemClock.elapsedRealtime()
                val curSeq = networkChangeSeq.get()
                if (payloadStarted.get()) {
                    if (curSeq != attemptNetSeq.getAndSet(curSeq)) {
                        networkChangedAtMs.compareAndSet(0L, now)
                    }
                    val (route, retained) = synchronized(this@TransferService) {
                        state.optString("route").takeIf { it.isNotEmpty() } to state.optBoolean("connectionRetained")
                    }
                    val changedAt = networkChangedAtMs.get().takeIf { it > 0L }
                    if (CrocResumeTimeout.shouldFastFailCrocOnNetworkChange(
                            mode = c.optString("mode"),
                            payloadStarted = true,
                            route = route,
                            terminalPhase = terminalPhase.get(),
                            hasActivePrompt = partialLatch != null || sasLatch != null,
                            connectionRetained = retained,
                            networkChangedAtMs = changedAt,
                            lastProgressAtMs = attemptProgressAtMs.get(),
                            nowMs = now,
                        )
                    ) {
                        networkFastFailed.set(true)
                        p.destroy()
                        return
                    }
                } else {
                    attemptNetSeq.set(curSeq)
                }
                main.postDelayed(this, 500L)
            }
        }
        if (c.optString("mode") == "Croc") {
            main.postDelayed(networkWatchRunnable, 500L)
        }
        var findPartial=!resumingCroc
        var discardProbeAfterExit=false
        var reconnectingMidTransfer=false
        var previousObservedPhase:String?=null
        fun rescheduleWatchdog(bound:Long?,reconnecting:Boolean){
            val baseDelay=if(reconnecting) connectionWaitMs+1_000L else connectionWaitMs
            val delay=if(bound!=null && !reconnecting) minOf(baseDelay,(bound-SystemClock.elapsedRealtime()).coerceAtLeast(0L)) else baseDelay
            main.removeCallbacks(watchdog)
            main.postDelayed(watchdog,delay)
        }
        fun markPayloadStarted(nowMs:Long=SystemClock.elapsedRealtime()){
            if(payloadStarted.compareAndSet(false,true)){
                attemptProgressAtMs.set(nowMs)
                attemptNetSeq.set(networkChangeSeq.get())
                networkChangedAtMs.set(0L)
            }
        }
        fun applyCrocRoute(routeValue:String,explicit:Boolean){
            val effective=if(directPeerRelay!=null || isLocalOnly) "direct" else routeValue
            synchronized(this){
                state.put("route",effective)
                if(effective=="direct"){state.put("customRelayJoined",false);state.put("publicRelayJoined",false)}
            }
            if(explicit || directPeerRelay!=null || isLocalOnly)explicitRoute.set(true)
            persistObserveThrottled()
        }
        fun retryWithRefreshedPublicRelays():String? {
            if(!allowRecovery || action=="send" || customRelayInput.isNotEmpty() || directPeerRelay!=null || isLocalOnly || peerJoined.get() || payloadStarted.get() || stopping.get()) return null
            val (newIdx,nextRelay,newResolved)=tryRefreshPublicRelaysAndPickNewCandidate(code,receiveCandidates,triedResolved,resolvedRelay,isEasyMode) ?: return null
            log("Updated public relay directory; checking compatible relay $nextRelay…")
            return crocAttempt(
                c,action,text,allowRecovery=false,
                deadline=SystemClock.elapsedRealtime()+connectionTimeoutMs(),
                candidateIndex=newIdx,rotationHops=rotationHops+1,
                preResolvedRelay=newResolved,triedResolved=triedResolved,
                lastResolved=resolvedRelay,candidatesFailed=0,
                failedResolved=failedResolved,eofRetries=eofRetries,esmPreChecked=true,
            )
        }
        fun abortOffer() {
            runCatching { p.outputStream.use { it.write("abort\n".toByteArray()) } }
            p.destroy()
        }
        fun observe(line:String) {
            val managedReceive=action=="receive" && c.optString("mode")=="Croc"
            val parsedPhase=ProgressEvents.crocPhase(line)
            if(!peerJoined.get()) {
                if(CrocResumeTimeout.isPeerJoinedSignal(line,parsedPhase)){
                    waitOwner.compareAndSet("waiting","peer")
                    peerJoined.set(true)
                    cancelActiveEsmProbe()
                    main.removeCallbacks(switchRelayRunnable)
                } else if(CrocResumeTimeout.isWaitingForSenderPhase(parsedPhase) &&
                    ((receiveCandidates.size>1 && rotationHops<CrocResumeTimeout.MAX_RELAY_ROTATION_HOPS) ||
                        (esmProbeEligible && !esmProbeAttempted.get() && activeCandidateIndex==0)) &&
                    switchScheduled.compareAndSet(false,true)
                ){
                    val remaining=effectiveDeadlineRef.get()?.let{it-SystemClock.elapsedRealtime()}
                    val fallbackDelay=if(connectionWaitMs>=CrocResumeTimeout.VPN_TIMEOUT_MS)
                        CrocResumeTimeout.VPN_RELAY_SWITCH_DELAY_MS
                    else minOf(CrocResumeTimeout.RELAY_SWITCH_DELAY_MS,(connectionWaitMs-1_000L).coerceAtLeast(1_000L))
                    val switchDelay=if(receiveCandidates.size>1)
                        CrocResumeTimeout.relaySwitchDelayMs(connectionWaitMs,remaining)
                    else fallbackDelay
                    if(switchDelay!=null){
                        val targetElapsedMs=SystemClock.elapsedRealtime()+switchDelay
                        val triedSnapshot=triedResolved.toSet()
                        val failedSnapshot=failedResolved
                        val shouldProbeHere=esmProbeEligible && !esmProbeAttempted.get() && activeCandidateIndex==0
                        val checker=Thread({
                            val target=if(receiveCandidates.size>1){
                                CrocResumeTimeout.nextDistinctRelayCandidate(
                                    candidates=receiveCandidates,
                                    currentIndex=activeCandidateIndex,
                                    triedResolved=triedSnapshot,
                                    lastResolved=resolvedRelay,
                                    resolve={endpoint->RelayDns.resolveEndpoint(endpoint,stopped={stopping.get() || peerJoined.get() || !p.isAlive})},
                                    failedResolved=failedSnapshot,
                                )
                            } else null
                            if(target!=null){
                                nextRotationTarget.set(target)
                            }
                            val waitMs=(targetElapsedMs-SystemClock.elapsedRealtime()).coerceAtLeast(0L)
                            if(shouldProbeHere){
                                var slept=0L
                                while(slept<waitMs && !stopping.get() && !peerJoined.get() && !esmProbeCancel.get() && p.isAlive){
                                    val step=minOf(50L,waitMs-slept)
                                    Thread.sleep(step)
                                    slept+=step
                                }
                                val retainedPausedBefore=synchronized(this){state.optBoolean("connectionRetained") && state.optString("status")=="paused"}
                                if(!retainedPausedBefore && !stopping.get() && !peerJoined.get() && !esmProbeCancel.get() && waitOwner.get()=="waiting" && p.isAlive && esmProbeAttempted.compareAndSet(false,true)){
                                    main.removeCallbacks(watchdog)
                                    val probeStarted=SystemClock.elapsedRealtime()
                                    val outcome=probeEsmFallbackTicket(c,code,peerJoined,esmProbeCancel){p.isAlive}
                                    val retainedPausedAfter=synchronized(this){state.optBoolean("connectionRetained") && state.optString("status")=="paused"}
                                    when(outcome){
                                        is EsmProbeResult.Found->{
                                            val canTake = !retainedPausedAfter && !stopping.get() && waitOwner.compareAndSet("waiting","esm")
                                            if(canTake){
                                                esmFallbackMatch=outcome.esmCode to outcome.ticket
                                                switchingForEsmFallback.set(true)
                                                main.removeCallbacks(watchdog)
                                                if(p.isAlive) p.destroyForcibly()
                                                return@Thread
                                            }
                                        }
                                        is EsmProbeResult.SasRejected->{
                                            val canTake = !retainedPausedAfter && !stopping.get() && waitOwner.compareAndSet("waiting","esm_sas")
                                            if(canTake){
                                                esmProbeSasError.set(outcome.message)
                                                main.removeCallbacks(watchdog)
                                                if(p.isAlive) p.destroyForcibly()
                                                return@Thread
                                            }
                                        }
                                        EsmProbeResult.Miss->{
                                            val probeElapsed=(SystemClock.elapsedRealtime()-probeStarted).coerceAtLeast(0L)
                                            val extended=effectiveDeadlineRef.updateAndGet{cur->cur?.plus(probeElapsed)}
                                            attemptDeadline=attemptDeadline?.plus(probeElapsed) ?: extended
                                            if(!retainedPausedAfter && !stopping.get() && waitOwner.get()=="waiting" && p.isAlive){
                                                (attemptDeadline ?: extended)?.let{rescheduleWatchdog(it,reconnectingMidTransfer)}
                                            }
                                        }
                                    }
                                }
                                val retainedPausedFinal=synchronized(this){state.optBoolean("connectionRetained") && state.optString("status")=="paused"}
                                if(target!=null && !retainedPausedFinal && !peerJoined.get() && !stopping.get() && waitOwner.get()=="waiting" && p.isAlive){
                                    main.post(switchRelayRunnable)
                                }
                            } else if(target!=null && !peerJoined.get() && !stopping.get() && p.isAlive){
                                main.postDelayed(switchRelayRunnable,waitMs)
                            }
                        },"croc-relay-candidate-check").apply{isDaemon=true;start()}
                        esmProbeThreadRef.set(checker)
                    }
                }
            }
            if(managedReceive && line.contains("Retrying securely",ignoreCase=true)){
                reconnectingMidTransfer=true
                previousObservedPhase=null
            }
            when(CrocResumeTimeout.evaluateHandshakeWatchdog(managedReceive,isEasyCrocLookup,line,parsedPhase,previousObservedPhase)){
                CrocResumeTimeout.WatchdogAction.STOP->{
                    reconnectingMidTransfer=false
                    waitingForSender.set(false)
                    main.removeCallbacks(watchdog)
                }
                CrocResumeTimeout.WatchdogAction.RESET_IDLE->{
                    val curDeadline=effectiveDeadlineRef.get()
                    waitingForSender.set(true)
                    if(curDeadline!=null)rescheduleWatchdog(attemptDeadline ?: curDeadline,reconnectingMidTransfer)
                    else main.removeCallbacks(watchdog)
                }
                CrocResumeTimeout.WatchdogAction.NONE->{}
            }
            if(parsedPhase!=null)previousObservedPhase=parsedPhase
            if(isEasyCrocLookup){
                parsedPhase?.let{phase->
                    synchronized(this){state.put("phase",phase).put("message","Getting ticket through Croc · $phase")};persist()
                }
            }
            if(line.startsWith("DATABEAM_PEER_VPN_V1 ")){
                val peerVpn=line.substringAfter(' ').trim()=="1"
                val allowWait=AppSettings.connectionDelayMode(this)!=ConnectionDelayMode.SEVEN_SEC
                synchronized(this){
                    state.put("peerVpnDetected",peerVpn)
                    if(peerVpn && allowWait){
                        connectionWaitMs=maxOf(connectionWaitMs,CrocResumeTimeout.VPN_TIMEOUT_MS)
                        state.put("connectionWaitMs",maxOf(state.optLong("connectionWaitMs",7_000L),CrocResumeTimeout.VPN_TIMEOUT_MS))
                    }
                }
                if(peerVpn && allowWait){
                    val targetDeadline=SystemClock.elapsedRealtime()+CrocResumeTimeout.VPN_TIMEOUT_MS
                    val extended=effectiveDeadlineRef.updateAndGet{cur->cur?.let{maxOf(it,targetDeadline)}}
                    attemptDeadline=attemptDeadline?.let{maxOf(it,targetDeadline)} ?: extended
                    if(waitingForSender.get() && extended!=null)rescheduleWatchdog(attemptDeadline ?: extended,reconnectingMidTransfer)
                }
                persist(sync=false)
                return
            }
            if(line.startsWith("DATABEAM_SAS_RESUME_TOKEN_V1 ")){
                if(c.optString("mode")=="Croc" && !c.optBoolean("browserSend") && c.optBoolean("confirmSas")){
                    val token=line.substringAfter(' ').trim().lowercase()
                    if(token.matches(SAS_TOKEN_HEX_REGEX)){
                        synchronized(this){state.put("crocSasResumeToken",token)}
                        checkpointCroc()
                    }
                }
                return
            }
            if(line.startsWith("DATABEAM_SAS_V1 ")){
                cancelActiveEsmProbe()
                esmProbeThreadRef.get()?.join(5_000L)
                val event=runCatching{JSONObject(line.substringAfter(' ').trim())}.getOrNull() ?: return
                val words=event.optJSONArray("words") ?: return
                if(words.length()<2)return
                val prompt=JSONObject()
                    .put("w0",words.optString(0))
                    .put("w1",words.optString(1))
                    .put("session",event.optString("session"))
                val latch=java.util.concurrent.CountDownLatch(1)
                sasDecision=null
                sasLatch=latch
                awaitPromptDecision(p,"crocSasPrompt",prompt,"Verify 2FA code words","Compare the two code words on both devices",latch){sasLatch=null}
                if(!p.isAlive && !stopping.get())return
                val approved=!stopping.get() && sasDecision=="approve"
                if(approved){
                    runCatching{
                        p.outputStream.write("y\n".toByteArray(Charsets.UTF_8))
                        p.outputStream.flush()
                    }.onFailure{if(!stopping.get())log("Could not deliver SAS approval: ${it.message}")}
                } else {
                    sasRejected.set(true)
                    runCatching{
                        p.outputStream.write("n\n".toByteArray(Charsets.UTF_8))
                        p.outputStream.flush()
                    }
                    if(stopping.get())p.destroy()
                }
                return
            }
            if(managedReceive && line.startsWith("DATABEAM_REVIEW_V1 ")){
                terminalPhase.set(true)
                val token=line.substringAfter(' ').trim()
                check(CrocBatchReview.read(this,c.getString("id"),token)!=null){"Could not read the updated Croc file list"}
                synchronized(this){state.put("crocReview",token).put("phase","Review updated files").put("message","")}
                persist()
                return
            }
            if(managedReceive && line.startsWith("DATABEAM_RESET_V1 ")){
                val token=line.substringAfter(' ').trim()
                val revision=JSONObject(File(crocReceipt(c).path+".revision").readText())
                check(token.matches(Regex("[0-9a-f]{32}")) && token==revision.getString("id")){"The saved Croc update changed"}
                val isDirect=synchronized(this){
                    state.remove("crocReview")
                    state.put("phase","Updating partial files")
                    state.optBoolean("crocDirect")
                }
                checkpointCroc(force=true,wait=true)
                if(isDirect){
                    val wrapper=synchronized(this){state.getString("crocWrapper")}
                    val rows=synchronized(this){JSONObject(state.getJSONObject("crocPending").toString())}
                    CrocDownloads.resetRevision(this,wrapper,rows,revision){
                        checkpointJsonCopy("crocPending",rows,durable=true)
                    }
                    checkpointJsonCopy("crocPending",rows,durable=true)
                }
                p.outputStream.write("reset $token\n".toByteArray(Charsets.UTF_8))
                p.outputStream.flush()
                return
            }
            if(managedReceive && line.startsWith("DATABEAM_OFFER_V1 ")){
                val offer=JSONObject(attemptReceipt.readText())
                val names=offer.getJSONArray("entries")
                synchronized(this){
                    state.remove("crocReview")
                    state.put("total",offer.getLong("total")).put("phase","Checking saved files")
                        .put("payloadNames",JSONArray((0 until names.length()).map{names.getJSONObject(it).getString("path")}))
                }
                var gateCommand="ready\n"
                if(findPartial){
                    findPartial=false
                    val matched=TransferCleanup.matchingPartialCroc(this,offer,attemptId,code)
                    if(matched!=null){
                        val (oldEntry,savedBytes)=matched
                        val prompt=JSONObject()
                            .put("summary",TransferCleanup.receiveWrapper(oldEntry).ifBlank{
                                oldEntry.optJSONArray("payloadNames")?.optString(0).orEmpty().ifBlank{
                                    offer.optString("wrapper").ifBlank{"Croc receive"}
                                }
                            })
                            .put("total",offer.getLong("total"))
                            .put("saved",savedBytes)
                            .put("readyToSave",oldEntry.optBoolean("crocReadyToSave"))
                            .put("updatedAt",oldEntry.optLong("updatedAt"))
                        val latch=java.util.concurrent.CountDownLatch(1)
                        partialDecision=null
                        partialLatch=latch
                        awaitPromptDecision(p,"crocPartialPrompt",prompt,"Matching partial download found","",latch){partialLatch=null}
                        if(!p.isAlive && !stopping.get())return
                        val decision=if(stopping.get())"cancel" else (partialDecision ?: "cancel")
                        if(decision=="cancel"){
                            cancelledPartialPrompt=true
                            discardProbeAfterExit=true
                            abortOffer()
                            return
                        }
                        if(decision=="continue"){
                            val oldId=oldEntry.getString("id")
                            val oldOutput=File(filesDir,"received/$oldId").apply{mkdirs()}
                            discardProbeAfterExit=true
                            synchronized(this){
                                for(key in listOf("saveFolder","saveFolderLabel","crocWrapper","crocDirect","crocStaged","crocPending","crocReadyToSave","crocUnwrapPending","crocMoveTargets","published","publishedDirectories","done")){
                                    c.remove(key);state.remove(key)
                                    if(oldEntry.has(key)){
                                        val rawVal=oldEntry.get(key)
                                        val copyForC=if(rawVal is JSONObject)JSONObject(rawVal.toString()) else rawVal
                                        val copyForState=if(rawVal is JSONObject)JSONObject(rawVal.toString()) else rawVal
                                        c.put(key,copyForC);state.put(key,copyForState)
                                    }
                                }
                                val oldRecvCode=oldEntry.optString("receiveCode",code)
                                if(oldEntry.optBoolean("crocReadyToSave") && oldEntry.has("unwrapCroc")){
                                    val unwrap=oldEntry.getBoolean("unwrapCroc")
                                    c.put("unwrapCroc",unwrap);state.put("unwrapCroc",unwrap)
                                }
                                c.put("id",oldId).put("receiveCode",oldRecvCode)
                                state.put("id",oldId).put("receiveCode",oldRecvCode)
                                    .put("output",oldOutput.absolutePath)
                                    .put("saveFolder",oldEntry.optString("saveFolder"))
                                    .put("saveFolderLabel",oldEntry.optString("saveFolderLabel"))
                            }
                            checkpointCroc(force=true,wait=true)
                            if(oldEntry.optBoolean("crocReadyToSave")){
                                switchedReadyToSave.set(true)
                                abortOffer()
                                return
                            }
                            output=oldOutput
                            direct=isDirectCrocEligible(c,output)
                            gateCommand="switch ${output.absolutePath}\n"
                        }
                    }
                }
                val rows=synchronized(this){state.optJSONObject("crocPending")?.let{JSONObject(it.toString())} ?: JSONObject()}
                val saveFolder=c.optString("saveFolder")
                fun checkStorage(useDirect:Boolean):Boolean {
                    val problem=StorageSpace.crocReceiveProblem(this,offer,output,rows,saveFolder,useDirect) ?: return true
                    storageError.compareAndSet(null,problem)
                    abortOffer()
                    return false
                }
                if(!checkStorage(direct))return
                if(direct && downloadMap!=null){
                    val (previouslyDirect,existingWrapper)=synchronized(this){state.optBoolean("crocDirect") to state.optString("crocWrapper")}
                    val paths=try{
                        val wrapper=existingWrapper.ifBlank{CrocDownloads.reserve(this,offer.getString("wrapper"))}
                        synchronized(this){state.put("crocDirect",true).put("crocWrapper",wrapper).put("crocPending",JSONObject(rows.toString()))}
                        checkpointCroc(force=true,wait=true)
                        val prepared=CrocDownloads.prepare(this,offer,wrapper,rows,{stopping.get()}){
                            checkpointJsonCopy("crocPending",rows,durable=true)
                        }
                        checkpointJsonCopy("crocPending",rows,durable=true)
                        prepared
                    }catch(error:Exception){
                        if(previouslyDirect || stopping.get())throw error
                        val wrapper=synchronized(this){state.optString("crocWrapper")}
                        if(wrapper.isNotEmpty())CrocDownloads.discard(this,wrapper,rows)
                        synchronized(this){
                            state.put("crocStaged",true)
                            state.remove("crocDirect");state.remove("crocPending");state.remove("crocWrapper")
                        }
                        checkpointCroc(force=true,wait=true)
                        direct=false
                        if(!checkStorage(direct))return
                        log("Croc Downloads fallback: ${error.message}")
                        JSONObject()
                    }
                    downloadMap.writeText(paths.toString())
                } else {
                    downloadMap?.writeText("{}")
                }
                p.outputStream.write(gateCommand.toByteArray(Charsets.UTF_8))
                p.outputStream.flush()
                persist(sync = false);return
            }
            if(line.trim()=="DATABEAM_RELAY_JOINED_V1" && c.optString("mode")=="Croc"){
                synchronized(this){
                    if(customRelayInput.isNotEmpty())state.put("customRelayJoined",true)
                    else state.put("publicRelayJoined",true)
                };persistObserveThrottled();return
            }
            if(c.optString("mode")=="Croc")ProgressEvents.croc(line)?.let{event->
                synchronized(this){
                    event.preparation?.let{sample->state.put("preparing",true).put("phase","Preparing files").put("prepDone",sample.done).put("prepTotal",sample.total).put("prepSpeed",sample.speed);lastSpeedAdvanceMs=SystemClock.elapsedRealtime()}
                    event.speed?.let{if(!state.optBoolean("overallProgress"))state.put("speed",it);lastSpeedAdvanceMs=SystemClock.elapsedRealtime()}
                    if(event.verifying){state.put("preparing",false).put("phase","Verifying files").put("speed",0);terminalPhase.set(true)}
                    event.transfer?.let{sample->
                        val nowMs=SystemClock.elapsedRealtime()
                        markPayloadStarted(nowMs)
                        val completedReceive =
                            action=="receive" &&
                                sample.total>0L &&
                                sample.done==sample.total &&
                                event.filesDone>=event.filesTotal
                        if(sample.done>attemptLastDone.get()){
                            attemptLastDone.set(sample.done)
                            attemptProgressAtMs.set(nowMs)
                            val changedAt=networkChangedAtMs.get()
                            if(changedAt>0L && nowMs-changedAt>=2_000L){
                                networkChangedAtMs.set(0L)
                            }
                            terminalPhase.set(completedReceive)
                        }else if(completedReceive){
                            terminalPhase.set(true)
                        }
                        timing.progress(sample.done,nowMs);timing.save(state);if(!state.has("firstPayloadDone"))state.put("firstPayloadDone",sample.done);state.put("overallProgress",true).put("preparing",false).put("phase","Transferring").put("done",sample.done).put("total",sample.total).put("speed",sample.speed).put("filesDone",event.filesDone).put("filesTotal",event.filesTotal).put("progress","");lastSpeedAdvanceMs=nowMs
                    }
                    if(event.prepared){state.put("preparing",false).put("phase","Waiting for receiver").put("speed",0);state.remove("percent");state.put("progress","")}
                };persistObserveThrottled();return
            }
            if(c.optString("mode")=="EasySendMe" && action=="send" && ProgressEvents.croc(line)?.prepared==true){
                synchronized(this){if(state.optString("phase")!="Transferring")state.put("preparing",false).put("phase","Waiting for receiver")}
                persistObserveThrottled()
            }
            if(c.optString("mode")=="Croc"){
                if(action=="send" && !isBrowserCrocSend && !isLocalOnly && LocalWifiHandoff.isHostHotspotPeerLine(line)){
                    synchronized(this){state.put("directLinkKind","hotspot")}
                }
                TransferRoute.crocEvent(line)?.let{route->applyCrocRoute(route,explicit=true);return}
                if(!explicitRoute.get())TransferRoute.croc(line)?.let{route->applyCrocRoute(route,explicit=false)}
            }
            if(c.optString("mode")=="Croc")ProgressEvents.crocPhase(line)?.let{phase->synchronized(this){state.put("phase",phase).put("preparing",false)};persistObserveThrottled()}
            else if(c.optString("mode")=="EasySendMe" && action=="receive"){
                ProgressEvents.crocPhase(line)?.takeIf{it!="Transferring"}?.let{phase->
                    synchronized(this){state.put("phase",phase).put("preparing",false)};persistObserveThrottled()
                }
            }
            val percent=crocPercentRegex.find(line)
            if(percent!=null && c.optString("mode")=="Croc" && !line.trimStart().startsWith("Hashing ")){synchronized(this){if(!state.optBoolean("overallProgress"))state.put("preparing",false).put("phase","Transferring").put("percent",percent.groupValues[1].toInt().coerceIn(0,100)).put("progress",percent.groupValues[2])};persistObserveThrottled()}
            if(line=="DATABEAM_VERIFY_V1" || line.contains("Saving files",ignoreCase=true))terminalPhase.set(true)
            if(line.startsWith("Sending (") || line.startsWith("Receiving ("))markPayloadStarted()
            val safeLine=RelayRecovery.redactCrocPassFlag(line)
            synchronized(errors){errors.append(safeLine).append('\n');if(errors.length>16000)errors.delete(0,errors.length-16000)}
            log(safeLine)
        }
        val readFailure=java.util.concurrent.atomic.AtomicReference<Exception?>()
        val err=Thread {
            try{p.errorStream.bufferedReader().useLines{lines->lines.forEach{observe(it)}}}
            catch(error:Exception){if(!stopping.get()){readFailure.compareAndSet(null,error);p.destroy()}}
        }.apply{start()}
        val result=StringBuilder()
        try{p.inputStream.bufferedReader(Charsets.UTF_8).use{reader->
            val first=reader.readLine()
            if(first?.startsWith("DATABEAM_CHILD_PID=")==true)crocPid=first.substringAfter('=').toInt()
            else if(first!=null)error("Croc did not report its process ID")
            // stdout after the wrapper's PID line is the exact received text.
            // Do not normalize line endings, append newlines or parse user text
            // as progress/error events. Croc telemetry is read from stderr.
            val buffer=CharArray(8192)
            while(true){val count=reader.read(buffer);if(count<0)break
                check(result.length+count<=8*1024*1024){"Text exceeds the display limit. Send it as a text file instead."}
                result.append(buffer,0,count)
            }
        }}
        catch(error:Exception){if(!stopping.get())readFailure.compareAndSet(null,error);p.destroy()}
        val exit=try{p.waitFor()}finally{
            val retainedPausedExit=synchronized(this){state.optBoolean("connectionRetained") && state.optString("status")=="paused"}
            val letProbeFinish = !stopping.get() && !peerJoined.get() && !retainedPausedExit && (activeProbePeerJoined?.get() == true)
            if (!letProbeFinish) {
                cancelActiveEsmProbe()
                esmProbeThreadRef.get()?.join(1_500L)
            } else {
                val probeThread = esmProbeThreadRef.get()
                if (probeThread != null) {
                    var nonSasDeadline = SystemClock.elapsedRealtime() + CrocResumeTimeout.ESM_FALLBACK_PROBE_PEER_TIMEOUT_MS + 1_000L
                    while (probeThread.isAlive && !stopping.get() && !peerJoined.get()) {
                        val pausedNow = synchronized(this) { state.optBoolean("connectionRetained") && state.optString("status") == "paused" }
                        if (pausedNow) break
                        if (activeProbeInSas?.get() == true) {
                            nonSasDeadline = SystemClock.elapsedRealtime() + CrocResumeTimeout.ESM_FALLBACK_PROBE_PEER_TIMEOUT_MS + 1_000L
                        } else if (SystemClock.elapsedRealtime() >= nonSasDeadline) {
                            break
                        }
                        probeThread.join(250L)
                    }
                }
            }
            cancelActiveEsmProbe()
            if(action=="send"){lastCrocRoomCode=code;lastCrocRoomStoppedAtMs=SystemClock.elapsedRealtime()}
            waitingForSender.set(false);main.removeCallbacks(watchdog);main.removeCallbacks(switchRelayRunnable);main.removeCallbacks(networkWatchRunnable)
            if(activeCrocWatchdog===watchdog)activeCrocWatchdog=null
            if(activeSwitchRelayRunnable===switchRelayRunnable)activeSwitchRelayRunnable=null
            err.join();runCatching{p.outputStream.close()};textFile?.delete();downloadMap?.delete();process=null;crocPid=null
            // The child owns the probe directory and may read its receipt on reconnect.
            if(discardProbeAfterExit)runCatching{TransferCleanup.discardProbe(this,attemptId)}
                .onFailure{log("Could not discard Croc probe: ${it.message}")}
        }
        if(cancelledPartialPrompt || switchedReadyToSave.get())return ""
        if(pausedNetworkLost) error(CrocResumeTimeout.PAUSED_NETWORK_LOST_MESSAGE)
        if(networkFastFailed.get()) error(CrocResumeTimeout.NETWORK_CHANGE_FAST_FAIL_MESSAGE)
        check(!stopping.get()){"Stopped"}
        if(switchingForEsmFallback.get()){
            esmProbeThreadRef.get()?.join(1_000L)
            return ""
        }
        esmProbeSasError.get()?.let{error(it)}
        if(switchingRelay.get() && !peerJoined.get() && !payloadStarted.get()){
            val target=nextRotationTarget.get()
            val curDeadline=effectiveDeadlineRef.get()
            if(target!=null && receiveCandidates.size>1 && rotationHops<CrocResumeTimeout.MAX_RELAY_ROTATION_HOPS && (curDeadline==null || SystemClock.elapsedRealtime()<curDeadline)){
                return crocAttempt(
                    c,action,text,allowRecovery,curDeadline,target.first,rotationHops+1,target.second,
                    triedResolved,resolvedRelay,candidatesFailed,
                    failedResolved=failedResolved,eofRetries=eofRetries,esmPreChecked=true,
                    esmFallbackTried=esmProbeAttempted.get(),
                )
            }
            resumeTimedOut.set(true)
        }
        if(resumeTimedOut.get() || retainedCrocResumeTimedOut){
            if(!retainedCrocResumeTimedOut)retryWithRefreshedPublicRelays()?.let{return it}
            val reason=timeoutMessage.get() ?: synchronized(this){
                timeoutReason(c.optString("mode"),state.optString("phase"),state.optString("message"),retainedCrocResumeTimedOut,relayHint,isEasyCrocLookup)
            }
            error(reason)
        }
        storageError.get()?.let { error(it) }
        // Croc prints its terminal error to stdout. Successful stdout is
        // payload text; inspect it as an error only after a failed exit.
        if(exit!=0)synchronized(errors){errors.append('\n').append(result.takeLast(16000))}
        readFailure.get()?.let{throw IllegalStateException("Could not read Croc transfer status: ${it.message}",it)}
        if(exit!=0){
            val proxyError=if(directHotspotRelay!=null) LocalWifiHandoff.consumeLastProxyError() else null
            if(proxyError!=null){
                synchronized(this){state.put("crocExit",exit).put("crocFailure",proxyError).put("crocStdoutLength",result.length)}
                log("Croc failure: $proxyError")
                error(proxyError)
            }
            val rawErrors=errors.toString()
            val failure=RelayRecovery.failureMessage(rawErrors,exit,directHotspot=directHotspotRelay!=null,basicProfile=AppSettings.isBasicProfile(this))
            synchronized(this){state.put("crocExit",exit).put("crocFailure",failure).put("crocStdoutLength",result.length)}
            log("Croc failure on $relay (exit=$exit): $failure")
            val sasFailure=sasRejected.get() || RelayRecovery.isSasFailure(rawErrors)
            if(sasFailure)error(if(sasRejected.get())"SAS verification refused" else failure)
            if(!payloadStarted.get() &&
                esmProbeEligible &&
                activeCandidateIndex==0 &&
                !peerJoined.get() &&
                !stopping.get() &&
                !resumeTimedOut.get() &&
                (RelayRecovery.transportError(rawErrors) || RelayRecovery.isDnsFailure(rawErrors)) &&
                esmProbeAttempted.compareAndSet(false,true)
            ) {
                val probeStarted=SystemClock.elapsedRealtime()
                val postExitProbeCancel=AtomicBoolean(false)
                when(val outcome=probeEsmFallbackTicket(c,code,peerJoined,postExitProbeCancel){!stopping.get()}){
                    is EsmProbeResult.Found->{
                        esmFallbackMatch=outcome.esmCode to outcome.ticket
                        return ""
                    }
                    is EsmProbeResult.SasRejected->error(outcome.message)
                    EsmProbeResult.Miss->{
                        val probeElapsed=(SystemClock.elapsedRealtime()-probeStarted).coerceAtLeast(0L)
                        effectiveDeadlineRef.updateAndGet{cur->cur?.plus(probeElapsed)}
                    }
                }
            }
            if(!payloadStarted.get() &&
                action!="send" &&
                customRelayInput.isEmpty() &&
                receiveCandidates.size>1 &&
                rotationHops<CrocResumeTimeout.MAX_RELAY_ROTATION_HOPS &&
                !peerJoined.get() &&
                !stopping.get() &&
                !resumeTimedOut.get() &&
                (RelayRecovery.transportError(rawErrors) || RelayRecovery.isDnsFailure(rawErrors))
            ) {
                val nextFailed=failedResolved+resolvedRelay
                if(nextFailed.size<receiveCandidates.size){
                    val target=CrocResumeTimeout.nextDistinctRelayCandidate(
                        candidates=receiveCandidates,
                        currentIndex=activeCandidateIndex,
                        triedResolved=triedResolved,
                        lastResolved=resolvedRelay,
                        resolve={endpoint->RelayDns.resolveEndpoint(endpoint,stopped={stopping.get()})},
                        failedResolved=nextFailed,
                    )
                    if(target!=null){
                        log("Could not reach $relay; checking compatible relay ${receiveCandidates[target.first]}…")
                        return crocAttempt(
                            c,action,text,allowRecovery,effectiveDeadlineRef.get(),
                            target.first,rotationHops+1,target.second,triedResolved,resolvedRelay,nextFailed.size,
                            failedResolved=nextFailed,eofRetries=eofRetries,esmPreChecked=true,
                            esmFallbackTried=esmProbeAttempted.get(),
                        )
                    }
                }
            }
            if(!resumeTimedOut.get() && RelayRecovery.isReceiveMismatchOrNotFoundFailure(rawErrors)) {
                retryWithRefreshedPublicRelays()?.let{return it}
            }
            if(!payloadStarted.get() &&
                action=="send" &&
                isEasyMode &&
                customRelayInput.isEmpty() &&
                activeEsmSendIndex+1<esmSendCandidates.size &&
                !peerJoined.get() &&
                !stopping.get() &&
                !sendNativeFailed &&
                !resumeTimedOut.get() &&
                (RelayRecovery.transportError(rawErrors) || RelayRecovery.isDnsFailure(rawErrors))
            ) {
                val nextIdx=activeEsmSendIndex+1
                log("Dedicated EasySendMe relay $relay unavailable; falling back to public Croc relay ${esmSendCandidates[nextIdx]}…")
                return crocAttempt(
                    c,action,text,allowRecovery,effectiveDeadlineRef.get(),
                    esmSendIndex=nextIdx,
                    failedResolved=failedResolved,eofRetries=eofRetries,esmPreChecked=true,
                )
            }
            if(!payloadStarted.get() &&
                action=="send" &&
                customRelayInput.isEmpty() &&
                !peerJoined.get() &&
                !stopping.get() &&
                !sendNativeFailed &&
                !resumeTimedOut.get() &&
                eofRetries<2 &&
                rawErrors.lineSequence().any{it.trim().equals("EOF",ignoreCase=true)}
            ) {
                log("Peer disconnected before handshake; reopening room…")
                return crocAttempt(
                    c,action,text,allowRecovery,effectiveDeadlineRef.get(),
                    esmSendIndex=activeEsmSendIndex,
                    failedResolved=failedResolved,eofRetries=eofRetries+1,esmPreChecked=true,
                )
            }
            if(allowRecovery && !resumeTimedOut.get() && !retainedCrocResumeTimedOut && customRelayInput.isEmpty() && directPeerRelay==null && !isLocalOnly && !payloadStarted.get() && !stopping.get() && !sendNativeFailed && RelayRecovery.transportError(rawErrors)) {
                synchronized(this){state.put("relayNotice","Auto troubleshooting Croc public relays…").put("troubleshooting",true)}
                update("running","Auto troubleshooting Croc public relays…")
                val healthy=RelayRecovery.healthy(stopped={stopping.get()})
                check(!stopping.get()){ "Stopped" }
                synchronized(this){state.put("troubleshooting",false)}
                if(healthy.isEmpty()) {
                    val notice="Croc public relays could not be reached from this device. Use Sendme instead and share its ticket with the receiver."
                    synchronized(this){state.put("relayNotice",notice).put("suggestSendme",true)}
                    error(notice)
                }
                if(action!="send") {
                    val notice="Croc public relay for this code is temporarily failing. Other relays are reachable. Ask the sender to generate and share a replacement code, or use Sendme."
                    synchronized(this){state.put("relayNotice",notice)}
                    error(if(isEasyCrocLookup) "$notice\n$TICKET_VERIFICATION_GUIDANCE" else notice)
                }
                val alternate=healthy.firstOrNull{it!=relay}
                if(alternate==null && rawErrors.contains("relay admission rejected",ignoreCase=true)) {
                    val notice="Croc public relay $relay rejected new connections (relay admission rejected), and no alternate public relay responded. Retry shortly or use Sendme."
                    synchronized(this){state.put("relayNotice",notice).put("suggestSendme",true)}
                    error(notice)
                }
                val endpoint=alternate ?: healthy.first()
                val replacement=RelayRecovery.replacement(code,endpoint,c.optString("mode")=="EasySendMe")
                val notice="Earlier code $code is temporarily failing due to a Croc public relay connection problem. Generated a replacement for $endpoint. Share the new code with the receiver."
                c.put("code",replacement).put("randomCode",true)
                val (liveVpn,_,liveWaitMs)=computeBaseWait(synchronized(this){state.optBoolean("peerVpnDetected")})
                NativeBridge.setLocalVpn(liveVpn)
                synchronized(this){state.put("vpnDetected",liveVpn).put("connectionWaitMs",maxOf(state.optLong("connectionWaitMs",liveWaitMs),liveWaitMs)).remove("route");state.put("code",replacement).put("codeRevision",replacement).put("randomCode",true).put("relayNotice",notice)}
                log("Generated replacement Croc code for $endpoint");update("running","Retrying with replacement code…")
                return crocAttempt(c,action,text,false,null,esmPreChecked=true)
            }
            if(isEasyCrocLookup && !payloadStarted.get()){
                error("$failure\n$TICKET_VERIFICATION_GUIDANCE")
            }
            error(failure)
        }
        require(exit==0){RelayRecovery.failureMessage(errors.toString(),exit,directHotspot=directHotspotRelay!=null,basicProfile=AppSettings.isBasicProfile(this))}
        synchronized(this){state.put("output",output.absolutePath)}
        return result.toString()
    }
    @Synchronized private fun log(line:String) {
        // Logcat only (A5): this used to append to state["log"] and persist
        // (serialize + encrypt) the whole state per line, and nothing reads
        // that key. saveState also strips any legacy "log" key.
        android.util.Log.d("TransferService",line)
    }
    private fun update(status:String,message:String,sync:Boolean=true) {
        // Snapshot under the lock; encrypt, commit, record, and notify happen outside it (A6).
        val (snapshot,rev)=synchronized(this){
            state.put("status",status).put("message",message)
            state.toString() to stateRevision.incrementAndGet()
        }
        val parsed=JSONObject(snapshot)
        saveState(this,parsed,sync,rev)
        runCatching{TransferCleanup.record(this,parsed,allowCap=false,expectedSequence=rev)}
        notifyTransfer(message)
    }
    private fun notifyTransfer(message:String) {
        val built=notification(message)
        val extras=built.extras
        val key="${extras.getCharSequence(android.app.Notification.EXTRA_TITLE)}|${extras.getCharSequence(android.app.Notification.EXTRA_SUB_TEXT)}|${extras.getCharSequence(android.app.Notification.EXTRA_TEXT)}"
        if(key==lastNotifiedContent)return
        lastNotifiedContent=key
        getSystemService(NotificationManager::class.java).notify(1,built)
    }
    @Synchronized private fun persist(sync:Boolean=true) {
        saveState(this,state,sync)
    }
    @Volatile private var lastObservePersistMs=0L
    // A7: stderr telemetry/route/phase lines used to persist (serialize +
    // encrypt the whole state) per line. Memory state is updated under the
    // lock regardless; the disk write is throttled to 250 ms here and the
    // 1 Hz poll/checkpoint flushes the latest snapshot anyway.
    private fun persistObserveThrottled() {
        val now=SystemClock.elapsedRealtime()
        if(now-lastObservePersistMs<250L)return
        lastObservePersistMs=now
        persist(sync=false)
    }
    private fun notification(message:String):Notification {
        val open=PendingIntent.getActivity(this,0,Intent(this,MainActivity::class.java),PendingIntent.FLAG_IMMUTABLE)
        val stop=PendingIntent.getService(this,1,Intent(this,TransferService::class.java).setAction("stop"),PendingIntent.FLAG_IMMUTABLE)
        val snapshot=synchronized(this){JSONObject(state.toString())}
        val m=ProgressEvents.metrics(snapshot)
        val isBasicNotif=AppSettings.isBasicProfile(this)
        val phase=if(isBasicNotif)TransferLabels.basicTitle(snapshot) else TransferLabels.title(snapshot)
        val waitingForReceiver=snapshot.optString("status")=="running" &&
            snapshot.optString("action")=="send" &&
            snapshot.optString("phase")=="Waiting for receiver" &&
            !snapshot.optBoolean("troubleshooting")
        val summary=when{
            waitingForReceiver && snapshot.optString("mode")=="Croc" && snapshot.optBoolean("browserSend")->
                "Waiting for receiver — tap to view link or QR."
            waitingForReceiver->
                "Waiting for receiver — tap to view code or QR."
            message.isNotEmpty()->
                (if(isBasicNotif)TransferLabels.basicMessage(snapshot) else TransferLabels.message(snapshot)).ifEmpty{phase}
            else->listOf(phase,
            if(m.total>0)"${m.percentText} · ${ProgressEvents.size(m.done)} / ${ProgressEvents.size(m.total)}" else if(snapshot.has("percent"))m.percentText else "",
            if(snapshot.optInt("filesTotal")>0)"${snapshot.optInt("filesDone")} / ${snapshot.optInt("filesTotal")} files" else "",
            if(m.speed>0 && snapshot.optString("status")=="running")"${ProgressEvents.size(m.speed.toLong())}/s"+(ProgressEvents.eta(m.done,m.total,m.speed)?.let{" · $it left"} ?: "") else "").filter{it.isNotEmpty()}.joinToString(" · ")
        }
        val content=listOf(summary,TransferTiming.elapsedText(snapshot),TransferTiming.averageText(snapshot)).filter{it.isNotEmpty()}.joinToString(" · ")
        val subText=if(isBasicNotif){
            if(snapshot.optString("action")=="receive")"Receiving" else "Sending"
        }else{
            "${snapshot.optString("mode")} · ${if(snapshot.optString("action")=="receive")"Receive" else "Send"}"
        }
        return Notification.Builder(this,CHANNEL).setSmallIcon(com.vinaywinai.databeam.R.drawable.ic_databeam).setContentTitle("DataBeam")
            .setSubText(subText)
            .setContentText(content).setStyle(Notification.BigTextStyle().bigText(content))
            .setProgress(1000,m.permille,m.total==0L && !snapshot.has("percent") && snapshot.optInt("filesTotal")==0)
            .setOnlyAlertOnce(true).setContentIntent(open).setOngoing(true).addAction(Notification.Action.Builder(null,"Stop",stop).build()).build()
    }
    private fun awaitPromptDecision(
        p:java.lang.Process,
        key:String,
        prompt:JSONObject,
        phase:String,
        message:String,
        latch:java.util.concurrent.CountDownLatch,
        shouldInstall:()->Boolean={true},
        clearLatch:()->Unit,
    ):Boolean {
        val installed=synchronized(this){
            if(!shouldInstall())false else {
                state.put(key,prompt)
                if(!(state.optBoolean("connectionRetained") && state.optString("status")=="paused")){
                    state.put("phase",phase).put("message",message)
                }
                true
            }
        }
        if(!installed){
            clearLatch()
            return false
        }
        persist()
        try {
            while(!stopping.get() && p.isAlive && !latch.await(150,java.util.concurrent.TimeUnit.MILLISECONDS)){}
        } finally {
            synchronized(this){
                if(state.optJSONObject(key)===prompt)state.remove(key)
            }
            clearLatch()
            persist()
        }
        return true
    }
    private fun abortProcessAndLatches():java.lang.Process? {
        stopping.set(true)
        sasDecision="reject";sasLatch?.countDown()
        partialDecision="cancel";partialLatch?.countDown()
        sendmeReviewDecision="keep";sendmeReviewLatch?.countDown()
        runCatching{NativeBridge.cancel()}
        activeProbeCancel?.set(true)
        activeProbeProcess?.destroy()
        activeProbeSasLatch?.countDown()
        val child=process
        val pid=crocPid
        if(pid!=null){
            runCatching{android.system.Os.kill(pid,android.system.OsConstants.SIGCONT)}
            runCatching{android.system.Os.kill(pid,android.system.OsConstants.SIGTERM)}
                .onFailure{child?.destroy()}
        }else child?.destroy()
        return child
    }
    private fun releaseLocks() {
        wake?.let{if(it.isHeld)runCatching{it.release()}}
        wifiLock?.let{if(it.isHeld)runCatching{it.release()}};wifiLock=null
        multicastLock?.let{if(it.isHeld)runCatching{it.release()}};multicastLock=null
    }
    override fun onTimeout(startId:Int,fgsType:Int) {
        backgroundTimedOut=true
        abortProcessAndLatches()
        synchronized(this){state.put("connectionRetained",false)}
        update("interrupted","Android reached its background transfer time limit.",sync=false)
        releaseLocks()
        stopSelf()
    }
    override fun onDestroy() {
        main.removeCallbacks(poll)
        retainedCrocResumeWatchdog?.let(main::removeCallbacks)
        activeCrocWatchdog?.let(main::removeCallbacks)
        activeSwitchRelayRunnable?.let(main::removeCallbacks)
        retainedCrocResumeWatchdog=null
        activeCrocWatchdog=null
        activeSwitchRelayRunnable=null
        runCatching{getSystemService(android.net.ConnectivityManager::class.java).unregisterNetworkCallback(networkCallback)}
        if(busy.get())abortProcessAndLatches()
        checkpointExecutor.shutdown()
        releaseLocks()
        super.onDestroy()
    }
}
