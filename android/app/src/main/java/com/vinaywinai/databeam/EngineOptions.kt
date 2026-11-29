package com.vinaywinai.databeam

/** EasySendMe can be hidden independently and needs both underlying engines. */
object EngineOptions {
    const val CROC_HISTORY_ACTION=5
    fun modes(disabled:String,easySendMeEnabled:Boolean=true)=when(disabled){
        "Sendme"->listOf("Croc")
        "Croc"->listOf("Sendme")
        else->if(easySendMeEnabled)listOf("EasySendMe","Sendme","Croc") else listOf("Sendme","Croc")
    }
    fun engines(disabled:String)=listOf("Croc","Sendme").filter{it!=disabled}
    fun defaultEngine(stored:String?,modes:List<String>)=stored?.takeIf{it in modes}
        ?: "Croc".takeIf{it in modes} ?: modes.first()
    fun change(disabled:String,engine:String,enabled:Boolean):String {
        require(engine in listOf("Sendme","Croc"))
        if(enabled)return if(disabled==engine)"" else disabled
        require(disabled.isEmpty() || disabled==engine){"Keep at least one engine enabled"}
        return engine
    }
    fun quickActions(modes:List<String>)=buildList{
        if("Croc" in modes)add(1)
        if("Sendme" in modes)add(2)
        if("Croc" in modes)add(3)
        if("EasySendMe" in modes)add(4)
        add(CROC_HISTORY_ACTION)
    }
}
