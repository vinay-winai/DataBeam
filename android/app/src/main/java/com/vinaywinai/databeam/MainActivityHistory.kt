package com.vinaywinai.databeam
import android.app.*
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.view.doOnNextLayout
import androidx.core.view.doOnPreDraw
import android.graphics.Bitmap
import android.content.*
import android.graphics.Color
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.Uri
import android.os.*
import android.view.*
import android.widget.*
import org.json.*
import java.io.File
import java.util.UUID


internal fun MainActivity.openTransferHistory(direction:String="receive"){
    historyDirection=direction
    renderedHistorySignature=""
    selectTab("history")
}
internal fun MainActivity.copyTextToClipboard(label:String,text:String,toastMessage:String="Text copied"){
    runCatching{
        (getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager).setPrimaryClip(ClipData.newPlainText(label,text))
        showTopToast(toastMessage,2_200L)
    }.onFailure{alert(it.message ?: "Could not copy text")}
}
internal fun MainActivity.sendHistoryTitle(entry:JSONObject):String {
    TransferCleanup.textTitle(entry.optString("text"))?.let{return it}
    val names=entry.optJSONArray("payloadNames") ?: entry.optJSONArray("sourceNames")
    val first=names?.optString(0).orEmpty()
    val count=names?.length() ?: 0
    return when {
        first.isNotEmpty() && count>1->"$first + ${count-1} more"
        first.isNotEmpty()->first
        else->"${entry.optString("mode")} send"
    }
}
internal fun MainActivity.refreshHistoryPanel(force:Boolean=false){
    if(!hasHistoryPanel())return
    if(force || historyDirection!=lastHistoryTabDirection){
        lastHistoryTabDirection=historyDirection
        styleTabButton(historyReceiveTab,historyDirection=="receive")
        styleTabButton(historySendTab,historyDirection=="send")
    }
    val busy=TransferService.isBusy()
    // Stat-signature gate BEFORE the disk load (A1): unchanged catalog +
    // same direction/filters/busy means the rendered panel is current.
    val stamp=TransferCleanup.historyStamp(this)
    val stampSig="$stamp|$historyDirection|${historyStatusFilter.name}|${historyEngineFilter.name}|$busy"
    if(!force && stampSig==renderedHistoryStamp && renderedHistorySignature.isNotEmpty())return
    val all=if(historyDirection=="send")TransferCleanup.sendHistory(this) else TransferCleanup.receiveHistory(this)
    val hasCompleted=all.any{it.optString("status")=="complete"}
    historyClearCompleted.visibility=if(hasCompleted)View.VISIBLE else View.GONE
    historyClearCompleted.isEnabled=!busy
    val isBasic=AppSettings.isBasicProfile(this)
    if(hasHistoryFiltersRow())historyFiltersRow.visibility=if(isBasic)View.GONE else View.VISIBLE
    val items=if(isBasic)all else all.filter{HistoryFilter.matches(it.optString("status"),it.optString("mode"),historyStatusFilter,historyEngineFilter)}
    val signature=buildString{
        append(historyDirection).append('|').append(historyStatusFilter.name).append('|').append(historyEngineFilter.name).append('|').append(busy)
        for(item in items){
            append('|').append(item.optString("id")).append(':')
                .append(item.optString("status")).append(':')
                .append(item.optLong("done")).append(':')
                .append(item.optLong("updatedAt")).append(':')
                .append(item.optBoolean("crocMoved") || item.optBoolean("nativeMoved")).append(':')
                .append(item.optBoolean("isText"))
        }
    }
    if(!force && signature==renderedHistorySignature){renderedHistoryStamp=stampSig;return}
    renderedHistorySignature=signature
    renderedHistoryStamp=stampSig
    historyList.removeAllViews()
    historyEmpty.visibility=if(items.isEmpty())View.VISIBLE else View.GONE
    historyList.visibility=if(items.isEmpty())View.GONE else View.VISIBLE
    historyEmpty.text=when {
        all.isEmpty() && historyDirection=="send"->"Sent files and unfinished shares will appear here."
        all.isEmpty()->"Received files, text, and unfinished downloads will appear here."
        else->"No matching transfers."
    }
    for(entry in items){
        val mode=entry.optString("mode")
        val state=if(isBasic)TransferLabels.basicTitle(entry) else TransferLabels.title(entry)
        val total=entry.optLong("total")
        val done=entry.optLong("done")
        val statusValue=entry.optString("status")
        val complete=statusValue=="complete"
        val active=statusValue in listOf("running","stopping") || (historyDirection=="receive" && entry.optBoolean("connectionRetained"))
        val details=crocHistoryDetails(entry)
        val wrapper=if(historyDirection=="receive")TransferCleanup.receiveWrapper(entry) else ""
        val availableFolder=wrapper.takeUnless{entry.optBoolean("crocMoved") || entry.optBoolean("nativeMoved")}.orEmpty()
        val isText=historyDirection=="receive" && entry.optBoolean("isText")
        val isSendText=historyDirection=="send" && (entry.optBoolean("isText") || entry.optString("text").isNotEmpty())
        val canUnwrap=historyDirection=="receive" && complete && !active && !isText && availableFolder.isNotEmpty() &&
            entry.optString("saveFolder").isEmpty() && Build.VERSION.SDK_INT>=29
        val titleText=when {
            isSendText->entry.optString("textPreview").ifBlank{sendHistoryTitle(entry)}
            historyDirection=="send"->sendHistoryTitle(entry)
            isText->entry.optString("textPreview").ifBlank{"Text receive"}
            else->{
                val names=entry.optJSONArray("payloadNames")
                wrapper.ifBlank{names?.optString(0).orEmpty().ifBlank{if(isBasic)"Received files" else "$mode receive"}}
            }
        }
        val subText=when {
            isBasic && historyDirection=="send"->{
                val size=if(total>0)" · ${ProgressEvents.size(total)}" else ""
                "$state$size"
            }
            isBasic && isText->{
                val size=if(total>0)" · ${ProgressEvents.size(total)}" else ""
                "$state$size"
            }
            isBasic->{
                val progress=if(total>0)" · ${ProgressEvents.size(done)} of ${ProgressEvents.size(total)}" else ""
                "$state$progress"
            }
            historyDirection=="send"->{
                val size=if(total>0)" · ${ProgressEvents.size(total)}" else ""
                val broadcast=if(TransferLabels.broadcast(entry))" · Broadcast" else ""
                "$mode$broadcast · $state$size"
            }
            isText->{
                val size=if(total>0)" · ${ProgressEvents.size(total)}" else ""
                val truncated=if(entry.optBoolean("textTruncated"))" · preview saved" else ""
                "$mode · $state$size$truncated"
            }
            else->{
                val progress=if(total>0)" · ${ProgressEvents.size(done)} of ${ProgressEvents.size(total)}" else ""
                "$mode · $state$progress"
            }
        }
        val metaList=if(historyDirection=="send"){
            historyDetailsWithFallback(entry)
        } else if(complete) details else emptyList()
        val card=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL
            background=cardSurface(ThemeTokens.bgCard,radiusDp=12)
            setPadding(dp(14),dp(12),dp(14),dp(12))
            isClickable=true;isFocusable=true
            addView(TextView(this@refreshHistoryPanel).apply{
                text=titleText;textSize=15f;setTextColor(ink)
                setTypeface(typeface,android.graphics.Typeface.BOLD)
            })
            addView(TextView(this@refreshHistoryPanel).apply{
                text=subText;textSize=13f;setTextColor(ThemeTokens.textSecondary);setPadding(0,dp(2),0,0)
            })
            if(metaList.isNotEmpty()){
                addView(TextView(this@refreshHistoryPanel).apply{
                    text=metaList.joinToString(" · ");textSize=12f
                    setTextColor(ThemeTokens.textMuted)
                    setPadding(0,dp(2),0,0)
                })
            }
            if(!complete){
                val msg=if(isBasic)TransferLabels.basicMessage(entry) else entry.optString("message").ifBlank{TransferLabels.interruptedMessage(entry)}
                if(msg.isNotBlank()){
                    addView(TextView(this@refreshHistoryPanel).apply{
                        text=msg;textSize=12f;maxLines=4;ellipsize=android.text.TextUtils.TruncateAt.END;setTextColor(ThemeTokens.warningText);setPadding(0,dp(2),0,0)
                    })
                }
            }
            if(!active){
                val actionsRow=wrappingActionRow(this,topMarginDp=6)
                if((isText && complete) || isSendText)actionButton(actionsRow,"Copy",MainActivity.ButtonTone.SUCCESS,MainActivity.ButtonSize.SMALL,iconRes=R.drawable.ic_copy){
                    val id=entry.optString("id")
                    val fallbackText=entry.optString("text").takeIf(String::isNotEmpty)
                    val clipLabel=if(isSendText)"Sent text" else "Received text"
                    runAsyncUi({TransferCleanup.readReceivedText(this@refreshHistoryPanel,id) ?: fallbackText}){outcome->
                        val text=outcome.getOrNull()
                        if(text!=null)copyTextToClipboard(clipLabel,text)
                        else alert("Saved text is no longer available")
                    }
                }.apply{isEnabled=!busy}
                if(!isBasic && canUnwrap)actionButton(actionsRow,"Unwrap",MainActivity.ButtonTone.SECONDARY,MainActivity.ButtonSize.SMALL){unwrapHistoryEntry(entry){refreshHistoryPanel(true)}}.apply{isEnabled=!busy}
                if(historyDirection=="send"){
                    actionButton(actionsRow,if(isBasic)"Remove" else "Clear",MainActivity.ButtonTone.DESTRUCTIVE,MainActivity.ButtonSize.SMALL,iconRes=R.drawable.ic_trash){confirmRemoveSendHistory(entry){refreshHistoryPanel(true)}}.apply{isEnabled=!busy}
                }else{
                    actionButton(actionsRow,if(isBasic)"Remove" else "Clear",MainActivity.ButtonTone.DESTRUCTIVE,MainActivity.ButtonSize.SMALL,iconRes=R.drawable.ic_trash){confirmRemoveCrocHistory(entry,complete){refreshHistoryPanel(true)}}.apply{isEnabled=!busy}
                }
                addView(TextView(this@refreshHistoryPanel).apply{
                    text="Tap for more";textSize=12f;setTextColor(ThemeTokens.textMuted)
                    setPadding(0,dp(4),0,0)
                })
            }else{
                addView(TextView(this@refreshHistoryPanel).apply{
                    text="Tap for more";textSize=12f;setTextColor(ThemeTokens.textMuted)
                    gravity=Gravity.END;setPadding(0,dp(6),0,0)
                })
            }
            setOnClickListener{
                if(historyDirection=="send")showSendHistoryEntry(entry,::sendHistoryTitle){refreshHistoryPanel(true)}
                else showCrocHistoryEntry(entry){refreshHistoryPanel(true)}
            }
        }
        historyList.addView(card,LinearLayout.LayoutParams(-1,-2).apply{bottomMargin=dp(8)})
    }
}
internal fun MainActivity.unwrapHistoryEntry(entry:JSONObject,onChanged:(()->Unit)?=null){
    check(!TransferService.isBusy()){"Finish the active transfer first"}
    runAsyncUi({TransferCleanup.moveReceive(this,entry)}){result->
        result.onSuccess{
            alert("Files moved to Downloads / DataBeam")
            onChanged?.invoke()
            render()
        }.onFailure{alert(it.message ?: "Could not move files")}
    }
}
internal fun MainActivity.confirmRemoveSendHistory(entry:JSONObject,onChanged:()->Unit)=
    confirmAsyncAction("Remove this send history entry? Your source files will stay.","Remove","Could not remove transfer",
        {TransferCleanup.discardSend(this,entry.getString("id"))},{onChanged();render()})
