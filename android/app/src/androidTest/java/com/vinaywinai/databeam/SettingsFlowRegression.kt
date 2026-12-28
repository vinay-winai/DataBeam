package com.vinaywinai.databeam

import android.app.*
import android.content.*
import android.os.Bundle
import android.view.View
import android.widget.*
import org.json.JSONObject
import java.io.File
import java.util.UUID

/** Actual settings widgets, native resume choices, QR gates and external folder reuse. */
object SettingsFlowRegression {
    fun run(r:Instrumentation,args:Bundle){
        val c=r.targetContext;val savedSettings=PrefsBackup(c.getSharedPreferences("settings",0))
        val transfer=c.getSharedPreferences("transfer",0);val original=transfer.getString("state",null)
        var activity:MainActivity?=null;var exit=1;val out=Bundle()
        fun main(block:()->Unit)=r.runOnMain(block)
        fun field(name:String)=activity.mainField(name)
        fun invoke(name:String){activity.callMain(name)}
        fun modeNames():List<String>{val spinner=field("mode") as Spinner;return (0 until spinner.adapter.count).map{spinner.adapter.getItem(it).toString()}}
        fun settingsOpen(){main{navigationButton(activity,"settings").performClick()}}
        fun closeSettings(){main{navigationButton(activity,"send").performClick()}}
        fun quickActions():List<String>{
            var labels=emptyList<String>()
            fun titles(view:View):List<String> {
                if(view is LinearLayout && view.isClickable && view.childCount>=2){
                    val copy=view.getChildAt(1) as? LinearLayout
                    val title=copy?.getChildAt(0) as? TextView
                    if(title!=null)return listOf(title.text.toString())
                }
                return if(view is android.view.ViewGroup)(0 until view.childCount).flatMap{titles(view.getChildAt(it))} else emptyList()
            }
            main{
                navigationButton(activity,"send").performClick()
                (activity as MainActivity).showQuickActions()
                val drawer=field("quickPanel") as Dialog
                labels=titles(drawer.window!!.decorView)
                drawer.dismiss()
            }
            return labels
        }
        fun render(s:JSONObject){TransferService.saveState(c,s,sync=true);main{(activity as MainActivity).render()}}
        fun screenshot(name:String){r.saveScreenshot(c.cacheDir,name)}
        fun shell(command:String)=android.os.ParcelFileDescriptor.AutoCloseInputStream(r.uiAutomation.executeShellCommand(command)).bufferedReader().use{it.readText()}
        fun resumed():Triple<String,String,String>{
            val dump=shell("dumpsys activity activities")
            val line=dump.lineSequence().firstOrNull{it.contains("topResumedActivity=ActivityRecord")}
                ?:dump.lineSequence().first{it.contains("ResumedActivity:") && it.contains("ActivityRecord")}
            val m=Regex("ActivityRecord\\{(\\S+) u\\d+ (\\S+) t(\\d+)").find(line) ?: error(line)
            return Triple(m.groupValues[1],m.groupValues[2],m.groupValues[3])
        }
        try{
            check(!TransferService.isBusy())
            AppSettings.resetDefaults(c)
            AppSettings.applySettingsProfile(c,SettingsProfile.PRO)
            AppSettings.setEngineEnabled(c,"Croc",false)
            AppSettings.setEngineEnabled(c,"Sendme",false)
            activity=r.launchMainActivity()
            r.waitForIdleSync()
            check(modeNames()==listOf("EasySendMe"))
            val ticket=args.getString("ticket")!!;check(NativeBridge.hash(ticket).isNotEmpty())
            val allQuickActions=listOf("Send text","Send to browser","EasySendMe","Broadcast","Show pairing QR","Scan QR or enter code","Discovery mode")
            check(quickActions()==listOf("Send files")+allQuickActions)
            main{
                val scan=MainActivity::class.java.getDeclaredMethod("acceptScannedCode",String::class.java).apply{isAccessible=true}
                scan.invoke(activity,ticket)
                check((field("mode") as Spinner).selectedItem=="Sendme")
                check(navigationButton(activity,"receive").isSelected)
                check((field("code") as EditText).text.toString()==ticket)
                check(!AppSettings.engineEnabled(c,"Sendme"))
                scan.invoke(activity,"generated-short-code")
                check((field("mode") as Spinner).selectedItem=="Croc")
                check(!AppSettings.engineEnabled(c,"Croc"))
            }
            settingsOpen();main{
                (field("crocEngineToggle") as Switch).isChecked=true
                (field("sendmeEngineToggle") as Switch).isChecked=true
            };closeSettings()
            settingsOpen();main{(field("crocEngineToggle") as Switch).isChecked=false}
            check(modeNames()==listOf("Sendme","EasySendMe"));main{
                (field("sendmeEngineToggle") as Switch).isChecked=false
                (field("easySendMeEngineToggle") as Switch).isChecked=false
                check((field("easySendMeEngineToggle") as Switch).isChecked)
            }
            check(modeNames()==listOf("EasySendMe"));closeSettings();check(quickActions()==listOf("Send files")+allQuickActions)
            main{
                check((field("quickBack") as View).visibility==View.GONE)
                (activity as MainActivity).showQuickActions()
                val drawer=field("quickPanel") as Dialog
                check(drawer.window!!.decorView.findView{it is TextView && it.text=="Send files"}!!.let{((it.parent as? View)?.parent as? View) ?: it}.performClick())
                check((field("mode") as Spinner).selectedItem=="Croc")
                check(field("quickCrocRelayKeepLan")==true)
                check((field("quickBack") as View).visibility==View.VISIBLE)
                val backBtn=field("quickBack") as Button
                check(backBtn.minimumWidth==0 && backBtn.minimumHeight==0)
                check(backBtn.paddingLeft==0 && backBtn.paddingTop==0 && backBtn.paddingRight==0 && backBtn.paddingBottom==0)
                check(!backBtn.includeFontPadding && backBtn.gravity==android.view.Gravity.CENTER)
                backBtn.performClick()
                check((field("mode") as Spinner).selectedItem=="EasySendMe")
                check((field("quickBack") as View).visibility==View.GONE)
            }
            main{check((field("contentSwitch") as View).visibility==View.GONE);check((field("sendCode") as View).visibility==View.VISIBLE)}
            settingsOpen();main{(field("crocEngineToggle") as Switch).isChecked=true;(field("sendmeEngineToggle") as Switch).isChecked=false}
            check(modeNames()==listOf("Croc","EasySendMe"));screenshot("settings-engines-test.png");closeSettings();check(quickActions()==allQuickActions)
            main{check((field("broadcastChoice") as View).visibility==View.GONE)}
            render(JSONObject().put("id",UUID.randomUUID().toString()).put("mode","Croc").put("action","receive").put("status","complete").put("text",ticket))
            main{check((field("receiveTextTicket") as View).visibility==View.VISIBLE)}
            render(JSONObject().put("id",UUID.randomUUID().toString()).put("mode","Sendme").put("action","receive").put("status","paused").put("ticket",ticket))
            main{navigationButton(activity,"transfer").performClick();check((field("transferPanel") as View).visibility==View.VISIBLE)}
            settingsOpen();main{(field("sendmeEngineToggle") as Switch).isChecked=true};closeSettings()
            check(modeNames()==listOf("Croc","Sendme","EasySendMe"));check(quickActions()==allQuickActions)
            for(mode in listOf("Sendme","EasySendMe")){
                render(JSONObject().put("id",UUID.randomUUID().toString()).put("mode",mode).put("action","receive").put("status","paused").put("ticket",ticket).put("code","same-short-code"))
                main{
                    navigationButton(activity,"transfer").performClick()
                    (field("resumeButton") as Button).performClick()
                    val dialog=field("resumeDialog") as AlertDialog
                    check(dialog.findViewById<TextView>(android.R.id.message).text.contains("Resume session"))
                    check(dialog.getButton(DialogInterface.BUTTON_POSITIVE).text.toString()=="Sender restarted")
                    check(dialog.getButton(DialogInterface.BUTTON_NEUTRAL).text.toString()=="Resume session")
                }
                if(mode=="EasySendMe")screenshot("easy-resume-prompt-test.png")
                main{
                    (field("resumeDialog") as AlertDialog).getButton(DialogInterface.BUTTON_POSITIVE).performClick()
                }
                r.waitForIdleSync()
                main{
                    (field("reconnectDialog") as AlertDialog).getButton(DialogInterface.BUTTON_NEGATIVE).performClick()
                }
                check(!TransferService.isBusy())
            }
            if(args.getString("visibility_only")!="true"){
                // Settings and the completed card use the same folder method.
                main{(activity as MainActivity).openDownloadFolder(AppSettings.folder(c),"")};Thread.sleep(1200)
                val first=resumed();check(!first.second.startsWith(c.packageName+"/"))
                main{(c.getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager).appTasks.first{it.taskInfo.taskId==activity!!.taskId}.moveToFront()}
                Thread.sleep(600);main{(activity as MainActivity).openDownloadFolder(AppSettings.folder(c),"")};Thread.sleep(1000)
                val second=resumed();check(first.second==second.second)
                if(first==second)out.putString("folder_reused",second.second+" task "+second.third)
                else {
                    check(second.second==args.getString("folder_handler") && args.getString("folder_document_mode")=="2"){
                        "Unexpected duplicate file-manager activity: $first -> $second"
                    }
                    out.putString("folder_reuse_limitation",second.second+" declares documentLaunchMode=always; tasks "+first.third+" and "+second.third)
                }
            }
            out.putString("result","PASS default picker, Quick actions, hidden-engine QR routing and native Resume choices");exit=0
        }catch(e:Throwable){out.putString("error",e.stackTraceToString())}
        finally{
            main{(field("resumeDialog") as? AlertDialog)?.dismiss();(field("reconnectDialog") as? AlertDialog)?.dismiss();activity?.finish()}
            savedSettings.restore()
            restoreTransferState(c,original,clearFirst=false)
        }
        r.finish(exit,out)
    }
}
