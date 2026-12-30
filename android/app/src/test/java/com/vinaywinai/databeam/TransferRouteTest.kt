package com.vinaywinai.databeam

import org.junit.Assert.*
import org.junit.Test

class TransferRouteTest {
    @Test fun crocFilePreferencesPreserveAutoAndPassMutuallyExclusiveEngineOptions(){
        assertEquals(CrocRoutePreference.PREFER_RELAY_KEEP_LAN,CrocRoutePreference.fromStored(null))
        assertEquals(CrocRoutePreference.PREFER_RELAY_KEEP_LAN,CrocRoutePreference.fromStored("unknown"))
        assertEquals(CrocRoutePreference.AUTO,CrocRoutePreference.fromStored("AUTO"))
        assertTrue(CrocRoutePreference.AUTO.fileArguments.isEmpty())
        assertEquals(listOf("--transport","auto","--prefer-direct"),CrocRoutePreference.fromStored("PREFER_DIRECT").fileArguments)
        assertEquals(listOf("--transport","relay"),CrocRoutePreference.fromStored("PREFER_RELAY_KEEP_LAN").fileArguments)
        assertEquals(listOf("--transport","relay","--no-local"),CrocRoutePreference.fromStored("ALWAYS_RELAY").fileArguments)
        assertEquals(CrocRoutePreference.ALWAYS_RELAY,CrocRoutePreference.fromStored("PREFER_RELAY"))
    }

    @Test fun finishedReceiverKeepsItsActualPathAndNextReceiverReplacesIt(){
        val s=org.json.JSONObject()
        TransferRoute.senderEvent(s,"first","direct");TransferRoute.senderEvent(s,"first","closed")
        assertEquals(0,s.getJSONObject("senderRoutes").length())
        assertEquals("direct",s.getJSONObject("lastSenderRoutes").getString("first"))
        s.put("timing",org.json.JSONObject().put("complete",true))
        TransferRoute.senderEvent(s,"second","relay")
        assertEquals(1,s.getJSONObject("lastSenderRoutes").length())
        assertEquals("relay",s.getJSONObject("lastSenderRoutes").getString("second"))
    }
    @Test fun relayCanUpgradeToDirectAndTeardownKeepsTheLatestKnownPath(){
        val s=org.json.JSONObject()
        TransferRoute.senderEvent(s,"a","relay");TransferRoute.senderEvent(s,"a","direct")
        TransferRoute.senderEvent(s,"a","unknown");TransferRoute.senderEvent(s,"a","closed")
        assertEquals("direct",s.getJSONObject("lastSenderRoutes").getString("a"))
        TransferRoute.receiveEvent(s,"relay");TransferRoute.receiveEvent(s,"direct");TransferRoute.receiveEvent(s,"unknown")
        assertEquals("direct",s.getString("route"))
        assertEquals("direct",TransferRoute.selected(org.json.JSONArray("[{selected:false,route:relay},{selected:true,route:direct}]")))
    }
    @Test fun crocReportsOnlyDirectionEvidence(){
        assertEquals("relay",TransferRoute.croc("Sending (->203.0.113.7)"))
        assertEquals("relay",TransferRoute.croc("Receiving (<-203.0.113.7)"))
        assertEquals("direct",TransferRoute.croc("Sending (10.0.0.2->169.254.83.107)"))
        assertEquals("direct",TransferRoute.croc("\u001b[32mReceiving (10.0.0.2<-169.254.83.107)\u001b[0m"))
        assertEquals("relay",TransferRoute.crocEvent("DATABEAM_ROUTE_V1 relay"))
        assertEquals("derp",TransferRoute.crocEvent("DATABEAM_ROUTE_V1 derp"))
        assertEquals("direct",TransferRoute.crocEvent("\u001b[32mDATABEAM_ROUTE_V1 direct\u001b[0m"))
        assertNull(TransferRoute.crocEvent("DATABEAM_ROUTE_V1 unknown"))
        assertNull(ProgressEvents.crocPhase("DATABEAM_ROUTE_V1 derp"))
        assertNull(ProgressEvents.crocPhase("DATABEAM_ROUTE_V1 relay"))
        for(line in listOf("Sending 'file.bin' (1 MB)","relay connection failed","Receiving (<-)","Sending (file)"))assertNull(TransferRoute.croc(line))
    }
    @Test fun simultaneousReceiversDoNotProduceFalseSinglePath(){
        assertEquals("Direct + Relay",TransferRoute.label(listOf("direct","relay")))
        assertEquals("DERP relay",TransferRoute.label(listOf("derp")))
        assertEquals("Direct",TransferRoute.label(listOf("direct","direct")))
        assertEquals("Connecting…",TransferRoute.label(listOf("unknown")))
        assertEquals("Relay · other connection pending",TransferRoute.label(listOf("relay","unknown")))
    }

