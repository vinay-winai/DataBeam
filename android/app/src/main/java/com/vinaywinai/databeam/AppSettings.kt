package com.vinaywinai.databeam

import android.content.Context
import android.content.SharedPreferences
import android.net.Uri
import org.json.JSONArray
import org.json.JSONObject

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

enum class ConnectionDelayMode(val label:String) {
    AUTO("Auto (7s, 30s on VPN or slow path)"),
    SEVEN_SEC("7s"),
    THIRTY_SEC("30s");

    fun waitSeconds(vpnDetected:Boolean,slowPath:Boolean=false):Int = when(this) {
        AUTO -> if(vpnDetected || slowPath) 30 else 7
        SEVEN_SEC -> 7
        THIRTY_SEC -> 30
    }

    fun waitMillis(vpnDetected:Boolean,slowPath:Boolean=false):Long = waitSeconds(vpnDetected,slowPath) * 1_000L

    companion object {
        fun fromStored(value:String?)=entries.firstOrNull { it.name==value } ?: AUTO
    }
}

/** Defaults for new transfers. A running/paused transfer retains its own destination. */
object AppSettings {
    private const val ENCRYPTED_KEY="__enc_settings_v1"
    private const val SETTINGS_AAD="databeam:settings:v1"
    @Volatile private var cachedStore:JSONObject?=null
    @Volatile private var cachedCiphertext:String?=null
    @Volatile private var cachedPrefs:SharedPreferences?=null

    internal fun resetCacheForTests() {
        cachedStore=null
        cachedCiphertext=null
        cachedPrefs=null
    }

    private fun prefs(c:Context)=c.getSharedPreferences("settings",Context.MODE_PRIVATE)

    @Synchronized private fun readStoreState(c:Context):Pair<JSONObject,Boolean> {
        val p=prefs(c)
        val raw=p.getString(ENCRYPTED_KEY,null)
        val legacyKeys=p.all.entries.filter{(k,_)->k!=ENCRYPTED_KEY}
        if(legacyKeys.isEmpty() && raw!=null && p===cachedPrefs && raw==cachedCiphertext){
            cachedStore?.let { return it to false }
        }
        var blocked=false
        val obj=if(!raw.isNullOrBlank()){
            val parsed=runCatching{JSONObject(SecureStorage.decryptString(c,SETTINGS_AAD,raw))}.getOrNull()
            if(parsed==null){
                blocked=true
                JSONObject()
            } else parsed
        } else {
            JSONObject()
        }
        if(blocked){
            return obj to true
        }
        if(legacyKeys.isNotEmpty()){
            for((k,v) in legacyKeys){
                if(obj.has(k))continue
                when(v){
                    is Set<*>->obj.put(k,JSONArray(v.filterIsInstance<String>()))
                    is Boolean,is Int,is Long,is String->obj.put(k,v)
                }
            }
            return writeStore(c,obj,sync=true) to false
        }
        cachedPrefs=p
        cachedCiphertext=raw
        cachedStore=obj
        return obj to false
    }

    @Synchronized private fun readStore(c:Context):JSONObject = readStoreState(c).first

    @Synchronized private fun writeStore(c:Context,obj:JSONObject,sync:Boolean,failureMessage:String="Could not save settings"):JSONObject {
        val snapshot=JSONObject(obj.toString())
        val encrypted=SecureStorage.encryptString(c,SETTINGS_AAD,snapshot.toString())
        val p=prefs(c)
        val editor=p.edit().clear().putString(ENCRYPTED_KEY,encrypted)
        if(sync) check(editor.commit()){failureMessage} else editor.apply()
        cachedPrefs=p
        cachedCiphertext=encrypted
        cachedStore=snapshot
        return snapshot
    }

    @Synchronized private fun updateStore(c:Context,sync:Boolean,failureMessage:String="Could not save settings",mutate:(JSONObject)->Unit) {
        val (store,blocked)=readStoreState(c)
        if(blocked)return
        val copy=JSONObject(store.toString())
        mutate(copy)
        writeStore(c,copy,sync,failureMessage)
    }

