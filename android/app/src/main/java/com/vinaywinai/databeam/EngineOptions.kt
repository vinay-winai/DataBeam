package com.vinaywinai.databeam

/** Each choice controls the modes exposed in the UI. EasySendMe uses both bundled engines internally. */
object EngineOptions {
    val all=listOf("Croc","Sendme","EasySendMe")
    val hiddenByDefault=setOf("Croc","Sendme")
    fun modes(disabled:Set<String>)=all.filterNot(disabled::contains).ifEmpty{all}
    fun defaultEngine(stored:String?,modes:List<String>)=stored?.takeIf{it in modes}
        ?: "EasySendMe".takeIf{it in modes}
        ?: modes.first()
    fun change(disabled:Set<String>,engine:String,enabled:Boolean):Set<String> {
        require(engine in all)
        val next=if(enabled)disabled-engine else disabled+engine
        require(all.any{it !in next}){"Keep at least one engine visible in the default picker"}
        return next
    }
}
