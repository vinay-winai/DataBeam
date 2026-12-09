package com.vinaywinai.databeam

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Size
import android.view.*
import android.widget.*
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.core.*
import androidx.camera.core.resolutionselector.*
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import com.google.zxing.*
import com.google.zxing.common.GlobalHistogramBinarizer
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import kotlin.math.abs

/** On-device scanner: CameraX owns camera/lifecycle/rotation, ZXing decodes QR frames locally. */
class QrScannerActivity:ComponentActivity() {
    companion object {
        const val RESULT_CODE="sharing-code"
        private const val FOCUS_SWEEP_INTERVAL_MS=2_200L
        private const val MANUAL_FOCUS_HOLD_MS=3_500L
        private const val ANALYZER_STALL_MS=4_000L
        private val decodeHints=mapOf(
            DecodeHintType.TRY_HARDER to true,
            DecodeHintType.CHARACTER_SET to "UTF-8"
        )

        private fun tryDecode(reader:QRCodeReader,source:LuminanceSource,global:Boolean=false):String? {
            return try {
                val binarizer=if(global)GlobalHistogramBinarizer(source) else HybridBinarizer(source)
                reader.decode(BinaryBitmap(binarizer),decodeHints).text?.takeIf(String::isNotBlank)
            } catch(_:ReaderException) {
                null
            } finally {
                reader.reset()
            }
        }

        private val threadLocalReader=ThreadLocal.withInitial{QRCodeReader()}

        private fun downsample2x(source:LuminanceSource):LuminanceSource? {
            val w=source.width;val h=source.height
            if(w<480 || h<480)return null
            val raw=source.matrix
            val dw=w/2;val dh=h/2
            val small=ByteArray(dw*dh)
            var dst=0
            for(y in 0 until dh) {
                val row0=(y*2)*w
                val row1=row0+w
                for(x in 0 until dw) {
                    val col=x*2
                    val avg=((raw[row0+col].toInt() and 0xff)+
                        (raw[row0+col+1].toInt() and 0xff)+
                        (raw[row1+col].toInt() and 0xff)+
                        (raw[row1+col+1].toInt() and 0xff)) ushr 2
                    small[dst++]=avg.toByte()
                }
            }
            return PlanarYUVLuminanceSource(small,dw,dh,0,0,dw,dh,false)
        }

        fun decodeLuminance(source:LuminanceSource,frameIndex:Int=0):String? {
            val reader=threadLocalReader.get()!!
            tryDecode(reader,source,global=false)?.let{return it}
            val cropped=if(source.isCropSupported) {
                val pct=if(frameIndex%2==0) 70 else 55
                val side=(minOf(source.width,source.height)*pct)/100
                if(side>=64) source.crop((source.width-side)/2,(source.height-side)/2,side,side) else null
            } else null
            if(cropped!=null) {
                tryDecode(reader,cropped,global=false)?.let{return it}
                tryDecode(reader,cropped,global=true)?.let{return it}
            }
            if(frameIndex%2==1) {
                downsample2x(source)?.let{small->
                    tryDecode(reader,small,global=false)?.let{return it}
                }
            }
            if(frameIndex%4==2) {
                tryDecode(reader,source,global=true)?.let{return it}
            }
            if(frameIndex%4==3) {
                tryDecode(reader,source.invert(),global=false)?.let{return it}
                if(cropped!=null)tryDecode(reader,cropped.invert(),global=false)?.let{return it}
            }
            return null
        }

        fun decodeYuv(luma:ByteArray,width:Int,height:Int,frameIndex:Int=0):String? {
            if(width<=0 || height<=0 || luma.size<width*height)return null
            return decodeLuminance(PlanarYUVLuminanceSource(luma,width,height,0,0,width,height,false),frameIndex)
        }

        fun decodePixels(pixels:IntArray,width:Int,height:Int,frameIndex:Int=0):String? {
            if(width<=0 || height<=0 || pixels.size<width*height)return null
            return decodeLuminance(RGBLuminanceSource(width,height,pixels),frameIndex)
        }
    }

