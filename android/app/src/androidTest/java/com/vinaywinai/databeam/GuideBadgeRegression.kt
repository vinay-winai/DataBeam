package com.vinaywinai.databeam

import android.app.*
import android.content.*
import android.os.Bundle
import android.view.View
import android.widget.Button

object GuideBadgeRegression {
    fun run(runner:Instrumentation){
        val c=runner.targetContext;var activity:Activity?=null;var monitor:Instrumentation.ActivityMonitor?=null
        val prefs=c.getSharedPreferences("troubleshoot-news",0);var snapshot:PrefsBackup?=null
        val settingsBackup=PrefsBackup(c.getSharedPreferences("settings",0))
        var code=1;val result=Bundle()
        var guard:java.util.concurrent.atomic.AtomicBoolean?=null
        var held=false
        try {
            check(!TransferService.isBusy())
            AppSettings.applySettingsProfile(c,SettingsProfile.PRO)
            activity=runner.launchMainActivity()
            runner.waitForIdleSync()
            Thread.sleep(1000) // Allow the Activity resume and splash exit to finish.
            val checking=TroubleshootNews::class.java.getDeclaredField("checking").apply{isAccessible=true}.get(TroubleshootNews) as java.util.concurrent.atomic.AtomicBoolean
            val end=System.currentTimeMillis()+20000
            while(checking.get() && System.currentTimeMillis()<end)Thread.sleep(100)
            check(!checking.get());snapshot=PrefsBackup(prefs)
            check(checking.compareAndSet(false,true));guard=checking;held=true
            TroubleshootNews.observe(c,GuideNews.revision("Generated unread test guidance"))
            fun field(name:String)=activity.mainField(name)
            val filter=IntentFilter(Intent.ACTION_VIEW).apply{addDataScheme("https")}
            monitor=runner.addMonitor(filter,Instrumentation.ActivityResult(Activity.RESULT_CANCELED,null),true)
            runner.runOnMain {
                activity!!.currentFocus?.let{focused->
                    (c.getSystemService(Context.INPUT_METHOD_SERVICE) as android.view.inputmethod.InputMethodManager).hideSoftInputFromWindow(focused.windowToken,0)
                    focused.clearFocus()
                }
                activity.callMain("updateTroubleshootBadge")
                check((field("troubleshootBadge") as View).visibility==View.VISIBLE)
                check((field("troubleshootBadge") as View).z>(field("troubleshootButton") as View).z){"Badge is behind the native button"}
                check((field("troubleshootButton") as Button).stateListAnimator==null){"Button animation can cover the badge"}
            }
            runner.waitForIdleSync();Thread.sleep(1000)
            var dismissedCleanup=false
            runner.runOnMainSync{(field("cleanupDialog") as? android.app.AlertDialog)?.let{it.dismiss();dismissedCleanup=true}}
            if(dismissedCleanup){runner.waitForIdleSync();Thread.sleep(350)}
            // The troubleshooting help button and badge sit in the top header; scroll UP so
            // shorter screens (e.g. API 34 emulator) never scroll the badge off the viewport.
            runner.runOnMainSync{(field("screenScroll") as android.widget.ScrollView).fullScroll(View.FOCUS_UP)}
            runner.waitForIdleSync();Thread.sleep(500)
            val location=IntArray(2);var radius=0
            runner.runOnMainSync{val badge=field("troubleshootBadge") as View;badge.getLocationOnScreen(location);radius=badge.width/2}
            runner.withScreenshot("Badge screenshot unavailable"){screenshot->
                java.io.File(c.cacheDir,"guide-unread-badge-test.png").outputStream().use{screenshot.compress(android.graphics.Bitmap.CompressFormat.PNG,100,it)}
                val px=location[0]+radius;val py=location[1]+radius
                val pixel=screenshot.getPixel(px,py)
                val r=android.graphics.Color.red(pixel);val g=android.graphics.Color.green(pixel);val b=android.graphics.Color.blue(pixel)
                check(r>200 && g in 40..130 && b<70){"Badge pixels are obscured despite VISIBLE state at ($px,$py) rgb=($r,$g,$b)"}
            }
            runner.runOnMainSync{
                (field("troubleshootButton") as Button).performClick()
                check((field("troubleshootBadge") as View).visibility==View.GONE)
            }
            check(monitor.hits==1 && !TroubleshootNews.hasUnread(c))

            // Verify Android update badge UI alongside VPN badge, legibility, click dialog, and clear.
            val updateBackup=PrefsBackup(c.getSharedPreferences("app-update",0))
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
                    activity.callMain("updateAppUpdateBadge")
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
                    val quick=field("quickEdgeHandle") as View
                    val rUpdate=rect(updateBadge);val rVpn=rect(vpnBadge)
                    val rTitle=rect(title);val rHelp=rect(help);val rQuick=rect(quick)
                    check(rUpdate.width()>40 && rUpdate.height()>20){"Update badge collapsed: $rUpdate"}
                    check(!android.graphics.Rect.intersects(rUpdate,rVpn)){"Update badge overlaps VPN badge: $rUpdate vs $rVpn"}
                    check(!android.graphics.Rect.intersects(rUpdate,rTitle)){"Update badge overlaps title: $rUpdate vs $rTitle"}
                    check(!android.graphics.Rect.intersects(rUpdate,rHelp)){"Update badge overlaps help button: $rUpdate vs $rHelp"}
                    check(!android.graphics.Rect.intersects(rUpdate,rQuick)){"Update badge overlaps quick actions: $rUpdate vs $rQuick"}
                    updateBadge.getLocationOnScreen(badgeLoc);badgeW=updateBadge.width;badgeH=updateBadge.height
                }
                runner.withScreenshot("Update badge screenshot unavailable"){updateShot->
                    java.io.File(c.cacheDir,"update-badge-test.png").outputStream().use{updateShot.compress(android.graphics.Bitmap.CompressFormat.PNG,100,it)}
                    var skyBluePixels=0;var darkTextPixels=0
                    val sampleY=badgeLoc[1]+badgeH/2
                    for(x in (badgeLoc[0]+6) until (badgeLoc[0]+badgeW-6) step 2){
                        val p=updateShot.getPixel(x,sampleY)
                        if(android.graphics.Color.blue(p)>200 && android.graphics.Color.green(p)>170 && android.graphics.Color.red(p)<160)skyBluePixels++
                        if(android.graphics.Color.red(p)<50 && android.graphics.Color.green(p)<50 && android.graphics.Color.blue(p)<50)darkTextPixels++
                    }
                    check(skyBluePixels>20 && darkTextPixels>5){"Update badge pixels unexpected: skyBlue=$skyBluePixels darkText=$darkTextPixels"}
                }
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
                    activity.callMain("updateAppUpdateBadge")
                    check((field("headerUpdateRow") as View).visibility==View.GONE)
                }
            }finally{
                updateBackup.restore()
            }
            result.putString("result","PASS unread troubleshooting badge, update badge layout/dialog, guide opening and read acknowledgement");code=0
        }catch(e:Throwable){result.putString("error",e.stackTraceToString())}
        finally {
            monitor?.let{runner.removeMonitor(it)}
            snapshot?.restore()
            settingsBackup.restore()
            AppSettings.resetCacheForTests()
            if(held)guard?.set(false)
            runner.runOnMainSync{activity?.finish()}
        }
        runner.finish(code,result)
    }
}