internal fun MainActivity.historyDetailsWithFallback(entry:JSONObject):List<String> =
    crocHistoryDetails(entry).ifEmpty{entry.optLong("updatedAt").takeIf{it>0L}?.let{listOf(formatTimestamp(it))} ?: emptyList()}
internal fun MainActivity.buildHistoryDetailView(
    entry:JSONObject,
    isSend:Boolean,
    isBasic:Boolean,
    complete:Boolean,
    textBody:String?=null,
    extraNote:String?=null,
):View {
    val scroll=ScrollView(this).apply{
        isFillViewport=false
    }
    val root=LinearLayout(this).apply{
        orientation=LinearLayout.VERTICAL
        setPadding(dp(20),dp(8),dp(20),dp(6))
    }
    scroll.addView(root)

    fun badge(label:String,bgColor:Int,fgColor:Int,strokeColor:Int=0):TextView=TextView(this).apply{
        text=label
        textSize=11.5f
        setTextColor(fgColor)
        setTypeface(typeface,android.graphics.Typeface.BOLD)
        setPadding(dp(10),dp(4),dp(10),dp(4))
        background=android.graphics.drawable.GradientDrawable().apply{
            setColor(bgColor)
            cornerRadius=dp(999).toFloat()
            if(strokeColor!=0)setStroke(dp(1),strokeColor)
        }
    }

    val chips=LinearLayout(this).apply{
        orientation=LinearLayout.HORIZONTAL
        gravity=Gravity.CENTER_VERTICAL
    }
    val statusText=if(isBasic)TransferLabels.basicTitle(entry) else TransferLabels.title(entry)
    val statusColor=when {
        complete->ThemeTokens.successText
        entry.optString("status") in listOf("running","stopping")->accent
        else->ThemeTokens.warningText
    }
    val badgeAlpha=if(ThemeTokens.isDark)44 else 28
    val statusBg=when {
        complete->(badgeAlpha shl 24) or (ThemeTokens.successText and 0x00FFFFFF)
        entry.optString("status") in listOf("running","stopping")->(badgeAlpha shl 24) or (accent and 0x00FFFFFF)
        else->ThemeTokens.warningFill
    }
    chips.addView(badge(statusText,statusBg,statusColor))
    val modeName=entry.optString("mode")
    if(!isBasic && modeName.isNotBlank()){
        val modeLabel=if(isSend && TransferLabels.broadcast(entry))"$modeName · Broadcast" else modeName
        chips.addView(badge(modeLabel,ThemeTokens.bgCard,ThemeTokens.textSecondary,ThemeTokens.borderSubtle),
            LinearLayout.LayoutParams(-2,-2).apply{marginStart=dp(6)})
    }
    val routeBadge=TransferRoute.historyRouteText(entry)
    val hasModeChip=!isBasic && modeName.isNotBlank()
    if(routeBadge!=null && hasModeChip){
        val routeRow=LinearLayout(this).apply{
            orientation=LinearLayout.HORIZONTAL
            addView(badge(routeBadge,ThemeTokens.bgCard,ThemeTokens.textPrimary,ThemeTokens.borderSubtle))
        }
        root.addView(chips)
        root.addView(routeRow,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(6)})
    } else {
        if(routeBadge!=null){
            chips.addView(badge(routeBadge,ThemeTokens.bgCard,ThemeTokens.textPrimary,ThemeTokens.borderSubtle),
                LinearLayout.LayoutParams(-2,-2).apply{marginStart=dp(6)})
        }
        root.addView(chips)
    }

    val rows=mutableListOf<Pair<String,String>>()
    val total=entry.optLong("total").takeIf{it>0L} ?: entry.optLong("textBytes")
    val done=entry.optLong("done")
    if(total>0L){
        val sizeValue=if(complete || isSend || done<=0L || done>=total) ProgressEvents.size(total)
            else "${ProgressEvents.size(done)} of ${ProgressEvents.size(total)}"
        rows.add("Size" to sizeValue)
    }
    val ts=entry.optLong("completedAt").takeIf{complete && it>0L} ?: entry.optLong("updatedAt").takeIf{it>0L}
    if(ts!=null) rows.add((if(complete)"Completed" else "Updated") to formatTimestamp(ts))
    TransferTiming.elapsedText(entry).removePrefix("Elapsed ").takeIf{it.isNotBlank()}?.let{rows.add("Elapsed" to it)}
    TransferTiming.averageText(entry).takeIf{it.isNotBlank()}?.let{avg->
        val parts=avg.split(" · ",limit=2)
        if(parts.size==2) rows.add(parts[0] to parts[1]) else rows.add("Speed" to avg)
    }
    val fileCount=entry.optJSONArray("payloadNames")?.length() ?: 0
    if(fileCount>1 && !entry.optBoolean("isText")) rows.add("Items" to "$fileCount items")

    if(rows.isNotEmpty()){
        val metaCard=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL
            background=cardSurface(ThemeTokens.bgCard,radiusDp=12)
            setPadding(dp(14),dp(8),dp(14),dp(8))
        }
        rows.forEachIndexed { idx,(label,value)->
            if(idx>0){
                metaCard.addView(View(this).apply{
                    setBackgroundColor(ThemeTokens.borderSubtle)
                    alpha=0.55f
                },LinearLayout.LayoutParams(-1,dp(1)).apply{topMargin=dp(6);bottomMargin=dp(6)})
            }
            val row=LinearLayout(this).apply{
                orientation=LinearLayout.HORIZONTAL
                gravity=Gravity.CENTER_VERTICAL
            }
            row.addView(TextView(this).apply{
                text=label
                textSize=12.5f
                setTextColor(ThemeTokens.textMuted)
            },LinearLayout.LayoutParams(0,-2,0.38f))
            row.addView(TextView(this).apply{
                text=value
                textSize=13f
                setTextColor(ThemeTokens.textPrimary)
                setTypeface(typeface,android.graphics.Typeface.BOLD)
                gravity=Gravity.END
            },LinearLayout.LayoutParams(0,-2,0.62f))
            metaCard.addView(row)
        }
        root.addView(metaCard,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(12)})
    }

    val msg=if(complete) extraNote.orEmpty() else {
        val raw=if(isBasic)TransferLabels.basicMessage(entry) else TransferLabels.message(entry)
        raw.takeIf{it.isNotBlank() && !it.equals(statusText,ignoreCase=true)}.orEmpty()
    }
    if(msg.isNotBlank()){
        val noteCard=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL
            background=cardSurface(if(complete)ThemeTokens.bgCard else ThemeTokens.warningFill,radiusDp=10)
            setPadding(dp(12),dp(10),dp(12),dp(10))
            addView(TextView(this@buildHistoryDetailView).apply{
                text=msg
                textSize=12.5f
                setTextColor(if(complete)ThemeTokens.textSecondary else ThemeTokens.warningText)
                setLineSpacing(0f,1.15f)
            })
        }
        root.addView(noteCard,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(10)})
    }

    if(textBody!=null){
        val bodyCard=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL
            background=android.graphics.drawable.GradientDrawable().apply{
                setColor(ThemeTokens.bgInput)
                cornerRadius=dp(10).toFloat()
                setStroke(dp(1),ThemeTokens.borderSubtle)
            }
            setPadding(dp(12),dp(10),dp(12),dp(10))
            addView(TextView(this@buildHistoryDetailView).apply{
                text=textBody
                textSize=13f
                setTextColor(ThemeTokens.textPrimary)
                setTextIsSelectable(true)
                setLineSpacing(0f,1.18f)
            })
        }
        root.addView(bodyCard,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(10)})
    }
    return scroll
}

