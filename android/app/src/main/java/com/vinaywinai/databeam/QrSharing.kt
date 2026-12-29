package com.vinaywinai.databeam
import com.google.zxing.BarcodeFormat
import com.google.zxing.EncodeHintType
import com.google.zxing.qrcode.QRCodeWriter
import java.io.ByteArrayOutputStream
import java.net.URLDecoder

object QrSharing {
    data class Payload(val value:String,val sendme:Boolean,val crocLink:Boolean=false,val easySendMe:Boolean=false,val peerVpn:Boolean=false,val pakeMode:String="",val relay:String="",val browserLink:Boolean=false)
    fun easySendMeCode(text:String):String? {
        val value=text.trim()
        if(!value.endsWith("-esm",ignoreCase=true))return null
        val base=value.dropLast(4)
        return value.takeIf{base.codePointCount(0,base.length)>=7 && !it.contains("://") &&
            it.none{ch->ch.isWhitespace() || ch=='\u0000'}}
    }
    fun newEasySendMeCode(base:String):String =
        base.trim().let{if(it.endsWith("-esm",ignoreCase=true))it.dropLast(4)+"-esm" else "${it}-esm"}

    fun encodeQueryComponent(value:String):String {
        val sb=StringBuilder(value.length)
        for(b in value.toByteArray(Charsets.UTF_8)) {
            val u=b.toInt() and 0xff
            val unreserved=(u in 'A'.code..'Z'.code) || (u in 'a'.code..'z'.code) ||
                (u in '0'.code..'9'.code) || u=='-'.code || u=='_'.code || u=='.'.code || u=='~'.code
            if(unreserved) sb.append(u.toChar()) else sb.append("%%%02X".format(u))
        }
        return sb.toString()
    }

    fun shareQrValue(value:String,mode:String,browserSend:Boolean,relay:String?=null,localVpn:Boolean=false):String {
        if(mode!="Croc" || !browserSend)return value
        val effectiveRelay=relay?.takeIf{it.isNotBlank()} ?: RelayRecovery.relay(value)
        val vpnSuffix=if(localVpn) "&vpn=1" else ""
        return "https://getcroc.com/?code=${encodeQueryComponent(value)}&relay=${encodeQueryComponent(effectiveRelay)}$vpnSuffix"
    }

    fun looksLikeLink(raw:String):Boolean {
        val text=raw.trim()
        if(text.contains("://"))return true
        val lower=text.lowercase()
        return lower.startsWith("getcroc.com/") || lower.startsWith("getcroc.com?") ||
            lower.startsWith("www.getcroc.com/") || lower.startsWith("www.getcroc.com?") ||
            lower.startsWith("crocapp.dev/") || lower.startsWith("crocapp.dev?") ||
            lower.startsWith("www.crocapp.dev/") || lower.startsWith("www.crocapp.dev?") ||
            lower.startsWith("app.dashbeam.net/") || lower.startsWith("app.dashbeam.net?")
    }

    private fun isValidSendmeTicket(candidate:String):Boolean =
        candidate.startsWith("blob") && candidate.length>20 &&
            candidate.all{ch->ch in 'a'..'z' || ch in '0'..'9'}

    fun sendmeCommandTicket(raw:String):String? {
        val match=Regex("^sendme\\s+receive\\s+([a-z0-9]+)$",RegexOption.IGNORE_CASE)
            .matchEntire(raw.trim().trim('"','\'')) ?: return null
        return match.groupValues[1].takeIf(::isValidSendmeTicket)
    }

    private fun unwrapMatchingQuotes(s:String):String? =
        if(s.length>=2 && ((s.startsWith('\'') && s.endsWith('\'')) || (s.startsWith('"') && s.endsWith('"'))))
            s.substring(1,s.length-1)
        else null

    /** Extracts a sharing code from a simple `croc <code>` or `CROC_SECRET=<code> croc` command.
     * Leaves commands carrying `--relay` or `--pass` untouched so relay overrides are never dropped. */
    fun crocCommandCode(raw:String):String? {
        val trimmed=raw.trim()
        val unwrapped=unwrapMatchingQuotes(trimmed) ?: trimmed
        val tokens=unwrapped.split(Regex("\\s+")).filter{it.isNotEmpty()}
        if(tokens.size<2)return null
        val candidate=if(tokens[0].startsWith("CROC_SECRET=")) {
            if(!tokens[1].equals("croc",ignoreCase=true))return null
            if(!tokens.drop(2).all{it=="--yes" || it=="-y" || it=="--overwrite"})return null
            tokens[0].removePrefix("CROC_SECRET=")
        } else if(tokens[0].equals("croc",ignoreCase=true)) {
            val middle=tokens.subList(1,tokens.size-1)
            if(!middle.all{it=="--yes" || it=="-y" || it=="--overwrite"})return null
            tokens.last()
        } else {
            return null
        }
        val withoutProse=candidate.trimEnd(',',';')
        val clean=(unwrapMatchingQuotes(withoutProse) ?: withoutProse).trim()
        if(clean.startsWith("-") || clean.equals("send",ignoreCase=true) || clean.contains("://"))return null
        return clean.takeIf{it.codePointCount(0,it.length)>=7 && it.none{ch->ch=='\u0000' || ch.isWhitespace()}}
    }

