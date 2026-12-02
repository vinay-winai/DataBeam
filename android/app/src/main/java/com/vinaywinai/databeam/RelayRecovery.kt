package com.vinaywinai.databeam

import java.net.InetSocketAddress
import java.net.Socket
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.concurrent.Callable
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/** A TCP probe reports local reachability, not a global relay outage. */
object RelayRecovery {
    private val random=SecureRandom()
    @Volatile private var words=emptyList<String>()
    @Volatile private var wordSet=emptySet<String>()
    fun initializeWordList(text:String) {
        if(words.isNotEmpty())return
        val parsed=text.lineSequence().map{it.trim()}.filter{it.isNotEmpty()}.toList()
        require(parsed.size==1296 && parsed.distinct().size==1296){"Invalid Croc word list"}
        words=parsed
        wordSet=parsed.toHashSet()
    }
    private fun isWordPhrase(value:String,count:Int=3):Boolean {
        val dict=wordSet
        if(dict.isEmpty())return false
        if(count==1)return value in dict
        return value.indices.any{index->
            value[index]=='-' && value.take(index) in dict && isWordPhrase(value.substring(index+1),count-1)
        }
    }
    fun isRandomCode(code:String):Boolean {
        val clean=code.trim().lowercase()
        if(clean.isEmpty() || wordSet.isEmpty())return false
        val base=if(clean.endsWith("-esm"))clean.dropLast(4) else clean
        return isWordPhrase(base,3)
    }
    fun newCode():String {
        val dictionary=words
        check(dictionary.isNotEmpty()){"Croc word list is not loaded"}
        return List(3){dictionary[random.nextInt(dictionary.size)]}.joinToString("-")
    }
    val relays=(1..4).map{"$it.getcroc.com:9009"}
    fun relay(code:String):String {
        val hash=MessageDigest.getInstance("SHA-256").digest(code.toByteArray(Charsets.UTF_8))
        return relays[(hash.last().toInt() and 255)%4]
    }
    fun transportError(error:String):Boolean {
        val text=error.lowercase()
        if(localChannelFailure(text))return false
        if(listOf("password","passphrase","pake","room ","lookup ","permission denied","decompress","corrupt input").any{text.contains(it)})return false
        return text.contains("relay connection failed") ||
            (text.contains("could not connect to ") &&
            listOf("i/o timeout","timed out","connection refused","connection reset","network is unreachable","no route to host","relay closed","lookup ").any{text.contains(it)})
    }
    fun localChannelFailure(error:String):Boolean {
        if(!error.contains("could not connect transfer ports",ignoreCase=true))return false
        return Regex("dial tcp ([0-9]+\\.[0-9]+\\.[0-9]+\\.[0-9]+):").findAll(error).any{match->
            val p=match.groupValues[1].split('.').mapNotNull{it.toIntOrNull()}
            p.size==4 && p.all{it in 0..255} && (p[0]==10 || p[0]==127 || (p[0]==192 && p[1]==168) || (p[0]==172 && p[1] in 16..31) || (p[0]==169 && p[1]==254) || (p[0]==100 && p[1] in 64..127))
        } || Regex("dial tcp \\[(?:fe[89ab]|f[cd]|::1)[^]]*]",RegexOption.IGNORE_CASE).containsMatchIn(error)
    }
    fun explainFailure(line:String):String {
        val clean=line.trim()
        val lower=clean.lowercase()
        if(lower.contains("lookup ") && listOf("i/o timeout","no such host","server misbehaving","temporary failure in name resolution").any{lower.contains(it)}){
            val host=Regex("lookup\\s+([^:\\s]+)",RegexOption.IGNORE_CASE).find(clean)?.groupValues?.get(1).orEmpty()
            return "Relay DNS lookup failed${if(host.isNotEmpty())" for $host" else ""} — your network or hotspot DNS did not respond."
        }
        if(lower.contains("could not secure channel")){
            return "Could not establish a secure channel with the sender (wrong code, or the connection dropped during security handshake)."
        }
        if(lower.contains("waiting for peer to rejoin")){
            return "Other device did not rejoin within 7s after the transfer was interrupted."
        }
        if(lower=="eof" || lower.endsWith(": eof") || lower.contains("unexpected eof")){
            return "Connection was closed unexpectedly by the sender or relay (EOF)."
        }
        if(lower.contains("room not found")){
            return "Transfer code was not found on the relay (the sender may have stopped sharing or used a different code)."
        }
        if(lower.contains("room is full")){
            return "Another receiver is already using this Croc code."
        }
        if(lower.contains("wrong password") || lower.contains("incorrect password") || lower.contains("pake")){
            return "Transfer code mismatch or encryption check failed ($clean). Check that both devices have the exact same code."
        }
        if(localChannelFailure(clean)){
            return "Direct local transfer ports timed out (the firewall or Wi-Fi/hotspot isolation blocked local ports)."
        }
        if(lower.contains("could not connect") && (lower.contains("i/o timeout") || lower.contains("timed out"))){
            val target=Regex("could not connect to\\s+([^\\s]+)",RegexOption.IGNORE_CASE).find(clean)?.groupValues?.get(1)?.trimEnd(':').orEmpty()
            return "Timed out connecting to Croc relay${if(target.isNotEmpty())" ($target)" else ""}. Check internet access or try another network."
        }
        if(lower.contains("relay closed")){
            return "Croc relay closed the connection unexpectedly."
        }
        if(lower.contains("connection refused")){
            return "Connection was refused by the relay or sender."
        }
        if(lower.contains("connection reset") || lower.contains("broken pipe") || lower.contains("use of closed network connection")){
            return "Network connection dropped mid-transfer."
        }
        if(lower.contains("network is unreachable") || lower.contains("no route to host")){
            return "Network is unreachable. Check Wi-Fi or mobile data."
        }
        if(lower.contains("peer error:") && lower.contains("refusing files")){
            return "Transfer was stopped by the other device."
        }
        if(lower.contains("context deadline exceeded")){
            return "Timed out waiting for the relay or sender to respond."
        }
        return clean.take(600)
    }
    fun failureMessage(output:String,exit:Int):String {
        val ansi=Regex("\u001B\\[[0-?]*[ -/]*[@-~]")
        val error=output.lineSequence().map{it.replace(ansi,"").trim()}.filter{it.isNotEmpty()}.toList().asReversed().firstOrNull{line->
            val lower=line.lowercase()
            !lower.startsWith("databeam_") && (
                lower=="eof" || lower.endsWith(": eof") || lower.contains("unexpected eof") ||
                listOf(
                    "could not", "relay connection failed", "error:", "peer error:", "failed:", "password", "passphrase", "pake",
                    "permission denied", "room not found", "room is full", "connection reset", "connection refused",
                    "timed out", "i/o timeout", "context deadline exceeded", "use of closed network connection",
                    "broken pipe", "network is unreachable", "no route to host", "relay closed", "lookup ",
                    "decompress", "corrupt input", "no such file", "no public relay", "sharing different files", "text was sent",
                    "cannot verify this sender", "no saved file list", "verification failed for", "the saved partial transfer was kept",
                    "waiting for peer to rejoin"
                ).any{lower.contains(it)}
            )
        }
        return error?.let(::explainFailure)
            ?: "Croc exited with error (code $exit) without a specific reason. Check the code, network connection, and that the sender is still sharing."
    }
    fun healthy(stopped:()->Boolean, connect:(String)->Boolean = {endpoint->
        val target=RelayDns.resolveEndpoint(endpoint,stopped=stopped)
        val (host,port)=RelayDns.parseEndpoint(target) ?: (endpoint.substringBefore(':') to "9009")
        Socket().use{socket->socket.connect(InetSocketAddress(host,port.toIntOrNull() ?: 9009),3000)}
        true
    }):List<String> {
        val pool=Executors.newFixedThreadPool(4)
        try {
            val tasks=relays.map{endpoint->pool.submit(Callable {
                runCatching {
                    if(connect(endpoint))endpoint else null
                }.getOrNull()
            })}
            val deadline=System.nanoTime()+TimeUnit.SECONDS.toNanos(5)
            while(!stopped() && System.nanoTime()<deadline && tasks.any{!it.isDone})Thread.sleep(50)
            return tasks.filter{it.isDone && !it.isCancelled}.mapNotNull{runCatching{it.get()}.getOrNull()}.sorted()
        } finally {pool.shutdownNow()}
    }
    fun replacement(old:String,endpoint:String,easySendMe:Boolean=false):String {
        repeat(256){
            val base=newCode()
            val code=if(easySendMe)QrSharing.newEasySendMeCode(base) else base
            if(code!=old && relay(code)==endpoint)return code
        }
        error("Could not generate a replacement code. Retry or use Sendme.")
    }
}
