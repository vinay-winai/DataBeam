package com.vinaywinai.databeam
import com.google.zxing.BarcodeFormat
import com.google.zxing.EncodeHintType
import com.google.zxing.qrcode.QRCodeWriter
import java.net.URI
import java.net.URLDecoder

object QrSharing {
    data class Payload(val value:String,val sendme:Boolean,val crocLink:Boolean=false,val easySendMe:Boolean=false)
    fun easySendMeCode(text:String):String? {
        val value=text.trim()
        if(!value.endsWith("-esm",ignoreCase=true))return null
        val base=value.dropLast(4)
        return value.takeIf{base.codePointCount(0,base.length)>=7 && !it.contains("://") &&
            it.none{ch->ch.isWhitespace() || ch=='\u0000'}}
    }
    fun newEasySendMeCode(base:String):String =
        base.trim().let{if(it.endsWith("-esm",ignoreCase=true))it else "${it}-esm"}

    fun matrix(value:String)=QRCodeWriter().encode(value,BarcodeFormat.QR_CODE,640,640,mapOf(EncodeHintType.CHARACTER_SET to "UTF-8"))
    fun parse(raw:String):Payload {
        val text=raw.trim()
        require(text.isNotEmpty() && text.length<=8192){"QR code is empty or too large"}
        easySendMeCode(text)?.let{return Payload(it,false,easySendMe=true)}
        if(text.startsWith("https://") || text.startsWith("http://")) {
            val uri=URI(text)
            require(uri.host?.lowercase() in listOf("getcroc.com","www.getcroc.com")){"This QR contains an unsupported link. Scan a Croc code or Sendme ticket."}
            val query=uri.rawQuery.orEmpty().split('&').map{it.split('=',limit=2)}
            val value=query.firstOrNull{it[0]=="code" && it.size==2}?.get(1)?.let{URLDecoder.decode(it,"UTF-8")} ?: error("This Croc link has no sharing code")
            require(value.length>=7 && !value.any{it=='\n' || it=='\r' || it=='\u0000'}){"Invalid Croc sharing code"}
            return Payload(value,false,true)
        }
        require(!text.contains("://") && text.length>=7 && !text.any{it.isWhitespace() || it=='\u0000'}){"This QR is not a sharing code or Sendme ticket"}
        return Payload(text,text.startsWith("blob"))
    }

    /** Extracts a validated code or ticket from a scanned QR for resuming an interrupted transfer. */
    fun reconnectValue(raw:String,mode:String,isSendmeTicket:(String)->Boolean):String {
        if(mode=="Sendme") {
            val value=raw.trim()
            if(isSendmeTicket(value))return value
            val parsed=parse(value)
            require(parsed.sendme && isSendmeTicket(parsed.value)){"Scan the sender’s Sendme ticket"}
            return parsed.value
        }
        val parsed=parse(raw)
        if(mode=="EasySendMe") {
            require(parsed.easySendMe){"Scan the sender’s EasySendMe code"}
            return parsed.value
        }
        require(!parsed.easySendMe) {
            "That is an EasySendMe code (-esm). Ask the sender to share the same files using Croc, not EasySendMe."
        }
        require(!isSendmeTicket(parsed.value)) { "Enter a Croc code for this partial receive" }
        return parsed.value
    }
}
