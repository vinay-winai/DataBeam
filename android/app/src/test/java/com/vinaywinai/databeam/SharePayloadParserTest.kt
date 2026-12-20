package com.vinaywinai.databeam

import org.junit.Assert.*
import org.junit.Test

class SharePayloadParserTest {
    @Test fun browserLinkWithPreviewImageDefaultsToCleanUrlAndOffersImageToggle() {
        val decision = SharePayloadParser.decide(
            intentMime = "text/plain",
            attachments = listOf(
                SharePayloadParser.Attachment(
                    "content://com.android.chrome.FileProvider/share_preview/page.png",
                    "image/png",
                ),
            ),
            rawText = "Cool article https://example.com/post?id=42.",
        )
        assertEquals("text", decision.defaultKind)
        assertEquals("https://example.com/post?id=42", decision.textValue)
        assertTrue(decision.hasBoth)
        assertEquals(
            "Switch to image",
            SharePayloadParser.switchLabel(
                decision.defaultKind,
                listOf(SharePayloadParser.Attachment("content://x/a.png", "image/png")),
                decision.alternateText,
            ),
        )
    }

    @Test fun wildcardShareWithPreviewCachePathDefaultsToLink() {
        val decision = SharePayloadParser.decide(
            intentMime = "*/*",
            attachments = listOf(
                SharePayloadParser.Attachment(
                    "content://org.example.browser.fileprovider/share_cache/thumb.webp",
                    "image/webp",
                ),
            ),
            rawText = "https://example.org/watch?v=abc",
        )
        assertEquals("text", decision.defaultKind)
        assertEquals("https://example.org/watch?v=abc", decision.textValue)
        assertTrue(decision.hasBoth)
    }

    @Test fun realTextFileWithCaptionStillDefaultsToFilesAndOffersTextToggle() {
        val decision = SharePayloadParser.decide(
            intentMime = "text/plain",
            attachments = listOf(
                SharePayloadParser.Attachment(
                    "content://media/external/downloads/123",
                    "text/plain",
                ),
            ),
            rawText = "caption must not replace the attachment",
        )
        assertEquals("files", decision.defaultKind)
        assertEquals("", decision.textValue)
        assertEquals("caption must not replace the attachment", decision.alternateText)
        assertTrue(decision.hasBoth)
        assertEquals(
            "Switch to text",
            SharePayloadParser.switchLabel(
                decision.defaultKind,
                listOf(SharePayloadParser.Attachment("content://media/external/downloads/123", "text/plain")),
                decision.alternateText,
            ),
        )
    }

    @Test fun mediaStoreScreenshotWithUrlCaptionDefaultsToFiles() {
        val decision = SharePayloadParser.decide(
            intentMime = "text/plain",
            attachments = listOf(
                SharePayloadParser.Attachment(
                    "content://media/external/images/media/999",
                    "image/png",
                ),
            ),
            rawText = "Check https://example.com",
        )
        assertEquals("files", decision.defaultKind)
        assertEquals("", decision.textValue)
        assertEquals("https://example.com", decision.alternateText)
        assertTrue(decision.hasBoth)
        assertEquals(
            "Switch to link",
            SharePayloadParser.switchLabel(
                decision.defaultKind,
                listOf(SharePayloadParser.Attachment("content://media/external/images/media/999", "image/png")),
                decision.alternateText,
            ),
        )
    }

    @Test fun wildcardShareWithRegularScreenshotFilenameDefaultsToFiles() {
        val decision = SharePayloadParser.decide(
            intentMime = "*/*",
            attachments = listOf(
                SharePayloadParser.Attachment(
                    "content://com.example.gallery/files/Screenshots/Screenshot_20261220.png",
                    "image/png",
                ),
            ),
            rawText = "https://example.com/ref",
        )
        assertEquals("files", decision.defaultKind)
        assertTrue(decision.hasBoth)
    }

    @Test fun longParagraphWithUrlIsPreservedVerbatimInsteadOfStripped() {
        val paragraph = "Here are detailed notes about our upcoming launch. ".repeat(4) + "https://example.com/doc"
        val decision = SharePayloadParser.decide(
            intentMime = "text/plain",
            attachments = listOf(
                SharePayloadParser.Attachment(
                    "content://com.android.chrome.FileProvider/preview/thumb.png",
                    "image/png",
                ),
            ),
            rawText = paragraph,
        )
        assertEquals("text", decision.defaultKind)
        assertEquals(paragraph, decision.textValue)
        assertTrue(decision.hasBoth)
    }

    @Test fun filenameWithoutSchemeIsNotClassifiedAsHttpUrl() {
        assertNull(SharePayloadParser.extractHttpUrl("Please check report.txt"))
        assertEquals(
            "https://example.com/a/b",
            SharePayloadParser.extractHttpUrl("See (https://example.com/a/b)."),
        )
        assertEquals(
            "https://en.wikipedia.org/wiki/Function_(mathematics)",
            SharePayloadParser.extractHttpUrl("https://en.wikipedia.org/wiki/Function_(mathematics)"),
        )
    }

    @Test fun knownDocumentMimeUnderPreviewPathStillDefaultsToFiles() {
        for (declared in listOf("*/*", "text/plain")) {
            val decision = SharePayloadParser.decide(
                intentMime = declared,
                attachments = listOf(
                    SharePayloadParser.Attachment(
                        "content://provider/preview/report.pdf",
                        "application/pdf",
                    ),
                ),
                rawText = "https://example.com/doc",
            )
            assertEquals("declared=$declared must keep PDF as file", "files", decision.defaultKind)
            assertTrue(decision.hasBoth)
        }
        val unknownMime = SharePayloadParser.decide(
            intentMime = "*/*",
            attachments = listOf(
                SharePayloadParser.Attachment("content://provider/preview/thumb", null),
            ),
            rawText = "https://example.com/post",
        )
        assertEquals("text", unknownMime.defaultKind)
        assertEquals("https://example.com/post", unknownMime.textValue)
    }

    @Test fun multiUserMediaStoreUrisAreRecognizedAsMediaStore() {
        assertTrue(SharePayloadParser.isMediaStoreUri("content://media/external/images/media/1"))
        assertTrue(SharePayloadParser.isMediaStoreUri("content://0@media/external/images/media/1"))
        assertTrue(SharePayloadParser.isMediaStoreUri("content://10@media/external/images/media/42"))
        assertFalse(SharePayloadParser.isMediaStoreUri("content://com.android.chrome.FileProvider/preview/thumb.png"))
    }
}
