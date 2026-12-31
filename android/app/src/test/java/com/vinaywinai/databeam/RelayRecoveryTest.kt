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
        assertTrue(RelayRecovery.transportError("relay admission rejected"))
        assertTrue(RelayRecovery.transportError("relay connection failed: could not connect to relay.crocapp.dev:9009: relay admission rejected"))
        assertTrue(RelayRecovery.failureMessage("relay connection failed: could not connect to relay.crocapp.dev:9009: relay admission rejected",1).contains("rate-limiting"))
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
        val sixRelays = listOf(
            "1.getcroc.com:9009",
            "2.getcroc.com:9009",
            "3.getcroc.com:9009",
            "4.getcroc.com:9009",
            "croc.fyrastack.com:9009",
            "relay.crocapp.dev:9009",
        )
        val pool = RelayRecovery.parseManifest(
            """{"version":1,"revision":2,"relays":["1.getcroc.com:9009","2.getcroc.com:9009","3.getcroc.com:9009","4.getcroc.com:9009","croc.fyrastack.com:9009","relay.crocapp.dev:9009"],"compat_pool_sizes":[4,5,6]}""",
        )
        assertEquals(sixRelays, pool.relays)
        assertEquals("3.getcroc.com:9009", pool.primaryRelay("goodboy"))
        // New auto-generated codes satisfy the active 8- and 9-relay default pool.
        val defaultPool = RelayRecovery.RelayPool()
        repeat(25) {
            val code = RelayRecovery.newCode()
            assertTrue(code, defaultPool.isCompatIntersectionCode(code))
            assertEquals(1, defaultPool.receiveCandidates(code).size)
        }
        // Index-4 (croc.fyrastack.com) codes keep multi-pool fallback candidates.
        val fyrCode = (0..200).map { "android-compat-$it-code" }
            .first { pool.primaryRelay(it) == "croc.fyrastack.com:9009" && pool.receiveCandidates(it).size >= 2 }
        assertTrue(pool.receiveCandidates(fyrCode).size >= 2)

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
    @Test fun dohTxtDiscoveryParsesQuotedAndUnquotedResponsesAndDerivesCompatSizes() {
        val cfJson = """{"Status":0,"Answer":[{"name":"relays.getcroc.com","type":16,"TTL":60,"data":"\"v=croc1;relays=1.getcroc.com:9009,2.getcroc.com:9009,3.getcroc.com:9009,4.getcroc.com:9009,croc.fyrastack.com:9009,relay.crocapp.dev:9009\""}]}" """.trim()
        val cfPool = RelayRecovery.parseDohTxtResponse(cfJson, 2L)
        assertEquals(
            listOf(
                "1.getcroc.com:9009",
                "2.getcroc.com:9009",
                "3.getcroc.com:9009",
                "4.getcroc.com:9009",
                "croc.fyrastack.com:9009",
                "relay.crocapp.dev:9009",
            ),
            cfPool.relays,
        )
        assertEquals(listOf(4, 5, 6), cfPool.compatPoolSizes)

        val googleJson = """{"Status":0,"Answer":[{"name":"relays.getcroc.com.","type":16,"TTL":60,"data":"v=croc1;relays=1.getcroc.com:9009,2.getcroc.com:9009,3.getcroc.com:9009,4.getcroc.com:9009,croc.fyrastack.com:9009,relay.crocapp.dev:9009,7.example.org:9009"}]}"""
        val grown = RelayRecovery.parseDohTxtResponse(googleJson, 2L)
        assertEquals(7, grown.relays.size)
        assertEquals(listOf(4, 5, 6, 7), grown.compatPoolSizes)

        for (bad in listOf(
            """{"Status":0,"Answer":[{"type":1,"data":"1.2.3.4"}]}""",
            """{"Status":0,"Answer":[{"type":16,"data":"v=croc2;relays=1.getcroc.com:9009"}]}""",
            """{"Status":0,"Answer":[{"type":16,"data":"v=croc1;relays=localhost:9009"}]}""",
            """{"Status":0,"Answer":[{"type":16,"data":"v=croc1;relays=1.getcroc.com:9009,1.getcroc.com:9009"}]}""",
        )) {
            assertThrows(Exception::class.java) { RelayRecovery.parseDohTxtResponse(bad, 2L) }
        }
    }
    @Test fun browserSendCodeTargetsFastestCompatibleRelay() {
        val pool = RelayRecovery.RelayPool()
        val fastCode = RelayRecovery.newFastestCode(fastestPicker = { "2.getcroc.com:9009" })
        assertEquals("2.getcroc.com:9009", pool.primaryRelay(fastCode))
        assertTrue(pool.isCompatIntersectionCode(fastCode))

        val picked = RelayRecovery.fastestCompatRelay(stopped = { false }) { endpoint ->
            if (endpoint == "1.getcroc.com:9009") {
                Thread.sleep(150)
                true
            } else {
                endpoint == "2.getcroc.com:9009"
            }
        }
        assertEquals("2.getcroc.com:9009", picked)
    }

    @Test fun shouldPickFastestCrocRelayOnlyForRandomPublicCrocSends() {
        assertTrue(RelayRecovery.shouldPickFastestCrocRelay("send", "Croc", "", ""))
        assertFalse(RelayRecovery.shouldPickFastestCrocRelay("send", "Croc", "", "my-custom-code"))
        assertFalse(RelayRecovery.shouldPickFastestCrocRelay("send", "Croc", "relay.example:9009", ""))
        assertFalse(RelayRecovery.shouldPickFastestCrocRelay("send", "EasySendMe", "", ""))
        assertFalse(RelayRecovery.shouldPickFastestCrocRelay("receive", "Croc", "", ""))
    }

    @Test fun fastestCompatRelayWaitsPastOldNineSecondDeadline(){
        // Worst-case probe is an 8s DNS fallback plus a 3s connect window; the old
        // hardcoded 9s deadline returned null before a slow-DNS relay could answer.
        val picked = RelayRecovery.fastestCompatRelay(stopped = { false }) { endpoint ->
            Thread.sleep(9_500)
            endpoint == "1.getcroc.com:9009"
        }
        assertEquals("1.getcroc.com:9009", picked)
    }

    @Test fun wallClockRetryAfterHandlesRebootAndDynamicWaitSeconds() {
        val nowWall = 10_000_000_000L
        assertFalse(RelayRecovery.shouldFetchManifestWall(nowWall - 1_000_000L, nowWall + 60_000L, nowWall))
        assertTrue(RelayRecovery.shouldFetchManifestWall(nowWall - RelayRecovery.CHECK_INTERVAL_MS, nowWall + 999_999_999L, nowWall))
        assertTrue(RelayRecovery.explainFailure("timed out after 30s waiting for peer to rejoin").contains("within 30s"))
        val reconnectNoDuration=RelayRecovery.explainFailure("reconnect attempt 2 failed: could not reconnect to any relay (waiting for peer to rejoin): 1.getcroc.com:9009: timed out waiting for reconnect handshake")
        assertTrue(reconnectNoDuration.contains("did not rejoin"))
        assertFalse(reconnectNoDuration.contains("within 7s"))
    }

    @Test fun slowPathCallbackRequiresReachableSlowProbesAndSkipsOffline() {
        var slowTriggers = 0
        assertTrue(
            RelayRecovery.healthy(
                stopped = { false },
                slowThresholdNs = java.util.concurrent.TimeUnit.MILLISECONDS.toNanos(40),
                onSlowPath = { slowTriggers++ },
                connect = { false },
            ).isEmpty(),
        )
        assertEquals(0, slowTriggers)

        val mixed = RelayRecovery.healthy(
            stopped = { false },
            slowThresholdNs = java.util.concurrent.TimeUnit.MILLISECONDS.toNanos(80),
            onSlowPath = { slowTriggers++ },
            connect = { endpoint ->
                if (endpoint == "1.getcroc.com:9009") false else {
                    if (endpoint == "2.getcroc.com:9009") Thread.sleep(10) else Thread.sleep(110)
                    true
                }
            },
        )
        assertTrue(mixed.contains("2.getcroc.com:9009"))
        assertEquals(0, slowTriggers)

        val allSlow = RelayRecovery.healthy(
            stopped = { false },
            slowThresholdNs = java.util.concurrent.TimeUnit.MILLISECONDS.toNanos(40),
            onSlowPath = { slowTriggers++ },
            connect = { endpoint ->
                if (endpoint == "2.getcroc.com:9009") {
                    Thread.sleep(60)
                    true
                } else false
            },
        )
        assertEquals(listOf("2.getcroc.com:9009"), allSlow)
        assertEquals(1, slowTriggers)

        var fastestSlow = 0
        val pickedSlow = RelayRecovery.fastestCompatRelay(
            stopped = { false },
            slowThresholdNs = java.util.concurrent.TimeUnit.MILLISECONDS.toNanos(40),
            onSlowPath = { fastestSlow++ },
        ) { endpoint ->
            if (endpoint == "2.getcroc.com:9009") {
                Thread.sleep(60)
                true
            } else false
        }
        assertEquals("2.getcroc.com:9009", pickedSlow)
        assertEquals(1, fastestSlow)
        assertTrue(RelayRecovery.isDnsFailure("could not connect to 1.getcroc.com:9009: dial tcp: lookup 1.getcroc.com: i/o timeout"))
        assertFalse(RelayRecovery.isDnsFailure("relay admission rejected"))
    }

    @Test fun receiveMismatchClassifierAndEarlyRefreshCooldownWork() {
        for (failure in listOf(
            "error: room not found",
            "Transfer code was not found on the relay",
            "wrong password",
            "could not secure channel",
            "Connected to relay (1.getcroc.com:9009), but the sender did not join or respond on this code within 7s",
        )) {
            assertTrue(failure, RelayRecovery.isReceiveMismatchOrNotFoundFailure(failure))
        }
        for (nonMatch in listOf(
            "SAS verification refused",
            "SAS commitment mismatch",
            "Other device did not rejoin within 30s",
            "timed out after 7s waiting for peer to rejoin",
            "relay admission rejected",
        )) {
            assertFalse(nonMatch, RelayRecovery.isReceiveMismatchOrNotFoundFailure(nonMatch))
        }

        assertTrue(RelayRecovery.shouldRunEarlyRefresh(Long.MIN_VALUE, 1_000L))
        assertFalse(RelayRecovery.shouldRunEarlyRefresh(10_000L, 10_000L + RelayRecovery.EARLY_REFRESH_COOLDOWN_MS - 1L))
        assertTrue(RelayRecovery.shouldRunEarlyRefresh(10_000L, 10_000L + RelayRecovery.EARLY_REFRESH_COOLDOWN_MS))
    }

    @Test fun esmRelaysMergeCandidatesPublicCheckAndBadPasswordWork() {
        val manifest = RelayRecovery.parseManifest(
            """{"version":1,"revision":3,"relays":["1.getcroc.com:9009","2.getcroc.com:9009","3.getcroc.com:9009","4.getcroc.com:9009","croc.fyrastack.com:9009","relay.crocapp.dev:9009"],"compat_pool_sizes":[4,5,6],"esm_relays":["129.225.84.238:9009"]}""",
        )
        assertEquals(listOf("129.225.84.238:9009"), manifest.esmRelays)
        val dns = RelayRecovery.parseDnsTxtPool("v=croc1;relays=1.getcroc.com:9009,2.getcroc.com:9009,3.getcroc.com:9009,4.getcroc.com:9009,croc.fyrastack.com:9009,relay.crocapp.dev:9009")
        val merged = RelayRecovery.mergePoolSources(dns, manifest)
        assertEquals(listOf("129.225.84.238:9009"), merged.esmRelays)

        val sendCands = merged.easySendMeSendCandidates("goodboy-esm")
        assertEquals("129.225.84.238:9009", sendCands.first())
        assertTrue(sendCands.size >= 2)
        val recvCands = merged.easySendMeReceiveCandidates("goodboy-esm")
        assertEquals("129.225.84.238:9009", recvCands.first())
        assertTrue(recvCands.size >= 2)

        assertTrue(RelayRecovery.isKnownPublicRelay("1.getcroc.com:9009", merged))
        assertTrue(RelayRecovery.isKnownPublicRelay("croc.schollz.com", merged))
        assertTrue(RelayRecovery.isKnownPublicRelay("129.225.84.238:9009", merged))
        assertFalse(RelayRecovery.isKnownPublicRelay("129.225.84.238:9999", merged))

        assertEquals("192.168.1.50:9009", RelayRecovery.validateCustomRelayEndpoint(" 192.168.1.50:9009 ").getOrThrow())
        assertEquals("127.0.0.1:19009", RelayRecovery.validateCustomRelayEndpoint("127.0.0.1:19009").getOrThrow())
        assertTrue(RelayRecovery.validateCustomRelayEndpoint("129.225.84.238").isFailure)
        assertTrue(RelayRecovery.validateCustomRelayEndpoint("http://1.2.3.4:9009").isFailure)

        val defaultPool = RelayRecovery.RelayPool()
        assertEquals(listOf("129.225.84.238:9009"), defaultPool.esmRelays)
        assertEquals(8L, defaultPool.esmRevision)
        val staleManifest = RelayRecovery.parseManifest(
            """{"version":1,"revision":7,"relays":["1.getcroc.com:9009","2.getcroc.com:9009","3.getcroc.com:9009","4.getcroc.com:9009","croc.fyrastack.com:9009","relay.crocapp.dev:9009"],"compat_pool_sizes":[4,5,6],"esm_relays":[]}""",
        )
        val keptDefault = RelayRecovery.mergePoolSources(dns, staleManifest, defaultPool)
        assertEquals(listOf("129.225.84.238:9009"), keptDefault.esmRelays)
        val rolledBack = RelayRecovery.mergePoolSources(
            dns,
            RelayRecovery.parseManifest("""{"version":1,"revision":9,"relays":["1.getcroc.com:9009"],"esm_relays":[]}"""),
            defaultPool,
        )
        assertTrue(rolledBack.esmRelays.isEmpty())

        assertTrue(RelayRecovery.explainFailure("bad password").contains("relay password"))
        assertTrue(RelayRecovery.explainFailure("room not found").contains("different/custom relay"))
    }

    @Test fun manifestEsmWinsOverCurrentWithoutDnsRevisionVeto(){
        // Desktop parity: the DNS pool's synthetic esmRevision must not veto a
        // manifest ESM pool that is newer than the current one, nor bump
        // esmRevision while retaining stale ESM relays.
        val dns = RelayRecovery.parseDnsTxtPool(
            "v=croc1;relays=1.getcroc.com:9009,2.getcroc.com:9009", 10L,
        )
        assertEquals(10L, dns.revision)
        val current = RelayRecovery.RelayPool(
            esmRelays = listOf("129.225.84.238:9009"), esmRevision = 5L,
        )
        val manifest = RelayRecovery.parseManifest(
            """{"version":1,"revision":6,"relays":["1.getcroc.com:9009"],"esm_revision":7,"esm_relays":["144.225.80.238:9009"]}""",
        )
        val merged = RelayRecovery.mergePoolSources(dns, manifest, current)
        assertEquals(listOf("144.225.80.238:9009"), merged.esmRelays)
        assertEquals(7L, merged.esmRevision)
        assertEquals(10L, merged.revision)

        val stale = RelayRecovery.parseManifest(
            """{"version":1,"revision":6,"relays":["1.getcroc.com:9009"],"esm_revision":4,"esm_relays":["144.225.80.238:9009"]}""",
        )
        val kept = RelayRecovery.mergePoolSources(dns, stale, current)
        assertEquals(listOf("129.225.84.238:9009"), kept.esmRelays)
        assertEquals(5L, kept.esmRevision)
        assertEquals(10L, kept.revision)
    }

    @Test fun dohAuthoritativeByDefaultOverrideMinCompatAndExpandedLimitWork() {
        val dns24 = RelayRecovery.parseDohTxtResponse(
            """{"Status":0,"Answer":[{"type":16,"data":"v=croc1;relays=${(1..24).joinToString(",") { "$it.example.org:9009" }}"}]}""",
            4L,
        )
        assertEquals(24, dns24.relays.size)
        // Without prev/min_compat, pools >8 bound default compat to [N-1, N].
        assertEquals(listOf(23, 24), dns24.compatPoolSizes)

        // Jumping 9 -> 24 from default pool records actual observed prevPoolSize = 9.
        val jumped = RelayRecovery.mergePoolSources(dns24, RelayRecovery.parseManifest("""{"version":1,"revision":7,"relays":["1.getcroc.com:9009"]}"""), RelayRecovery.RelayPool())
        assertEquals(9, jumped.prevPoolSize)
        assertEquals(listOf(9, 24), jumped.compatPoolSizes)

        // Fresh manifest prev_pool_size hint guides even fresh installs without overriding DoH.
        val prevHint = RelayRecovery.parseManifest(
            """{"version":1,"revision":9,"prev_pool_size":10,"relays":["1.getcroc.com:9009"],"esm_relays":["129.225.84.238:9009"]}""",
        )
        val hinted = RelayRecovery.mergePoolSources(dns24, prevHint, RelayRecovery.RelayPool())
        assertEquals(24, hinted.relays.size)
        assertEquals(10, hinted.prevPoolSize)
        assertEquals(listOf(10, 24), hinted.compatPoolSizes)

        val exactHint = RelayRecovery.parseManifest(
            """{"version":1,"revision":9,"prev_pool_size":24,"relays":["1.getcroc.com:9009"]}""",
        )
        val exact = RelayRecovery.mergePoolSources(dns24, exactHint, RelayRecovery.RelayPool())
        assertEquals(24, exact.prevPoolSize)
        assertEquals(listOf(24), exact.compatPoolSizes)

        // Default (override_public_relays omitted/false) keeps DoH authoritative even on higher manifest revision, while min_compat_pool_size retires older sizes.
        val minManifest = RelayRecovery.parseManifest(
            """{"version":1,"revision":9,"relays":["1.getcroc.com:9009"],"min_compat_pool_size":20,"esm_relays":["129.225.84.238:9009"]}""",
        )
        val merged = RelayRecovery.mergePoolSources(dns24, minManifest, RelayRecovery.RelayPool())
        assertEquals(24, merged.relays.size)
        assertFalse(merged.overridePublicRelays)
        assertEquals(listOf(20, 21, 22, 23, 24), merged.compatPoolSizes)

        // Emergency override takes over when override_public_relays=true and hands back control when cleared.
        val overrideManifest = RelayRecovery.parseManifest(
            """{"version":1,"revision":10,"override_public_relays":true,"relays":["1.getcroc.com:9009","2.getcroc.com:9009"],"compat_pool_sizes":[2]}""",
        )
        val overridden = RelayRecovery.mergePoolSources(dns24, overrideManifest, merged)
        assertTrue(overridden.overridePublicRelays)
        assertEquals(listOf("1.getcroc.com:9009", "2.getcroc.com:9009"), overridden.relays)
        assertEquals(listOf(2), overridden.compatPoolSizes)

        val cleared = RelayRecovery.parseManifest(
            """{"version":1,"revision":11,"override_public_relays":false,"relays":["1.getcroc.com:9009"]}""",
        )
        val restored = RelayRecovery.mergePoolSources(dns24, cleared, overridden)
        assertFalse(restored.overridePublicRelays)
        assertEquals(24, restored.relays.size)
        assertEquals(listOf(23, 24), restored.compatPoolSizes)

        // A4: ESM-only revision bump must NOT inflate public revision and block later public updates.
        val esmBump = RelayRecovery.parseManifest(
            """{"version":1,"revision":11,"esm_revision":50,"relays":["1.getcroc.com:9009"],"esm_relays":["144.225.84.238:9009"]}""",
        )
        val afterEsm = RelayRecovery.mergePoolSources(dns24, esmBump, restored)
        assertEquals(11L, afterEsm.revision)
        assertEquals(50L, afterEsm.esmRevision)
        val laterPublic = RelayRecovery.parseManifest(
            """{"version":1,"revision":12,"esm_revision":50,"override_public_relays":true,"relays":["1.getcroc.com:9009","2.getcroc.com:9009"],"compat_pool_sizes":[2],"esm_relays":["144.225.84.238:9009"]}""",
        )
        val afterPublic = RelayRecovery.mergePoolSources(dns24, laterPublic, afterEsm)
        assertTrue(afterPublic.overridePublicRelays)
        assertEquals(12L, afterPublic.revision)
        assertEquals(50L, afterPublic.esmRevision)
    }

    @Test fun settingsCheckBudgetCoversADroppedSynAndTheDnsFallback(){
        // One dropped SYN is retried at +1s and +3s, so the check needs a window past 3s.
        assertTrue(RelayRecovery.CHECK_CONNECT_TIMEOUT_MS >= 5000)
        assertTrue(RelayRecovery.checkPoolDeadlineMs(RelayRecovery.relays.size) >= 5000 + 8000)
        assertEquals(15000L, RelayRecovery.checkPoolDeadlineMs(0))
        assertEquals(15000L, RelayRecovery.checkPoolDeadlineMs(8))
        assertEquals(15000L, RelayRecovery.checkPoolDeadlineMs(16))
        assertEquals(30000L, RelayRecovery.checkPoolDeadlineMs(17))
        assertEquals(30000L, RelayRecovery.checkPoolDeadlineMs(32))
        assertEquals(45000L, RelayRecovery.checkPoolDeadlineMs(33))
        assertEquals(60000L, RelayRecovery.checkPoolDeadlineMs(64))
        assertEquals(60000L, RelayRecovery.checkPoolDeadlineMs(65))
    }

    @Test fun settingsCheckNeverRecordsASlowPath(){
        NetworkStatus.clearSlowPath()
        val result=RelayRecovery.healthyForCheck(
            stopped={false},
            connect={endpoint->
                if(endpoint=="1.getcroc.com:9009")Thread.sleep(1200)
                true
            },
        )
        assertEquals(RelayRecovery.relays.sorted(),result)
        // 1.2s clears the 1s slow-path threshold the transfer path records from.
        assertFalse(NetworkStatus.isSlowPathRecent())
    }

    @Test fun settingsCheckSpacesProbeStartsSoSharedRelayIpsAreNotStampeded(){
        val starts=java.util.Collections.synchronizedList(mutableListOf<Long>())
        val begun=System.nanoTime()
        val result=RelayRecovery.healthyForCheck(
            stopped={false},
            connect={starts.add((System.nanoTime()-begun)/1_000_000);true},
        )
        assertEquals(RelayRecovery.relays.sorted(),result)
        val ordered=starts.sorted()
        assertEquals(RelayRecovery.relays.size,ordered.size)
        assertTrue("probes must be staggered: $ordered",(ordered[1]-ordered[0])>=50)
        assertTrue("probes must be staggered: $ordered",(ordered[2]-ordered[1])>=50)
    }

    @Test fun settingsCheckReportsUnreachableInsteadOfHanging(){
        val begun=System.nanoTime()
        val result=RelayRecovery.healthyForCheck(stopped={false},connect={false})
        assertTrue(result.isEmpty())
        assertTrue((System.nanoTime()-begun)/1_000_000<RelayRecovery.CHECK_POOL_DEADLINE_MIN_MS)
    }

    @Test fun relayPasswordProbeClassifiesBadGoodAndUnreachable(){
        // Wrong password: relay answers `bad password` and the process exits,
        // even if a `looking for sender` line was printed optimistically.
        assertEquals(
            RelayRecovery.RelayPasswordVerification.BAD_PASSWORD,
            RelayRecovery.classifyRelayPasswordProbe("connecting...\ncould not connect to relay: bad password", true),
        )
        assertEquals(
            RelayRecovery.RelayPasswordVerification.BAD_PASSWORD,
            RelayRecovery.classifyRelayPasswordProbe("looking for sender...\nbad password", false),
        )
        // Correct password with `--no-local`: `waiting for sender...` is only
        // reached after the password handshake and room join succeed —
        // decisive proof without waiting out the deadline.
        assertEquals(
            RelayRecovery.RelayPasswordVerification.VERIFIED,
            RelayRecovery.classifyRelayPasswordProbe("connecting...\nwaiting for sender...", false),
        )
        // Control port: banner is the numeric data-port list, still verifies.
        assertEquals(
            RelayRecovery.RelayPasswordVerification.VERIFIED,
            RelayRecovery.classifyRelayPasswordProbe("DATABEAM_RELAY_BANNER 39110,39111,39112\nwaiting for sender...", false),
        )
        // Data port: banner is `ok`, rejected as not-a-control-port even though
        // the password handshake and room join succeeded.
        assertEquals(
            RelayRecovery.RelayPasswordVerification.NOT_CONTROL_PORT,
            RelayRecovery.classifyRelayPasswordProbe("DATABEAM_RELAY_BANNER ok\nwaiting for sender...", false),
        )
        val dataPortError = RelayRecovery.relayPasswordVerifyError(
            RelayRecovery.RelayPasswordVerification.NOT_CONTROL_PORT, "DATABEAM_RELAY_BANNER ok\nwaiting for sender...", false, "secret",
        )
        assertTrue(dataPortError.contains("data port") && dataPortError.contains("control port"))
        // `looking for sender...` alone is optimistic (LAN discovery races the
        // dial), so it is never accepted as proof.
        assertEquals(
            RelayRecovery.RelayPasswordVerification.COULD_NOT_VERIFY,
            RelayRecovery.classifyRelayPasswordProbe("connecting...\nlooking for sender...", false),
        )
        // Exited after printing a status line is not a verdict either.
        assertEquals(
            RelayRecovery.RelayPasswordVerification.COULD_NOT_VERIFY,
            RelayRecovery.classifyRelayPasswordProbe("waiting for sender...", true),
        )
        // Exited without a decisive marker, or still running without joining: not verified.
        assertEquals(
            RelayRecovery.RelayPasswordVerification.COULD_NOT_VERIFY,
            RelayRecovery.classifyRelayPasswordProbe("looking for sender...", true),
        )
        assertEquals(
            RelayRecovery.RelayPasswordVerification.COULD_NOT_VERIFY,
            RelayRecovery.classifyRelayPasswordProbe("connecting...", false),
        )
        val badError = RelayRecovery.relayPasswordVerifyError(
            RelayRecovery.RelayPasswordVerification.BAD_PASSWORD, "bad password", true, "wrong-secret",
        )
        assertTrue(badError.contains("rejected this password"))
        val unreachableError = RelayRecovery.relayPasswordVerifyError(
            RelayRecovery.RelayPasswordVerification.COULD_NOT_VERIFY,
            "could not connect to relay.example:9009: connection refused (hunter2)", true, "hunter2",
        )
        assertTrue(unreachableError.contains("Could not verify") && unreachableError.contains("connection refused"))
        assertFalse(unreachableError.contains("hunter2"))
        val timeoutError = RelayRecovery.relayPasswordVerifyError(
            RelayRecovery.RelayPasswordVerification.COULD_NOT_VERIFY, "connecting...", false, "secret",
        )
        assertTrue(timeoutError.contains("within 20 seconds"))
    }

    @Test fun crocCommandSharesBaseContractWithoutTransferOnlyEnv(){
        assertEquals(
            listOf("/bin/croc","--yes","--ignore-stdin","--relay","relay.example:9009","--disable-clipboard"),
            CrocCommand.baseArgs("/bin/croc","relay.example:9009","secret"),
        )
        assertEquals(
            listOf("/bin/croc","--yes","--ignore-stdin","--relay","relay.example:9009"),
            CrocCommand.baseArgs("/bin/croc","relay.example:9009",""),
        )
        val homeDir=java.io.File("/home")
        val tmpDir=java.io.File("/tmp")
        val blankEnv=mutableMapOf("CROC_PASS" to "stale")
        CrocCommand.applyBaseEnvironment(blankEnv,"room-code","",homeDir,tmpDir)
        assertEquals("room-code",blankEnv["CROC_SECRET"])
        assertEquals(homeDir.absolutePath,blankEnv["HOME"])
        assertEquals(tmpDir.absolutePath,blankEnv["TMPDIR"])
        assertEquals("1",blankEnv["DATABEAM_CROC_PROGRESS"])
        assertEquals("1",blankEnv["CROC_NO_UPDATE_CHECK"])
        assertFalse(blankEnv.containsKey("CROC_PASS"))
        // The isolated password probe uses only this base env: transfer-only
        // gates/waits/receipts must never leak into it through the helper.
        assertFalse(blankEnv.containsKey("DATABEAM_CROC_SAS_GATE"))
        assertFalse(blankEnv.containsKey("DATABEAM_CROC_RECONNECT_TIMEOUT_MS"))
        assertFalse(blankEnv.containsKey("DATABEAM_LOCAL_VPN"))
        assertFalse(blankEnv.containsKey("DATABEAM_CROC_RECEIPT"))
        val passwordEnv=mutableMapOf<String,String>()
        CrocCommand.applyBaseEnvironment(passwordEnv,"room-code","secret",java.io.File("/home"),java.io.File("/tmp"))
        assertEquals("secret",passwordEnv["CROC_PASS"])
    }

    @Test fun esmRelayManifestCapIsEightLikeDesktop(){
        fun manifest(esmCount:Int):String{
            val esm=(1..esmCount).joinToString(","){"\"$it.esm.example.org:9009\""}
            return """{"version":1,"revision":5,"relays":["1.getcroc.com:9009"],"esm_relays":[$esm]}"""
        }
        assertEquals(8,RelayRecovery.parseManifest(manifest(8)).esmRelays.size)
        assertThrows(Exception::class.java){RelayRecovery.parseManifest(manifest(9))}
    }

    @Test fun settingsEsmCheckProbesRelaysInParallel(){
        val targets=(1..4).map{"$it.esm.example.org:9009"}
        val inFlight=java.util.concurrent.atomic.AtomicInteger(0)
        val lock=Any()
        var maxInFlight=0
        val begun=System.nanoTime()
        val result=RelayRecovery.healthyEsmForCheck(
            targets,
            stopped={false},
            connect={
                val now=inFlight.incrementAndGet()
                synchronized(lock){if(now>maxInFlight)maxInFlight=now}
                try{Thread.sleep(500)}finally{inFlight.decrementAndGet()}
                true
            },
        )
        val elapsedMs=(System.nanoTime()-begun)/1_000_000
        assertEquals(targets.sorted(),result)
        assertTrue("ESM probes must overlap, maxInFlight=$maxInFlight",maxInFlight>=3)
        assertTrue("ESM probes must not run sequentially: ${elapsedMs}ms",elapsedMs<2000)
    }

    @Test fun transferPoolDeadlineScalesWithProbeBatchesBeyondSixteenRelays(){
        // One probe may spend an 8s DNS fallback plus its 3s connect window; the transfer
        // pool runs 16 at a time so 17+ relays need more than the old fixed 10s deadline.
        assertTrue(RelayRecovery.transferPoolDeadlineMs(0)>=RelayRecovery.TRANSFER_POOL_DEADLINE_MIN_MS)
        assertEquals(11_500L,RelayRecovery.transferPoolDeadlineMs(16))
        assertTrue(RelayRecovery.transferPoolDeadlineMs(16)>=8_000L+RelayRecovery.TRANSFER_CONNECT_TIMEOUT_MS)
        assertEquals(23_000L,RelayRecovery.transferPoolDeadlineMs(17))
        assertEquals(23_000L,RelayRecovery.transferPoolDeadlineMs(32))
        assertEquals(46_000L,RelayRecovery.transferPoolDeadlineMs(64))
        assertTrue(RelayRecovery.transferPoolDeadlineMs(64)>=4*(8_000L+RelayRecovery.TRANSFER_CONNECT_TIMEOUT_MS))
        assertEquals(57_500L,RelayRecovery.transferPoolDeadlineMs(80))
        assertEquals(60_000L,RelayRecovery.transferPoolDeadlineMs(96))
    }

    @Test fun transferPoolKeepsReachableRelaysInBatchesPastSixteen(){
        val targets=(1..17).map{"$it.example.org:9009"}
        val result=RelayRecovery.healthy(
            stopped={false},
            connect={endpoint->
                if(endpoint==targets.last()){
                    true
                }else{
                    // The first 16 probes outlive the old fixed 10s deadline; the 17th relay
                    // can only start once one of those threads frees up.
                    Thread.sleep(10_300)
                    false
                }
            },
            targets=targets,
        )
        assertEquals(listOf(targets.last()),result)
    }

    @Test fun failureMessageExplainsConnectionAbortAndNetworkDown() {
        assertEquals(
            "Network connection dropped mid-transfer.",
            RelayRecovery.failureMessage("read tcp 10.0.0.2:44321->2.getcroc.com:9009: software caused connection abort", 1),
        )
        assertEquals(
            "Network is unreachable. Check Wi-Fi or mobile data.",
            RelayRecovery.failureMessage("write tcp: network is down", 1),
        )
    }

    @Test fun redactCrocPassFlagRedactsAllForms() {
        assertEquals(
            "croc --relay 127.0.0.1:9109 --pass [redacted] alpha-beta-gamma",
            RelayRecovery.redactCrocPassFlag("croc --relay 127.0.0.1:9109 --pass hunter2 alpha-beta-gamma"),
        )
        assertEquals(
            "croc --pass=[redacted] alpha-beta-gamma",
            RelayRecovery.redactCrocPassFlag("croc --pass=hunter2 alpha-beta-gamma"),
        )
        assertEquals(
            "croc --pass [redacted] alpha-beta-gamma",
            RelayRecovery.redactCrocPassFlag("croc --pass 'my secret' alpha-beta-gamma"),
        )
        assertEquals(
            "croc --pass [redacted] alpha-beta-gamma",
            RelayRecovery.redactCrocPassFlag("croc --pass \"my \\\"secret\\\"\" alpha-beta-gamma"),
        )
        assertEquals("croc --password foo bar", RelayRecovery.redactCrocPassFlag("croc --password foo bar"))
        assertEquals("Sending 'text' (37 B)", RelayRecovery.redactCrocPassFlag("Sending 'text' (37 B)"))
        assertEquals("croc --pass", RelayRecovery.redactCrocPassFlag("croc --pass"))
    }

    @Test fun quickProbeEsmRelayAcceptsOpenRejectsClosedAndCapsBlackhole() {
        val server = java.net.ServerSocket(0, 1, java.net.InetAddress.getByName("127.0.0.1"))
        val ep = "127.0.0.1:${server.localPort}"
        try {
            assertTrue(
                RelayRecovery.quickProbeEsmRelay(
                    ep,
                    stopped = { false },
                    deadlineNs = System.nanoTime() + java.util.concurrent.TimeUnit.SECONDS.toNanos(2),
                ),
            )
        } finally {
            server.close()
        }
        assertFalse(
            RelayRecovery.quickProbeEsmRelay(
                ep,
                stopped = { false },
                deadlineNs = System.nanoTime() + java.util.concurrent.TimeUnit.SECONDS.toNanos(2),
            ),
        )
        val started = System.nanoTime()
        assertFalse(
            RelayRecovery.quickProbeEsmRelay(
                "192.0.2.1:9009",
                stopped = { false },
                deadlineNs = System.nanoTime() + java.util.concurrent.TimeUnit.MILLISECONDS.toNanos(600),
            ),
        )
        val elapsedMs = (System.nanoTime() - started) / 1_000_000
        assertTrue("quickProbeEsmRelay exceeded deadline: ${elapsedMs}ms", elapsedMs < 2_000)
        // Already-expired deadline returns false immediately.
        assertFalse(
            RelayRecovery.quickProbeEsmRelay(
                "127.0.0.1:9",
                stopped = { false },
                deadlineNs = System.nanoTime() - 1L,
            ),
        )
    }
}
