package com.vinaywinai.databeam

import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test

class PairingStoreTest {
    private val env = FakeAndroidTestEnv("databeam-pair-")

    @Before fun setUp() {
        env.installEngine()
    }

    @After fun tearDown() {
        env.tearDown()
    }

    private fun peerJson(id: String, name: String, psk: String, pinned: Boolean, pairedAt: Long, wanUsed: Long): JSONObject =
        JSONObject()
            .put("id", id)
            .put("name", name)
            .put("pair_psk", psk)
            .put("role", "initiator")
            .put("policy", "ask")
            .put("pinned", pinned)
            .put("paired_at_secs", pairedAt)
            .put("last_wan_used_secs", wanUsed)

    @Test fun storeEncryptsAtRestAndSupportsRevokeAndReset() {
        val ctx = env.newContext(reuseSingleDir = true)
        val secretPsk = "super-secret-base64-psk-value-123456"
        PairingStore.upsertPeer(ctx, peerJson("p1", "Desk\u202ePC", secretPsk, false, 100, 100))

        val rawStored = env.prefsBacking["databeam_pairing"]?.get("__enc_pairing_v1") as String
        assertTrue(SecureStorage.isEncryptedEnvelope(rawStored))
        assertFalse(rawStored.contains(secretPsk))
        assertFalse(rawStored.contains("secret_key"))
        assertFalse(rawStored.contains("endpoint_id"))

        val loaded = PairingStore.load(ctx)
        assertEquals(PairingStore.DiscoveryMode.PAIRED_ONLY, loaded.discoveryMode)
        assertTrue(loaded.wanEnabled)
        assertEquals(1, loaded.peers.length())

        PairingStore.updatePeerPolicy(ctx, "p1", "auto_accept")
        assertEquals("auto_accept", PairingStore.load(ctx).peers.getJSONObject(0).getString("policy"))

        PairingStore.removePeer(ctx, "p1")
        assertEquals(0, PairingStore.load(ctx).peers.length())

        PairingStore.upsertPeer(ctx, peerJson("p2", "Laptop", "psk2", false, 200, 200))
        PairingStore.upsertPeer(ctx, peerJson("p3", "Tablet", "psk3", false, 201, 201))
        PairingStore.resetAll(ctx)
        assertEquals(0, PairingStore.load(ctx).peers.length())
    }

    @Test fun wanSlotSelectionIsPinThenMruCappedAtTen() {
        val arr = JSONArray()
        for (i in 0 until 14) {
            arr.put(peerJson("p$i", "P$i", "psk$i", i == 0 || i == 1, 100L + i, if (i == 2) 999L else 0L))
        }
        val active = PairingStore.activeWanSlotIds(arr, 10)
        assertEquals(10, active.size)
        assertTrue("p0" in active)
        assertTrue("p1" in active)
        assertTrue("p2" in active)
        assertFalse("p3" in active)
        assertFalse("p4" in active)
    }

    @Test fun sanitizeTextStripsBidiAndControlCharacters() {
        assertEquals("Alice PC", PairingStore.sanitizeText("Alice\u202e \nPC\u0007", 48))
    }

    @Test fun pinCapEnforcesTenPinnedPeers() {
        val ctx = env.newContext(reuseSingleDir = true)
        for (i in 0 until 11) {
            PairingStore.upsertPeer(ctx, peerJson("p$i", "P$i", "psk$i", false, 100L + i, 100L + i))
        }
        for (i in 0 until 10) {
            assertTrue("pin $i should succeed", PairingStore.setPeerPinned(ctx, "p$i", true))
        }
        assertFalse("11th pin should fail", PairingStore.setPeerPinned(ctx, "p10", true))
    }

    @Test fun expiredEveryoneModeRevertsAndCorruptStorePreservesExistingBlob() {
        val ctx = env.newContext(reuseSingleDir = true)
        PairingStore.saveDiscoveryMode(ctx, PairingStore.DiscoveryMode.EVERYONE_ON_LAN)
        assertEquals(PairingStore.DiscoveryMode.EVERYONE_ON_LAN, PairingStore.load(ctx).discoveryMode)

        val prefs = ctx.getSharedPreferences("databeam_pairing", android.content.Context.MODE_PRIVATE)
        val expiredPayload = JSONObject().put("discoveryMode", "everyone_on_lan").put("everyoneUntilSecs", 1L).toString()
        prefs.edit().putString("__enc_pairing_v1", SecureStorage.encryptString(ctx, "databeam:paired-devices:v1", expiredPayload)).commit()
        val reverted = PairingStore.load(ctx)
        assertEquals(PairingStore.DiscoveryMode.PAIRED_ONLY, reverted.discoveryMode)
        assertEquals(0L, reverted.everyoneUntilSecs)

        val bad = "{\"v\":1,\"corrupt\":true}"
        prefs.edit().putString("__enc_pairing_v1", bad).commit()
        assertTrue(PairingStore.load(ctx).loadBlocked)
        PairingStore.saveDeviceName(ctx, "ShouldNotOverwrite")
        assertEquals(bad, prefs.getString("__enc_pairing_v1", null))
    }

    @Test fun incomingOfferDedupKeyHandlesPairedNullPeerIdAndReusedCode() {
        val paired = JSONObject().put("peer_id", "p1").put("peer_name", "PC").put("engine", "croc").put("secret_value", "abc-123").put("total_bytes", 10L).put("summary", "a.txt")
        val sameCodeDifferentFile = JSONObject().put("peer_id", "p1").put("peer_name", "PC").put("engine", "croc").put("secret_value", "abc-123").put("total_bytes", 20L).put("summary", "b.txt")
        val unpairedNull = JSONObject().put("peer_id", JSONObject.NULL).put("peer_name", "Guest").put("engine", "sendme").put("secret_value", "tok").put("total_bytes", 0L).put("summary", "x.bin").put("content_hash", "h1")
        val unpairedUpdatedSize = JSONObject().put("peer_name", "Guest").put("engine", "sendme").put("secret_value", "tok").put("total_bytes", 500L).put("summary", "x.bin").put("content_hash", "h1")
        assertEquals("p1|croc|abc-123|s:10|a.txt", incomingOfferDedupKey(paired))
        assertNotEquals(incomingOfferDedupKey(paired), incomingOfferDedupKey(sameCodeDifferentFile))
        assertEquals("unpaired:Guest|sendme|tok|h:h1", incomingOfferDedupKey(unpairedNull))
        assertEquals(incomingOfferDedupKey(unpairedNull), incomingOfferDedupKey(unpairedUpdatedSize))
    }

    @Test fun validateNicknameAllowsOwnNameResetEvenWhenAnotherPeerSharesOriginalName() {
        val p1 = peerJson("p1", "Laptop", "psk1", false, 100, 100)
        val p2 = peerJson("p2", "Laptop", "psk2", false, 101, 101).put("nickname", "Travel")
        val peers = JSONArray().put(p1).put(p2)

        assertEquals(null to null, PairingStore.validateNickname(peers, "p2", "Laptop"))
        assertEquals(null to "Another paired device already uses that name.", PairingStore.validateNickname(peers, "p1", "Travel"))
    }
}