internal fun MainActivity.showSendHistoryEntry(entry:JSONObject,titleOf:(JSONObject)->String,onChanged:()->Unit){
    val mode=entry.optString("mode")
    val isBasic=AppSettings.isBasicProfile(this)
    val complete=entry.optString("status")=="complete"
    val active=entry.optString("status") in listOf("running","stopping")
    val isSendText=entry.optBoolean("isText") || entry.optString("text").isNotEmpty()
    if(isSendText){
        val id=entry.optString("id")
        val fallbackText=entry.optString("text").takeIf(String::isNotEmpty)
        runAsyncUi({TransferCleanup.readReceivedText(this,id) ?: fallbackText}){outcome->
            val savedText=outcome.getOrNull()
            val previewTitle=entry.optString("textPreview").ifBlank{titleOf(entry)}
            val body=when {
                savedText==null->"Saved text is no longer available."
                savedText.length>4000->savedText.take(4000)+"\n… (copy for full text)"
                else->savedText
            }
            val dialog=AlertDialog.Builder(this).setTitle(previewTitle)
                .setView(buildHistoryDetailView(entry,isSend=true,isBasic=isBasic,complete=complete,textBody=body))
                .setNegativeButton("Close",null)
            if(savedText!=null)dialog.setPositiveButton("Copy text"){_,_->
                copyTextToClipboard("Sent text",savedText)
            }
            if(!active && TransferLabels.hasSendPayload(entry) && mode in AppSettings.modes(this)){
                dialog.setNeutralButton(if(isBasic)"Send again" else "Resend"){_,_->
                    runCatching{
                        check(!configurationLocked() && !TransferService.isBusy()){"Finish or end the active transfer first"}
                        restoreSendPayload(entry,allowCompleted=true)
                    }.onFailure{alert(it.message ?: if(isBasic)"Could not start again" else "Could not resend")}
                }
            }else if(!active && !TransferService.isBusy()){
                dialog.setNeutralButton(if(isBasic)"Remove" else "Clear"){_,_->confirmRemoveSendHistory(entry,onChanged)}
            }
            dialog.show()
        }
        return
    }
    val dialog=AlertDialog.Builder(this).setTitle(titleOf(entry))
        .setView(buildHistoryDetailView(entry,isSend=true,isBasic=isBasic,complete=complete))
        .setNegativeButton("Close",null)
    if(!active && TransferLabels.hasSendPayload(entry) && mode in AppSettings.modes(this)){
        dialog.setPositiveButton(if(isBasic)"Send again" else "Resend"){_,_->
            runCatching{
                check(!configurationLocked() && !TransferService.isBusy()){"Finish or end the active transfer first"}
                restoreSendPayload(entry,allowCompleted=true)
            }.onFailure{alert(it.message ?: if(isBasic)"Could not start again" else "Could not resend")}
        }
    }
    if(!active && !TransferService.isBusy()){
        dialog.setNeutralButton(if(isBasic)"Remove" else "Clear"){_,_->confirmRemoveSendHistory(entry,onChanged)}
    }
    dialog.show()
}
internal fun MainActivity.crocHistoryDetails(entry:JSONObject):List<String> = buildList {
    entry.optLong("completedAt").takeIf{it>0L}?.let{add(formatTimestamp(it))}
    TransferTiming.elapsedText(entry).takeIf(String::isNotBlank)?.let(::add)
    TransferTiming.averageText(entry).takeIf(String::isNotBlank)?.let(::add)
    TransferRoute.historyRouteText(entry)?.let(::add)
}

