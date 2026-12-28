package com.vinaywinai.databeam

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test

class PairingReplacementTest {
    private val hashA = "a".repeat(64)
    private val hashB = "b".repeat(64)

    private fun active(
        offerId: String = "offer-a",
        peerId: String = "peer-1",
        engine: String = "easy_send_me",
        contentHash: String? = hashA,
        summary: String = "clip.mp4",
        totalBytes: Long = 1000L,
        sessionId: String = "sess-1",
    ) = ActivePairedOffer(offerId, peerId, engine, contentHash, summary, totalBytes, sessionId)

    private fun incoming(
        offerId: String = "offer-b",
        replacesOfferId: String? = "offer-a",
        paired: Boolean = true,
        peerId: String = "peer-1",
        engine: String = "easy_send_me",
        contentHash: String? = hashA,
        summary: String = "clip.mp4",
        totalBytes: Long = 1000L,
        usesCustomRelay: Boolean = false,
    ) = JSONObject()
        .put("offer_id", offerId)
        .put("paired", paired)
        .put("peer_id", peerId)
        .put("engine", engine)
        .put("summary", summary)
        .put("total_bytes", totalBytes)
        .put("uses_custom_relay", usesCustomRelay)
        .apply {
            if (replacesOfferId != null) put("replaces_offer_id", replacesOfferId)
            if (contentHash != null) put("content_hash", contentHash)
        }

    @Test fun rejectsNonReplacementUnpairedWrongPeerWrongSessionAndCompleted() {
        assertEquals(
            OfferReplaceAction.NOT_REPLACEMENT,
            evaluateOfferReplacement(active(), incoming(replacesOfferId = null), "running", "sess-1", 100, 1000, false),
        )
        assertEquals(
            OfferReplaceAction.PROMPT_ONLY,
            evaluateOfferReplacement(active(), incoming(paired = false), "running", "sess-1", 100, 1000, false),
        )
        assertEquals(
            OfferReplaceAction.PROMPT_ONLY,
            evaluateOfferReplacement(active(), incoming(peerId = "peer-2"), "running", "sess-1", 100, 1000, false),
        )
        assertEquals(
            OfferReplaceAction.PROMPT_ONLY,
            evaluateOfferReplacement(active(), incoming(replacesOfferId = "stale-id"), "running", "sess-1", 100, 1000, false),
        )
        assertEquals(
            OfferReplaceAction.PROMPT_ONLY,
            evaluateOfferReplacement(active(), incoming(), "running", "sess-other", 100, 1000, false),
        )
        assertEquals(
            OfferReplaceAction.PROMPT_ONLY,
            evaluateOfferReplacement(active(), incoming(), "complete", "sess-1", 1000, 1000, false),
        )
    }

    @Test fun enforcesCustomRelayHotspotAndContentHashSafety() {
        assertEquals(
            OfferReplaceAction.PROMPT_ONLY,
            evaluateOfferReplacement(active(), incoming(engine = "croc", contentHash = null, usesCustomRelay = true), "running", "sess-1", 100, 1000, false),
        )
        assertEquals(
            OfferReplaceAction.PROMPT_ONLY,
            evaluateOfferReplacement(active(), incoming(), "running", "sess-1", 100, 1000, true),
        )
        assertEquals(
            OfferReplaceAction.PROMPT_ONLY,
            evaluateOfferReplacement(active(), incoming(contentHash = hashB), "running", "sess-1", 100, 1000, false),
        )
        // Exact matching hash allows same-engine auto-pause/continue even past 50%.
        assertEquals(
            OfferReplaceAction.AUTO_REPLACE_PAUSE,
            evaluateOfferReplacement(active(), incoming(), "running", "sess-1", 750, 1000, false),
        )
        assertEquals(
            OfferReplaceAction.AUTO_REPLACE_PAUSE,
            evaluateOfferReplacement(active(), incoming(), "paused", "sess-1", 750, 1000, false),
        )
    }

    @Test fun routeSwitchWithoutHashRequiresMatchingMetadataAndUnderHalfProgress() {
        // Sendme/ESM -> Croc route switch at 20%: allowed with stop action.
        assertEquals(
            OfferReplaceAction.AUTO_REPLACE_STOP,
            evaluateOfferReplacement(active(), incoming(engine = "croc", contentHash = null), "running", "sess-1", 200, 1000, false),
        )
        // At >= 50%: prompt only to avoid throwing away progress.
        assertEquals(
            OfferReplaceAction.PROMPT_ONLY,
            evaluateOfferReplacement(active(), incoming(engine = "croc", contentHash = null), "running", "sess-1", 500, 1000, false),
        )
        // Mismatched size or summary: prompt only.
        assertEquals(
            OfferReplaceAction.PROMPT_ONLY,
            evaluateOfferReplacement(active(), incoming(engine = "croc", contentHash = null, totalBytes = 2000), "running", "sess-1", 200, 1000, false),
        )
        assertEquals(
            OfferReplaceAction.PROMPT_ONLY,
            evaluateOfferReplacement(active(), incoming(engine = "croc", contentHash = null, summary = "other.mp4"), "running", "sess-1", 200, 1000, false),
        )
    }

    @Test fun chainedReplacementSingleUseAdvancesOfferId() {
        val state = PairingSessionState()
        state.recordSentPairedOffer(SentPairedOffer("a1", "peer-1", "PC", "s1"))
        state.recordSentPairedOffer(SentPairedOffer("a2", "peer-1", "PC", "s1"))
        assertEquals("a2", state.lastPairedOffers["peer-1"]?.offerId)
        assertEquals(1, state.lastPairedOffers.size)

        // Cap at 4 paired peers.
        for (i in 2..6) {
            state.recordSentPairedOffer(SentPairedOffer("o$i", "peer-$i", "P$i", "s1"))
        }
        assertEquals(4, state.lastPairedOffers.size)
        assertEquals(null, state.lastPairedOffers["peer-1"])
    }

    @Test fun optPresentStringTreatsMissingBlankAndNullAsAbsent() {
        val obj = JSONObject()
            .put("json_null", JSONObject.NULL)
            .put("str_null", "null")
            .put("blank", "   ")
            .put("present", "offer-42")
        assertEquals(null, obj.optPresentString("missing"))
        assertEquals(null, obj.optPresentString("json_null"))
        assertEquals(null, obj.optPresentString("str_null"))
        assertEquals(null, obj.optPresentString("blank"))
        assertEquals("offer-42", obj.optPresentString("present"))
    }
}