    @Test fun connectionSummaryStaysHiddenUntilActualRouteIsKnown(){
        val preparingSend=org.json.JSONObject()
            .put("mode","EasySendMe")
            .put("action","send")
            .put("status","running")
            .put("preparing",true)
            .put("phase","Preparing")
        assertNull(TransferRoute.connectionSummary(preparingSend))

        val waitingSend=org.json.JSONObject()
            .put("mode","Sendme")
            .put("action","send")
            .put("status","running")
            .put("phase","Waiting for receiver")
        assertNull(TransferRoute.connectionSummary(waitingSend))

        val waitingCroc=org.json.JSONObject()
            .put("mode","Croc")
            .put("action","send")
            .put("status","running")
            .put("phase","Waiting for receiver")
        assertNull(TransferRoute.connectionSummary(waitingCroc))

        waitingSend.put("senderRoutes",org.json.JSONObject().put("peer1","direct"))
        assertEquals("Connection · Direct",TransferRoute.connectionSummary(waitingSend))

        val completedCroc=org.json.JSONObject()
            .put("mode","Croc")
            .put("action","send")
            .put("status","complete")
            .put("route","relay")
        assertEquals("Connection used · Relay",TransferRoute.connectionSummary(completedCroc))

        val derpCroc=org.json.JSONObject()
            .put("mode","Croc")
            .put("action","receive")
            .put("status","running")
            .put("route","derp")
        assertEquals("Connection · DERP relay",TransferRoute.connectionSummary(derpCroc))
        assertEquals("Connection used · Direct · Hotspot", TransferRoute.connectionSummary(org.json.JSONObject().put("action","receive").put("mode","Croc").put("status","complete").put("route","direct").put("directLinkKind","hotspot")))
        assertEquals("Connection · Direct · Offline LAN", TransferRoute.connectionSummary(org.json.JSONObject().put("action","receive").put("mode","Croc").put("status","running").put("route","direct").put("directLinkKind","offline_lan")))
        assertEquals("Connection · Connecting… · Offline LAN", TransferRoute.connectionSummary(org.json.JSONObject().put("action","receive").put("mode","Croc").put("status","running").put("directLinkKind","offline_lan")))
        assertEquals("Connection used · Hotspot", TransferRoute.connectionSummary(org.json.JSONObject().put("action","receive").put("mode","Croc").put("status","complete").put("directLinkKind","hotspot")))
        assertEquals("Connection used · Direct · Offline LAN", TransferRoute.connectionSummary(org.json.JSONObject().put("action","send").put("mode","Sendme").put("status","complete").put("localOnly",true).put("lastSenderRoutes",org.json.JSONObject().put("p1","direct"))))
        assertEquals("Direct · Offline LAN", TransferRoute.historyRouteText(org.json.JSONObject().put("route","direct").put("directLinkKind","offline_lan")))
        assertEquals("Hotspot", TransferRoute.historyRouteText(org.json.JSONObject().put("directLinkKind","hotspot")))
        assertEquals("Direct · Offline LAN", TransferRoute.historyRouteText(org.json.JSONObject().put("localOnly",true).put("lastSenderRoutes",org.json.JSONObject().put("p1","direct"))))
        assertNull(TransferRoute.historyRouteText(org.json.JSONObject()))
    }
}