    @Synchronized fun clearForCompatBreak(c:Context) {
        val (store,blocked)=readStoreState(c)
        if(blocked){
            check(prefs(c).edit().clear().commit()){"Could not clear incompatible settings"}
            resetCacheForTests()
            return
        }
        val copy=JSONObject(store.toString())
        val dropKeys=copy.keys().asSequence().filter { key ->
            key in listOf("verifySasSend","verifySasReceive") ||
                key.startsWith("code-") ||
                key.startsWith("recent-")
        }.toList()
        if(dropKeys.isNotEmpty()){
            for(key in dropKeys) copy.remove(key)
            writeStore(c,copy,sync=true)
        }
    }

    private fun optStringOrNull(obj:JSONObject,key:String):String? =
        if(obj.has(key) && !obj.isNull(key)) obj.get(key).toString() else null

    private fun optString(obj:JSONObject,key:String,fallback:String):String =
        optStringOrNull(obj,key) ?: fallback

    private fun optBoolean(obj:JSONObject,key:String,fallback:Boolean):Boolean =
        if(obj.has(key) && !obj.isNull(key)) obj.optBoolean(key,fallback) else fallback

    private fun optInt(obj:JSONObject,key:String,fallback:Int):Int =
        if(obj.has(key) && !obj.isNull(key)) obj.optInt(key,fallback) else fallback

    private fun optStringSetOrNull(obj:JSONObject,key:String):Set<String>? {
        val arr=obj.optJSONArray(key) ?: return null
        return buildSet { for(i in 0 until arr.length()) add(arr.getString(i)) }
    }