    private fun percentDecode(input:String):String {
        if(!input.contains('%'))return input
        val out=ByteArrayOutputStream(input.length)
        var i=0
        while(i<input.length) {
            val ch=input[i]
            if(ch=='%') {
                require(i+2<input.length){"Invalid Croc sharing code"}
                val hi=Character.digit(input[i+1],16)
                val lo=Character.digit(input[i+2],16)
                require(hi>=0 && lo>=0){"Invalid Croc sharing code"}
                out.write((hi shl 4) or lo)
                i+=3
            }else {
                for(b in ch.toString().toByteArray(Charsets.UTF_8)) out.write(b.toInt() and 0xff)
                i++
            }
        }
        return String(out.toByteArray(),Charsets.UTF_8)
    }

    private fun queryParam(rawQuery:String?,key:String,errorMessage:String="Invalid Croc sharing code"):String? {
        if(rawQuery.isNullOrEmpty())return null
        val encoded=rawQuery.split('&').map{it.split('=',limit=2)}
            .firstOrNull{it[0].equals(key,ignoreCase=true) && it.size==2}?.get(1) ?: return null
        return try { URLDecoder.decode(encoded,"UTF-8") } catch(_:IllegalArgumentException) { error(errorMessage) }
    }

    private fun parseHttpHost(rawAuthority:String):String? {
        if(rawAuthority.isEmpty() || rawAuthority.any{it=='@' || it=='\\' || it.isWhitespace()})return null
        if(rawAuthority.startsWith('['))return null
        val host:String
        val port:String?
        val colon=rawAuthority.indexOf(':')
        if(colon>=0){
            host=rawAuthority.substring(0,colon)
            port=rawAuthority.substring(colon+1)
        } else {
            host=rawAuthority
            port=null
        }
        if(port!=null){
            if(port.isEmpty() || !port.all{it in '0'..'9'})return null
            val portNum=port.toIntOrNull() ?: return null
            if(portNum !in 1..65535)return null
        }
        return host.takeIf{it.isNotEmpty()}?.lowercase()
    }

