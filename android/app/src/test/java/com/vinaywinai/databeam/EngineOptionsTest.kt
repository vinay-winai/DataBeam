package com.vinaywinai.databeam

import org.junit.Assert.*
import org.junit.Test

class EngineOptionsTest {
    @Test fun hidingStandaloneModesKeepsEasySendMe(){
        assertEquals(listOf("Croc","Sendme","EasySendMe"),EngineOptions.modes(emptySet()))
        assertEquals(listOf("Croc","EasySendMe"),EngineOptions.modes(setOf("Sendme")))
        assertEquals(listOf("Sendme","EasySendMe"),EngineOptions.modes(setOf("Croc")))
        assertEquals(listOf("EasySendMe"),EngineOptions.modes(setOf("Croc","Sendme")))
    }
    @Test fun easysendmeCanBeDisabledWithoutRemovingCrocOrSendme(){
        val available=EngineOptions.modes(setOf("EasySendMe"))
        assertEquals(listOf("Croc","Sendme"),available)
        assertEquals("Croc",EngineOptions.defaultEngine("EasySendMe",available))
        assertEquals("Sendme",EngineOptions.defaultEngine("Sendme",available))
    }
    @Test fun defaultsUseAnEnabledEngineAndPreserveExplicitChoices(){
        assertEquals(listOf("EasySendMe"),EngineOptions.modes(EngineOptions.hiddenByDefault))
        assertEquals("EasySendMe",EngineOptions.defaultEngine(null,EngineOptions.modes(emptySet())))
        assertEquals("EasySendMe",EngineOptions.defaultEngine("EasySendMe",EngineOptions.modes(emptySet())))
        assertEquals("EasySendMe",EngineOptions.defaultEngine("Croc",EngineOptions.modes(setOf("Croc"))))
        assertEquals("EasySendMe",EngineOptions.defaultEngine("Sendme",EngineOptions.modes(setOf("Sendme"))))
        assertEquals("Croc",EngineOptions.defaultEngine(null,EngineOptions.modes(setOf("EasySendMe"))))
    }
    @Test fun theLastEnabledEngineCannotBeDisabled(){
        val all=EngineOptions.modes(emptySet()).toSet()
        for(engine in all){
            val disabled=all-engine
            try{EngineOptions.change(disabled,engine,false);fail("Disabled all modes")}catch(_:IllegalArgumentException){}
            assertEquals(emptySet<String>(),EngineOptions.change(setOf(engine),engine,true))
        }
    }
    @Test fun settingsProfileDefaultsToCasual(){
        assertEquals(SettingsProfile.CASUAL,SettingsProfile.fromStored(null))
        assertEquals(SettingsProfile.CASUAL,SettingsProfile.fromStored("CASUAL"))
        assertEquals(SettingsProfile.PRO,SettingsProfile.fromStored("PRO"))
        assertEquals(SettingsProfile.CASUAL,SettingsProfile.fromStored("unknown"))
    }
}
