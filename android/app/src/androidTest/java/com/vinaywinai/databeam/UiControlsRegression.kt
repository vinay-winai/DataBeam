package com.vinaywinai.databeam

import android.app.*
import android.content.*
import android.net.Uri
import android.os.Bundle
import android.provider.MediaStore
import android.view.*
import android.widget.*
import org.json.JSONObject
import java.io.File
import java.util.UUID

internal fun navigationButton(activity:Activity?,page:String):Button {
    val tabs=MainActivity::class.java.getDeclaredField("navigationTabs").apply{isAccessible=true}.get(activity) as Map<*,*>
    return tabs[page] as Button
}

object UiControlsRegression {
    fun run(runner:Instrumentation){
        val c=runner.targetContext
        val transfer=c.getSharedPreferences("transfer",0);val original=transfer.getString("state",null)
        val settings=c.getSharedPreferences("settings",0);val savedSettings=settings.all.toMap()
        val created=mutableListOf<Uri>();var activity:Activity?=null
        val sessions=mutableListOf<String>()
        val nonce=UUID.randomUUID().toString();val text="Generated DataBeam UI test $nonce"
        val folder=File(c.cacheDir,"ui-folder-$nonce")
        var code=0;val result=Bundle()
        fun field(name:String)=MainActivity::class.java.getDeclaredField(name).apply{isAccessible=true}.get(activity)
        fun invoke(name:String){MainActivity::class.java.getDeclaredMethod(name).apply{isAccessible=true}.invoke(activity)}
        fun main(block:()->Unit){
            var failure:Throwable?=null
            runner.runOnMainSync{try{block()}catch(error:Throwable){failure=error}}
            failure?.let{throw it}
        }
        fun waitFor(predicate:(JSONObject)->Boolean):JSONObject {
            val deadline=System.currentTimeMillis()+25000
            while(System.currentTimeMillis()<deadline){val s=TransferService.state(c);if(predicate(s)){Thread.sleep(600);return s};Thread.sleep(100)}
            error("Timed out waiting for UI test state: ${TransferService.state(c).optString("status")}")
        }
        fun find(view:View,test:(View)->Boolean):View? {
            if(test(view))return view
            if(view is ViewGroup)for(i in 0 until view.childCount)find(view.getChildAt(i),test)?.let{return it}
            return null
        }
        fun screenshot(name:String){runner.waitForIdleSync();runner.uiAutomation.takeScreenshot()?.let{bitmap->File(c.cacheDir,name).outputStream().use{bitmap.compress(android.graphics.Bitmap.CompressFormat.PNG,100,it)};bitmap.recycle()}}
        try {
            check(TransferService.state(c).optString("status") !in listOf("running","stopping")){"A user transfer is active"}
            AppSettings.setEngineEnabled(c,"Croc",true);AppSettings.setEngineEnabled(c,"Sendme",true)
            for(m in EngineOptions.all)AppSettings.setCode(c,m,"")
            fun document(name:String):Uri {
                val uri=c.contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI,ContentValues().apply{
                    put(MediaStore.Downloads.DISPLAY_NAME,name);put(MediaStore.Downloads.MIME_TYPE,"text/plain");put(MediaStore.Downloads.RELATIVE_PATH,"Download/DataBeam/")
                })!!;created.add(uri);c.contentResolver.openOutputStream(uri)!!.use{it.write("generated fixture".toByteArray())};return uri
            }
            val firstName="ui-first-$nonce.txt";val secondName="ui-second-$nonce.txt"
            val first=document(firstName);val second=document(secondName)
            activity=runner.startActivitySync(Intent(c,MainActivity::class.java).setAction(Intent.ACTION_SEND_MULTIPLE).setType("text/plain").putParcelableArrayListExtra(Intent.EXTRA_STREAM,arrayListOf(first,second)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
            runner.waitForIdleSync()
            main {
                fun quick(id:Int){
                    (field("quickActions") as Button).performClick()
                    val drawer=field("quickPanel") as Dialog
                    check((drawer.window!!.attributes.gravity and Gravity.RELATIVE_HORIZONTAL_GRAVITY_MASK)==Gravity.START)
                    val title=mapOf(1 to "Send text",2 to "Broadcast",3 to "Send to browser",4 to "EasySendMe").getValue(id)
                    check(find(drawer.window!!.decorView){it is Button && it.text==title}!!.performClick())
                }
                quick(1)
                check((field("mode") as Spinner).selectedItem=="Croc" && (field("message") as View).visibility==View.VISIBLE)
                check((field("primary") as Button).background.let{it as android.graphics.drawable.GradientDrawable}.color?.defaultColor==android.graphics.Color.rgb(87,214,36))
                check((field("sendPanel") as View).visibility==View.VISIBLE)
                quick(2)
                check((field("mode") as Spinner).selectedItem=="Sendme" && (field("broadcastChoice") as CheckBox).isChecked)
                check((field("primary") as Button).background.let{it as android.graphics.drawable.GradientDrawable}.color?.defaultColor==android.graphics.Color.rgb(11,131,230))
                navigationButton(activity,"receive").performClick()
                check((field("receivePanel") as View).visibility==View.VISIBLE)
                check((field("primary") as Button).text=="Start download")
                navigationButton(activity,"send").performClick()
                quick(3)
                check((field("mode") as Spinner).selectedItem=="Croc" && (field("browserGuidance") as View).visibility==View.VISIBLE)
                check((field("browserGuidance") as TextView).text.contains("https://getcroc.com"))
                check((field("sendCodeRow") as View).visibility==View.GONE && (field("sendCodeActions") as View).visibility==View.GONE)
                (field("textChoice") as Button).performClick()
                check((field("mode") as Spinner).selectedItem=="Croc" && (field("browserGuidance") as View).visibility==View.VISIBLE)
                check((field("sendCodeRow") as View).visibility==View.GONE && (field("sendCodeActions") as View).visibility==View.GONE)
                (field("filesChoice") as Button).performClick()
                quick(4)
                val selectedMode=MainActivity::class.java.getDeclaredMethod("selectedMode").apply{isAccessible=true}
                check(selectedMode.invoke(activity)=="EasySendMe")
                check((field("primary") as Button).background.let{it as android.graphics.drawable.GradientDrawable}.color?.defaultColor==android.graphics.Color.rgb(214,66,36))
                quick(1)
                check((field("browserGuidance") as View).visibility==View.GONE)
                navigationButton(activity,"transfer").performClick()
                check((field("primary") as View).visibility==View.GONE)
                navigationButton(activity,"history").performClick()
                check(navigationButton(activity,"history").isSelected)
                check((field("historyPanel") as View).visibility==View.VISIBLE)
                (field("historySendTab") as Button).performClick()
                (field("historyReceiveTab") as Button).performClick()
            }
            screenshot("ui-controls-history.png")
            main {
                navigationButton(activity,"send").performClick()
                (field("filesChoice") as Button).performClick()
            }
            main {
                check((field("selectionList") as LinearLayout).childCount==2)
                val root=activity!!.window.decorView
                check(find(root){it is TextView && it.text.toString()==firstName}!=null){"Selected name missing"}
                check(find(root){it.contentDescription?.startsWith("Version ")==true}==null){"Version should only appear in Settings"}
                check(find(root){it.contentDescription=="DataBeam logo"}!=null){"Arrow branding missing"}
            }
            screenshot("ui-controls-files.png")
            main {
                navigationButton(activity,"send").performClick()
                val infoBtn=find(activity!!.window.decorView){it.contentDescription=="About transfer engines"}!!
                infoBtn.performClick()
            }
            main {
                val infoDialog=field("engineInfoDialog") as AlertDialog
                val decor=infoDialog.window!!.decorView
                check(find(decor){it is TextView && it.text.toString().contains("Faster free public relays")}!=null){"Engine info Pros missing"}
                check(find(decor){it is TextView && it.text.toString().contains("Strongest default security (no 2FA needed)")}!=null){"Sendme security pro missing"}
                val consButton=find(decor){it is Button && it.text.toString()=="Cons"} as Button
                consButton.performClick()
            }
            main {
                val infoDialog=field("engineInfoDialog") as AlertDialog
                val decor=infoDialog.window!!.decorView
                check(find(decor){it is TextView && it.text.toString().contains("Default relay/direct path is fixed at start")}!=null){"Engine info Cons missing"}
                check(find(decor){it is TextView && it.text.toString().contains("Same weak-code security con as Croc if 2FA is off")}!=null){"EasySendMe Con missing"}
                infoDialog.getButton(DialogInterface.BUTTON_POSITIVE).performClick()
            }
            runner.waitForIdleSync()
            main {
                check(field("engineInfoDialog")==null){"Engine info dialog did not clear"}
            }
            fun settingsRoot()=activity!!.window.decorView
            fun header(description:String)=find(settingsRoot()){it.contentDescription==description}
            fun settingsScroll()=field("screenScroll") as ScrollView
            main {
                AppSettings.collapseSettingsSections(c)
                navigationButton(activity,"settings").performClick()
            }
            Thread.sleep(250)
            main {
                val panel=field("settingsPanel") as LinearLayout
                check(panel.visibility==View.VISIBLE){"Settings did not open inline"}
                val topView=panel.getChildAt(0)
                check(topView is Button && topView.text.toString()=="How to use DataBeam"){"How to use DataBeam button missing from top of Settings"}
                check(find(settingsRoot()){it.contentDescription?.startsWith("Version ")==true}!=null){"Version missing from Settings"}
                check(settingsScroll().scrollY==0){"Settings scrolled with all sections collapsed"}
                for(description in listOf("Transfers, collapsed","Files and storage, collapsed","Background transfers, collapsed","Relays, collapsed")){
                    check(find(settingsRoot()){it.contentDescription==description}!=null){"Settings did not start collapsed: $description"}
                }
                check(header("Transfers, collapsed")!!.performClick())
                for(description in listOf("Transfers, expanded","Files and storage, collapsed","Background transfers, collapsed","Relays, collapsed")){
                    check(find(settingsRoot()){it.contentDescription==description}!=null){"Expected single Transfers section open: $description"}
                }
                check(header("Files and storage, collapsed")!!.performClick())
                for(description in listOf("Transfers, collapsed","Files and storage, expanded","Background transfers, collapsed","Relays, collapsed")){
                    check(find(settingsRoot()){it.contentDescription==description}!=null){"Expected only Files and storage open: $description"}
                }
                check(header("Relays, collapsed")!!.performClick())
                for(description in listOf("Transfers, collapsed","Files and storage, collapsed","Background transfers, collapsed","Relays, expanded")){
                    check(find(settingsRoot()){it.contentDescription==description}!=null){"Expected only Relays open: $description"}
                }
                check(find(settingsRoot()){it is RadioButton && it.text.toString()=="None (Auto public relays)"}!=null){"None relay radio missing"}
                check(find(settingsRoot()){it is Button && it.text.toString()=="+ Add custom relay"}!=null){"Add custom relay button missing"}
            }
            Thread.sleep(250)
            main {
                val s=settingsScroll()
                val l=field("screenLayout") as View
                check(!s.canScrollVertically(1) && (l.height<=s.height || s.scrollY>0)){
                    "Expanding a lower Settings section did not scroll to the bottom (scrollY=${s.scrollY} scrollH=${s.height} layoutH=${l.height} canDown=${s.canScrollVertically(1)} laidOut=${s.isLaidOut})"
                }
                AppSettings.setEngineEnabled(c,"Croc",true)
                AppSettings.setEngineEnabled(c,"Sendme",true)
                AppSettings.setEngineEnabled(c,"EasySendMe",true)
                AppSettings.setDefaultEngine(c,"Croc")
                AppSettings.setEngineEnabled(c,"Croc",false)
                check(AppSettings.defaultEngine(c)=="EasySendMe")
                AppSettings.setEngineEnabled(c,"Croc",true)
                check(AppSettings.defaultEngine(c)=="Croc"){"Re-enabling Croc lost saved default engine"}
                navigationButton(activity,"send").performClick()
            }
            runner.waitForIdleSync()
            main{navigationButton(activity,"settings").performClick()}
            Thread.sleep(250)
            main {
                val root=settingsRoot()
                for(description in listOf("Transfers, collapsed","Files and storage, collapsed","Background transfers, collapsed","Relays, collapsed")){
                    check(find(root){it.contentDescription==description}!=null){"Settings did not retract $description when leaving"}
                }
                check(settingsScroll().scrollY==0){"Settings did not reopen at the top when retracted"}
                navigationButton(activity,"send").performClick()
            }
            runner.waitForIdleSync()
            main {
                AppSettings.setCrocRoutePreference(c,CrocRoutePreference.AUTO)
                AppSettings.setDefaultEngine(c,"Sendme")
                AppSettings.remember(c,"Croc","receive","preserve-this-recent-code")
                navigationButton(activity,"settings").performClick()
                check(find(settingsRoot()){it is Button && it.text=="Reset to defaults"}!!.performClick())
            }
            fun waitClickable(text:String):android.view.accessibility.AccessibilityNodeInfo {
                val end=System.currentTimeMillis()+3000
                while(System.currentTimeMillis()<end){
                    val hit=runner.uiAutomation.rootInActiveWindow
                        ?.findAccessibilityNodeInfosByText(text)
                        ?.firstOrNull{it.text?.toString()?.equals(text,ignoreCase=true)==true && it.isClickable}
                    if(hit!=null)return hit
                    Thread.sleep(50)
                }
                error("Missing dialog button: $text")
            }
            runner.waitForIdleSync()
            check(waitClickable("Reset").performAction(android.view.accessibility.AccessibilityNodeInfo.ACTION_CLICK))
            runner.waitForIdleSync()
            main {
                check(AppSettings.crocRoutePreference(c)==CrocRoutePreference.PREFER_RELAY_KEEP_LAN)
                check(AppSettings.defaultEngine(c)=="EasySendMe")
                check(AppSettings.unwrapPayload(c)){"Always unwrap should default on"}
                check(!AppSettings.isProProfile(c)){"Default settings profile should be Casual"}
                check("preserve-this-recent-code" in AppSettings.recent(c,"Croc","receive"))
                val root=settingsRoot()
                for(description in listOf("Transfers, collapsed","Files and storage, collapsed","Background transfers, collapsed","Relays, collapsed")){
                    check(find(root){it.contentDescription==description}!=null){"Reset did not restore collapsed section state: $description"}
                }
                val spinner=field("mode") as Spinner
                check(spinner.count==1 && spinner.performClick()){"Single-engine selector click should handle tap cleanly"}
                val pm=c.getSystemService(android.os.PowerManager::class.java)
                val batteryUnrestricted=pm.isIgnoringBatteryOptimizations(c.packageName)
                check((field("backgroundNotice") as View).visibility==View.GONE){"Casual profile should hide unrestricted battery warning"}
                val profileSwitch=field("settingsProfileSwitch") as Switch
                check(!profileSwitch.isChecked)
                (field("settingsProfileInfo") as ImageButton).performClick()
            }
            runner.waitForIdleSync()
            val profileMsg=runner.uiAutomation.rootInActiveWindow.findAccessibilityNodeInfosByText("Switch to Pro only if you understand all the settings.")
            check(profileMsg.isNotEmpty()){"Settings profile info message missing"}
            check(waitClickable("Close").performAction(android.view.accessibility.AccessibilityNodeInfo.ACTION_CLICK))
            runner.waitForIdleSync()
            main {
                (field("settingsProfileSwitch") as Switch).isChecked=true
                check(AppSettings.isProProfile(c))
                check(AppSettings.modes(c)==EngineOptions.all){"Pro profile should enable all engines"}
                check(AppSettings.crocRoutePreference(c)==CrocRoutePreference.PREFER_DIRECT){"Pro profile should set Croc routing to Prefer Direct"}
                val noticeVis=(field("backgroundNotice") as View).visibility
                check(noticeVis==View.GONE){"Battery warning should currently stay hidden in Pro profile too"}
                (field("settingsProfileSwitch") as Switch).isChecked=false
                check(!AppSettings.isProProfile(c))
                check(AppSettings.modes(c)==listOf("EasySendMe")){"Casual profile should restore default engines"}
                check(AppSettings.crocRoutePreference(c)==CrocRoutePreference.PREFER_RELAY_KEEP_LAN){"Casual profile should restore default Croc routing"}
                check((field("backgroundNotice") as View).visibility==View.GONE){"Switching back to Casual should hide battery warning"}
            }
            val historyDoneId=UUID.randomUUID().toString()
            val historyPartialId=UUID.randomUUID().toString()
            sessions.add(historyDoneId);sessions.add(historyPartialId)
            TransferCleanup.record(c,JSONObject().put("id",historyDoneId).put("action","receive").put("mode","Croc")
                .put("crocWrapper","ui-wrap-$nonce").put("saveFolder","").put("workingCleaned",true).put("updatedAt",System.currentTimeMillis()),"complete")
            TransferCleanup.record(c,JSONObject().put("id",historyPartialId).put("action","receive").put("mode","Croc")
                .put("updatedAt",System.currentTimeMillis()-1000),"interrupted")
            main {
                navigationButton(activity,"history").performClick()
                val list=field("historyList") as LinearLayout
                check(find(list){it is Button && it.text=="Unwrap"}!=null){"Direct Unwrap button missing on wrapped completed history card"}
                check(find(list){it is Button && it.text=="Clear"}!=null){"Direct Clear button missing on history card"}
                check(find(list){it is Button && it.text=="Actions"}==null){"Nested Actions button should not appear"}
                check((field("historyClearCompleted") as View).visibility==View.VISIBLE){"Clear completed button missing"}
            }
            check(TransferCleanup.clearCompleted(c,"receive")>=1)
            main {
                check(TransferCleanup.receiveHistory(c).none{it.optString("id")==historyDoneId})
                check(TransferCleanup.receiveHistory(c).any{it.optString("id")==historyPartialId})
            }
            TransferCleanup.discardReceive(c,historyPartialId)
            screenshot("ui-controls-settings.png")
            main {
                navigationButton(activity,"send").performClick()
            }
            main{
                check((field("clearSendCode") as View).visibility==View.GONE)
                check((field("clearReceiveCode") as View).visibility==View.GONE)
                (field("sendCode") as EditText).setText("demo-clear-code")
                check((field("clearSendCode") as View).visibility==View.VISIBLE)
                (field("sendCode") as EditText).setText("abc")
                check(!(field("primary") as Button).isEnabled){"Primary button stayed enabled for <7-char send code"}
                check((field("sendCodeHint") as View).visibility==View.VISIBLE){"Inline send code length hint missing"}
                (field("clearSendCode") as Button).performClick()
                check((field("sendCode") as EditText).text.isEmpty())
                check((field("clearSendCode") as View).visibility==View.GONE)
                check((field("primary") as Button).isEnabled){"Primary button stayed disabled after clearing send code"}
                navigationButton(activity,"receive").performClick()
                (field("code") as EditText).setText("short")
                check(!(field("primary") as Button).isEnabled){"Primary button stayed enabled for <7-char receive code"}
                check((field("receiveCodeHint") as View).visibility==View.VISIBLE){"Inline receive code length hint missing"}
                (field("code") as EditText).setText("demo-recv-code")
                check((field("primary") as Button).isEnabled){"Primary button stayed disabled for valid receive code"}
                check((field("clearReceiveCode") as View).visibility==View.VISIBLE)
                (field("clearReceiveCode") as Button).performClick()
                check((field("code") as EditText).text.isEmpty())
                check((field("clearReceiveCode") as View).visibility==View.GONE)
                navigationButton(activity,"send").performClick()
                check(find(activity!!.window.decorView){it is Button && it.text=="Clear all"}!!.performClick())
                check((field("sources") as List<*>).isEmpty())
                runner.callActivityOnNewIntent(activity,Intent(Intent.ACTION_SEND_MULTIPLE).setType("text/plain").putParcelableArrayListExtra(Intent.EXTRA_STREAM,arrayListOf(first,second)))
            }
            main {
                check(find(activity!!.window.decorView){it.contentDescription=="Remove $firstName"}!!.performClick())
                check((field("sources") as List<*>).size==1)
                folder.mkdir()
                MainActivity::class.java.getDeclaredMethod("onActivityResult",Int::class.javaPrimitiveType,Int::class.javaPrimitiveType,Intent::class.java).apply{isAccessible=true}.invoke(activity,11,Activity.RESULT_OK,Intent().setData(Uri.fromFile(folder)))
                check((field("sources") as List<*>).size==2){"Adding a folder replaced the selection"}
                check(find(activity!!.window.decorView){it.contentDescription=="Remove ${folder.name}"}!!.performClick())
                check(find(activity!!.window.decorView){it.contentDescription=="Remove $secondName"}!!.performClick())
                check((field("sources") as List<*>).isEmpty())
                (activity as MainActivity).selectEngineForTest("Croc")
            }
            runner.waitForIdleSync()
            main {
                (field("textChoice") as Button).performClick()
                check((field("clearText") as View).visibility==View.GONE)
                check((field("message") as EditText).minLines>=5 && (field("message") as EditText).scrollBarStyle==View.SCROLLBARS_INSIDE_INSET){"Text area styling missing"}
                (field("message") as EditText).setText(text)
                check((field("clearText") as View).visibility==View.VISIBLE)
                (field("clearText") as Button).performClick()
                check((field("message") as EditText).text.isEmpty())
                check((field("clearText") as View).visibility==View.GONE)
                (field("message") as EditText).setText(text)
                (field("sendCode") as EditText).setText("")
                check((field("fileSelectionPanel") as View).visibility==View.GONE)
                check((field("message") as View).visibility==View.VISIBLE)
                check((field("primary") as Button).text=="Share text")
                (field("filesChoice") as Button).performClick()
                check((field("message") as View).visibility==View.GONE)
                check((field("primary") as Button).text=="Share files")
                (field("textChoice") as Button).performClick()
                AppSettings.setRelay(c,"127.0.0.1:19009")
            }
            screenshot("ui-controls-text.png")
            main{(field("primary") as Button).performClick()}
            val firstSession=waitFor{it.optString("status")=="running" && it.optString("phase")=="Waiting for receiver" && it.optString("text")==text}
            sessions.add(firstSession.getString("id"))
            val words=c.assets.open("google-english-no-swears.txt").bufferedReader().use{it.readLines().toSet()}
            fun phrase(value:String,count:Int):Boolean=if(count==1)value in words else
                value.indices.any{index->value[index]=='-' && value.take(index) in words && phrase(value.substring(index+1),count-1)}
            check(phrase(firstSession.optString("code"),3)){"Generated code did not use the desktop word list"}
            main {
                check(!(field("mode") as View).isEnabled)
                check(!(field("quickActions") as View).isEnabled)
                check(!(field("message") as View).isEnabled)
                check(!(field("sendCode") as View).isEnabled)
                check(navigationButton(activity,"receive").isEnabled)
                check(navigationButton(activity,"transfer").isSelected)
                check((field("pause") as View).isEnabled)
                navigationButton(activity,"settings").performClick()
                val controls=field("settingsConfiguration") as List<*>
                check(controls.any{it is Button && it.text=="Review and clean transfer storage"}){"Storage cleanup setting missing"}
                check(controls.all{!(it as View).isEnabled}){"Transfer settings could change while active"}
                navigationButton(activity,"transfer").performClick()
            }
            val notification=c.getSystemService(NotificationManager::class.java).activeNotifications.firstOrNull{it.id==1}?.notification ?: error("Active transfer notification missing")
            check(notification.extras.getInt(Notification.EXTRA_PROGRESS_MAX)==1000){"Notification progress bar missing"}
            check(notification.flags and Notification.FLAG_ONGOING_EVENT!=0){"Transfer notification was not ongoing"}
            check(notification.extras.getCharSequence(Notification.EXTRA_TEXT)?.contains("Elapsed")==true){"Notification elapsed time missing"}
            screenshot("ui-controls-active.png")
            main{(field("pause") as Button).performClick()}
            waitFor{it.optString("status")=="stopped" && it.optString("id")==firstSession.optString("id")}
            main {
                check((field("resend") as View).visibility==View.VISIBLE)
                check((field("resumeButton") as View).visibility==View.GONE)
                check(!(field("detail") as TextView).text.contains("Press Resume"))
                check((field("route") as View).visibility==View.GONE){"Stopped share still said waiting for receiver"}
                check((field("newTransfer") as Button).text=="Clear transfer card")
                (field("message") as EditText).setText("")
                (field("resend") as Button).performClick()
                check((field("message") as EditText).text.toString()==text){"Resend did not restore the text"}
            }
            val restarted=waitFor{it.optString("status")=="running" && it.optString("phase")=="Waiting for receiver" && it.optString("id")!=firstSession.optString("id")}
            sessions.add(restarted.getString("id"))
            check(restarted.optString("text")==text){"Restart lost the previous text"}
            check(restarted.optString("code")==firstSession.optString("code")){"Restart unexpectedly changed the Croc code"}
            main{(field("pause") as Button).performClick()}
            waitFor{it.optString("status")=="stopped" && it.optString("id")==restarted.optString("id")}
            main {
                runner.callActivityOnNewIntent(activity,Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_STREAM,first))
                (field("verifySasSendChoice") as CheckBox).isChecked=true
                (field("verifySasReceiveChoice") as CheckBox).isChecked=true
                check(AppSettings.verifySas(c,"send") && AppSettings.verifySas(c,"receive")){"Checking 2FA did not persist"}
                (field("primary") as Button).performClick()
            }
            val fileSession=waitFor{it.optString("status")=="running" && it.optString("phase")=="Waiting for receiver" && it.optString("text").isEmpty()}
            sessions.add(fileSession.getString("id"))
            check(fileSession.optJSONArray("paths")?.length()==1 && fileSession.optInt("referencedFiles")==1 && fileSession.optInt("copiedFiles")==0){"Seekable file was not referenced"}
            main {
                check((field("verifySasSendChoice") as CheckBox).isChecked){"Starting transfer unchecked Send 2FA"}
                check((field("verifySasReceiveChoice") as CheckBox).isChecked){"Starting transfer unchecked Receive 2FA"}
            }
            main{(field("pause") as Button).performClick()}
            waitFor{it.optString("status")=="stopped" && it.optString("id")==fileSession.optString("id")}
            main{
                check((field("verifySasSendChoice") as CheckBox).isChecked){"Stopping transfer unchecked Send 2FA"}
                check((field("resend") as View).visibility==View.VISIBLE){"Resend missing on stopped file transfer"}
                check((field("sources") as List<*>)==listOf(first)){"Stopping cleared the file selection"}
                check((field("detail") as TextView).text.contains("Tap Resend to share the same files"))
                (field("clearFiles") as Button).performClick()
                check(!(field("verifySasSendChoice") as CheckBox).isChecked && !AppSettings.verifySas(c,"send")){"Clear all did not uncheck Send 2FA"}
                check((field("verifySasReceiveChoice") as CheckBox).isChecked){"Clear all unchecked Receive 2FA"}
                (field("resend") as Button).performClick()
                check((field("sources") as List<*>)==listOf(first)){"Resend did not restore the original URI"}
            }
            val fileRestart=waitFor{it.optString("status")=="running" && it.optString("phase")=="Waiting for receiver" && it.optString("id")!=fileSession.optString("id")}
            sessions.add(fileRestart.getString("id"))
            check(fileRestart.optInt("referencedFiles")==1 && fileRestart.optInt("copiedFiles")==0){"Restart did not reopen the original URI"}
            check(fileRestart.getJSONArray("paths").toString()!=fileSession.getJSONArray("paths").toString()){"Restart reused closed descriptor aliases"}
            main{(field("pause") as Button).performClick()}
            val stopped=waitFor{it.optString("status")=="stopped" && it.optString("id")==fileRestart.optString("id")}
            stopped.getJSONArray("uris").put(Uri.fromFile(File(c.cacheDir,"missing-$nonce.bin")).toString())
            stopped.put("sourceNames",org.json.JSONArray().put(firstName).put("missing-$nonce.bin"))
            transfer.edit().putString("state",stopped.toString()).commit()
            main {
                invoke("render")
                (field("resend") as Button).performClick()
                check((field("sources") as List<*>)==listOf(first)){"Resend lost the available part of the selection"}
            }
            runner.sendKeyDownUpSync(android.view.KeyEvent.KEYCODE_BACK)
            check(TransferService.state(c).optString("id")==fileRestart.optString("id") && !TransferService.isBusy()){
                "Resend started with an incomplete selection"
            }
            main {
                val clear=field("clearFiles") as Button
                check(clear.visibility==View.VISIBLE)
                clear.performClick()
                check((field("sources") as List<*>).isEmpty()){"Clear all retained the selected file"}
                check((field("verifySasReceiveChoice") as CheckBox).isChecked){"Receive 2FA should stay checked until completion"}
                transfer.edit().putString("state",JSONObject().put("id","sas-recv-complete-$nonce").put("action","receive").put("mode","Croc").put("status","complete").toString()).commit()
                invoke("render")
                check(!(field("verifySasReceiveChoice") as CheckBox).isChecked && !AppSettings.verifySas(c,"receive")){"Completed receive did not uncheck Receive 2FA"}
                (field("verifySasSendChoice") as CheckBox).isChecked=true
                check(AppSettings.verifySas(c,"send"))
                val copyCodeButton=field("copyCode") as Button
                val copyLinkButton=field("copyBrowserLink") as Button
                val sharingRow=field("sharing") as LinearLayout
                TransferService.setBusyForTests(true)
                try {
                    val messageBox=field("message") as EditText
                    check(messageBox.backgroundTintList==null){"Multiline message input must not be tinted with accent color"}
                    transfer.edit().putString("state",JSONObject().put("id","empty-code-prep-$nonce").put("action","send").put("mode","Croc").put("status","running").put("code","").toString()).commit()
                    invoke("render")
                    check((field("ticket") as View).visibility==View.GONE && sharingRow.visibility==View.GONE){"Empty sharing code slot or share buttons remained visible before code generation"}
                    transfer.edit().putString("state",JSONObject().put("id","browser-link-on-$nonce").put("action","send").put("mode","Croc").put("status","running").put("browserSend",true).put("code","amber-river-cloud").toString()).commit()
                    invoke("render")
                    check(sharingRow.visibility==View.VISIBLE && copyCodeButton.visibility==View.GONE && copyLinkButton.visibility==View.VISIBLE){"Copy code/Copy link visibility wrong for Croc Send to browser"}
                    val displayed=(field("ticket") as TextView).text.toString()
                    check(displayed.startsWith("https://getcroc.com/?code=amber-river-cloud&relay=")){"Expected browser link in place of raw code, got: $displayed"}
                    val browserUrl=MainActivity::class.java.getDeclaredMethod("browserShareUrl",JSONObject::class.java).apply{isAccessible=true}.invoke(activity,TransferService.state(c)) as String
                    check(browserUrl.startsWith("https://getcroc.com/?code=amber-river-cloud&relay=")){"Unexpected Copy link URL: $browserUrl"}
                    transfer.edit().putString("state",JSONObject().put("id","browser-link-off-$nonce").put("action","send").put("mode","Croc").put("status","running").put("browserSend",false).put("code","amber-river-cloud").toString()).commit()
                    invoke("render")
                    check(sharingRow.visibility==View.VISIBLE && (field("ticket") as View).visibility==View.VISIBLE && copyCodeButton.visibility==View.VISIBLE && copyLinkButton.visibility==View.GONE){"Copy code/Copy link visibility wrong for regular Croc send"}
                } finally {
                    TransferService.setBusyForTests(false)
                }
                transfer.edit().putString("state",JSONObject().put("id","sas-send-complete-$nonce").put("action","send").put("mode","Croc").put("status","complete").toString()).commit()
                invoke("render")
                check(!(field("verifySasSendChoice") as CheckBox).isChecked && !AppSettings.verifySas(c,"send")){"Completed send did not uncheck Send 2FA"}
                val selectMode=MainActivity::class.java.getDeclaredMethod("selectMode",String::class.java).apply{isAccessible=true}
                val selectedMode=MainActivity::class.java.getDeclaredMethod("selectedMode").apply{isAccessible=true}
                navigationButton(activity,"receive").performClick()
                selectMode.invoke(activity,"Sendme")
                (field("verifySasReceiveChoice") as CheckBox).isChecked=true
                (field("code") as EditText).setText("https://getcroc.com/?code=norm-link-1234")
                invoke("normalizeInput")
                check(selectedMode.invoke(activity)=="Croc"){"Pasted Croc link did not normalize from Sendme to Croc"}
                check((field("code") as EditText).text.toString()=="norm-link-1234"){"Pasted Croc link did not extract code"}
                check(MainActivity.shouldConfirmSas("receive",selectedMode.invoke(activity) as String,false,false,(field("verifySasReceiveChoice") as CheckBox).isChecked)){"Normalized Croc link bypassed Receive 2FA"}
                (field("code") as EditText).setText("")
                (field("verifySasReceiveChoice") as CheckBox).isChecked=false
                AppSettings.setConnectionDelayMode(c,ConnectionDelayMode.AUTO)
                AppSettings.setAutoThirtySecRemaining(c,"receive",3)
                check(AppSettings.autoThirtySecRemaining(c,"receive")==3 && AppSettings.autoThirtySecRemaining(c,"send")==0){"Escalation leaked across transfer directions"}
                check(AppSettings.consumeAutoThirtySecSlot(c,"receive") && AppSettings.autoThirtySecRemaining(c,"receive")==2)
                check(AppSettings.consumeAutoThirtySecSlot(c,"receive") && AppSettings.autoThirtySecRemaining(c,"receive")==1)
                check(AppSettings.consumeAutoThirtySecSlot(c,"receive") && AppSettings.autoThirtySecRemaining(c,"receive")==0)
                check(!AppSettings.consumeAutoThirtySecSlot(c,"receive")){"Escalation allowed a 4th 30s transfer"}
                AppSettings.setAutoThirtySecRemaining(c,"send",3)
                AppSettings.setConnectionDelayMode(c,ConnectionDelayMode.SEVEN_SEC)
                check(AppSettings.autoThirtySecRemaining(c,"send")==0){"Changing ConnectionDelayMode did not clear auto-30s escalation"}
                AppSettings.setConnectionDelayMode(c,ConnectionDelayMode.AUTO)
                navigationButton(activity,"send").performClick()
                selectMode.invoke(activity,"Croc")
                (field("textChoice") as Button).performClick()
                val lengthy=(1..25).joinToString("\n"){"Line $it of lengthy Croc message payload"}
                (field("message") as EditText).setText(lengthy)
            }
            runner.waitForIdleSync()
            main {
                val msg=field("message") as EditText
                check(msg.lineCount>=25 && msg.canScrollVertically(1)){"Lengthy multiline message cannot scroll down: lineCount=${msg.lineCount}"}
                val bottom=(msg.layout!!.height-msg.height+msg.paddingTop+msg.paddingBottom).coerceAtLeast(1)
                msg.scrollTo(0,bottom)
                check(msg.canScrollVertically(-1)){"Scrolled multiline message cannot scroll back up"}
                msg.scrollTo(0,0)
                msg.setText("draft-secret-$nonce")
                navigationButton(activity,"receive").performClick()
                MainActivity::class.java.getDeclaredMethod("selectMode",String::class.java).apply{isAccessible=true}.invoke(activity,"Croc")
                (field("code") as EditText).setText("1234-test-code")
                (field("primary") as Button).performClick()
            }
            val receiveDraftLeakCheck=waitFor{it.optString("action")=="receive" && it.optString("code")=="1234-test-code"}
            sessions.add(receiveDraftLeakCheck.getString("id"))
            check(receiveDraftLeakCheck.optString("text").isEmpty() && (receiveDraftLeakCheck.optJSONArray("payloadNames")?.length() ?: 0)==0 && (receiveDraftLeakCheck.optJSONArray("uris")?.length() ?: 0)==0){"Croc receive leaked Send-tab draft state: $receiveDraftLeakCheck"}
            main {
                check((field("receivedText") as View).visibility==View.GONE && (field("copyReceivedText") as View).visibility==View.GONE){"Received text UI leaked Send-tab draft"}
            }
            if(TransferService.state(c).optString("status") in listOf("running","stopping")){
                c.startService(Intent(c,TransferService::class.java).setAction("stop"))
                waitFor{it.optString("status") !in listOf("running","stopping")}
            }
            main {
                (field("message") as EditText).setText("")
                (field("filesChoice") as Button).performClick()
                (field("code") as EditText).setText("")
            }
            result.putString("result","PASS selection controls, engine accents, Settings section memory and bottom scroll, immediate file and text resend, missing-file guard, transfer lock and ongoing notification progress")
        }catch(error:Throwable){code=1;result.putString("error",error.stackTraceToString())}
        finally {
            if(TransferService.state(c).optString("id") in sessions && TransferService.state(c).optString("status") in listOf("running","stopping")){
                c.startService(Intent(c,TransferService::class.java).setAction("stop"));runCatching{waitFor{it.optString("status") !in listOf("running","stopping")}}
            }
            main{activity?.finish()};runner.waitForIdleSync()
            if(original==null)transfer.edit().remove("state").commit() else transfer.edit().putString("state",original).commit()
            val editor=settings.edit().clear()
            savedSettings.forEach{(key,value)->when(value){is String->editor.putString(key,value);is Boolean->editor.putBoolean(key,value);is Int->editor.putInt(key,value);is Long->editor.putLong(key,value);is Float->editor.putFloat(key,value);is Set<*>->editor.putStringSet(key,value.filterIsInstance<String>().toSet())}}
            editor.commit();created.forEach{runCatching{c.contentResolver.delete(it,null,null)}};folder.delete()
            sessions.forEach{id->
                UUID.fromString(id)
                File(c.filesDir,"transfer-records/$id.json").delete()
                File(c.filesDir,"transfer-records/$id.tmp").delete()
                for(root in listOf("outgoing","received","blobs")){
                    val parent=File(c.filesDir,root).canonicalFile
                    val child=File(parent,id).canonicalFile
                    check(child.parentFile==parent)
                    child.deleteRecursively()
                }
            }
        }
        runner.finish(code,result)
    }
}
