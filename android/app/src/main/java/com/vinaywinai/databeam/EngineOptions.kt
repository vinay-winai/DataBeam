package com.vinaywinai.databeam

/** Each choice controls the modes exposed in the UI. EasySendMe uses both bundled engines internally. */
object EngineOptions {
    data class Info(val name:String,val summary:String,val pros:List<String>,val cons:List<String>)

    val all=listOf("Croc","Sendme","EasySendMe")
    val hiddenByDefault=setOf("Croc","Sendme")
    val details=listOf(
        Info(
            name="Croc",
            summary="Fast relay · Text & web · Works with croc CLI",
            pros=listOf(
                "Faster free public relays",
                "Can resume even when payload is modified (after review)",
                "Text transfers",
                "Browser peer (getcroc.com)",
                "Fewest disk writes and lowest free space needed",
            ),
            cons=listOf(
                "Weak custom codes without 2FA can be guessed (older Croc clients lack 2FA)",
                "Underperforms Sendme on direct connections",
                "Default relay/direct path is fixed at start (can't roam across network switches)",
                "Unstable/changing networks may drop transfer, requiring resume",
            ),
        ),
        Info(
            name="Sendme",
            summary="Best direct & roaming · Broadcast",
            pros=listOf(
                "Strongest default security (no 2FA needed)",
                "Best for unstable and changing networks",
                "Best performance in direct paths",
                "Broadcast mode (multiple receivers)",
            ),
            cons=listOf(
                "Requires a long exchange ticket/code",
                "If sender modifies payload, resume restarts from 0%",
                "More disk writes and up to ~2x temp space needed (Android / cross-drive blob cache)",
            ),
        ),
        Info(
            name="EasySendMe",
            summary="Short code + Sendme · DataBeam apps only",
            pros=listOf(
                "Sendme's direct speed and network-switch resilience",
                "Uses Croc's short code (+ optional 2FA) instead of long tickets",
            ),
            cons=listOf(
                "Same weak-code security con as Croc if 2FA is off",
                "Same fixed-payload resume and disk/temp-space overhead as Sendme",
            ),
        ),
    )

    fun summary(engine:String)=details.firstOrNull{it.name==engine}?.summary ?: details.last().summary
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
