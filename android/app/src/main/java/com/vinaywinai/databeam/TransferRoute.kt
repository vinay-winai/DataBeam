package com.vinaywinai.databeam

object TransferRoute {
    private val knownRoutes=setOf("direct","derp","relay")
    private val orderedLabels=listOf("direct" to "Direct","derp" to "DERP relay","relay" to "Relay")

    fun isKnown(value:String):Boolean=value in knownRoutes

    fun senderEvent(state:org.json.JSONObject,connection:String,value:String){
        val routes=state.optJSONObject("senderRoutes") ?: org.json.JSONObject()
        if(value=="closed")routes.remove(connection) else {
            if(routes.length()==0 && state.optJSONObject("timing")?.optBoolean("complete")==true)state.remove("lastSenderRoutes")
            routes.put(connection,value)
            val last=state.optJSONObject("lastSenderRoutes") ?: org.json.JSONObject()
            // A path can become unselected during teardown. Keep the latest
            // known transport instead of replacing it with "unknown".
            if(isKnown(value))last.put(connection,value)
            state.put("lastSenderRoutes",last)
        }
        if(routes.length()>1)state.put("timingConcurrent",true)
        state.put("senderRoutes",routes)
    }
    fun selected(paths:org.json.JSONArray):String?=(0 until paths.length()).asSequence()
        .map{paths.getJSONObject(it)}.firstOrNull{it.optBoolean("selected")}
        ?.optString("route")?.takeIf(::isKnown)

    fun receiveEvent(state:org.json.JSONObject,value:String){
        if(isKnown(value))state.put("route",value)
    }
    private val crocAnsi=Regex("\u001B\\[[0-?]*[ -/]*[@-~]")
    private fun cleanCrocLine(line:String)=line.replace(crocAnsi,"").trim().lowercase()

    fun crocEvent(line:String):String? {
        val clean=cleanCrocLine(line)
        return if(clean.startsWith("databeam_route_v1 "))clean.removePrefix("databeam_route_v1 ").trim().takeIf(::isKnown) else null
    }

    /** Croc's direction line describes the payload path; relay configuration does not. */
    fun croc(line:String):String? {
        val clean=cleanCrocLine(line)
        val body=when {
            clean.startsWith("sending (")->clean.removePrefix("sending (")
            clean.startsWith("receiving (")->clean.removePrefix("receiving (")
            else->return null
        }.substringBefore(')').trim()
        if(body.contains('\''))return null
        val arrow=Regex("->|<-").find(body) ?: return null
        if(body.substring(arrow.range.last+1).isBlank())return null
        return if(arrow.range.first==0)"relay" else "direct"
    }
    fun label(routes:Collection<String>):String {
        val known=routes.filter(::isKnown).toSet()
        val ordered=orderedLabels.mapNotNull{(key,text)->text.takeIf{key in known}}
        val result=if(ordered.isNotEmpty())ordered.joinToString(" + ") else "Connecting…"
        return if(known.isNotEmpty() && routes.any{it !in known})"$result · other connection pending" else result
    }

    private fun directLinkSuffix(s:org.json.JSONObject):String = when {
        s.optString("directLinkKind")=="hotspot" -> " · Hotspot"
        s.optString("directLinkKind")=="offline_lan" || s.optBoolean("localOnly") -> " · Offline LAN"
        else -> ""
    }

    fun historyRouteText(s:org.json.JSONObject):String? {
        val suffix=directLinkSuffix(s)
        val routeLabel=s.optString("route").takeIf(::isKnown)?.let{label(listOf(it))}
            ?: s.optJSONObject("lastSenderRoutes")?.let{last->
                val values=last.keys().asSequence().map{last.optString(it)}.filter(::isKnown).toList()
                if(values.isNotEmpty()) label(values) else null
            }
        return when {
            routeLabel!=null -> "$routeLabel$suffix"
            suffix.isNotEmpty() -> suffix.removePrefix(" · ")
            else -> null
        }
    }

    fun connectionSummary(s:org.json.JSONObject):String? {
        val receiving=s.optString("action")=="receive"
        val running=s.optString("status")=="running"
        val stopping=s.optString("status")=="stopping"
        val completedSender=TransferLabels.senderFinished(s)
        val prefix=if(completedSender || (!running && !stopping))"Connection used" else "Connection"
        val suffix=directLinkSuffix(s)
        if(!receiving && s.optString("mode")!="Croc"){
            val paths=if(completedSender || (!running && !stopping))
                s.optJSONObject("lastSenderRoutes") ?: s.optJSONObject("senderRoutes")
            else s.optJSONObject("senderRoutes")
            val lastPaths=s.optJSONObject("lastSenderRoutes")
            val pathValues=paths?.keys()?.asSequence()?.map{
                paths.optString(it).takeIf(::isKnown)
                    ?: lastPaths?.optString(it,"unknown") ?: "unknown"
            }?.toList() ?: emptyList()
            if(pathValues.none(::isKnown)){
                if(suffix.isEmpty())return null
                return if(running || stopping)"$prefix · Connecting…$suffix" else "$prefix$suffix"
            }
            return "$prefix · ${label(pathValues)}$suffix"
        }
        val crocRoute=s.optString("route","unknown")
        if(!isKnown(crocRoute)){
            if(suffix.isEmpty())return null
            return if(running || stopping)"$prefix · Connecting…$suffix" else "$prefix$suffix"
        }
        return "$prefix · ${label(listOf(crocRoute))}$suffix"
    }
}
