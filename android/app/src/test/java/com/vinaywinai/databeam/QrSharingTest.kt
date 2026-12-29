package com.vinaywinai.databeam
import com.google.zxing.BinaryBitmap
import com.google.zxing.RGBLuminanceSource
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import org.junit.Assert.*
import org.junit.Test

class QrSharingTest {
    @Test fun easySendMeWireCodeIsSharedAndParsedVerbatim() {
        val shared=QrSharing.newEasySendMeCode("oatmilk")
        assertEquals("oatmilk-esm",shared)
        assertEquals("oatmilk-esm",QrSharing.newEasySendMeCode("oatmilk-ESM"))
        assertEquals(shared,QrSharing.newEasySendMeCode(shared))
        val parsed=QrSharing.parse(shared)
        assertTrue(parsed.easySendMe)
        assertEquals(shared,parsed.value)
        assertFalse(QrSharing.parse("oatmilk").easySendMe)
        assertEquals("oatmilk-ESM",QrSharing.easySendMeCode(" oatmilk-ESM "))
        assertNull(QrSharing.easySendMeCode("oatmilkesm"))
        assertNull(QrSharing.easySendMeCode("short-esm"))
    }
    @Test fun generatedQrPreservesCodesAndTicketsExactly() {
        for(value in listOf("birch-coral-otter","custom123", "blob"+"a".repeat(220), "custom-\u03b1\u03b2\u03b3-esm")) {
            val matrix=QrSharing.matrix(value)
            val pixels=IntArray(matrix.width*matrix.height){i->if(matrix[i%matrix.width,i/matrix.width])0xff000000.toInt() else 0xffffffff.toInt()}
            val decoded=QRCodeReader().decode(BinaryBitmap(HybridBinarizer(RGBLuminanceSource(matrix.width,matrix.height,pixels))))
            assertEquals(value,decoded.text)
        }
    }
    @Test fun scannerAcceptsPlainCodesAndSendmeTickets() {
        assertEquals("birch-coral-otter",QrSharing.parse("birch-coral-otter").value)
        assertTrue(QrSharing.parse("blob"+"a".repeat(220)).sendme)
        assertFalse(QrSharing.parse("custom123").sendme)
    }
    @Test fun browserCrocLinkExtractsOnlyTheCode() {
        val parsed=QrSharing.parse("https://getcroc.com/?code=custom%2B123")
        assertEquals("custom+123",parsed.value)
        assertTrue(parsed.crocLink)
        assertFalse(parsed.sendme)

        val pinned=QrSharing.parse("https://getcroc.com/?code=goodboy&relay=3.getcroc.com%3A9009")
        assertEquals("goodboy",pinned.value)
        assertEquals("3.getcroc.com:9009",pinned.relay)
        assertTrue(pinned.browserLink)
        assertTrue(pinned.crocLink)
        assertFalse(pinned.sendme)
        assertTrue(RelayRecovery.isKnownPublicCrocRelay("3.getcroc.com:9009"))
        assertFalse(RelayRecovery.isKnownPublicCrocRelay("10.0.0.5:9109"))
        assertFalse(RelayRecovery.isKnownPublicCrocRelay("144.225.80.238:9009"))
        assertTrue(QrSharing.parse("https://www.getcroc.com/?code=goodboy&relay=3.getcroc.com%3A9009").browserLink)
        assertFalse(QrSharing.parse("https://crocapp.dev/r/?code=goodboy&relay=3.getcroc.com%3A9009").browserLink)
        assertEquals("",QrSharing.parse("https://getcroc.com/?code=goodboy&relay=not-a-relay").relay)
        assertEquals("",QrSharing.parse("crocapp://receive?code=goodboy&relay=3.getcroc.com%3A9009").relay)

        for(pqLink in listOf(
            "https://getcroc.com/?code=goodboy&pake=pq",
            "https://getcroc.com/?code=amber-river-cloud&relay=1.getcroc.com%3A9009&pake=pq",
            "crocapp://receive?code=amber-river-cloud&pake=pq",
        )) {
            assertEquals(pqLink, "pq", QrSharing.parse(pqLink).pakeMode)
        }
        assertEquals("spake2", QrSharing.parse("https://getcroc.com/?code=goodboy&pake=spake2").pakeMode)
        assertEquals("", QrSharing.parse("https://getcroc.com/?code=goodboy&pake=auto").pakeMode)
        assertEquals("", parsed.pakeMode)
        val err = runCatching { QrSharing.parse("https://getcroc.com/?code=goodboy&pake=unknown") }.exceptionOrNull()?.message.orEmpty()
        assertTrue(err.contains("pake=unknown") && err.contains("not yet supported"))
    }
    @Test fun dashBeamReceiveTicketLinkExtractsSendmeTicket() {
        val ticket="blobacnapbsj2m6et54djhzluy76ucccswh"
        for(link in listOf(
            "https://app.dashbeam.net/receive?ticket=$ticket",
            "https://app.dashbeam.net/receive/?ticket=$ticket",
            "http://app.dashbeam.net/receive?ticket=$ticket",
            "app.dashbeam.net/receive?ticket=$ticket",
            "https://app.dashbeam.net/receive?ticket=$ticket&source=qr",
        )) {
            val parsed=QrSharing.parse(link)
            assertEquals(link,ticket,parsed.value)
            assertTrue(link,parsed.sendme)
            assertFalse(link,parsed.crocLink)
            assertFalse(link,parsed.easySendMe)
            assertEquals(link,ticket,QrSharing.reconnectValue(link,"Sendme"){it.startsWith("blob")})
        }
        assertTrue(runCatching{QrSharing.parse("https://app.dashbeam.net/receive")}.isFailure)
        assertTrue(runCatching{QrSharing.parse("https://app.dashbeam.net/receive?ticket=notaticket")}.isFailure)
        assertTrue(runCatching{QrSharing.parse("https://app.dashbeam.net/receive?ticket=blobshort")}.isFailure)
        assertTrue(runCatching{QrSharing.parse("https://app.dashbeam.net/receive?ticket=blobUPPERCASE0123456789")}.isFailure)
        assertTrue(runCatching{QrSharing.parse("https://app.dashbeam.net/?ticket=$ticket")}.isFailure)
        assertTrue(runCatching{QrSharing.parse("app.dashbeam.net?ticket=$ticket")}.isFailure)
        assertTrue(runCatching{QrSharing.parse("https://getcroc.com:x@evil.example/?code=goodboy&relay=3.getcroc.com%3A9009")}.isFailure)
        assertTrue(runCatching{QrSharing.parse("https://getcroc.com:badport/?code=goodboy")}.isFailure)
        assertTrue(runCatching{QrSharing.parse("https://[getcroc.com]/?code=goodboy&relay=3.getcroc.com%3A9009")}.isFailure)
        assertTrue(runCatching{QrSharing.parse("https://app.dashbeam.net:x@evil.example/receive?ticket=$ticket")}.isFailure)
        assertEquals(ticket,QrSharing.parse("sendme receive $ticket").value)
        assertTrue(QrSharing.parse("sendme receive $ticket").sendme)
        assertEquals("amber-river-cloud",QrSharing.parse("getcroc.com?code=amber-river-cloud").value)
        assertEquals("amber-river-cloud",QrSharing.parse("crocapp.dev?code=amber-river-cloud").value)
    }
    @Test fun shareQrAppendsBrowserUrlOnlyForCrocBrowserSend() {
        val expectedAmberRelay=QrSharing.encodeQueryComponent(RelayRecovery.relay("amber-river-cloud"))
        assertEquals(
            "https://getcroc.com/?code=amber-river-cloud&relay=$expectedAmberRelay",
            QrSharing.shareQrValue("amber-river-cloud","Croc",true),
        )
        assertEquals(
            "https://getcroc.com/?code=goodboy&relay=croc2.hashpwn.net%3A9009",
            QrSharing.shareQrValue("goodboy","Croc",true),
        )
        assertEquals(
            "https://getcroc.com/?code=goodboy&relay=croc2.hashpwn.net%3A9009&vpn=1",
            QrSharing.shareQrValue("goodboy","Croc",true,localVpn=true),
        )
        val expectedCustomRelay=QrSharing.encodeQueryComponent(RelayRecovery.relay("custom+123"))
        assertEquals(
            "https://getcroc.com/?code=custom%2B123&relay=$expectedCustomRelay",
            QrSharing.shareQrValue("custom+123","Croc",true),
        )
        assertEquals("amber-river-cloud",QrSharing.shareQrValue("amber-river-cloud","Croc",false,localVpn=true))
        assertEquals("blobticket123",QrSharing.shareQrValue("blobticket123","Sendme",true,localVpn=true))
        assertEquals("amber-river-cloud-esm",QrSharing.shareQrValue("amber-river-cloud-esm","EasySendMe",true,localVpn=true))
        assertTrue(QrSharing.parse("https://getcroc.com/?code=goodboy&relay=3.getcroc.com%3A9009&vpn=1").peerVpn)
        assertFalse(QrSharing.parse("https://getcroc.com/?code=goodboy&relay=3.getcroc.com%3A9009").peerVpn)
        assertFalse(QrSharing.parse("amber-river-cloud-esm").peerVpn)
        assertFalse(QrSharing.parse("blob"+"a".repeat(220)).peerVpn)
    }
    @Test fun iosCrocAppAndCrocSchemeLinksExtractCrocCode() {
        for(link in listOf(
            "https://crocapp.dev/r/#amber-river-cloud",
            "https://www.crocapp.dev/r/#amber-river-cloud",
            "http://crocapp.dev/r#amber-river-cloud",
            "crocapp.dev/r/#amber-river-cloud",
            "https://crocapp.dev/r/?code=amber-river-cloud",
            "crocapp://receive?code=amber-river-cloud",
            "crocapp://receive#amber-river-cloud",
            "crocapp://r/#amber-river-cloud",
            "crocapp://amber-river-cloud",
            "croc://amber-river-cloud",
            "croc://receive?code=amber-river-cloud",
        )) {
            val parsed=QrSharing.parse(link)
            assertEquals(link,"amber-river-cloud",parsed.value)
            assertTrue(link,parsed.crocLink)
            assertFalse(link,parsed.sendme)
            assertFalse(link,parsed.easySendMe)
            assertEquals(link,"amber-river-cloud",QrSharing.reconnectValue(link,"Croc"){false})
        }
        assertEquals("custom+123",QrSharing.parse("https://crocapp.dev/r/#custom+123").value)
        assertEquals("custom+123",QrSharing.parse("croc://custom+123").value)
        assertEquals("my_custom_code",QrSharing.parse("croc://my_custom_code").value)
    }
    @Test fun unrelatedLinksAndMalformedPayloadsAreRejected() {
        for(value in listOf(
            "https://example.com/?code=custom123",
            "https://getcroc.com/",
            "https://crocapp.dev/r/",
            "https://crocapp.dev/faq#privacy",
            "crocapp://receive",
            "croc://",
            "file:///private",
            "abc",
            "abc1234\nnext",
        )) {
            assertTrue(value,runCatching{QrSharing.parse(value)}.isFailure)
        }
    }
    @Test fun resumeScannerValidatesScannedValuesPerMode() {
        val isTicket:(String)->Boolean={it.startsWith("blob")}
        assertEquals("amber-river-cloud-esm",QrSharing.reconnectValue(" amber-river-cloud-esm ","EasySendMe",isTicket))
        assertTrue(runCatching{QrSharing.reconnectValue("amber-river-cloud","EasySendMe",isTicket)}.isFailure)
        assertTrue(runCatching{QrSharing.reconnectValue("blob"+"a".repeat(220),"EasySendMe",isTicket)}.isFailure)

        val largeTicket="blob"+"x".repeat(9000)
        assertEquals(largeTicket,QrSharing.reconnectValue(largeTicket,"Sendme",isTicket))
        assertTrue(runCatching{QrSharing.reconnectValue("amber-river-cloud-esm","Sendme",isTicket)}.isFailure)

        assertEquals("amber-river-cloud",QrSharing.reconnectValue("https://getcroc.com/?code=amber-river-cloud","Croc",isTicket))
        val esmError = runCatching{QrSharing.reconnectValue("amber-river-cloud-esm","Croc",isTicket)}.exceptionOrNull()?.message.orEmpty()
        assertTrue(esmError, esmError.contains("EasySendMe", ignoreCase = true) && esmError.contains("Croc"))
    }