internal fun MainActivity.showCrocHistoryEntry(entry:JSONObject,onChanged:(()->Unit)?=null){
    val mode=entry.optString("mode")
    val isBasic=AppSettings.isBasicProfile(this)
    val complete=entry.optString("status")=="complete"
    val active=entry.optString("status") in listOf("running","stopping") || entry.optBoolean("connectionRetained")
    val wrapper=TransferCleanup.receiveWrapper(entry)
    val availableFolder=wrapper.takeUnless{entry.optBoolean("crocMoved") || entry.optBoolean("nativeMoved")}.orEmpty()
    val extraNote=if(!isBasic && entry.optBoolean("textTruncated"))"Preview saved · copy for full text." else null
    if(entry.optBoolean("isText")){
        val id=entry.optString("id")
        runAsyncUi({TransferCleanup.readReceivedText(this,id)}){outcome->
            val savedText=outcome.getOrNull()
            val previewTitle=entry.optString("textPreview").ifBlank{"Text receive"}
            val body=when {
                savedText==null->"Saved text is no longer available."
                savedText.length>4000->savedText.take(4000)+"\n… (copy for full text)"
                else->savedText
            }
            val dialog=AlertDialog.Builder(this).setTitle(previewTitle)
                .setView(buildHistoryDetailView(entry,isSend=false,isBasic=isBasic,complete=complete,textBody=body,extraNote=if(savedText!=null)extraNote else null))
                .setNegativeButton("Close",null)
            if(savedText!=null)dialog.setPositiveButton("Copy text"){_,_->
                copyTextToClipboard("Received text",savedText)
            }
            if(!active && !TransferService.isBusy())dialog.setNeutralButton(if(isBasic)"Remove" else "Clear"){_,_->
                confirmRemoveCrocHistory(entry,complete,onChanged)
            }
            dialog.show()
        }
        return
    }
    val dialog=AlertDialog.Builder(this).setTitle(wrapper.ifBlank{if(isBasic)"Download" else "$mode receive"})
        .setView(buildHistoryDetailView(entry,isSend=false,isBasic=isBasic,complete=complete,extraNote=extraNote))
        .setNegativeButton("Close",null)
    if(!active)dialog.setPositiveButton(if(complete)"Open folder" else if(isBasic)"Continue" else "Resume"){_,_->
        runCatching{
            if(!complete)check(!configurationLocked() && !TransferService.isBusy()){"Finish or end the active transfer first"}
            when {
                complete->openDownloadFolder(entry.optString("saveFolder"),availableFolder)
                mode=="Croc"->showCrocResume(entry)
                entry.optBoolean("nativeReadyToSave")->start(entry)
                else->{
                    val restored=checkNotNull(TransferCleanup.savedReceive(this,entry.getString("id"))){"Saved download is no longer available"}
                    TransferService.saveState(this,restored,sync=true)
                    selectMode(mode);selectTab("transfer");code.setText(receivedCodeText(restored));previous="";render()
                    showResume()
                }
            }
        }
            .onFailure{alert(it.message ?: "Could not open transfer")}
    }
    if(!active && !TransferService.isBusy())dialog.setNeutralButton(if(isBasic)"Remove" else if(complete)"Clear" else "Discard partial files"){_,_->
        confirmRemoveCrocHistory(entry,complete,onChanged)
    }
    dialog.show()
}