    fun matrix(value:String)=QRCodeWriter().encode(value,BarcodeFormat.QR_CODE,640,640,mapOf(EncodeHintType.CHARACTER_SET to "UTF-8"))
    fun parse(raw:String,basic:Boolean=false):Payload {
        val text=raw.trim()
        require(text.isNotEmpty() && text.length<=8192){if(basic)"Code is empty or too large" else "QR code is empty or too large"}
        easySendMeCode(text)?.let{return Payload(it,false,easySendMe=true)}
        sendmeCommandTicket(text)?.let{return Payload(it,sendme=true)}
        if(looksLikeLink(text)) {
            val link=if(text.contains("://")) text else "https://$text"
            val schemeEnd=link.indexOf("://")
            val scheme=link.substring(0,schemeEnd).lowercase()
            val rest=link.substring(schemeEnd+3)
            require(scheme in listOf("https","http","croc","crocapp")){if(basic)"This link is not supported." else "This QR contains an unsupported link. Scan a Croc code or Sendme ticket."}
            val hashIdx=rest.indexOf('#')
            val beforeFrag=if(hashIdx>=0) rest.substring(0,hashIdx) else rest
            val rawFrag=if(hashIdx>=0) rest.substring(hashIdx+1) else null
            val queryIdx=beforeFrag.indexOf('?')
            val authorityAndPath=if(queryIdx>=0) beforeFrag.substring(0,queryIdx) else beforeFrag
            val rawQuery=if(queryIdx>=0) beforeFrag.substring(queryIdx+1) else null
            val slashIdx=authorityAndPath.indexOf('/')
            val rawAuthority=if(slashIdx>=0) authorityAndPath.substring(0,slashIdx) else authorityAndPath
            val rawPath=if(slashIdx>=0) authorityAndPath.substring(slashIdx+1) else ""
            val httpHost=if(scheme=="https" || scheme=="http") parseHttpHost(rawAuthority) else null
            if((scheme=="https" || scheme=="http") && httpHost=="app.dashbeam.net") {
                require(rawPath in listOf("receive","receive/")){if(basic)"This link has no valid sharing code" else "This DashBeam link has no Sendme ticket"}
                val ticket=queryParam(rawQuery,"ticket",if(basic)"Invalid sharing code" else "Invalid Sendme ticket")
                    ?: error(if(basic)"This link has no valid sharing code" else "This DashBeam link has no Sendme ticket")
                require(isValidSendmeTicket(ticket)){if(basic)"Invalid sharing code" else "Invalid Sendme ticket"}
                return Payload(ticket,sendme=true)
            }
            var browserLink=false
            val value=when(scheme) {
                "https","http" -> {
                    val host=httpHost.orEmpty()
                    val webCrocHost=host in listOf("getcroc.com","www.getcroc.com","crocapp.dev","www.crocapp.dev")
                    require(webCrocHost){if(basic)"This link is not supported." else "This QR contains an unsupported link. Scan a Croc code or Sendme ticket."}
                    browserLink=host in listOf("getcroc.com","www.getcroc.com")
                    val validReceivePath=rawPath in listOf("","r","r/")
                    queryParam(rawQuery,"code")
                        ?: rawFrag?.takeIf{it.isNotEmpty() && validReceivePath}?.let{percentDecode(it)}
                        ?: error(if(basic)"This link has no sharing code" else "This Croc link has no sharing code")
                }
                "crocapp" -> {
                    val target=rawAuthority.lowercase()
                    val validHost=target in listOf("","receive","r")
                    queryParam(rawQuery,"code")
                        ?: rawFrag?.takeIf{it.isNotEmpty() && validHost && rawPath in listOf("","r","r/","receive","receive/")}?.let{percentDecode(it)}
                        ?: rawAuthority.takeIf{it.isNotEmpty() && !validHost && rawPath.isEmpty()}?.let{percentDecode(it)}
                        ?: error(if(basic)"This link has no sharing code" else "This Croc link has no sharing code")
                }
                else -> {
                    // Legacy croc://<code> (plus croc://receive?code=... / croc://#...).
                    val target=rawAuthority.lowercase()
                    queryParam(rawQuery,"code")
                        ?: rawFrag?.takeIf{it.isNotEmpty()}?.let{percentDecode(it)}
                        ?: rawAuthority.takeIf{it.isNotEmpty() && target!="receive" && rawPath.isEmpty()}?.let{percentDecode(it)}
                        ?: error(if(basic)"This link has no sharing code" else "This Croc link has no sharing code")
                }
            }
            val pakeOption=queryParam(rawQuery,"pake")?.trim()?.lowercase()
            if(!pakeOption.isNullOrEmpty() && pakeOption !in listOf("auto","spake2","pq")) {
                error(if(basic)"This link uses an unsupported feature." else "Croc transfer feature pake=$pakeOption is not yet supported.")
            }
            val pakeMode=if(pakeOption in listOf("spake2","pq")) pakeOption.orEmpty() else ""
            val relay=if(scheme in listOf("https","http")) {
                runCatching {
                    queryParam(rawQuery,"relay")?.trim()?.takeIf{it.isNotEmpty()}?.let {
                        RelayRecovery.validateCustomRelayEndpoint(it).getOrNull()
                    }
                }.getOrNull().orEmpty()
            } else ""
            val peerVpn=queryParam(rawQuery,"vpn")?.trim()?.lowercase() in listOf("1","true")
            require(value.isNotBlank() && value.length>=7 && !value.any{it=='\n' || it=='\r' || it=='\u0000'}){if(basic)"Invalid sharing code" else "Invalid Croc sharing code"}
            return Payload(value,false,true,peerVpn=peerVpn,pakeMode=pakeMode,relay=relay,browserLink=browserLink)
        }
        require(!text.contains("://") && text.length>=7 && !text.any{it.isWhitespace() || it=='\u0000'}){if(basic)"Not a valid sharing code" else "This QR is not a sharing code or Sendme ticket"}
        return Payload(text,text.startsWith("blob"))
    }

    /** Extracts a validated code or ticket from a scanned QR for resuming an interrupted transfer. */
    fun reconnectValue(raw:String,mode:String,isSendmeTicket:(String)->Boolean):String =
        reconnectValueForProfile(raw,mode,basic=false,isSendmeTicket=isSendmeTicket)

    fun reconnectValueForProfile(raw:String,mode:String,basic:Boolean=false,isSendmeTicket:(String)->Boolean):String {
        if(mode=="Sendme") {
            val value=raw.trim()
            if(isSendmeTicket(value))return value
            val parsed=parse(value,basic=basic)
            require(parsed.sendme && isSendmeTicket(parsed.value)){if(basic)"Scan the sender’s code" else "Scan the sender’s Sendme ticket"}
            return parsed.value
        }
        val parsed=parse(raw,basic=basic)
        if(mode=="EasySendMe") {
            require(parsed.easySendMe){if(basic)"Scan the sender’s sharing code" else "Scan the sender’s EasySendMe code"}
            return parsed.value
        }
        require(!parsed.easySendMe) {
            if(basic)"That code needs the regular backup route. Ask the sender to resend with Try backup route."
            else "That is an EasySendMe code (-esm). Ask the sender to share the same files using Croc, not EasySendMe."
        }
        require(!isSendmeTicket(parsed.value)) {
            if(basic)"Enter a valid backup code for this download"
            else "Enter a Croc code for this partial receive"
        }
        return parsed.value
    }
}
