package com.vinaywinai.databeam

internal enum class HistoryStatusFilter(val label: String) {
    All("All"),
    Partial("Partial"),
    Complete("Complete"),
}

internal enum class HistoryEngineFilter(val label: String) {
    All("All engines"),
    Croc("Croc"),
    Sendme("Sendme"),
    EasySendMe("EasySendMe");

    fun matches(mode: String): Boolean = when (this) {
        All -> true
        Croc -> mode == "Croc"
        Sendme -> mode == "Sendme"
        EasySendMe -> mode == "EasySendMe"
    }
}

internal data class HistoryOfferEntry(
    val path: String,
    val size: Long,
    val kind: String,
    val digest: String,
)

internal data class HistoryOffer(
    val algorithm: String,
    val total: Long,
    val strong: Boolean,
    val entries: List<HistoryOfferEntry>,
)

internal object HistoryFilter {
    private val fullHashAlgorithms = setOf("sha256", "xxhash", "md5", "highway")

    fun matches(
        status: String,
        mode: String,
        statusFilter: HistoryStatusFilter,
        engineFilter: HistoryEngineFilter,
    ): Boolean {
        val complete = status == "complete"
        val statusOk = when (statusFilter) {
            HistoryStatusFilter.All -> true
            HistoryStatusFilter.Partial -> !complete
            HistoryStatusFilter.Complete -> complete
        }
        return statusOk && engineFilter.matches(mode)
    }

    fun hasFullPayloadHashes(offer: HistoryOffer): Boolean {
        if (offer.total <= 0L || offer.entries.isEmpty()) return false
        val fullAlgo = (offer.strong && offer.algorithm == "sha256") ||
            (offer.algorithm in setOf("xxhash", "md5", "highway"))
        if (!fullAlgo || offer.algorithm !in fullHashAlgorithms) return false
        return offer.entries.all { entry ->
            entry.kind != "file" || entry.size <= 0L || entry.digest.isNotEmpty()
        }
    }

    fun offersMatchPayload(a: HistoryOffer, b: HistoryOffer): Boolean {
        if (!hasFullPayloadHashes(a) || !hasFullPayloadHashes(b)) return false
        if (a.total != b.total || a.algorithm != b.algorithm || a.entries.size != b.entries.size) {
            return false
        }
        val key: (HistoryOfferEntry) -> String = { "${it.path}\u0000${it.size}\u0000${it.kind}\u0000${it.digest}" }
        return a.entries.map(key).sorted() == b.entries.map(key).sorted()
    }
}
