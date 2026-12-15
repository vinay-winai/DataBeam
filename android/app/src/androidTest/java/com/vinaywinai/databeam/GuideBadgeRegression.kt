package com.vinaywinai.databeam

import android.app.*
import android.content.*
import android.os.Bundle
import android.view.View
import android.widget.Button

object GuideBadgeRegression {
    fun run(runner:Instrumentation){
        val c=runner.targetContext;var activity:Activity?=null;var monitor:Instrumentation.ActivityMonitor?=null
        val prefs=c.getSharedPreferences("troubleshoot-news",0);var snapshot:Map<String,*>?=null
        var code=1;val result=Bundle()
        var guard:java.util.concurrent.atomic.AtomicBoolean?=null
        var held=false
        try {
            check(!TransferService.isBusy())
            activity=runner.startActivitySync(Intent(c,MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            runner.waitForIdleSync()
            Thread.sleep(1000) // Allow the Activity resume and splash exit to finish.
            val checking=TroubleshootNews::class.java.getDeclaredField("checking").apply{isAccessible=true}.get(TroubleshootNews) as java.util.concurrent.atomic.AtomicBoolean
            val end=System.currentTimeMillis()+20000
            while(checking.get() && System.currentTimeMillis()<end)Thread.sleep(100)
            check(!checking.get());snapshot=prefs.all.toMap()
            check(checking.compareAndSet(false,true));guard=checking;held=true
            TroubleshootNews.observe(c,GuideNews.revision("Generated unread test guidance"))
            fun field(name:String)=MainActivity::class.java.getDeclaredField(name).apply{isAccessible=true}.get(activity)
            val filter=IntentFilter(Intent.ACTION_VIEW).apply{addDataScheme("https")}
            monitor=runner.addMonitor(filter,Instrumentation.ActivityResult(Activity.RESULT_CANCELED,null),true)
            var failure:Throwable?=null
            runner.runOnMainSync{try {
                activity!!.currentFocus?.let{focused->
                    (c.getSystemService(Context.INPUT_METHOD_SERVICE) as android.view.inputmethod.InputMethodManager).hideSoftInputFromWindow(focused.windowToken,0)
                    focused.clearFocus()
                }
                MainActivity::class.java.getDeclaredMethod("updateTroubleshootBadge").apply{isAccessible=true}.invoke(activity)
                check((field("troubleshootBadge") as View).visibility==View.VISIBLE)
                check((field("troubleshootBadge") as View).z>(field("troubleshootButton") as View).z){"Badge is behind the native button"}
                check((field("troubleshootButton") as Button).stateListAnimator==null){"Button animation can cover the badge"}
            }catch(e:Throwable){failure=e}}
            failure?.let{throw it}
            runner.waitForIdleSync();Thread.sleep(1000)
            var dismissedCleanup=false
            runner.runOnMainSync{(field("cleanupDialog") as? android.app.AlertDialog)?.let{it.dismiss();dismissedCleanup=true}}
            if(dismissedCleanup){runner.waitForIdleSync();Thread.sleep(350)}
            runner.runOnMainSync{(field("screenScroll") as android.widget.ScrollView).fullScroll(View.FOCUS_DOWN)}
            runner.waitForIdleSync();Thread.sleep(500)
            val location=IntArray(2);var radius=0
            runner.runOnMainSync{val badge=field("troubleshootBadge") as View;badge.getLocationOnScreen(location);radius=badge.width/2}
            val screenshot=runner.uiAutomation.takeScreenshot() ?: error("Badge screenshot unavailable")
            try{
                java.io.File(c.cacheDir,"guide-unread-badge-test.png").outputStream().use{screenshot.compress(android.graphics.Bitmap.CompressFormat.PNG,100,it)}
                val pixel=screenshot.getPixel(location[0]+radius,location[1]+radius)
                check(android.graphics.Color.red(pixel)>200 && android.graphics.Color.green(pixel) in 40..130 && android.graphics.Color.blue(pixel)<70){"Badge pixels are obscured despite VISIBLE state"}
            }finally{screenshot.recycle()}
            runner.runOnMainSync{
                (field("troubleshootButton") as Button).performClick()
                check((field("troubleshootBadge") as View).visibility==View.GONE)
            }
            check(monitor.hits==1 && !TroubleshootNews.hasUnread(c))

            // Verify Android update badge UI alongside VPN badge, legibility, click dialog, and clear.
            val updatePrefs=c.getSharedPreferences("app-update",0)
            val savedUpdate=updatePrefs.all.toMap()
            val updateGuard=AppUpdateChecker::class.java.getDeclaredField("checking").apply{isAccessible=true}.get(AppUpdateChecker) as java.util.concurrent.atomic.AtomicBoolean
            val updateEnd=System.currentTimeMillis()+20000
            while(updateGuard.get() && System.currentTimeMillis()<updateEnd)Thread.sleep(100)
            check(!updateGuard.get())
            try {
                AppUpdateChecker.observe(c,"99.0.0",AppUpdateChecker.RELEASES_URL)
                runner.runOnMainSync{
                    val vpnRow=field("headerVpnRow") as View
                    val vpnBadge=field("headerVpnBadge") as android.widget.TextView
                    vpnBadge.text="VPN detected · 30s wait"
                    vpnRow.visibility=View.VISIBLE
                    MainActivity::class.java.getDeclaredMethod("updateAppUpdateBadge").apply{isAccessible=true}.invoke(activity)
                    val updateRow=field("headerUpdateRow") as View
                    val updateBadge=field("headerUpdateBadge") as android.widget.TextView
                    check(updateRow.visibility==View.VISIBLE && updateBadge.visibility==View.VISIBLE){"Update badge hidden"}
                    check(updateBadge.text.toString().contains("99.0.0")){"Unexpected update badge text: ${updateBadge.text}"}
                    check(!updateBadge.contentDescription.toString().startsWith("Version ")){"Update badge contentDescription triggers Settings-only version rule"}
                    (field("screenScroll") as android.widget.ScrollView).fullScroll(View.FOCUS_UP)
                }
                runner.waitForIdleSync();Thread.sleep(350)
                val badgeLoc=IntArray(2);var badgeW=0;var badgeH=0
                runner.runOnMainSync{
                    fun rect(v:View):android.graphics.Rect {
                        val loc=IntArray(2);v.getLocationOnScreen(loc)
                        return android.graphics.Rect(loc[0],loc[1],loc[0]+v.width,loc[1]+v.height)
                    }
                    val updateBadge=field("headerUpdateBadge") as View
                    val vpnBadge=field("headerVpnBadge") as View
                    val title=field("pageTitle") as View
                    val help=field("troubleshootButton") as View
                    val quick=field("quickActionsRow") as View
                    val rUpdate=rect(updateBadge);val rVpn=rect(vpnBadge)
                    val rTitle=rect(title);val rHelp=rect(help);val rQuick=rect(quick)
                    check(rUpdate.width()>40 && rUpdate.height()>20){"Update badge collapsed: $rUpdate"}
                    check(!android.graphics.Rect.intersects(rUpdate,rVpn)){"Update badge overlaps VPN badge: $rUpdate vs $rVpn"}
                    check(!android.graphics.Rect.intersects(rUpdate,rTitle)){"Update badge overlaps title: $rUpdate vs $rTitle"}
                    check(!android.graphics.Rect.intersects(rUpdate,rHelp)){"Update badge overlaps help button: $rUpdate vs $rHelp"}
                    check(!android.graphics.Rect.intersects(rUpdate,rQuick)){"Update badge overlaps quick actions: $rUpdate vs $rQuick"}
                    updateBadge.getLocationOnScreen(badgeLoc);badgeW=updateBadge.width;badgeH=updateBadge.height
                }
                val updateShot=runner.uiAutomation.takeScreenshot() ?: error("Update badge screenshot unavailable")
                try{
                    java.io.File(c.cacheDir,"update-badge-test.png").outputStream().use{updateShot.compress(android.graphics.Bitmap.CompressFormat.PNG,100,it)}
                    var skyBluePixels=0;var darkTextPixels=0
                    val sampleY=badgeLoc[1]+badgeH/2
                    for(x in (badgeLoc[0]+6) until (badgeLoc[0]+badgeW-6) step 2){
                        val p=updateShot.getPixel(x,sampleY)
                        if(android.graphics.Color.blue(p)>200 && android.graphics.Color.green(p)>170 && android.graphics.Color.red(p)<160)skyBluePixels++
                        if(android.graphics.Color.red(p)<50 && android.graphics.Color.green(p)<50 && android.graphics.Color.blue(p)<50)darkTextPixels++
                    }
                    check(skyBluePixels>20 && darkTextPixels>5){"Update badge pixels unexpected: skyBlue=$skyBluePixels darkText=$darkTextPixels"}
                }finally{updateShot.recycle()}
                runner.runOnMainSync{
                    (field("headerUpdateBadge") as View).performClick()
                }
                runner.waitForIdleSync()
                runner.runOnMainSync{
                    val dialog=field("updateDialog") as android.app.AlertDialog
                    check(dialog.isShowing)
                    dialog.getButton(android.content.DialogInterface.BUTTON_POSITIVE).performClick()
                }
                runner.waitForIdleSync()
                check(monitor.hits==2){"Opening GitHub Releases from update dialog did not trigger intent monitor (hits=${monitor.hits})"}
                runner.runOnMainSync{
                    AppUpdateChecker.clearForTest(c)
                    MainActivity::class.java.getDeclaredMethod("updateAppUpdateBadge").apply{isAccessible=true}.invoke(activity)
                    check((field("headerUpdateRow") as View).visibility==View.GONE)
                }
            }finally{
                val editor=updatePrefs.edit().clear()
                savedUpdate.forEach{(key,value)->when(value){
                    is String->editor.putString(key,value)
                    is Long->editor.putLong(key,value)
                    is Boolean->editor.putBoolean(key,value)
                    is Int->editor.putInt(key,value)
                }}
                editor.commit()
            }
            result.putString("result","PASS unread troubleshooting badge, update badge layout/dialog, guide opening and read acknowledgement");code=0
        }catch(e:Throwable){result.putString("error",e.stackTraceToString())}
        finally {
            monitor?.let{runner.removeMonitor(it)}
            snapshot?.let{saved->val editor=prefs.edit().clear();saved.forEach{(key,value)->if(value is String)editor.putString(key,value)};editor.commit()}
            if(held)guard?.set(false)
            runner.runOnMainSync{activity?.finish()}
        }
        runner.finish(code,result)
    }
}
