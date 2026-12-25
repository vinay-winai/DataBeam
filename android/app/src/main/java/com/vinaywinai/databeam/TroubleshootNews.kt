package com.vinaywinai.databeam

import android.content.Context
import android.os.SystemClock
import java.util.concurrent.atomic.AtomicBoolean

/** A bounded background guide check. Offline failures retain the last unread badge. */
object TroubleshootNews {
    const val GUIDE_URL="https://github.com/vinay-winai/DataBeam/blob/main/troubleshoot.md"
    private const val RAW_URL="https://raw.githubusercontent.com/vinay-winai/DataBeam/main/troubleshoot.md"
    private const val CHECK_INTERVAL_MS = 30L * 60L * 1000L
    private const val RETRY_INTERVAL_MS = 5L * 60L * 1000L
    private const val KEY_NEXT_CHECK_WALL_MS = "next_check_wall_ms"
    private val checking=AtomicBoolean(false)
    private var bundled:String?=null
    private fun prefs(c:Context)=c.applicationContext.getSharedPreferences("troubleshoot-news",0)
    @Synchronized private fun load(c:Context):GuideNews {
        val appCtx=c.applicationContext
        val baseline=bundled ?: GuideNews.revision(appCtx.assets.open("troubleshoot.md").bufferedReader().use{it.readText()}).also{bundled=it}
        val preferences=prefs(appCtx)
        val latest=preferences.getString("latest",null)
        val seen=GuideNews.initialSeen(preferences.getString("seen",null),latest,baseline)
        if(!preferences.contains("seen"))preferences.edit().putString("seen",seen).apply()
        return GuideNews(seen,latest)
    }
    fun hasUnread(c:Context)=load(c).hasUnread()
    @Synchronized fun markRead(c:Context){val news=load(c);news.markRead();prefs(c).edit().putString("seen",news.seen).commit()}
    @Synchronized fun observe(c:Context,revision:String){prefs(c).edit().putString("latest",revision).commit()}
    fun check(c:Context,force:Boolean=false,changed:()->Unit){
        val appCtx=c.applicationContext
        val now=System.currentTimeMillis()
        val nextCheck=prefs(appCtx).getLong(KEY_NEXT_CHECK_WALL_MS,0L)
        if((!force && now<nextCheck) || !checking.compareAndSet(false,true))return
        Thread{
            try {
                val revision=fetch()
                observe(appCtx,revision)
                prefs(appCtx).edit().putLong(KEY_NEXT_CHECK_WALL_MS,System.currentTimeMillis()+CHECK_INTERVAL_MS).apply()
                changed()
            }catch(_:Exception){
                prefs(appCtx).edit().putLong(KEY_NEXT_CHECK_WALL_MS,System.currentTimeMillis()+RETRY_INTERVAL_MS).apply()
            }
            finally{checking.set(false)}
        }.apply{name="DataBeam guide news";isDaemon=true;start()}
    }
    private fun fetch():String {
        val text = NetworkStatus.fetchHttpsText(
            url = RAW_URL,
            maxBytes = 1024 * 1024,
            httpError = { "Guide unavailable" },
            timeoutError = "Guide check timed out",
            sizeError = "Guide exceeds size limit",
        )
        check(text.isNotBlank()) { "Empty guide" }
        return GuideNews.revision(text)
    }
}
