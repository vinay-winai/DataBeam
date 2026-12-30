package com.vinaywinai.databeam
object NativeBridge {
    init { System.loadLibrary("databeam_android") }
    @JvmStatic external fun initialize(context: android.content.Context)
    @JvmStatic external fun run(config: String): String
    @JvmStatic external fun supportsSendmeFileDescriptors():Boolean
    @JvmStatic external fun poll(): String
    @JvmStatic external fun hash(ticket: String): String
    @JvmStatic external fun isDirectLanTicket(ticket: String): Boolean
    @JvmStatic external fun inspectCache(ticket: String, base: String): String
    @JvmStatic external fun previewSendmeDiff(oldTicket: String, newTicket: String, base: String, customIrohRelay: String, localOnly: Boolean, timeoutMs: Long): String
    @JvmStatic external fun rekeySendmeStore(oldTicket: String, newTicket: String, base: String): String
    @JvmStatic external fun prepare()
    @JvmStatic external fun cancel()
    @JvmStatic external fun checkSendmeRelay():String
    @JvmStatic external fun checkCustomSendmeRelay(url: String): String
    @JvmStatic external fun networkChanged()
    @JvmStatic external fun setLocalVpn(active: Boolean)
    @JvmStatic external fun pairingConfigure(configJson: String): String
    @JvmStatic external fun pairingPollEvents(): String
    @JvmStatic external fun pairingSnapshot(): String
    @JvmStatic external fun pairingLanAdInfo(): String
    @JvmStatic external fun pairingUpdateLanPeer(key: String, ipsJson: String, port: Int, txtJson: String)
    @JvmStatic external fun pairingRemoveLanPeer(key: String)
    @JvmStatic external fun pairingClearLanPeers()
    @JvmStatic external fun pairingSetPaused(paused: Boolean)
    @JvmStatic external fun pairingResolveAutoAccept(offerId: String, accepted: Boolean)
    @JvmStatic external fun pairingStartHost(): String
    @JvmStatic external fun pairingRespondConfirm(sessionId: String, approved: Boolean): String
    @JvmStatic external fun pairingCancel()
    @JvmStatic external fun pairingJoin(qrRaw: String): String
    @JvmStatic external fun pairingRevokePeer(peerId: String): String
    @JvmStatic external fun pairingResetAll(): String
    @JvmStatic external fun pairingSendOffer(targetKind: String, targetId: String, draftJson: String): String
}
