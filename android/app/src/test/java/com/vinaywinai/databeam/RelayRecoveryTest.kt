package com.vinaywinai.databeam
import org.junit.Assert.*
import org.junit.Test
import org.junit.Before

class RelayRecoveryTest {
    @Test fun localDataPortTimeoutIsNotAPublicRelayOutage(){
        val error="relay connection failed: could not connect transfer ports: dial tcp 192.168.1.64:9010: i/o timeout"
        assertTrue(RelayRecovery.localChannelFailure(error))
        assertFalse(RelayRecovery.transportError(error))
        assertTrue(RelayRecovery.transportError(error.replace("192.168.1.64","142.132.189.179")))
    }
    private lateinit var words:Set<String>
    private fun isPhrase(value:String,count:Int=3):Boolean=if(count==1)value in words else
        value.indices.any{index->value[index]=='-' && value.take(index) in words && isPhrase(value.substring(index+1),count-1)}
    @Before fun loadDesktopWords() {
        val text=javaClass.getResourceAsStream("/google-english-no-swears.txt")!!.bufferedReader().use{it.readText()}
        words=text.lineSequence().filter{it.isNotBlank()}.toSet()
        RelayRecovery.initializeWordList(text)
    }
    @Test fun bareRelayConnectionFailureTriggersTroubleshooting(){
        assertTrue(RelayRecovery.transportError("relay connection failed"))
        assertTrue(RelayRecovery.transportError("relay connection failed: 3.getcroc.com:9009"))
        assertFalse(RelayRecovery.transportError("relay connection failed: incorrect password"))
        assertFalse(RelayRecovery.transportError("room not found"))
    }
    @Test fun generatedCodesUseThreeWordsFromTheDesktopDictionary() {
        assertEquals(7223,words.size)
        repeat(100){
            val code=RelayRecovery.newCode()
            assertTrue(code,isPhrase(code))
        }
    }
    @Test fun replacementConnectsPeersToTheChosenReachableRelay() {
        for(endpoint in RelayRecovery.relays) {
            val code=RelayRecovery.replacement("my-custom-code",endpoint)
            assertNotEquals("my-custom-code",code)
            assertEquals(endpoint,RelayRecovery.relay(code))
            assertTrue(code,isPhrase(code))
        }
    }
    @Test fun randomCodeDetectorIdentifiesGeneratedCodesAndSkipsCustomCodes(){
        repeat(50){
            val random=RelayRecovery.newCode()
            assertTrue(random,RelayRecovery.isRandomCode(random))
            assertTrue("$random-esm",RelayRecovery.isRandomCode("$random-esm"))
            assertTrue("${random.uppercase()}-ESM",RelayRecovery.isRandomCode("${random.uppercase()}-ESM"))
        }
        for(custom in listOf("my-custom-code","doggydog","doggydog-esm","preserve-this-recent-code","room-42")){
            assertFalse(custom,RelayRecovery.isRandomCode(custom))
        }
    }
    @Test fun probesReturnOnlyReachableRelaysAndHandleExceptions() {
        val result=RelayRecovery.healthy(stopped={false},connect={endpoint->
            if(endpoint.startsWith("3."))error("Simulated network failure")
            endpoint.startsWith("1.") || endpoint.startsWith("4.")
        })
        assertEquals(listOf("1.getcroc.com:9009","4.getcroc.com:9009"),result)
        assertTrue(RelayRecovery.healthy(stopped={false},connect={false}).isEmpty())
    }
    @Test fun cancellationDoesNotWaitForSlowProbes() {
        val start=System.nanoTime()
        val result=RelayRecovery.healthy(stopped={true},connect={Thread.sleep(10000);true})
        assertTrue(result.isEmpty())
        assertTrue((System.nanoTime()-start)/1000000<1000)
    }
    @Test fun authenticationAndFileErrorsNeverTriggerCodeReplacement() {
        assertTrue(RelayRecovery.transportError("could not connect to 3.getcroc.com:9009: dial tcp: i/o timeout"))
        for(error in listOf("error: wrong password","room not found","decompress: corrupt input","file permission denied","could not connect to 1.getcroc.com:9009: lookup example.com: i/o timeout")) {
            assertFalse(error,RelayRecovery.transportError(error))
        }
    }
    @Test fun terminalErrorIsVisibleWithoutALogPane() {
        val message=RelayRecovery.failureMessage("DATABEAM_RATE_V1 {speed:0}\n\u001b[31merror: permission denied\u001b[0m\nclosing...",1)
        assertTrue(message.contains("permission denied"))
        assertFalse(message.contains("DATABEAM_RATE"))
        assertFalse(message.contains("\u001b"))
    }
    @Test fun unrecognizedFailureHasActionableStatus() {
        val message=RelayRecovery.failureMessage("connecting...\nwaiting...",1)
        assertTrue(message.contains("Check the code"))
        assertFalse(message.contains("log"))
    }
    @Test fun translatesCrypticCrocErrorsIntoClearReasons() {
        val dns=RelayRecovery.failureMessage("could not connect to 1.getcroc.com:9009: dial tcp: lookup 1.getcroc.com: i/o timeout",1)
        assertTrue(dns,dns.contains("DNS lookup failed") && dns.contains("1.getcroc.com"))
        val rejoin=RelayRecovery.failureMessage("unexpected EOF (reconnect attempt 1 failed: could not reconnect to any relay: 2.getcroc.com:9009: timed out after 7s waiting for peer to rejoin)",1)
        assertTrue(rejoin,rejoin.contains("did not rejoin within 7s"))
        val eof=RelayRecovery.failureMessage("EOF",1)
        assertTrue(eof,eof.contains("EOF") && eof.contains("closed unexpectedly"))
        val secure=RelayRecovery.failureMessage("could not secure channel",1)
        assertTrue(secure,secure.contains("secure channel") && secure.contains("handshake"))
        val direct=RelayRecovery.failureMessage("relay connection failed: could not connect transfer ports: dial tcp 192.168.1.64:9010: i/o timeout",1)
        assertTrue(direct,direct.contains("local transfer ports"))
        val peerStop=RelayRecovery.failureMessage("peer error: refusing files",1)
        assertTrue(peerStop,peerStop.contains("stopped by the other device"))
        assertFalse(RelayRecovery.transportError("SAS verification refused"))
        assertFalse(RelayRecovery.transportError("SAS commitment mismatch"))
        assertTrue(RelayRecovery.isSasFailure("SAS initialization/reveal timed out"))
        assertTrue(RelayRecovery.isSasFailure("SAS verification refused"))
        val sasRefused=RelayRecovery.failureMessage("SAS verification refused",1)
        assertTrue(sasRefused,sasRefused.contains("2FA code-word verification"))
        assertTrue(RelayRecovery.failureMessage("SAS commitment mismatch",1).contains("2FA code-word verification"))
        assertTrue(RelayRecovery.failureMessage("SAS initialization/reveal timed out",1).contains("timed out"))
    }
    @Test fun cloudflareManifestValidationAndCrossPoolRoutingWorkCleanly() {
        val pool = RelayRecovery.parseManifest(
            """{"version":1,"revision":1,"relays":["1.getcroc.com:9009","2.getcroc.com:9009","3.getcroc.com:9009","4.getcroc.com:9009","croc.fyrastack.com:9009"],"compat_pool_sizes":[4,5]}""",
        )
        assertEquals(RelayRecovery.DEFAULT_RELAYS, pool.relays)
        // New auto-generated codes satisfy both 4-relay and 5-relay pools.
        repeat(25) {
            val code = RelayRecovery.newCode()
            assertTrue(code, pool.isCompatIntersectionCode(code))
            assertEquals(1, pool.receiveCandidates(code).size)
        }
        // Index-4 (croc.fyrastack.com) codes preserve legacy 4-relay fallback candidate.
        val fyrCode = (0..200).map { "android-compat-$it-code" }
            .first { pool.primaryRelay(it) == "croc.fyrastack.com:9009" && pool.receiveCandidates(it).size == 2 }
        assertEquals(2, pool.receiveCandidates(fyrCode).size)

        // Malformed or private endpoints are rejected.
        for (bad in listOf(
            """{"version":2,"relays":["1.getcroc.com:9009"]}""",
            """{"version":1,"relays":[]}""",
            """{"version":1,"relays":["localhost:9009"]}""",
            """{"version":1,"relays":["127.0.0.1:9009"]}""",
            """{"version":1,"relays":["192.168.1.5:9009"]}""",
            """{"version":1,"relays":["1.getcroc.com:9009","1.getcroc.com:9009"]}""",
        )) {
            assertThrows(Exception::class.java) { RelayRecovery.parseManifest(bad) }
        }
    }
    @Test fun relayManifestRespectsSixHourCadenceAndPeerJoinedGuard() {
        val nowWall = 10_000_000_000L
        assertFalse(RelayRecovery.shouldFetchManifest(nowWall - 3_600_000L, 0L, nowWall, 1_000L))
        assertTrue(RelayRecovery.shouldFetchManifest(nowWall - RelayRecovery.CHECK_INTERVAL_MS, 0L, nowWall, 1_000L))
        assertFalse(RelayRecovery.shouldFetchManifest(0L, 5_000L, nowWall, 1_000L))
        assertFalse(CrocResumeTimeout.isPeerJoinedSignal("waiting for sender...", "Waiting for sender"))
        assertTrue(CrocResumeTimeout.isPeerJoinedSignal("authenticating code...", "Authenticating code"))
        assertTrue(CrocResumeTimeout.isPeerJoinedSignal("DATABEAM_SAS_V1 {}", null))
    }
}