    private val transferDefaultKeys=listOf(
        "disabledEngines","disabledEngine","easySendMeEnabled","defaultEngine","relay","crocRoutePreference",
        "connectionDelayMode","autoThirtySecReceives","autoThirtySecSends",
        "sendmeBroadcast","skipDuplicateFiles","unwrapPayload","unwrapCroc","unwrapSendme",
        "transferCleanupDays","transferHistoryCap"
    )
    @Synchronized fun resetDefaults(c:Context) {
        updateStore(c,sync=true,"Could not reset settings"){settings->
            for(key in listOf("settingsProfile","verifySasSend","verifySasReceive") + transferDefaultKeys +
                listOf("saveFolder","saveFolderLabel") + settings.keys().asSequence().filter{it.startsWith("settingsExpanded-")}.toList()){
                settings.remove(key)
            }
        }
    }
    fun settingsProfile(c:Context)=SettingsProfile.fromStored(optStringOrNull(readStore(c),"settingsProfile"))
    fun isProProfile(c:Context)=settingsProfile(c)==SettingsProfile.PRO
    @Synchronized fun applySettingsProfile(c:Context,profile:SettingsProfile) {
        updateStore(c,sync=true,"Could not save settings profile"){settings->
            when(profile){
                SettingsProfile.CASUAL->{
                    settings.put("settingsProfile",SettingsProfile.CASUAL.name)
                    for(key in transferDefaultKeys)settings.remove(key)
                }
                SettingsProfile.PRO->{
                    settings.put("settingsProfile",SettingsProfile.PRO.name)
                    settings.put("disabledEngines",JSONArray())
                    settings.remove("disabledEngine")
                    settings.remove("easySendMeEnabled")
                    settings.put("crocRoutePreference",CrocRoutePreference.PREFER_DIRECT.name)
                }
            }
        }
    }
    fun settingsSectionExpanded(c:Context,section:String)=optBoolean(readStore(c),"settingsExpanded-$section",false)
    fun setSettingsSectionExpanded(c:Context,section:String,expanded:Boolean){
        updateStore(c,sync=false){settings->
            if(expanded){
                for(key in settings.keys().asSequence().filter{it.startsWith("settingsExpanded-")}.toList())settings.put(key,false)
            }
            settings.put("settingsExpanded-$section",expanded)
        }
    }
    fun collapseSettingsSections(c:Context){
        updateStore(c,sync=false){settings->
            for(key in settings.keys().asSequence().filter{it.startsWith("settingsExpanded-")}.toList())settings.remove(key)
        }
    }
    private fun disabledEngines(c:Context):Set<String> {
        val settings=readStore(c)
        optStringSetOrNull(settings,"disabledEngines")?.let{return it}
        if(!settings.has("disabledEngine") && !settings.has("easySendMeEnabled") && !settings.has("defaultEngine")){
            return EngineOptions.hiddenByDefault
        }
        return buildSet {
            optStringOrNull(settings,"disabledEngine")?.takeIf{it in listOf("Sendme","Croc")}?.let{add(it)}
            if(!optBoolean(settings,"easySendMeEnabled",true))add("EasySendMe")
        }
    }
    fun modes(c:Context)=EngineOptions.modes(disabledEngines(c))
    fun engineEnabled(c:Context,engine:String)=engine in modes(c)
    @Synchronized fun setEngineEnabled(c:Context,engine:String,enabled:Boolean){
        updateStore(c,sync=true,"Could not save engine settings"){settings->
            val disabled=EngineOptions.change(disabledEngines(c),engine,enabled)
            settings.put("disabledEngines",JSONArray(disabled.toList()))
                .remove("disabledEngine")
            settings.remove("easySendMeEnabled")
        }
    }
    fun defaultEngine(c:Context)=EngineOptions.defaultEngine(optStringOrNull(readStore(c),"defaultEngine"),modes(c))
    @Synchronized fun setDefaultEngine(c:Context,engine:String){
        require(engine in modes(c)){"Choose an enabled engine"}
        updateStore(c,sync=true,"Could not save the default engine"){settings->
            settings.put("defaultEngine",engine)
        }
    }
    fun relay(c:Context)=optString(readStore(c),"relay","")
    fun setRelay(c:Context,value:String){updateStore(c,sync=false){it.put("relay",value.trim())}}
    fun crocRoutePreference(c:Context)=CrocRoutePreference.fromStored(optStringOrNull(readStore(c),"crocRoutePreference"))
    fun setCrocRoutePreference(c:Context,value:CrocRoutePreference){updateStore(c,sync=false){it.put("crocRoutePreference",value.name)}}
    fun connectionDelayMode(c:Context)=ConnectionDelayMode.fromStored(optStringOrNull(readStore(c),"connectionDelayMode"))
    fun setConnectionDelayMode(c:Context,value:ConnectionDelayMode){
        updateStore(c,sync=false){
            it.put("connectionDelayMode",value.name)
            it.remove("autoThirtySecReceives")
            it.remove("autoThirtySecSends")
        }
    }
    fun autoThirtySecReceives(c:Context):Int=optInt(readStore(c),"autoThirtySecReceives",0).coerceIn(0,3)
    fun setAutoThirtySecReceives(c:Context,count:Int){
        updateStore(c,sync=true){it.put("autoThirtySecReceives",count.coerceIn(0,3))}
    }
    fun autoThirtySecSends(c:Context):Int=optInt(readStore(c),"autoThirtySecSends",0).coerceIn(0,3)
    fun setAutoThirtySecSends(c:Context,count:Int){
        updateStore(c,sync=true){it.put("autoThirtySecSends",count.coerceIn(0,3))}
    }
    fun autoThirtySecRemaining(c:Context,action:String):Int=
        if(action=="send") autoThirtySecSends(c) else autoThirtySecReceives(c)
    fun setAutoThirtySecRemaining(c:Context,action:String,count:Int){
        if(action=="send") setAutoThirtySecSends(c,count) else setAutoThirtySecReceives(c,count)
    }
    @Synchronized fun consumeAutoThirtySecSlot(c:Context,action:String):Boolean {
        val key=if(action=="send") "autoThirtySecSends" else "autoThirtySecReceives"
        var consumed=false
        updateStore(c,sync=true){settings->
            val cur=optInt(settings,key,0).coerceIn(0,3)
            if(cur>0){
                settings.put(key,cur-1)
                consumed=true
            }
        }
        return consumed
    }
    fun broadcast(c:Context)=optBoolean(readStore(c),"sendmeBroadcast",false)
    fun setBroadcast(c:Context,value:Boolean){updateStore(c,sync=false){it.put("sendmeBroadcast",value)}}
    fun verifySas(c:Context,action:String)=optBoolean(readStore(c),if(action=="send")"verifySasSend" else "verifySasReceive",false)
    fun setVerifySas(c:Context,action:String,value:Boolean){
        if(action !in listOf("send","receive"))return
        updateStore(c,sync=false){it.put(if(action=="send")"verifySasSend" else "verifySasReceive",value)}
    }
    fun skipDuplicateFiles(c:Context)=optBoolean(readStore(c),"skipDuplicateFiles",false)
    fun unwrapPayload(c:Context)=readStore(c).let{
        if(it.has("unwrapPayload"))optBoolean(it,"unwrapPayload",true)
        else if(it.has("unwrapCroc") || it.has("unwrapSendme"))
            optBoolean(it,"unwrapCroc",false) || optBoolean(it,"unwrapSendme",false)
        else true
    }
    fun setUnwrapPayload(c:Context,value:Boolean){
        updateStore(c,sync=false){it.put("unwrapPayload",value).put("unwrapCroc",value).put("unwrapSendme",value)}
    }
    fun unwrapCroc(c:Context)=unwrapPayload(c)
    fun setUnwrapCroc(c:Context,value:Boolean)=setUnwrapPayload(c,value)
    fun unwrapSendme(c:Context)=unwrapPayload(c)
    fun setUnwrapSendme(c:Context,value:Boolean)=setUnwrapPayload(c,value)
    fun setSkipDuplicateFiles(c:Context,value:Boolean){updateStore(c,sync=false){it.put("skipDuplicateFiles",value)}}
    fun cleanupDays(c:Context)=optInt(readStore(c),"transferCleanupDays",7).takeIf{it==7 || it==30} ?: 0
    fun setCleanupDays(c:Context,days:Int){updateStore(c,sync=false){it.put("transferCleanupDays",days)}}
    fun historyCapEnabled(c:Context)=optBoolean(readStore(c),"transferHistoryCap",true)
    fun setHistoryCapEnabled(c:Context,enabled:Boolean){updateStore(c,sync=false){it.put("transferHistoryCap",enabled)}}
    fun folder(c:Context)=optString(readStore(c),"saveFolder","")
    fun folderLabel(c:Context)=optString(readStore(c),"saveFolderLabel","Downloads / DataBeam")
    fun setFolder(c:Context,uri:Uri?,label:String="Downloads / DataBeam"){
        updateStore(c,sync=false){it.put("saveFolder",uri?.toString() ?: "").put("saveFolderLabel",label)}
    }
    fun code(c:Context,mode:String)=optString(readStore(c),"code-$mode","")
    fun setCode(c:Context,mode:String,code:String){updateStore(c,sync=false){it.put("code-$mode",code)}}
    fun recent(c:Context,mode:String,action:String):List<String>{
        val values=runCatching{JSONArray(optString(readStore(c),"recent-$mode-$action","[]"))}.getOrDefault(JSONArray())
        return (0 until values.length()).map{values.getString(it).trim()}
            .filter{it.isNotEmpty() && !RelayRecovery.isRandomCode(it)}
            .distinct().take(5)
    }
    @Synchronized fun remember(c:Context,mode:String,action:String,code:String){
        val clean=code.trim()
        if(clean.isBlank() || mode=="Sendme" || RelayRecovery.isRandomCode(clean))return
        val values=(listOf(clean)+recent(c,mode,action)).distinct().take(5)
        updateStore(c,sync=false){
            it.put("recent-$mode-$action",JSONArray(values).toString())
            if(action=="send")it.put("code-$mode",clean)
        }
    }
    fun clearRecent(c:Context,mode:String,action:String){updateStore(c,sync=false){it.remove("recent-$mode-$action")}}
}
