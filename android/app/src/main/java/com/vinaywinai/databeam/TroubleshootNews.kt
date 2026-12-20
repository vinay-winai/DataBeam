package com.vinaywinai.databeam

import android.content.Context
import android.os.SystemClock
import java.util.concurrent.atomic.AtomicBoolean

/** A bounded background guide check. Offline failures retain the last unread badge. */
object TroubleshootNews {
    const val GUIDE_URL="https://github.com/vinay-winai/DataBeam/blob/main/troubleshoot.md"
    private const val RAW_URL="https://raw.githubusercontent.com/vinay-winai/DataBeam/main/troubleshoot.md"
    private val checking=AtomicBoolean(false)
    @Volatile private var nextCheck=0L
    private var bundled:String?=null
    private fun prefs(c:Context)=c.getSharedPreferences("troubleshoot-news",0)
    @Synchronized private fun load(c:Context):GuideNews {
        val baseline=bundled ?: GuideNews.revision(c.assets.open("troubleshoot.md").bufferedReader().use{it.readText()}).also{bundled=it}
        val preferences=prefs(c)
        val latest=preferences.getString("latest",null)
        val seen=GuideNews.initialSeen(preferences.getString("seen",null),latest,baseline)
        if(!preferences.contains("seen"))preferences.edit().putString("seen",seen).apply()
        return GuideNews(seen,latest)
    }
    fun hasUnread(c:Context)=load(c).hasUnread()
    @Synchronized fun markRead(c:Context){val news=load(c);news.markRead();prefs(c).edit().putString("seen",news.seen).commit()}
    @Synchronized fun observe(c:Context,revision:String){prefs(c).edit().putString("latest",revision).commit()}
    fun check(c:Context,force:Boolean=false,changed:()->Unit){
        if((!force && SystemClock.elapsedRealtime()<nextCheck) || !checking.compareAndSet(false,true))return
        Thread{
            try {
                val revision=fetch()
                observe(c,revision);nextCheck=SystemClock.elapsedRealtime()+30*60*1000L;changed()
            }catch(_:Exception){nextCheck=SystemClock.elapsedRealtime()+5*60*1000L}
            finally{checking.set(false)}
        }.apply{name="DataBeam guide news";start()}
    }
    private fun fetch():String {
        val text = NetworkStatus.fetchHttpsText(
            url = "$RAW_URL?check=${System.currentTimeMillis()}",
            maxBytes = 1024 * 1024,
            httpError = { "Guide unavailable" },
            timeoutError = "Guide check timed out",
            sizeError = "Guide exceeds size limit",
        )
        check(text.isNotBlank()) { "Empty guide" }
        return GuideNews.revision(text)
    }
}
