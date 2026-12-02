package com.vinaywinai.databeam

import android.content.Context
import android.net.Uri
import org.json.JSONArray

enum class SettingsProfile(val label:String) {
    CASUAL("Casual"),
    PRO("Pro");

    companion object {
        fun fromStored(value:String?)=entries.firstOrNull { it.name==value } ?: CASUAL
    }
}

enum class CrocRoutePreference(val label:String,val fileArguments:List<String>) {
    AUTO("Auto",emptyList()),
    PREFER_DIRECT("Prefer Direct",listOf("--transport","auto","--prefer-direct")),
    PREFER_RELAY_KEEP_LAN("Prefer Relay (keep LAN)",listOf("--transport","relay")),
    ALWAYS_RELAY("Always Relay",listOf("--transport","relay","--no-local"));

    companion object {
        fun fromStored(value:String?)=when(value){
            "PREFER_RELAY"->ALWAYS_RELAY
            else->entries.firstOrNull { it.name==value } ?: PREFER_RELAY_KEEP_LAN
        }
    }
}

/** Defaults for new transfers. A running/paused transfer retains its own destination. */
object AppSettings {
    private fun prefs(c:Context)=c.getSharedPreferences("settings",Context.MODE_PRIVATE)
    private val transferDefaultKeys=listOf(
        "disabledEngines","disabledEngine","easySendMeEnabled","defaultEngine","relay","crocRoutePreference",
        "sendmeBroadcast","skipDuplicateFiles","unwrapPayload","unwrapCroc","unwrapSendme","transferCleanupDays",
        "transferHistoryCap"
    )
    @Synchronized fun resetDefaults(c:Context) {
        val settings=prefs(c)
        val edit=settings.edit()
        for(key in listOf("settingsProfile") + transferDefaultKeys +
            listOf("saveFolder","saveFolderLabel") + settings.all.keys.filter{it.startsWith("settingsExpanded-")}){
            edit.remove(key)
        }
        check(edit.commit()){"Could not reset settings"}
    }
    fun settingsProfile(c:Context)=SettingsProfile.fromStored(prefs(c).getString("settingsProfile",null))
    fun isProProfile(c:Context)=settingsProfile(c)==SettingsProfile.PRO
    @Synchronized fun applySettingsProfile(c:Context,profile:SettingsProfile) {
        val edit=prefs(c).edit()
        when(profile){
            SettingsProfile.CASUAL->{
                edit.putString("settingsProfile",SettingsProfile.CASUAL.name)
                for(key in transferDefaultKeys)edit.remove(key)
            }
            SettingsProfile.PRO->{
                edit.putString("settingsProfile",SettingsProfile.PRO.name)
                edit.putStringSet("disabledEngines",emptySet())
                edit.remove("disabledEngine").remove("easySendMeEnabled")
                edit.putString("crocRoutePreference",CrocRoutePreference.PREFER_DIRECT.name)
            }
        }
        check(edit.commit()){"Could not save settings profile"}
    }
    fun settingsSectionExpanded(c:Context,section:String)=prefs(c).getBoolean("settingsExpanded-$section",false)
    fun setSettingsSectionExpanded(c:Context,section:String,expanded:Boolean){
        val edit=prefs(c).edit()
        if(expanded){
            for(key in prefs(c).all.keys){if(key.startsWith("settingsExpanded-"))edit.putBoolean(key,false)}
        }
        edit.putBoolean("settingsExpanded-$section",expanded).apply()
    }
    fun collapseSettingsSections(c:Context){
        val edit=prefs(c).edit()
        for(key in prefs(c).all.keys){if(key.startsWith("settingsExpanded-"))edit.remove(key)}
        edit.apply()
    }
    private fun disabledEngines(c:Context):Set<String> {
        val settings=prefs(c)
        settings.getStringSet("disabledEngines",null)?.let{return it}
        if(!settings.contains("disabledEngine") && !settings.contains("easySendMeEnabled") && !settings.contains("defaultEngine")){
            return EngineOptions.hiddenByDefault
        }
        return buildSet {
            settings.getString("disabledEngine",null)?.takeIf{it in listOf("Sendme","Croc")}?.let{add(it)}
            if(!settings.getBoolean("easySendMeEnabled",true))add("EasySendMe")
        }
    }
    fun modes(c:Context)=EngineOptions.modes(disabledEngines(c))
    fun engineEnabled(c:Context,engine:String)=engine in modes(c)
    @Synchronized fun setEngineEnabled(c:Context,engine:String,enabled:Boolean){
        val settings=prefs(c)
        val disabled=EngineOptions.change(disabledEngines(c),engine,enabled)
        val edit=settings.edit().putStringSet("disabledEngines",disabled)
            .remove("disabledEngine").remove("easySendMeEnabled")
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
    fun unwrapPayload(c:Context)=prefs(c).let{
        if(it.contains("unwrapPayload"))it.getBoolean("unwrapPayload",true)
        else if(it.contains("unwrapCroc") || it.contains("unwrapSendme"))
            it.getBoolean("unwrapCroc",false) || it.getBoolean("unwrapSendme",false)
        else true
    }
    fun setUnwrapPayload(c:Context,value:Boolean){
        prefs(c).edit().putBoolean("unwrapPayload",value).putBoolean("unwrapCroc",value).putBoolean("unwrapSendme",value).apply()
    }
    fun unwrapCroc(c:Context)=unwrapPayload(c)
    fun setUnwrapCroc(c:Context,value:Boolean)=setUnwrapPayload(c,value)
    fun unwrapSendme(c:Context)=unwrapPayload(c)
    fun setUnwrapSendme(c:Context,value:Boolean)=setUnwrapPayload(c,value)
    fun setSkipDuplicateFiles(c:Context,value:Boolean){prefs(c).edit().putBoolean("skipDuplicateFiles",value).apply()}
    fun cleanupDays(c:Context)=prefs(c).getInt("transferCleanupDays",7).takeIf{it==7 || it==30} ?: 0
    fun setCleanupDays(c:Context,days:Int){prefs(c).edit().putInt("transferCleanupDays",days).apply()}
    fun historyCapEnabled(c:Context)=prefs(c).getBoolean("transferHistoryCap",true)
    fun setHistoryCapEnabled(c:Context,enabled:Boolean){prefs(c).edit().putBoolean("transferHistoryCap",enabled).apply()}
    fun folder(c:Context)=prefs(c).getString("saveFolder","")!!
    fun folderLabel(c:Context)=prefs(c).getString("saveFolderLabel","Downloads / DataBeam")!!
    fun setFolder(c:Context,uri:Uri?,label:String="Downloads / DataBeam"){
        prefs(c).edit().putString("saveFolder",uri?.toString() ?: "").putString("saveFolderLabel",label).apply()
    }
    fun code(c:Context,mode:String)=prefs(c).getString("code-$mode","")!!
    fun setCode(c:Context,mode:String,code:String){prefs(c).edit().putString("code-$mode",code).apply()}
    fun recent(c:Context,mode:String,action:String):List<String>{
        val values=runCatching{JSONArray(prefs(c).getString("recent-$mode-$action","[]"))}.getOrDefault(JSONArray())
        return (0 until values.length()).map{values.getString(it).trim()}
            .filter{it.isNotEmpty() && !RelayRecovery.isRandomCode(it)}
            .distinct().take(5)
    }
    @Synchronized fun remember(c:Context,mode:String,action:String,code:String){
        val clean=code.trim()
        if(clean.isBlank() || mode=="Sendme" || RelayRecovery.isRandomCode(clean))return
        val values=(listOf(clean)+recent(c,mode,action)).distinct().take(5)
        prefs(c).edit().putString("recent-$mode-$action",JSONArray(values).toString()).apply()
        if(action=="send")setCode(c,mode,clean)
    }
    fun clearRecent(c:Context,mode:String,action:String){prefs(c).edit().remove("recent-$mode-$action").apply()}
}
