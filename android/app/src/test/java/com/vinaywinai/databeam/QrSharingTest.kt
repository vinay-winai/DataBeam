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
    }
    @Test fun unrelatedLinksAndMalformedPayloadsAreRejected() {
        for(value in listOf("https://example.com/?code=custom123","https://getcroc.com/","file:///private","abc", "abc1234\nnext")) {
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
}
