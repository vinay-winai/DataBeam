package com.vinaywinai.databeam

import org.junit.Assert.*
import org.junit.Test

class EngineOptionsTest {
    @Test fun disablingAnEngineAlsoHidesItsCombinedModeAndQuickActions(){
        assertEquals(listOf("EasySendMe","Sendme","Croc"),EngineOptions.modes(""))
        assertEquals(listOf(1,2,3,4,EngineOptions.CROC_HISTORY_ACTION),EngineOptions.quickActions(EngineOptions.modes("")))
        assertEquals(listOf("Croc"),EngineOptions.modes("Sendme"))
        assertEquals(listOf(1,3,EngineOptions.CROC_HISTORY_ACTION),EngineOptions.quickActions(EngineOptions.modes("Sendme")))
        assertEquals(listOf("Sendme"),EngineOptions.modes("Croc"))
        assertEquals(listOf(2,EngineOptions.CROC_HISTORY_ACTION),EngineOptions.quickActions(EngineOptions.modes("Croc")))
    }
    @Test fun easysendmeCanBeDisabledWithoutRemovingCrocOrSendme(){
        val available=EngineOptions.modes("",easySendMeEnabled=false)
        assertEquals(listOf("Sendme","Croc"),available)
        assertEquals(listOf(1,2,3,EngineOptions.CROC_HISTORY_ACTION),EngineOptions.quickActions(available))
        assertEquals("Croc",EngineOptions.defaultEngine("EasySendMe",available))
        assertEquals("Sendme",EngineOptions.defaultEngine("Sendme",available))
    }
    @Test fun defaultsUseAnEnabledEngineAndPreserveExplicitChoices(){
        assertEquals("Croc",EngineOptions.defaultEngine(null,EngineOptions.modes("")))
        assertEquals("EasySendMe",EngineOptions.defaultEngine("EasySendMe",EngineOptions.modes("")))
        assertEquals("Sendme",EngineOptions.defaultEngine("Croc",EngineOptions.modes("Croc")))
        assertEquals("Croc",EngineOptions.defaultEngine("Sendme",EngineOptions.modes("Sendme")))
    }
    @Test fun theLastEnabledEngineCannotBeDisabled(){
        for(engine in listOf("Sendme","Croc")){
            val disabled=EngineOptions.change("",engine,false)
            val other=if(engine=="Croc")"Sendme" else "Croc"
            try{EngineOptions.change(disabled,other,false);fail("Disabled both engines")}catch(_:IllegalArgumentException){}
            assertEquals("",EngineOptions.change(disabled,engine,true))
        }
    }
}
