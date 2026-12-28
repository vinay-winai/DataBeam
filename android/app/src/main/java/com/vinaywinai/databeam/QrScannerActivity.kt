package com.vinaywinai.databeam

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.provider.Settings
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
import com.google.zxing.*
import com.google.zxing.common.GlobalHistogramBinarizer
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlin.math.abs

/** On-device scanner: CameraX owns camera/lifecycle/rotation, ZXing decodes QR frames locally. */
class QrScannerActivity:ComponentActivity() {
    companion object {
        const val RESULT_CODE="sharing-code"
        private const val DARK_LUMA_CEILING=24
        private const val MIN_LUMA_CONTRAST=12
        private val fastHints=mapOf(
            DecodeHintType.CHARACTER_SET to "UTF-8"
        )
        private val hardHints=mapOf(
            DecodeHintType.TRY_HARDER to true,
            DecodeHintType.CHARACTER_SET to "UTF-8"
        )

        private fun tryDecode(
            reader:QRCodeReader,
            source:LuminanceSource,
            global:Boolean=false,
            harder:Boolean=false,
        ):String? {
            return try {
                val binarizer=if(global)GlobalHistogramBinarizer(source) else HybridBinarizer(source)
                val hints=if(harder) hardHints else fastHints
                reader.decode(BinaryBitmap(binarizer),hints).text?.takeIf(String::isNotBlank)
            } catch(_:ReaderException) {
                null
            } finally {
                reader.reset()
            }
        }

        private val threadLocalReader=ThreadLocal.withInitial{QRCodeReader()}

        internal fun isLikelyDarkOrFlatFrame(luma:ByteArray,width:Int,height:Int):Boolean {
            if(width<=0 || height<=0 || luma.size<width*height)return true
            var minLuma=255
            var maxLuma=0
            val cols=8
            val rows=8
            for(r in 0 until rows) {
                val y=((r*2+1)*height)/(rows*2)
                val rowOffset=y*width
                for(c in 0 until cols) {
                    val x=((c*2+1)*width)/(cols*2)
                    val v=luma[rowOffset+x].toInt() and 0xff
                    if(v<minLuma) minLuma=v
                    if(v>maxLuma) maxLuma=v
                }
            }
            return maxLuma<DARK_LUMA_CEILING || (maxLuma-minLuma)<MIN_LUMA_CONTRAST
        }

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

        private fun centerCrop(source:LuminanceSource,pct:Int):LuminanceSource? {
            if(!source.isCropSupported)return null
            val side=(minOf(source.width,source.height)*pct)/100
            if(side<64)return null
            return source.crop((source.width-side)/2,(source.height-side)/2,side,side)
        }

        fun decodeLuminance(source:LuminanceSource,frameIndex:Int=0):String? {
            val reader=threadLocalReader.get()!!
            tryDecode(reader,source,global=false,harder=false)?.let{return it}
            when(frameIndex and 3) {
                0 -> {
                    centerCrop(source,75)?.let{cropped->
                        tryDecode(reader,cropped,global=false,harder=false)?.let{return it}
                        tryDecode(reader,cropped,global=true,harder=false)?.let{return it}
                    }
                }
                1 -> {
                    centerCrop(source,55)?.let{cropped->
                        tryDecode(reader,cropped,global=false,harder=true)?.let{return it}
                    }
                    downsample2x(source)?.let{small->
                        tryDecode(reader,small,global=false,harder=true)?.let{return it}
                    }
                }
                2 -> {
                    tryDecode(reader,source,global=true,harder=true)?.let{return it}
                }
                3 -> {
                    val inverted=source.invert()
                    tryDecode(reader,inverted,global=false,harder=false)?.let{return it}
                    tryDecode(reader,inverted,global=true,harder=false)?.let{return it}
                    centerCrop(source,70)?.let{cropped->
                        tryDecode(reader,cropped.invert(),global=false,harder=false)?.let{return it}
                    }
                }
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
    private lateinit var openSettingsButton:Button
    private var provider:ProcessCameraProvider?=null
    private var camera:Camera?=null
    private var lumaScratch=ByteArray(0)
    private val frameCounter=AtomicInteger(0)
    // Decode attempts are timestamp-gated in analyse() so the single decode
    // thread does not saturate a core back-to-back while scanning (A17).
    private var lastDecodeAttemptMs=0L
    private val executor=Executors.newSingleThreadExecutor()
    private val processing=AtomicBoolean(false)
    private val finished=AtomicBoolean(false)
    private var cameraStarted=false
    private var permissionRequested=false
    private val permission=registerForActivityResult(ActivityResultContracts.RequestPermission()){allowed->
        if(allowed) {
            updatePermissionDeniedUi(denied=false,permanent=false)
            preview.post{startCamera()}
        } else {
            val permanent=!shouldShowRequestPermissionRationale(Manifest.permission.CAMERA)
            updatePermissionDeniedUi(denied=true,permanent=permanent)
        }
    }
    private fun dp(value:Int)=(resources.displayMetrics.density*value).toInt()

    private fun updatePermissionDeniedUi(denied:Boolean,permanent:Boolean) {
        if(!denied) {
            status.text="Point at the sender’s QR. Tap to focus · Pinch to zoom."
            openSettingsButton.visibility=View.GONE
            return
        }
        status.text="Camera access is needed to scan. Allow it in Android app settings, or go back to paste a code."
        openSettingsButton.visibility=if(permanent) View.VISIBLE else View.GONE
    }

    override fun onCreate(savedInstanceState:Bundle?){
        super.onCreate(savedInstanceState)
        enableEdgeToEdge(
            statusBarStyle=SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle=SystemBarStyle.dark(Color.TRANSPARENT)
        )
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        val root=FrameLayout(this).apply{setBackgroundColor(Color.BLACK)}
        preview=PreviewView(this).apply{
            implementationMode=PreviewView.ImplementationMode.PERFORMANCE
            scaleType=PreviewView.ScaleType.FIT_CENTER
        }
        root.addView(preview,FrameLayout.LayoutParams(-1,-1))
        val header=LinearLayout(this).apply{orientation=LinearLayout.HORIZONTAL;gravity=Gravity.CENTER_VERTICAL;setPadding(dp(12),dp(8),dp(12),dp(8));setBackgroundColor(0xB3000000.toInt())}
        val back=Button(this).apply{text="Back";isAllCaps=false;header.addView(this);setOnClickListener{finish()}}
        header.addView(TextView(this).apply{text="Scan sharing QR";setTextColor(Color.WHITE);textSize=18f;gravity=Gravity.CENTER},LinearLayout.LayoutParams(0,-1,1f))
        header.addView(Space(this),LinearLayout.LayoutParams(dp(64),-1))
        back.minimumWidth=dp(64)
        root.addView(header,FrameLayout.LayoutParams(-1,dp(64),Gravity.TOP))
        val footer=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL;gravity=Gravity.CENTER_HORIZONTAL;setPadding(dp(18),dp(12),dp(18),dp(14));setBackgroundColor(0xB3000000.toInt())}
        status=TextView(this).apply{text="Point at the sender’s QR. Tap to focus · Pinch to zoom.";setTextColor(Color.WHITE);textSize=14f;gravity=Gravity.CENTER;footer.addView(this)}
        openSettingsButton=Button(this).apply{
            text="Open App Settings"
            isAllCaps=false
            visibility=View.GONE
            setOnClickListener{
                startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS,Uri.fromParts("package",packageName,null)))
            }
            footer.addView(this,LinearLayout.LayoutParams(-2,-2).apply{topMargin=dp(8)})
        }
        root.addView(footer,FrameLayout.LayoutParams(-1,-2,Gravity.BOTTOM));setContentView(root)
        root.setOnApplyWindowInsetsListener{view,insets->
            if(Build.VERSION.SDK_INT>=30){val bars=insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout());view.setPadding(bars.left,bars.top,bars.right,bars.bottom)}
            else @Suppress("DEPRECATION") view.setPadding(insets.systemWindowInsetLeft,insets.systemWindowInsetTop,insets.systemWindowInsetRight,insets.systemWindowInsetBottom)
            insets
        }
        val scaleDetector=ScaleGestureDetector(this,object:ScaleGestureDetector.SimpleOnScaleGestureListener(){
            override fun onScale(detector:ScaleGestureDetector):Boolean {
                val activeCamera=camera ?: return false
                val zoomState=activeCamera.cameraInfo.zoomState.value ?: return false
                val target=(zoomState.zoomRatio*detector.scaleFactor).coerceIn(zoomState.minZoomRatio,zoomState.maxZoomRatio)
                activeCamera.cameraControl.setZoomRatio(target)
                return true
            }
        })
        val touchSlop=ViewConfiguration.get(this).scaledTouchSlop
        var tapCandidate=false
        var downX=0f;var downY=0f
        preview.setOnTouchListener{view,event->
            scaleDetector.onTouchEvent(event)
            when(event.actionMasked) {
                MotionEvent.ACTION_DOWN->{downX=event.x;downY=event.y;tapCandidate=true}
                MotionEvent.ACTION_POINTER_DOWN->{tapCandidate=false}
                MotionEvent.ACTION_MOVE->{if(scaleDetector.isInProgress || abs(event.x-downX)>touchSlop || abs(event.y-downY)>touchSlop)tapCandidate=false}
                MotionEvent.ACTION_CANCEL->{tapCandidate=false}
                MotionEvent.ACTION_UP->if(tapCandidate && !scaleDetector.isInProgress){
                    view.performClick()
                    val point=preview.meteringPointFactory.createPoint(event.x,event.y)
                    camera?.cameraControl?.startFocusAndMetering(
                        FocusMeteringAction.Builder(point,FocusMeteringAction.FLAG_AF or FocusMeteringAction.FLAG_AE)
                            .setAutoCancelDuration(3,TimeUnit.SECONDS).build()
                    )
                }
            }
            true
        }
        if(checkSelfPermission(Manifest.permission.CAMERA)==PackageManager.PERMISSION_GRANTED) {
            preview.post{startCamera()}
        } else if(!permissionRequested) {
            permissionRequested=true
            permission.launch(Manifest.permission.CAMERA)
        }
    }

    override fun onResume(){
        super.onResume()
        if(finished.get())return
        if(checkSelfPermission(Manifest.permission.CAMERA)==PackageManager.PERMISSION_GRANTED) {
            updatePermissionDeniedUi(denied=false,permanent=false)
            if(!cameraStarted && !isFinishing && !isDestroyed) {
                preview.post{if(!cameraStarted && !isFinishing && !isDestroyed)startCamera()}
            }
        }
    }

    private fun startCamera(){
        if(isFinishing || isDestroyed || finished.get() || cameraStarted)return
        cameraStarted=true
        val future=ProcessCameraProvider.getInstance(this)
        future.addListener({
            if(isFinishing || isDestroyed || finished.get()) {
                cameraStarted=false
                return@addListener
            }
            runCatching{
                val owner=future.get();provider=owner
                val resolution=ResolutionSelector.Builder()
                    .setAspectRatioStrategy(AspectRatioStrategy.RATIO_4_3_FALLBACK_AUTO_STRATEGY)
                    .setResolutionStrategy(ResolutionStrategy(Size(960,720),ResolutionStrategy.FALLBACK_RULE_CLOSEST_LOWER_THEN_HIGHER)).build()
                val displayRotation=preview.display?.rotation ?: Surface.ROTATION_0
                val live=Preview.Builder().setResolutionSelector(resolution).setTargetRotation(displayRotation).build().also{it.setSurfaceProvider(preview.surfaceProvider)}
                val analysis=ImageAnalysis.Builder().setResolutionSelector(resolution).setTargetRotation(displayRotation).setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST).build()
                owner.unbindAll()
                val boundCamera=owner.bindToLifecycle(this,CameraSelector.DEFAULT_BACK_CAMERA,live,analysis)
                camera=boundCamera
                boundCamera.cameraInfo.cameraState.observe(this){camState->
                    val err=camState.error
                    if(err!=null && !finished.get() && !isFinishing && !isDestroyed) {
                        val recoverable=err.type==CameraState.ErrorType.RECOVERABLE
                        status.text=if(recoverable) "Camera recovering… Hold steady." else "Camera unavailable (code ${err.code}). Go back and try again."
                    }
                }
                analysis.setAnalyzer(executor){image->analyse(image)}
            }.onFailure{
                cameraStarted=false
                status.text="Could not open the camera: ${it.message}. Go back and try scanning again."
            }
        },ContextCompat.getMainExecutor(this))
    }

    private fun performSuccessHaptic() {
        runCatching {
            val flag=if(Build.VERSION.SDK_INT>=30) HapticFeedbackConstants.CONFIRM else HapticFeedbackConstants.VIRTUAL_KEY
            window.decorView.performHapticFeedback(flag)
        }
    }

    private fun analyse(image:ImageProxy){
        if(finished.get()){image.close();return}
        val nowMs=android.os.SystemClock.elapsedRealtime()
        if(nowMs-lastDecodeAttemptMs<100L || !processing.compareAndSet(false,true)){image.close();return}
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
            if(isLikelyDarkOrFlatFrame(lumaScratch,width,height))return
            lastDecodeAttemptMs=nowMs
            val value=decodeYuv(lumaScratch,width,height,frameCounter.getAndIncrement())
            if(value!=null && finished.compareAndSet(false,true)) {
                runOnUiThread{
                    if(!isDestroyed){
                        performSuccessHaptic()
                        setResult(RESULT_OK,Intent().putExtra(RESULT_CODE,value))
                        finish()
                    }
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
        finished.set(true)
        camera=null
        cameraStarted=false
        provider?.unbindAll()
        executor.shutdownNow()
        super.onDestroy()
    }
}
