package com.vinaywinai.databeam

/**
 * Classifies incoming Android share intents so browser/social link shares that
 * attach a preview image behave like Quick Share (defaulting to the link/text)
 * while real documents (e.g. `.txt`/`.md`/`.pdf`) and Gallery/MediaStore photos
 * or screenshots continue defaulting to files.
 */
object SharePayloadParser {
    data class Attachment(val uriString: String, val resolvedMime: String?)

    data class Decision(
        val defaultKind: String,
        val textValue: String,
        val alternateText: String,
        val hasBoth: Boolean,
        val extractedUrl: String?,
    )

    private val HTTP_URL_REGEX = Regex("""https?://\S+""", RegexOption.IGNORE_CASE)
    private val PREVIEW_PATH_MARKERS = listOf(
        "/share_preview/",
        "/share_cache/",
        "/shared_preview/",
        "/preview/",
        "/previews/",
        "/thumbnail/",
        "/thumbnails/",
    )

    fun extractHttpUrl(rawText: String): String? {
        val match = HTTP_URL_REGEX.find(rawText) ?: return null
        var value = match.value
        while (value.isNotEmpty()) {
            val last = value.last()
            val shouldTrim = when (last) {
                '.', ',', ';', ':', ']', '>', '"', '\'' -> true
                ')' -> value.count { it == ')' } > value.count { it == '(' }
                else -> false
            }
            if (!shouldTrim) break
            value = value.dropLast(1)
        }
        return value.takeIf {
            (it.startsWith("https://", true) && it.length > "https://".length) ||
                (it.startsWith("http://", true) && it.length > "http://".length)
        }
    }

    private val mediaStorePrefix = Regex("^content://(?:\\d+@)?media[/\\@]")

    fun isMediaStoreUri(uriString: String): Boolean =
        mediaStorePrefix.containsMatchIn(uriString.lowercase())

    fun isLikelyPreviewThumbnail(intentMime: String?, attachment: Attachment, hasHttpUrl: Boolean): Boolean {
        if (!hasHttpUrl) return false
        if (isMediaStoreUri(attachment.uriString)) return false
        val declared = intentMime?.substringBefore(';')?.trim()?.lowercase().orEmpty()
        val resolved = attachment.resolvedMime?.substringBefore(';')?.trim()?.lowercase().orEmpty()
        // Never treat a known non-image attachment (e.g. PDF, document, archive,
        // video, audio, text file) as a preview thumbnail even if its URI path
        // happens to contain "/preview/".
        if (resolved.isNotEmpty() && resolved != "*/*" && !resolved.startsWith("image/")) {
            return false
        }
        val lowerUri = attachment.uriString.lowercase()
        val hasPreviewPath = PREVIEW_PATH_MARKERS.any { lowerUri.contains(it) }
        return when {
            declared.startsWith("text/") -> resolved.startsWith("image/") || hasPreviewPath
            declared == "*/*" || declared.isEmpty() -> hasPreviewPath
            else -> false
        }
    }

    fun decide(
        intentMime: String?,
        attachments: List<Attachment>,
        rawText: String,
    ): Decision {
        val trimmed = rawText.trim()
        val url = if (trimmed.isNotEmpty()) extractHttpUrl(trimmed) else null
        if (attachments.isEmpty()) {
            return Decision(
                defaultKind = "text",
                textValue = rawText,
                alternateText = "",
                hasBoth = false,
                extractedUrl = url,
            )
        }
        if (trimmed.isEmpty()) {
            return Decision(
                defaultKind = "files",
                textValue = "",
                alternateText = "",
                hasBoth = false,
                extractedUrl = null,
            )
        }
        val previewOnly = attachments.all { isLikelyPreviewThumbnail(intentMime, it, url != null) }
        val preferredText = if (url != null && trimmed.length - url.length <= 120) url else rawText
        return if (previewOnly) {
            Decision(
                defaultKind = "text",
                textValue = preferredText,
                alternateText = preferredText,
                hasBoth = true,
                extractedUrl = url,
            )
        } else {
            Decision(
                defaultKind = "files",
                textValue = "",
                alternateText = preferredText,
                hasBoth = true,
                extractedUrl = url,
            )
        }
    }

    fun switchLabel(currentKind: String, attachments: List<Attachment>, alternateText: String): String {
        return if (currentKind == "text") {
            val allImages = attachments.isNotEmpty() && attachments.all {
                it.resolvedMime?.substringBefore(';')?.trim()?.lowercase()?.startsWith("image/") == true
            }
            if (allImages) "Switch to image" else "Switch to file(s)"
        } else {
            if (extractHttpUrl(alternateText) != null) "Switch to link" else "Switch to text"
        }
    }
}