    private lateinit var preview:PreviewView
    private lateinit var status:TextView
    private var provider:ProcessCameraProvider?=null
    private var camera:Camera?=null
    private var lumaScratch=ByteArray(0)
    private val frameCounter=AtomicInteger(0)
    private val executor=Executors.newSingleThreadExecutor()
    private val processing=AtomicBoolean(false)
    private val finished=AtomicBoolean(false)
    private val lastFrameAtMs=AtomicLong(0L)
    private val mainHandler=Handler(Looper.getMainLooper())
    private var lastManualFocusAtMs=0L
    private var cameraStarted=false
    private val focusWatchdog=object:Runnable {
        override fun run() {
            if(finished.get() || isFinishing || isDestroyed)return
            if(lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED) && camera!=null) {
                val now=SystemClock.elapsedRealtime()
                val stalledSince=lastFrameAtMs.get()
                if(stalledSince>0L && now-stalledSince>ANALYZER_STALL_MS) {
                    lastFrameAtMs.set(now)
                    startCamera()
                } else if(now-lastManualFocusAtMs>=MANUAL_FOCUS_HOLD_MS) {
                    triggerCenterFocus()
                }
            }
            mainHandler.postDelayed(this,FOCUS_SWEEP_INTERVAL_MS)
        }
    }
    private val permission=registerForActivityResult(ActivityResultContracts.RequestPermission()){allowed->
        if(allowed)preview.post{startCamera()} else status.text="Camera access is needed to scan. Allow it in Android app settings, or go back to paste a code."
    }
    private fun dp(value:Int)=(resources.displayMetrics.density*value).toInt()
    override fun onCreate(savedInstanceState:Bundle?){
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle=SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle=SystemBarStyle.dark(Color.TRANSPARENT)
        )
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        val root=FrameLayout(this).apply{setBackgroundColor(Color.BLACK)}
        preview=PreviewView(this).apply{implementationMode=PreviewView.ImplementationMode.COMPATIBLE;scaleType=PreviewView.ScaleType.FIT_CENTER}
        root.addView(preview,FrameLayout.LayoutParams(-1,-1))
        val header=LinearLayout(this).apply{orientation=LinearLayout.HORIZONTAL;setPadding(dp(12),dp(8),dp(12),dp(8));setBackgroundColor(0xB3000000.toInt())}
        val back=Button(this).apply{text="Back";isAllCaps=false;header.addView(this);setOnClickListener{finish()}}
        header.addView(TextView(this).apply{text="Scan sharing QR";setTextColor(Color.WHITE);textSize=18f;gravity=Gravity.CENTER},LinearLayout.LayoutParams(0,-1,1f))
        header.addView(Space(this),LinearLayout.LayoutParams(dp(64),-1))
        back.minimumWidth=dp(64)
        root.addView(header,FrameLayout.LayoutParams(-1,dp(64),Gravity.TOP))
        val footer=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;setPadding(dp(18),dp(12),dp(18),dp(14));setBackgroundColor(0xB3000000.toInt())}
        status=TextView(this).apply{text="Point at the sender’s QR. Tap to focus.";setTextColor(Color.WHITE);textSize=14f;gravity=Gravity.CENTER;footer.addView(this)}
        root.addView(footer,FrameLayout.LayoutParams(-1,-2,Gravity.BOTTOM));setContentView(root)
        root.setOnApplyWindowInsetsListener{view,insets->
            if(android.os.Build.VERSION.SDK_INT>=30){val bars=insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout());view.setPadding(bars.left,bars.top,bars.right,bars.bottom)}
            else @Suppress("DEPRECATION") view.setPadding(insets.systemWindowInsetLeft,insets.systemWindowInsetTop,insets.systemWindowInsetRight,insets.systemWindowInsetBottom)
            insets
        }
        val touchSlop=ViewConfiguration.get(this).scaledTouchSlop
        var tapCandidate=false
        var downX=0f;var downY=0f
        preview.setOnTouchListener{view,event->
            when(event.actionMasked) {
                MotionEvent.ACTION_DOWN->{downX=event.x;downY=event.y;tapCandidate=true}
                MotionEvent.ACTION_POINTER_DOWN->{tapCandidate=false}
                MotionEvent.ACTION_MOVE->{if(abs(event.x-downX)>touchSlop || abs(event.y-downY)>touchSlop)tapCandidate=false}
                MotionEvent.ACTION_CANCEL->{tapCandidate=false}
                MotionEvent.ACTION_UP->if(tapCandidate){
                    view.performClick();lastManualFocusAtMs=SystemClock.elapsedRealtime()
                    val point=preview.meteringPointFactory.createPoint(event.x,event.y)
                    camera?.cameraControl?.startFocusAndMetering(
                        FocusMeteringAction.Builder(point,FocusMeteringAction.FLAG_AF or FocusMeteringAction.FLAG_AE)
                            .setAutoCancelDuration(3,TimeUnit.SECONDS).build()
                    )
                }
            }
            true
        }
        if(checkSelfPermission(Manifest.permission.CAMERA)==PackageManager.PERMISSION_GRANTED)preview.post{startCamera()} else permission.launch(Manifest.permission.CAMERA)
    }
    private fun triggerCenterFocus(){
        val current=camera ?: return
        val point=if(preview.width>0 && preview.height>0) {
            preview.meteringPointFactory.createPoint(preview.width/2f,preview.height/2f)
        } else {
            SurfaceOrientedMeteringPointFactory(1f,1f).createPoint(0.5f,0.5f)
        }
        current.cameraControl.startFocusAndMetering(
            FocusMeteringAction.Builder(point,FocusMeteringAction.FLAG_AF or FocusMeteringAction.FLAG_AE)
                .setAutoCancelDuration(2,TimeUnit.SECONDS).build()
        )
    }
    private fun scheduleWatchdog(){
        mainHandler.removeCallbacks(focusWatchdog)
        if(!finished.get())mainHandler.postDelayed(focusWatchdog,FOCUS_SWEEP_INTERVAL_MS)
    }
    override fun onResume(){
        super.onResume()
        if(camera!=null && !finished.get()) {
            lastFrameAtMs.set(SystemClock.elapsedRealtime())
            triggerCenterFocus()
            scheduleWatchdog()
        } else if(!cameraStarted && checkSelfPermission(Manifest.permission.CAMERA)==PackageManager.PERMISSION_GRANTED) {
            preview.post{if(!cameraStarted && !isFinishing && !isDestroyed)startCamera()}
        }
    }
    override fun onPause(){
        mainHandler.removeCallbacks(focusWatchdog)
        super.onPause()
    }
    private fun startCamera(){
        if(isFinishing || isDestroyed || finished.get())return
        cameraStarted=true
        val future=ProcessCameraProvider.getInstance(this)
        future.addListener({
            if(isFinishing || isDestroyed || finished.get())return@addListener
            runCatching{
                val owner=future.get();provider=owner
                val resolution=ResolutionSelector.Builder()
                    .setAspectRatioStrategy(AspectRatioStrategy.RATIO_4_3_FALLBACK_AUTO_STRATEGY)
                    .setResolutionStrategy(ResolutionStrategy(Size(1280,960),ResolutionStrategy.FALLBACK_RULE_CLOSEST_HIGHER_THEN_LOWER)).build()
                val displayRotation=preview.display?.rotation ?: Surface.ROTATION_0
                val live=Preview.Builder().setResolutionSelector(resolution).setTargetRotation(displayRotation).build().also{it.setSurfaceProvider(preview.surfaceProvider)}
                val analysis=ImageAnalysis.Builder().setResolutionSelector(resolution).setTargetRotation(displayRotation).setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST).build()
                owner.unbindAll();camera=owner.bindToLifecycle(this,CameraSelector.DEFAULT_BACK_CAMERA,live,analysis)
                lastFrameAtMs.set(SystemClock.elapsedRealtime())
                analysis.setAnalyzer(executor){image->analyse(image)}
                preview.post{
                    if(!finished.get() && !isFinishing && !isDestroyed) {
                        triggerCenterFocus()
                        scheduleWatchdog()
                    }
                }
            }.onFailure{
                cameraStarted=false
                status.text="Could not open the camera: ${it.message}. Go back and try scanning again."
            }
        },ContextCompat.getMainExecutor(this))
    }
    private fun analyse(image:ImageProxy){
        if(finished.get() || !processing.compareAndSet(false,true)){image.close();return}
        lastFrameAtMs.set(SystemClock.elapsedRealtime())
        try {
            val plane=image.planes.firstOrNull() ?: return
            val width=image.width
            val height=image.height
            if(width<=0 || height<=0)return
            val needed=width*height
            if(lumaScratch.size!=needed)lumaScratch=ByteArray(needed)
            val buffer=plane.buffer.duplicate().apply{rewind()}
            val rowStride=plane.rowStride
            val pixelStride=plane.pixelStride
            val requiredEnd=(height-1)*rowStride+(width-1)*pixelStride+1
            if(buffer.limit()<requiredEnd)return
            if(pixelStride==1 && rowStride==width && buffer.remaining()>=needed) {
                buffer.get(lumaScratch,0,needed)
            } else {
                var out=0
                for(row in 0 until height) {
                    val rowStart=row*rowStride
                    if(pixelStride==1) {
                        buffer.position(rowStart)
                        buffer.get(lumaScratch,out,width)
                        out+=width
                    } else {
                        for(col in 0 until width) {
                            lumaScratch[out++]=buffer.get(rowStart+col*pixelStride)
                        }
                    }
                }
            }
            val value=decodeYuv(lumaScratch,width,height,frameCounter.getAndIncrement())
            if(value!=null && finished.compareAndSet(false,true)) {
                runOnUiThread{
                    if(!isDestroyed){setResult(RESULT_OK,Intent().putExtra(RESULT_CODE,value));finish()}
                }
            }
        } catch(_:Throwable) {
            // Skip malformed camera frames and continue scanning on the next frame.
        } finally {
            image.close()
            processing.set(false)
        }
    }
    override fun onDestroy(){
        finished.set(true);mainHandler.removeCallbacks(focusWatchdog);provider?.unbindAll();executor.shutdown();super.onDestroy()
    }
}
