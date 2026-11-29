package com.vinaywinai.databeam

import android.content.Context
import android.net.Uri
import org.json.JSONArray

enum class CrocRoutePreference(val label:String,val fileArguments:List<String>) {
    AUTO("Auto",emptyList()),
    PREFER_DIRECT("Prefer Direct",listOf("--transport","auto","--prefer-direct")),
    PREFER_RELAY_KEEP_LAN("Prefer Relay (keep LAN)",listOf("--transport","relay")),
    ALWAYS_RELAY("Always Relay",listOf("--transport","relay","--no-local"));

    companion object {
        fun fromStored(value:String?)=when(value){
            "PREFER_RELAY"->ALWAYS_RELAY
            else->entries.firstOrNull { it.name==value } ?: AUTO
        }
    }
}

/** Defaults for new transfers. A running/paused transfer retains its own destination. */
object AppSettings {
    private fun prefs(c:Context)=c.getSharedPreferences("settings",Context.MODE_PRIVATE)
    fun settingsSectionExpanded(c:Context,section:String)=prefs(c).getBoolean("settingsExpanded-$section",section=="transfers")
    fun setSettingsSectionExpanded(c:Context,section:String,expanded:Boolean){
        prefs(c).edit().putBoolean("settingsExpanded-$section",expanded).apply()
    }
    fun disabledEngine(c:Context)=prefs(c).getString("disabledEngine","").orEmpty().takeIf{it in listOf("Sendme","Croc")} ?: ""
    fun easySendMeAvailable(c:Context)=disabledEngine(c).isEmpty()
    fun modes(c:Context)=EngineOptions.modes(disabledEngine(c),prefs(c).getBoolean("easySendMeEnabled",true))
    fun engineEnabled(c:Context,engine:String)=engine in modes(c)
    @Synchronized fun setEngineEnabled(c:Context,engine:String,enabled:Boolean){
        val settings=prefs(c)
        var disabled=disabledEngine(c)
        var easyEnabled=settings.getBoolean("easySendMeEnabled",true)
        val edit=settings.edit()
        if(engine=="EasySendMe"){
            require(easySendMeAvailable(c)){"Enable Croc and Sendme to use EasySendMe"}
            easyEnabled=enabled
            edit.putBoolean("easySendMeEnabled",easyEnabled)
        }else{
            disabled=EngineOptions.change(disabled,engine,enabled)
            edit.putString("disabledEngine",disabled)
        }
        val available=EngineOptions.modes(disabled,easyEnabled)
        val default=settings.getString("defaultEngine",null)
        if(default!=null && default !in available)edit.putString("defaultEngine",EngineOptions.defaultEngine(default,available))
        check(edit.commit()){"Could not save engine settings"}
    }
    fun defaultEngine(c:Context)=EngineOptions.defaultEngine(prefs(c).getString("defaultEngine",null),modes(c))
    @Synchronized fun setDefaultEngine(c:Context,engine:String){
        require(engine in modes(c)){"Choose an enabled engine"}
        check(prefs(c).edit().putString("defaultEngine",engine).commit()){"Could not save the default engine"}
    }
    fun relay(c:Context)=prefs(c).getString("relay","")!!
    fun setRelay(c:Context,value:String){prefs(c).edit().putString("relay",value.trim()).apply()}
    fun crocRoutePreference(c:Context)=CrocRoutePreference.fromStored(prefs(c).getString("crocRoutePreference",null))
    fun setCrocRoutePreference(c:Context,value:CrocRoutePreference){prefs(c).edit().putString("crocRoutePreference",value.name).apply()}
    fun broadcast(c:Context)=prefs(c).getBoolean("sendmeBroadcast",false)
    fun setBroadcast(c:Context,value:Boolean){prefs(c).edit().putBoolean("sendmeBroadcast",value).apply()}
    fun skipDuplicateFiles(c:Context)=prefs(c).getBoolean("skipDuplicateFiles",false)
    fun unwrapCroc(c:Context)=prefs(c).getBoolean("unwrapCroc",false)
    fun setUnwrapCroc(c:Context,value:Boolean){prefs(c).edit().putBoolean("unwrapCroc",value).apply()}
    fun unwrapSendme(c:Context)=prefs(c).getBoolean("unwrapSendme",false)
    fun setUnwrapSendme(c:Context,value:Boolean){prefs(c).edit().putBoolean("unwrapSendme",value).apply()}
    fun setSkipDuplicateFiles(c:Context,value:Boolean){prefs(c).edit().putBoolean("skipDuplicateFiles",value).apply()}
    fun cleanupDays(c:Context)=prefs(c).getInt("transferCleanupDays",7).takeIf{it==7 || it==30} ?: 0
    fun setCleanupDays(c:Context,days:Int){prefs(c).edit().putInt("transferCleanupDays",days).apply()}
    fun folder(c:Context)=prefs(c).getString("saveFolder","")!!
    fun folderLabel(c:Context)=prefs(c).getString("saveFolderLabel","Downloads / DataBeam")!!
    fun setFolder(c:Context,uri:Uri?,label:String="Downloads / DataBeam"){
        prefs(c).edit().putString("saveFolder",uri?.toString() ?: "").putString("saveFolderLabel",label).apply()
    }
    fun code(c:Context,mode:String)=prefs(c).getString("code-$mode","")!!
    fun setCode(c:Context,mode:String,code:String){prefs(c).edit().putString("code-$mode",code).apply()}
    fun recent(c:Context,mode:String,action:String):List<String>{
        val values=runCatching{JSONArray(prefs(c).getString("recent-$mode-$action","[]"))}.getOrDefault(JSONArray())
        return (0 until values.length()).map{values.getString(it)}.distinct().take(5)
    }
    @Synchronized fun remember(c:Context,mode:String,action:String,code:String){
        if(code.isBlank() || mode=="Sendme")return
        val values=(listOf(code)+recent(c,mode,action)).distinct().take(5)
        prefs(c).edit().putString("recent-$mode-$action",JSONArray(values).toString()).apply()
        if(action=="send")setCode(c,mode,code)
    }
    fun clearRecent(c:Context,mode:String,action:String){prefs(c).edit().remove("recent-$mode-$action").apply()}
}