    @Test fun normalizedBrowserLinkAndEasySendMeEnableConfirmSasRegardlessOfPriorMode() {
        val normalizedCroc = QrSharing.parse("https://getcroc.com/?code=custom-sas-1234")
        assertTrue(normalizedCroc.crocLink)
        val effectiveCrocMode = if (normalizedCroc.crocLink) "Croc" else "Sendme"
        assertTrue(
            MainActivity.shouldConfirmSas(
                action = "receive",
                effectiveMode = effectiveCrocMode,
                browserSend = false,
                sendChecked = false,
                receiveChecked = true,
            )
        )

        val normalizedEasy = QrSharing.parse("custom-sas-esm")
        assertTrue(normalizedEasy.easySendMe)
        val effectiveEasyMode = if (normalizedEasy.easySendMe) "EasySendMe" else "Sendme"
        assertTrue(
            MainActivity.shouldConfirmSas(
                action = "receive",
                effectiveMode = effectiveEasyMode,
                browserSend = false,
                sendChecked = false,
                receiveChecked = true,
            )
        )

        assertFalse(
            MainActivity.shouldConfirmSas(
                action = "send",
                effectiveMode = "Croc",
                browserSend = true,
                sendChecked = true,
                receiveChecked = true,
            )
        )
    }

    @Test fun crocCommandCodeExtractsSimpleCommandsAndRejectsUnsafeFlags() {
        assertEquals("1234-river-lamp", QrSharing.crocCommandCode("croc 1234-river-lamp"))
        assertEquals("1234-river-lamp", QrSharing.crocCommandCode("croc --yes 1234-river-lamp"))
        assertEquals("1234-river-lamp", QrSharing.crocCommandCode("croc -y --overwrite 1234-river-lamp"))
        assertEquals("1234-river-lamp", QrSharing.crocCommandCode("CROC_SECRET=1234-river-lamp croc --yes"))
        assertEquals("custom123;", QrSharing.crocCommandCode("croc 'custom123;'"))
        assertEquals("custom123,", QrSharing.crocCommandCode("croc \"custom123,\""))
        assertEquals("custom123;", QrSharing.crocCommandCode("croc 'custom123;';"))
        assertEquals("custom123;", QrSharing.crocCommandCode("CROC_SECRET='custom123;' croc --yes"))
        assertEquals("custom123", QrSharing.crocCommandCode("croc custom123;"))
        assertNull(QrSharing.crocCommandCode("1234-river-lamp"))
        assertNull(QrSharing.crocCommandCode("croc send file.txt"))
        assertNull(QrSharing.crocCommandCode("croc --yes --relay 3.getcroc.com:9009 1234-river-lamp"))
        assertNull(QrSharing.crocCommandCode("croc --pass secret 1234-river-lamp"))
        assertNull(QrSharing.crocCommandCode("croc short"))
        assertNull(QrSharing.crocCommandCode("croc https://getcroc.com/?code=1234-river-lamp"))
    }
}
