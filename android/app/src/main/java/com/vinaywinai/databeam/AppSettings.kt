package com.vinaywinai.databeam

import android.content.Context
import android.content.SharedPreferences
import android.net.Uri
import org.json.JSONArray
import org.json.JSONObject

enum class SettingsProfile(val label:String) {
    CASUAL("Basic"),
    PRO("Advanced");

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
        // Cache hit first (A12): p.all copies the whole map on every call;
        // our own writes clear legacy keys, so a ciphertext match implies
        // there are none to migrate.
        if(raw!=null && p===cachedPrefs && raw==cachedCiphertext){
            cachedStore?.let { return it to false }
        }
        val legacyKeys=p.all.entries.filter{(k,_)->k!=ENCRYPTED_KEY}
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
        val encrypted=SecureStorage.encryptString(c,SETTINGS_AAD,snapshot.toString(),markMigrated=false)
        val p=prefs(c)
        val editor=p.edit().clear().putString(ENCRYPTED_KEY,encrypted)
        if(sync) check(editor.commit()){failureMessage} else editor.apply()
        SecureStorage.recordMigrated(c,SETTINGS_AAD)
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
        if(blocked) return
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
        "disabledEngines","disabledEngine","easySendMeEnabled","defaultEngine","relay","customCrocRelays","activeCustomCrocRelayId","customIrohRelay","customIrohRelayEnabled","crocRoutePreference",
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
    fun settingsLoadBlocked(c:Context):Boolean = readStoreState(c).second
    private fun effectiveProfile(store:JSONObject):SettingsProfile {
        if(store.has("settingsProfile")) return SettingsProfile.fromStored(optStringOrNull(store,"settingsProfile"))
        val hasLegacyRelay=optString(store,"relay","").isNotBlank() || optString(store,"activeCustomCrocRelayId","").isNotBlank()
        return if(hasLegacyRelay) SettingsProfile.PRO else SettingsProfile.CASUAL
    }
    fun settingsProfile(c:Context)=effectiveProfile(readStore(c))
    fun isProProfile(c:Context)=settingsProfile(c)==SettingsProfile.PRO
    fun isBasicProfile(c:Context)=!isProProfile(c)
    /** True on upgraded installs (any saved preference exists) or once chosen on first run. */
    fun hasChosenProfile(c:Context):Boolean {
        val (store,blocked)=readStoreState(c)
        if(blocked) return true
        return optBoolean(store,"profileChosen",false) || store.length()>0
    }
    @Synchronized fun applySettingsProfile(c:Context,profile:SettingsProfile) {
        check(!settingsLoadBlocked(c)){"Saved settings could not be read. Existing settings were preserved."}
        updateStore(c,sync=true,"Could not save settings profile"){settings->
            settings.put("profileChosen",true)
            settings.put("settingsProfile",profile.name)
            if(profile==SettingsProfile.PRO){
                if(!settings.has("disabledEngines") && !settings.has("disabledEngine") && !settings.has("easySendMeEnabled")){
                    settings.put("disabledEngines",JSONArray())
                }
                if(!settings.has("crocRoutePreference")){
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
        if(!isProProfile(settings)) return EngineOptions.hiddenByDefault
        optStringSetOrNull(settings,"disabledEngines")?.let{return it}
        if(!settings.has("disabledEngine") && !settings.has("easySendMeEnabled") && !settings.has("defaultEngine")){
            return EngineOptions.hiddenByDefault
        }
        return buildSet {
            optStringOrNull(settings,"disabledEngine")?.takeIf{it in listOf("Sendme","Croc")}?.let{add(it)}
            if(!optBoolean(settings,"easySendMeEnabled",true))add("EasySendMe")
        }
    }
    private fun isProProfile(settings:JSONObject)=effectiveProfile(settings)==SettingsProfile.PRO
    private fun isBasicProfile(settings:JSONObject)=!isProProfile(settings)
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
    data class SavedCustomCrocRelay(
        val id:String,
        val endpoint:String,
        val password:String="",
    )

    private fun parseSavedCustomRelays(store:JSONObject):MutableList<SavedCustomCrocRelay> {
        val raw=optString(store,"customCrocRelays","")
        val out=mutableListOf<SavedCustomCrocRelay>()
        if(raw.isNotBlank()) {
            val arr=runCatching{JSONArray(raw)}.getOrNull()
            if(arr!=null) {
                for(i in 0 until arr.length()) {
                    val obj=arr.optJSONObject(i) ?: continue
                    val id=obj.optString("id").trim()
                    val ep=obj.optString("endpoint").trim()
                    if(id.isNotEmpty() && ep.isNotEmpty()) {
                        out.add(SavedCustomCrocRelay(id=id,endpoint=ep,password=obj.optString("password")))
                    }
                }
            }
        }
        if(out.isEmpty() && !store.has("customCrocRelays")) {
            val legacy=optString(store,"relay","").trim()
            if(legacy.isNotEmpty()) {
                out.add(SavedCustomCrocRelay(id="legacy-custom-relay",endpoint=legacy,password=""))
            }
        }
        return out
    }

    private fun serializeSavedCustomRelays(list:List<SavedCustomCrocRelay>):String {
        val arr=JSONArray()
        for(entry in list) {
            arr.put(JSONObject().put("id",entry.id).put("endpoint",entry.endpoint).put("password",entry.password))
        }
        return arr.toString()
    }

    fun savedCustomRelays(c:Context):List<SavedCustomCrocRelay> = parseSavedCustomRelays(readStore(c))

    fun activeCustomRelayId(c:Context):String? {
        val store=readStore(c)
        if(isBasicProfile(store))return null
        val saved=parseSavedCustomRelays(store)
        if(saved.isEmpty())return null
        val explicit=optStringOrNull(store,"activeCustomCrocRelayId")?.trim()?.takeIf{it.isNotEmpty()}
        if(explicit!=null) return explicit.takeIf{id->saved.any{it.id==id}}
        if(!store.has("customCrocRelays")) {
            val legacy=optString(store,"relay","").trim()
            if(legacy.isNotEmpty()) return saved.firstOrNull()?.id
        }
        return null
    }

    fun activeCustomRelay(c:Context):SavedCustomCrocRelay? {
        val id=activeCustomRelayId(c) ?: return null
        return savedCustomRelays(c).firstOrNull{it.id==id}
    }

    fun customRelayRequiresPassword(endpoint:String):Boolean =
        !RelayRecovery.isKnownPublicRelay(endpoint) && !RelayDns.isLoopbackEndpoint(endpoint)

    fun activeCustomRelayConfig(c:Context):Result<Pair<String,String>?> {
        val active=activeCustomRelay(c) ?: return Result.success(null)
        val validated=RelayRecovery.validateCustomRelayEndpoint(active.endpoint)
        if(validated.isFailure) return Result.failure(validated.exceptionOrNull()!!)
        val ep=validated.getOrThrow()
        val pass=active.password.trim()
        if(customRelayRequiresPassword(ep) && pass.isEmpty()) {
            return Result.failure(IllegalArgumentException("Custom relay $ep requires a relay password. Open Settings -> Relays to set it."))
        }
        return Result.success(ep to pass)
    }

    fun activeCustomRelayPassword(c:Context,endpoint:String=""):String {
        val active=activeCustomRelay(c) ?: return ""
        val targetNorm=endpoint.trim().lowercase()
        if(targetNorm.isEmpty() || active.endpoint.trim().lowercase()==targetNorm) {
            return active.password.trim()
        }
        return ""
    }

    fun easySendMeCrocRelay(c:Context):String =
        relay(c).takeIf{it.isNotEmpty() && RelayDns.isLoopbackEndpoint(it)}.orEmpty()

    internal fun isLocalIrohRelayHost(host:String):Boolean {
        val clean=host.trim().removePrefix("[").removeSuffix("]").trimEnd('.').lowercase()
        if(clean.isEmpty()) return false
        if(clean=="localhost" || clean.endsWith(".local") || clean.endsWith(".lan") ||
            clean.endsWith(".internal") || clean.endsWith(".home.arpa")) return true
        if(!RelayDns.isIpLiteral(clean)) return false
        return runCatching {
            val addr=java.net.InetAddress.getByName(clean)
            if(addr.isLoopbackAddress || addr.isSiteLocalAddress || addr.isLinkLocalAddress) {
                true
            } else {
                val bytes=addr.address
                bytes.size==16 && (bytes[0].toInt() and 0xFE)==0xFC
            }
        }.getOrDefault(false)
    }

    internal fun validateCustomIrohRelayUrl(raw:String):Result<String> {
        val trimmed=raw.trim()
        if(trimmed.isEmpty()) return Result.failure(IllegalArgumentException("Enter a custom Iroh relay URL."))
        if(trimmed.any{it.isWhitespace() || it.code<0x20 || it.code==0x7F}) {
            return Result.failure(IllegalArgumentException("Custom Iroh relay URL cannot contain spaces or control characters."))
        }
        val uri=runCatching{java.net.URI(trimmed)}.getOrElse {
            return Result.failure(IllegalArgumentException("Invalid custom Iroh relay URL."))
        }
        val scheme=uri.scheme?.lowercase().orEmpty()
        val host=uri.host?.takeIf{it.isNotBlank()}
            ?: return Result.failure(IllegalArgumentException("Custom Iroh relay URL is missing a host."))
        when(scheme) {
            "https" -> {}
            "http" -> if(!isLocalIrohRelayHost(host)) {
                return Result.failure(IllegalArgumentException("Custom Iroh relay URL must use https:// (http:// is only allowed for loopback or local LAN hosts)."))
            }
            else -> return Result.failure(IllegalArgumentException("Custom Iroh relay URL must start with https:// (or http:// for loopback/LAN hosts)."))
        }
        if(uri.rawUserInfo!=null) {
            return Result.failure(IllegalArgumentException("Custom Iroh relay URL cannot include credentials."))
        }
        if(uri.rawQuery!=null || uri.rawFragment!=null) {
            return Result.failure(IllegalArgumentException("Custom Iroh relay URL cannot include query parameters or fragments."))
        }
        if(uri.port!=-1 && uri.port !in 1..65535) {
            return Result.failure(IllegalArgumentException("Custom Iroh relay URL has an invalid port."))
        }
        val rawPath=uri.rawPath.orEmpty()
        val normalizedPath=if(rawPath.isEmpty()) "/" else if(rawPath.endsWith('/')) rawPath else "$rawPath/"
        val hostPart=if(':' in host && !host.startsWith("[")) "[$host]" else host.lowercase()
        val portPart=if(uri.port>0) ":${uri.port}" else ""
        return Result.success("$scheme://$hostPart$portPart$normalizedPath")
    }

    fun savedCustomIrohRelay(c:Context):String = optString(readStore(c),"customIrohRelay","").trim()

    fun isCustomIrohRelayEnabled(c:Context):Boolean {
        val store=readStore(c)
        val saved=optString(store,"customIrohRelay","").trim()
        return saved.isNotEmpty() && optBoolean(store,"customIrohRelayEnabled",true)
    }

    fun activeCustomIrohRelay(c:Context):String {
        val store=readStore(c)
        if(isBasicProfile(store)) return ""
        val saved=optString(store,"customIrohRelay","").trim()
        return if(saved.isNotEmpty() && optBoolean(store,"customIrohRelayEnabled",true)) saved else ""
    }

    @Synchronized fun saveCustomIrohRelay(c:Context,raw:String):Result<String> {
        val validated=validateCustomIrohRelayUrl(raw)
        if(validated.isFailure) return validated
        val normalized=validated.getOrThrow()
        updateStore(c,sync=true,"Could not save custom Iroh relay") { store ->
            store.put("customIrohRelay",normalized)
            store.put("customIrohRelayEnabled",true)
        }
        return Result.success(normalized)
    }

    @Synchronized fun setCustomIrohRelayEnabled(c:Context,enabled:Boolean) {
        updateStore(c,sync=true,"Could not update custom Iroh relay") { store ->
            val hasSaved=optString(store,"customIrohRelay","").trim().isNotEmpty()
            store.put("customIrohRelayEnabled",enabled && hasSaved)
        }
    }

    @Synchronized fun clearCustomIrohRelay(c:Context) {
        updateStore(c,sync=true,"Could not delete custom Iroh relay") { store ->
            store.remove("customIrohRelay")
            store.remove("customIrohRelayEnabled")
        }
    }

    private fun saveCustomRelays(store:JSONObject,list:List<SavedCustomCrocRelay>,activeId:String?,endpoint:String?) {
        store.put("customCrocRelays",serializeSavedCustomRelays(list))
        if(activeId!=null && endpoint!=null) {
            store.put("activeCustomCrocRelayId",activeId)
            store.put("relay",endpoint)
        } else {
            store.remove("activeCustomCrocRelayId")
            store.put("relay","")
        }
    }

    @Synchronized fun selectCustomRelay(c:Context,relayId:String?) {
        updateStore(c,sync=true,"Could not save relay selection") { store ->
            val list=parseSavedCustomRelays(store)
            val chosen=relayId?.let{id->list.firstOrNull{it.id==id}}
            saveCustomRelays(store,list,chosen?.id,chosen?.endpoint)
        }
    }

    @Synchronized fun upsertCustomRelay(c:Context,editId:String?,endpointRaw:String,passwordRaw:String):Result<SavedCustomCrocRelay> {
        val endpointResult=RelayRecovery.validateCustomRelayEndpoint(endpointRaw)
        if(endpointResult.isFailure) return Result.failure(endpointResult.exceptionOrNull()!!)
        val endpoint=endpointResult.getOrThrow()
        val password=passwordRaw.trim()
        if(customRelayRequiresPassword(endpoint) && password.isEmpty()) {
            return Result.failure(IllegalArgumentException("Password is required for custom non-public Croc relays."))
        }
        var savedEntry:SavedCustomCrocRelay?=null
        var dupError:String?=null
        updateStore(c,sync=true,"Could not save custom Croc relay") { store ->
            val list=parseSavedCustomRelays(store)
            val duplicate=list.any{it.endpoint.equals(endpoint,ignoreCase=true) && editId!=it.id}
            if(duplicate) {
                dupError="Relay $endpoint is already in your saved list."
                return@updateStore
            }
            if(editId!=null) {
                val idx=list.indexOfFirst{it.id==editId}
                if(idx>=0) {
                    val updated=SavedCustomCrocRelay(id=editId,endpoint=endpoint,password=password)
                    list[idx]=updated
                    savedEntry=updated
                    store.put("customCrocRelays",serializeSavedCustomRelays(list))
                    if(optString(store,"activeCustomCrocRelayId","")==editId) {
                        store.put("relay",endpoint)
                    }
                    return@updateStore
                }
                dupError="This saved relay no longer exists."
                return@updateStore
            }
            val newId="relay-${java.util.UUID.randomUUID().toString().replace("-","").take(12)}"
            val created=SavedCustomCrocRelay(id=newId,endpoint=endpoint,password=password)
            list.add(created)
            savedEntry=created
            saveCustomRelays(store,list,newId,endpoint)
        }
        dupError?.let{return Result.failure(IllegalArgumentException(it))}
        return savedEntry?.let { Result.success(it) } ?: Result.failure(IllegalStateException("Could not save custom relay"))
    }

    @Synchronized fun deleteCustomRelay(c:Context,relayId:String) {
        updateStore(c,sync=true,"Could not delete custom Croc relay") { store ->
            val list=parseSavedCustomRelays(store)
            list.removeAll{it.id==relayId}
            store.put("customCrocRelays",serializeSavedCustomRelays(list))
            if(optString(store,"activeCustomCrocRelayId","")==relayId) {
                store.remove("activeCustomCrocRelayId")
                store.put("relay","")
            }
        }
    }

    fun relay(c:Context):String {
        val store=readStore(c)
        if(isBasicProfile(store))return ""
        val active=activeCustomRelay(c)
        if(active!=null) return active.endpoint
        if(!store.has("customCrocRelays")) return optString(store,"relay","").trim()
        return ""
    }
    @Synchronized fun setRelay(c:Context,value:String){
        val trimmed=value.trim()
        updateStore(c,sync=false){store->
            val list=parseSavedCustomRelays(store)
            if(trimmed.isEmpty()) {
                saveCustomRelays(store,list,null,null)
            } else {
                val existing=list.firstOrNull{it.endpoint.equals(trimmed,ignoreCase=true)}
                val targetId=existing?.id ?: "relay-${java.util.UUID.randomUUID().toString().replace("-","").take(12)}"
                if(existing==null) {
                    list.add(SavedCustomCrocRelay(id=targetId,endpoint=trimmed,password=""))
                } else {
                    val idx=list.indexOfFirst{it.id==targetId}
                    list[idx]=existing.copy(endpoint=trimmed)
                }
                saveCustomRelays(store,list,targetId,trimmed)
            }
        }
    }
    fun crocRoutePreference(c:Context):CrocRoutePreference {
        val store=readStore(c)
        return if(isBasicProfile(store))CrocRoutePreference.PREFER_RELAY_KEEP_LAN
        else CrocRoutePreference.fromStored(optStringOrNull(store,"crocRoutePreference"))
    }
    fun setCrocRoutePreference(c:Context,value:CrocRoutePreference){updateStore(c,sync=false){it.put("crocRoutePreference",value.name)}}
    fun connectionDelayMode(c:Context):ConnectionDelayMode {
        val store=readStore(c)
        return if(isBasicProfile(store))ConnectionDelayMode.AUTO
        else ConnectionDelayMode.fromStored(optStringOrNull(store,"connectionDelayMode"))
    }
    fun setConnectionDelayMode(c:Context,value:ConnectionDelayMode){
        updateStore(c,sync=false){
            it.put("connectionDelayMode",value.name)
            it.remove("autoThirtySecReceives")
            it.remove("autoThirtySecSends")
        }
    }
    private fun autoThirtySecKey(action:String)=if(action=="send")"autoThirtySecSends" else "autoThirtySecReceives"
    fun autoThirtySecRemaining(c:Context,action:String):Int=optInt(readStore(c),autoThirtySecKey(action),0).coerceIn(0,3)
    fun setAutoThirtySecRemaining(c:Context,action:String,count:Int){
        updateStore(c,sync=true){it.put(autoThirtySecKey(action),count.coerceIn(0,3))}
    }
    @Synchronized fun consumeAutoThirtySecSlot(c:Context,action:String):Boolean {
        val key=autoThirtySecKey(action)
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
    fun broadcast(c:Context):Boolean {
        val store=readStore(c)
        return !isBasicProfile(store) && optBoolean(store,"sendmeBroadcast",false)
    }
    fun setBroadcast(c:Context,value:Boolean){updateStore(c,sync=false){it.put("sendmeBroadcast",value)}}
    fun verifySas(c:Context,action:String)=optBoolean(readStore(c),if(action=="send")"verifySasSend" else "verifySasReceive",false)
    fun setVerifySas(c:Context,action:String,value:Boolean){
        if(action !in listOf("send","receive"))return
        updateStore(c,sync=false){it.put(if(action=="send")"verifySasSend" else "verifySasReceive",value)}
    }
    fun skipDuplicateFiles(c:Context):Boolean {
        val store=readStore(c)
        return !isBasicProfile(store) && optBoolean(store,"skipDuplicateFiles",false)
    }
    fun unwrapPayload(c:Context)=readStore(c).let{
        if(isBasicProfile(it))true
        else if(it.has("unwrapPayload"))optBoolean(it,"unwrapPayload",true)
        else if(it.has("unwrapCroc") || it.has("unwrapSendme"))
            optBoolean(it,"unwrapCroc",false) || optBoolean(it,"unwrapSendme",false)
        else true
    }
    fun setUnwrapPayload(c:Context,value:Boolean){
        updateStore(c,sync=false){it.put("unwrapPayload",value).put("unwrapCroc",value).put("unwrapSendme",value)}
    }
    fun unwrapCroc(c:Context)=unwrapPayload(c)
    fun unwrapSendme(c:Context)=unwrapPayload(c)
    fun setSkipDuplicateFiles(c:Context,value:Boolean){updateStore(c,sync=false){it.put("skipDuplicateFiles",value)}}
    fun rawCleanupDays(c:Context):Int =
        optInt(readStore(c),"transferCleanupDays",7).takeIf{it==7 || it==30} ?: 0
    fun cleanupDays(c:Context):Int {
        val store=readStore(c)
        return if(isBasicProfile(store))7
        else optInt(store,"transferCleanupDays",7).takeIf{it==7 || it==30} ?: 0
    }
    fun setCleanupDays(c:Context,days:Int){updateStore(c,sync=false){it.put("transferCleanupDays",days)}}
    fun rawHistoryCapEnabled(c:Context):Boolean =
        optBoolean(readStore(c),"transferHistoryCap",true)
    fun historyCapEnabled(c:Context):Boolean {
        val store=readStore(c)
        return if(isBasicProfile(store))true else optBoolean(store,"transferHistoryCap",true)
    }
    fun setHistoryCapEnabled(c:Context,enabled:Boolean){updateStore(c,sync=false){it.put("transferHistoryCap",enabled)}}
    internal fun themeMode(c:Context)=ThemeTokens.Mode.fromWire(optString(readStore(c),"themeMode",ThemeTokens.Mode.DARK.wire))
    internal fun setThemeMode(c:Context,mode:ThemeTokens.Mode){updateStore(c,sync=false){it.put("themeMode",mode.wire)}}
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