internal fun MainActivity.confirmRemoveCrocHistory(entry:JSONObject,complete:Boolean,onChanged:(()->Unit)?=null){
    val prompt=when {
        entry.optBoolean("isText") && complete->"Remove this received text from history?"
        complete->"Remove this history entry? Saved files will stay."
        else->"Delete the partial data for this transfer? Files already saved will stay."
    }
    confirmAsyncAction(prompt,"Remove","Could not remove transfer",
        {TransferCleanup.discardReceive(this,entry.getString("id"))},{onChanged?.invoke();render()})
}
internal fun MainActivity.crocResumeCode(raw:String):String =
    QrSharing.reconnectValueForProfile(raw,"Croc",basic=AppSettings.isBasicProfile(this)){NativeBridge.hash(it).isNotEmpty()}

internal fun MainActivity.showCrocResume(entry:JSONObject,draft:String?=null){
    require(!TransferService.isBusy() && !configurationLocked()){"Finish or end the active transfer first"}
    if(entry.optBoolean("crocReadyToSave")){start(JSONObject(entry.toString()).put("resumingCroc",true));return}
    val entryRelay=entry.optString("relay")
    val directHotspotJoin=LocalWifiHandoff.isJoined()
    val allowLanCroc=NetworkStatus.allowsOfflineLanCroc("Croc",false,entryRelay) || directHotspotJoin
    val initialDraft=draft ?: entry.optString("code")
    val receipt=File(filesDir,"croc-resume/${entry.getString("id")}.json")
    val canChange=runCatching{JSONObject(receipt.readText()).optBoolean("strong")}.getOrDefault(false)
    val (panel,input)=buildQrInputPanel(canChange,{launchQrScanner(crocHistoryScanner)}){
        setText(initialDraft);isEnabled=canChange
    }
    var updatingDialogSas=false
    val isBasic=AppSettings.isBasicProfile(this)
    val relayNotice=TextView(this).apply{
        textSize=12f
        setPadding(0,dp(6),0,0)
        visibility=View.GONE
        panel.addView(this)
    }
    val updateResumeRelayNotice={raw:String->
        val activeRelay=AppSettings.relay(this)
        val normalizedRaw=QrSharing.crocCommandCode(raw.trim()) ?: raw.trim()
        val browserPublic=browserPublicRelayForLink(normalizedRaw)
        val savedNorm=RelayRecovery.normalizeRelayForMatch(entryRelay)
        val activeNorm=RelayRecovery.normalizeRelayForMatch(activeRelay)
        if(!isBasic && directHotspotJoin && LocalWifiHandoff.joinedUsesCustomRelay() && LocalWifiHandoff.joinedRelayPass()==null){
            relayNotice.text="Sender uses a custom Croc relay. Select the matching relay (same password) in Settings → Relays — even for direct Wi-Fi."
            relayNotice.setTextColor(ThemeTokens.warningText)
            relayNotice.visibility=View.VISIBLE
        } else if(!isBasic && directHotspotJoin && (activeRelay.isNotEmpty() || LocalWifiHandoff.joinedRelayPass()!=null)){
            relayNotice.text="Connects directly to the sender over Wi-Fi — no relay server used."
            relayNotice.setTextColor(ThemeTokens.textSecondary)
            relayNotice.visibility=View.VISIBLE
        } else if(!isBasic && activeRelay.isNotEmpty() && browserPublic!=null){
            relayNotice.text="This browser link uses public relays only. Your custom relay will be skipped for this transfer."
            relayNotice.setTextColor(ThemeTokens.warningText)
            relayNotice.visibility=View.VISIBLE
        } else if(!directHotspotJoin && browserPublic==null && savedNorm!=activeNorm){
            val savedLabel=entryRelay.ifBlank{"public relays"}
            val activeLabel=activeRelay.ifBlank{"public relays"}
            relayNotice.text=if(isBasic)"This download needs a different connection setting. Ask the sender to send again."
                else "This partial transfer used $savedLabel, which does not match your current relay ($activeLabel). Switch your relay in Settings → Relays to resume it."
            relayNotice.setTextColor(ThemeTokens.warningText)
            relayNotice.visibility=View.VISIBLE
        } else {
            relayNotice.visibility=View.GONE
        }
    }
    updateResumeRelayNotice(initialDraft)
    input.watchText{s->updateResumeRelayNotice(s?.toString().orEmpty())}
    val sasCheckbox=CheckBox(this).apply{
        text="Verify 2 code words before transfer (2FA)"
        isEnabled=!TransferService.isBusy()
        isChecked=verifySasReceiveChoice.isChecked
        visibility=if(isBasic)View.GONE else View.VISIBLE
        setOnCheckedChangeListener{_,checked->
            if(updatingDialogSas)return@setOnCheckedChangeListener
            if(configurationLocked() || TransferService.isBusy()){
                updatingDialogSas=true
                try{isChecked=!checked}finally{updatingDialogSas=false}
                return@setOnCheckedChangeListener
            }
            setVerifySasChecked(false,checked)
            if(!checked){
                entry.remove("crocSasResumeToken")
                clearSavedSasToken("receive")
                val snapshot=JSONObject(entry.toString())
                TransferCleanup.enqueue{
                    TransferCleanup.updateSasAndClearTokens(applicationContext,snapshot,"receive")
                }
            }
        }
        panel.addView(this)
    }
    crocHistoryDialog?.dismiss()
    crocHistoryId=entry.getString("id");crocHistoryInput=input
    crocHistoryDialog=AlertDialog.Builder(this).setTitle(if(isBasic)"Continue download" else "Resume Croc receive")
        .setMessage(if(!canChange)"Ask the sender to share the original files with the original code." else if(isBasic)"Enter the sender’s current code to continue." else "Enter the sender’s current code. You’ll review any changes to the file list.")
        .setView(panel).setNegativeButton("Cancel",null).setPositiveButton(if(isBasic)"Continue" else "Resume"){_,_->
            val rawInput=input.text.toString().trim()
            val normalizedRaw=QrSharing.crocCommandCode(rawInput) ?: rawInput
            val isJoinedNow=LocalWifiHandoff.isJoined()
            val browserPublic=browserPublicRelayForLink(normalizedRaw)
            val allowNow=if(isJoinedNow)true else if(browserPublic!=null)false else allowLanCroc
            val startResume={useLocalOnly:Boolean->
                runCatching{
                    val nextConfig=JSONObject(entry.toString())
                    if(isJoinedNow){
                        val directPass=LocalWifiHandoff.joinedRelayPass()
                        val directUsesCustom=directPass==null && LocalWifiHandoff.joinedUsesCustomRelay()
                        val directRelayPassword=when{
                            directPass!=null -> directPass
                            directUsesCustom -> AppSettings.activeCustomRelayConfig(this).getOrThrow()?.second.orEmpty()
                            else -> ""
                        }
                        nextConfig.put("relay","").put("relayPassword",directRelayPassword).put("directWifiUsesCustomRelay",directUsesCustom).put("localOnly",false)
                        nextConfig.remove("preferredPublicRelay")
                        nextConfig.remove("directLanIp")
                    } else if(browserPublic!=null){
                        nextConfig.put("relay","").put("relayPassword","").put("preferredPublicRelay",browserPublic).put("localOnly",false)
                        nextConfig.remove("directWifiUsesCustomRelay")
                        nextConfig.remove("directLanIp")
                    } else if(useLocalOnly){
                        nextConfig.put("relay","").put("relayPassword","").put("localOnly",true)
                        nextConfig.remove("preferredPublicRelay")
                        nextConfig.remove("directWifiUsesCustomRelay")
                        nextConfig.remove("directLanIp")
                    } else {
                        val activeRelay=AppSettings.relay(this)
                        val savedNorm=RelayRecovery.normalizeRelayForMatch(entryRelay)
                        val activeNorm=RelayRecovery.normalizeRelayForMatch(activeRelay)
                        if(savedNorm!=activeNorm){
                            val savedLabel=entryRelay.ifBlank{"public relays"}
                            val activeLabel=activeRelay.ifBlank{"public relays"}
                            error(if(isBasic)"This download needs a different connection setting. Ask the sender to send again." else "This partial transfer used $savedLabel, which does not match your current relay ($activeLabel). Switch your relay in Settings → Relays to resume it.")
                        }
                        val customConfig=AppSettings.activeCustomRelayConfig(this).getOrThrow()
                        nextConfig.put("relay",customConfig?.first.orEmpty()).put("relayPassword",customConfig?.second.orEmpty()).put("localOnly",false)
                        nextConfig.remove("directWifiUsesCustomRelay")
                        nextConfig.remove("directLanIp")
                    }
                    val entered=crocResumeCode(normalizedRaw)
                    start(nextConfig.put("code",entered).put("reviewCrocChanges",canChange).put("resumingCroc",true).put("confirmSas",!isBasic && sasCheckbox.isChecked))
                }.onFailure{alert(it.message ?: "Could not resume")}
            }
            if(!allowNow && !NetworkStatus.isDeviceOnline(this)){
                confirmOfflineLan(
                    onContinue=if(browserPublic==null) ({startResume(true)}) else null,
                    onTryOnline={startResume(false)},
                )
                return@setPositiveButton
            }
            startResume(false)
        }.create().also{dialog->
            dialog.setCanceledOnTouchOutside(false)
            dialog.setOnDismissListener{if(crocHistoryDialog===dialog){crocHistoryDialog=null;crocHistoryId=null;crocHistoryInput=null}}
            dialog.show()
        }
}


