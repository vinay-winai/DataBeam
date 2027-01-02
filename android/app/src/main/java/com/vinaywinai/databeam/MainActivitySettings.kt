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


internal fun MainActivity.showSettings(focusSection:String?=null){
    settingsConfiguration.clear()
    settingsFolder=null;settingsFolderWarning=null;settingsBackground=null;batteryButton=null;notificationsButton=null
    settingsBatteryStatus=null;settingsNotifStatus=null;settingsBatteryDot=null;settingsNotifDot=null;settingsBatteryNote=null
    settingsProfileSwitch=null;settingsProfileInfo=null
    sendmeEngineToggle=null;crocEngineToggle=null;easySendMeEngineToggle=null;defaultEngineButton=null
    val panel=settingsPanel
    panel.removeAllViews()
    val isPro=AppSettings.isProProfile(this)
    val isBasic=!isPro
    if(!isBasic){
        val topLinksRow=LinearLayout(this).apply{
            orientation=LinearLayout.HORIZONTAL;gravity=Gravity.CENTER_VERTICAL
            panel.addView(this,LinearLayout.LayoutParams(-1,-2).apply{bottomMargin=dp(6)})
        }
        actionButton(topLinksRow,"How to use DataBeam",MainActivity.ButtonTone.INFO,MainActivity.ButtonSize.SMALL,iconRes=R.drawable.ic_globe){
            openExternalUrl(MainActivity.HOW_TO_USE_URL,"Could not open how-to guide")
        }
    }
    var resettingDefaults=false
    val profileCard=LinearLayout(this).apply{
        orientation=LinearLayout.VERTICAL
        setPadding(dp(14),dp(10),dp(14),dp(10))
        background=cardSurface(ThemeTokens.bgCard,radiusDp=ThemeTokens.CARD_RADIUS_DP)
        panel.addView(this,LinearLayout.LayoutParams(-1,-2).apply{bottomMargin=dp(8)})
    }
    val profileHeader=LinearLayout(this).apply{
        orientation=LinearLayout.HORIZONTAL;gravity=Gravity.CENTER_VERTICAL
        profileCard.addView(this)
    }
    profileHeader.addView(TextView(this).apply{
        text="App mode";textSize=15f;setTextColor(ink)
        setTypeface(typeface,android.graphics.Typeface.BOLD)
    },LinearLayout.LayoutParams(0,-2,1f))
    settingsProfileInfo=infoButton(profileHeader,"About app mode",48,38){
        AlertDialog.Builder(this@showSettings).setTitle("App mode")
            .setMessage("Basic keeps only everyday controls and handles everything else automatically. Advanced shows all engines, routing options, custom relays, 2FA code words, and diagnostics. Switching back to Basic keeps your saved custom relays.")
            .setPositiveButton("Close",null).show()
    }
    val profileRow=LinearLayout(this).apply{
        orientation=LinearLayout.HORIZONTAL;gravity=Gravity.CENTER_VERTICAL
        setPadding(0,dp(6),0,dp(2))
        profileCard.addView(this)
    }
    val casualLabel=Button(this).apply{
        text="Basic";isAllCaps=false;textSize=14f;stateListAnimator=null;elevation=0f;translationZ=0f
        setTypeface(typeface,if(!isPro)android.graphics.Typeface.BOLD else android.graphics.Typeface.NORMAL)
        setTextColor(if(!isPro)contrastInk(accent) else ThemeTokens.textSecondary)
        background=rippleRounded(if(!isPro)accent else ThemeTokens.bgInput,radiusDp=ThemeTokens.PILL_RADIUS_DP,strokeColor=if(!isPro)null else ThemeTokens.borderSubtle)
        minHeight=dp(42)
        profileRow.addView(this,LinearLayout.LayoutParams(0,dp(42),1f).apply{marginEnd=dp(6)})
    }
    val proLabel=Button(this).apply{
        text="Advanced";isAllCaps=false;textSize=14f;stateListAnimator=null;elevation=0f;translationZ=0f
        setTypeface(typeface,if(isPro)android.graphics.Typeface.BOLD else android.graphics.Typeface.NORMAL)
        setTextColor(if(isPro)contrastInk(accent) else ThemeTokens.textSecondary)
        background=rippleRounded(if(isPro)accent else ThemeTokens.bgInput,radiusDp=ThemeTokens.PILL_RADIUS_DP,strokeColor=if(isPro)null else ThemeTokens.borderSubtle)
        minHeight=dp(42)
        profileRow.addView(this,LinearLayout.LayoutParams(0,dp(42),1f))
    }
    var updatingProfile=false
    val profileSwitch=Switch(this).apply{
        isChecked=isPro
        visibility=View.GONE
        contentDescription="App mode"
        profileRow.addView(this)
    }
    settingsProfileSwitch=profileSwitch
    casualLabel.setOnClickListener{if(profileSwitch.isEnabled && profileSwitch.isChecked)profileSwitch.isChecked=false}
    proLabel.setOnClickListener{if(profileSwitch.isEnabled && !profileSwitch.isChecked)profileSwitch.isChecked=true}
    profileSwitch.setOnCheckedChangeListener{_,pro->
        if(!updatingProfile){
            runCatching{
                require(!configurationLocked() && !TransferService.isBusy()){"End the current transfer before changing app mode"}
                resettingDefaults=true
                AppSettings.applySettingsProfile(this@showSettings,if(pro)SettingsProfile.PRO else SettingsProfile.CASUAL)
                quickActionReturn=null
                quickActionTargetTab=""
                setBroadcastCheckedQuietly(AppSettings.broadcast(this@showSettings))
                refreshEngines(selectedMode())
                updateSaveLocation()
                updateBackgroundStatus()
                updatePanels()
                showSettings()
            }.onFailure{
                resettingDefaults=false
                showTopToast(it.message ?: "Could not change app mode",3_500L)
                updatingProfile=true
                profileSwitch.isChecked=AppSettings.isProProfile(this@showSettings)
                updatingProfile=false
            }
        }
    }
    settingsConfiguration.add(profileRow)
    var hasExpandedLowerSection=false
    val sectionTogglers=mutableListOf<Pair<String,(Boolean)->Unit>>()
    fun scrollHeaderIntoView(target:View){
        target.post{
            val y=(target.top + panel.top - dp(12)).coerceAtLeast(0)
            screenScroll.smoothScrollTo(0,y)
        }
    }
    fun scrollToBottom(){
        screenScroll.doOnPreDraw{screenScroll.scrollTo(0,screenLayout.height)}
        screenLayout.doOnNextLayout{screenScroll.post{screenScroll.scrollTo(0,screenLayout.height)}}
    }
    fun section(id:String,title:String):LinearLayout {
        val header=Button(this).apply{
            stateListAnimator=null;elevation=0f;translationZ=0f
            isAllCaps=false;gravity=Gravity.START or Gravity.CENTER_VERTICAL
            setTextColor(ThemeTokens.textPrimary);setPadding(dp(14),0,dp(14),0)
            background=rippleRounded(ThemeTokens.bgCard,radiusDp=ThemeTokens.CARD_RADIUS_DP,strokeColor=ThemeTokens.borderSubtle)
            panel.addView(this,LinearLayout.LayoutParams(-1,dp(48)).apply{topMargin=dp(8)})
        }
        val body=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL;setPadding(dp(10),dp(6),dp(10),dp(10))
            panel.addView(this)
        }
        fun expand(expanded:Boolean){
            body.visibility=if(expanded)View.VISIBLE else View.GONE
            header.text="${if(expanded)"▾" else "›"}  $title"
            header.contentDescription="$title, ${if(expanded)"expanded" else "collapsed"}"
        }
        sectionTogglers.add(id to ::expand)
        val initiallyExpanded=if(focusSection!=null)id==focusSection else AppSettings.settingsSectionExpanded(this,id)
        if(focusSection!=null && id==focusSection)AppSettings.setSettingsSectionExpanded(this,id,true)
        expand(initiallyExpanded)
        if(id!="pairing" && initiallyExpanded)hasExpandedLowerSection=true
        header.setOnClickListener{
            val expanded=body.visibility!=View.VISIBLE
            if(expanded){
                for((otherId,setExpanded) in sectionTogglers){
                    if(otherId!=id)setExpanded(false)
                }
            }
            expand(expanded)
            AppSettings.setSettingsSectionExpanded(this,id,expanded)
            if(expanded)scrollHeaderIntoView(header)
        }
        return body
    }
    fun groupHeading(title:String){
        TextView(this).apply{
            text=title;textSize=11f;setTextColor(ThemeTokens.textMuted)
            setTypeface(typeface,android.graphics.Typeface.BOLD)
            setPadding(dp(4),dp(14),0,dp(2))
            panel.addView(this)
        }
    }
    val appearance=section("appearance","Appearance")
    val currentTheme=AppSettings.themeMode(this)
    val themeModes=ThemeTokens.Mode.entries
    actionButton(appearance,"Theme · ${currentTheme.label}",MainActivity.ButtonTone.SECONDARY,MainActivity.ButtonSize.STANDARD,singleLine=false){
        AlertDialog.Builder(this)
            .setTitle("Theme")
            .setSingleChoiceItems(themeModes.map{it.label}.toTypedArray(),themeModes.indexOf(currentTheme)){d,idx->
                d.dismiss()
                if(themeModes[idx]!=currentTheme)applyThemeMode(themeModes[idx])
            }
            .setNegativeButton("Cancel",null)
            .show()
    }.apply{layoutParams=LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(4)}}

    val pairing=section("pairing",if(isBasic)"My devices" else "Paired devices")
    renderPairingSettingsSection(pairing)

    val storage=section("storage",if(isBasic)"Save folder" else "Files and storage")
    if(!isBasic)label(storage,"Download folder",topPad=8)
    val locationRow=LinearLayout(this).apply{orientation=LinearLayout.HORIZONTAL;gravity=Gravity.CENTER_VERTICAL;storage.addView(this)}
    settingsFolder=TextView(this).apply{text=AppSettings.folderLabel(this@showSettings);setTextColor(ThemeTokens.accentText(accent));setPadding(0,dp(8),dp(8),dp(8));locationRow.addView(this,LinearLayout.LayoutParams(0,-2,1f))}
    actionButton(locationRow,"Open",MainActivity.ButtonTone.INFO,MainActivity.ButtonSize.SMALL,iconRes=R.drawable.ic_folder){openDownloadFolder(AppSettings.folder(this@showSettings))}.apply{
        contentDescription="Open download folder"
        (layoutParams as LinearLayout.LayoutParams).marginEnd=0
    }
    val folderActions=wrappingActionRow(storage)
    settingsConfiguration.add(actionButton(folderActions,if(isBasic)"Change" else "Change folder…",MainActivity.ButtonTone.SECONDARY,MainActivity.ButtonSize.STANDARD,iconRes=R.drawable.ic_folder){folderPicker.launch(AppSettings.folder(this).takeIf{it.isNotEmpty()}?.let(Uri::parse))})
    if(!isBasic)settingsConfiguration.add(actionButton(folderActions,"Use default",MainActivity.ButtonTone.GHOST,MainActivity.ButtonSize.SMALL){AppSettings.setFolder(this,null);updateSaveLocation()})
    if(!isBasic)label(storage,"Folder changes apply to new transfers.").textSize=12f
    settingsFolderWarning=label(storage,"").apply{textSize=12f;visibility=View.GONE}
    updateSaveLocation()
    if(isBasic){
        val cleanupSection=section("basic-storage","Storage")
        label(cleanupSection,"Clear unused unfinished download data. Saved files and your paused downloads stay safe.").textSize=12f
        settingsConfiguration.add(actionButton(cleanupSection,"Free up space",MainActivity.ButtonTone.SECONDARY,MainActivity.ButtonSize.STANDARD,iconRes=R.drawable.ic_trash){showStorageCleanup(true)})
        val helpAbout=section("help","Help & About")
        actionButton(helpAbout,"How to use DataBeam",MainActivity.ButtonTone.SECONDARY,MainActivity.ButtonSize.STANDARD,iconRes=R.drawable.ic_globe,singleLine=false){
            openExternalUrl(MainActivity.HOW_TO_USE_URL,"Could not open how-to guide")
        }.apply{layoutParams=LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(4)}}
        AppUpdateChecker.availableUpdate(this,installedVersionName())?.let{update->
            actionButton(helpAbout,"Update available · v${update.version}",MainActivity.ButtonTone.INFO,MainActivity.ButtonSize.STANDARD,iconRes=R.drawable.ic_receive,singleLine=false){
                showUpdateDialog(update)
            }.apply{layoutParams=LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(6)}}
        }
        actionButton(helpAbout,"Privacy policy",MainActivity.ButtonTone.LINK,MainActivity.ButtonSize.LINK){
            openExternalUrl(MainActivity.PRIVACY_POLICY_URL,"Could not open privacy policy")
        }
        @Suppress("DEPRECATION") val version=packageManager.getPackageInfo(packageName,0).versionName.orEmpty()
        label(helpAbout,"v$version").apply{textSize=12f;contentDescription="Version $version";setTextColor(ThemeTokens.textMuted);setPadding(0,dp(8),0,dp(2))}
        selectTab("settings")
        lockConfiguration(configurationLocked(),force=true)
        if(hasExpandedLowerSection)scrollToBottom()
        return
    }
    fun settingSwitch(parent:LinearLayout,title:String,checked:Boolean,onChanged:(Boolean)->Unit)=
        settingsConfiguration.add(Switch(this).apply{
            text=title;isChecked=checked;setTextColor(ink);parent.addView(this)
            setOnCheckedChangeListener{_,value->onChanged(value)}
        })
    settingSwitch(storage,"Always unwrap payload after download",AppSettings.unwrapPayload(this)){
        AppSettings.setUnwrapPayload(this,it)
    }
    label(storage,"Save verified files and folders directly in the download folder.").textSize=12f
    label(storage,"Auto-clear history and partials").textSize=13f
    val cleanupOptions=listOf(0,7,30)
    settingsConfiguration.add(Spinner(this).apply{
        adapter=spinnerAdapter(listOf("Off","After 1 week","After 1 month"))
        styleSpinnerPopup(this)
        setSelection(cleanupOptions.indexOf(AppSettings.cleanupDays(this@showSettings)))
        onItemSelected{pos->
            if(!configurationLocked() && cleanupOptions[pos]!=AppSettings.cleanupDays(this@showSettings)){
                AppSettings.setCleanupDays(this@showSettings,cleanupOptions[pos])
            }
        }
        storage.addView(this)
    })
    label(storage,"Saved files are kept.").textSize=12f
    settingSwitch(storage,"Cap transfer history (20 send, 20 receive)",AppSettings.historyCapEnabled(this)){checked->
        if(resettingDefaults || configurationLocked())return@settingSwitch
        AppSettings.setHistoryCapEnabled(this,checked)
        if(checked)runAsyncUi({TransferCleanup.capHistory(applicationContext)}){refreshHistoryPanel(true)}
    }
    label(storage,"Keeps the 20 most recent send and 20 most recent receive entries.").textSize=12f
    settingsConfiguration.add(actionButton(storage,"Review and clean storage",MainActivity.ButtonTone.WARNING,MainActivity.ButtonSize.STANDARD,iconRes=R.drawable.ic_trash){showStorageCleanup(true)})

    val bgSection=section("background","Background transfers")
    fun compactStatusRow(title:String,buttonLabel:String,onClick:()->Unit):Triple<View,TextView,Button> {
        val cardBox=LinearLayout(this).apply{
            orientation=LinearLayout.HORIZONTAL;gravity=Gravity.CENTER_VERTICAL
            setPadding(dp(12),dp(10),dp(12),dp(10))
            background=cardSurface(ThemeTokens.bgCard,radiusDp=12)
        }
        val dot=View(this).apply{
            background=android.graphics.drawable.GradientDrawable().apply{
                shape=android.graphics.drawable.GradientDrawable.OVAL
                setColor(ThemeTokens.textMuted);setSize(dp(8),dp(8))
            }
        }
        cardBox.addView(dot,LinearLayout.LayoutParams(dp(8),dp(8)).apply{marginEnd=dp(10)})
        val textCol=LinearLayout(this).apply{orientation=LinearLayout.VERTICAL}
        textCol.addView(TextView(this).apply{
            text=title;textSize=14f;setTextColor(ink)
            setTypeface(typeface,android.graphics.Typeface.BOLD)
        })
        val statusView=TextView(this).apply{textSize=12f;setTextColor(ThemeTokens.textMuted)}
        textCol.addView(statusView)
        cardBox.addView(textCol,LinearLayout.LayoutParams(0,-2,1f).apply{marginEnd=dp(8)})
        val btn=actionButton(cardBox,buttonLabel,MainActivity.ButtonTone.SECONDARY,MainActivity.ButtonSize.SMALL,action=onClick).apply{
            (layoutParams as LinearLayout.LayoutParams).marginEnd=0
        }
        bgSection.addView(cardBox,LinearLayout.LayoutParams(-1,-2).apply{topMargin=dp(6)})
        return Triple(dot,statusView,btn)
    }
    val (batDot,batStatus,batBtn)=compactStatusRow("Battery","Manage"){
        startActivity(Intent(android.provider.Settings.ACTION_APPLICATION_DETAILS_SETTINGS,Uri.parse("package:$packageName")))
    }
    settingsBatteryDot=batDot;settingsBatteryStatus=batStatus;batteryButton=batBtn
    settingsBatteryNote=label(bgSection,"Open Battery and choose Unrestricted.").apply{
        textSize=11.5f;setTextColor(ThemeTokens.textMuted);visibility=if(unrestricted())View.GONE else View.VISIBLE
    }
    updateBackgroundStatus()

    groupHeading("ADVANCED")
    val transfers=section("transfers","Transfers & routing")
    var updatingEngines=false
    fun toggle(engine:String)=Switch(this).apply{
        text="Show $engine in the engine picker";isChecked=AppSettings.engineEnabled(this@showSettings,engine);setTextColor(ink);transfers.addView(this)
        setOnCheckedChangeListener{_,enabled->
            if(!updatingEngines){
                runCatching{
                    require(!configurationLocked() && !TransferService.isBusy()){"End the current transfer before changing engines"}
                    val selected=selectedMode()
                    AppSettings.setEngineEnabled(this@showSettings,engine,enabled)
                    refreshEngines(selected)
                }.onFailure{showTopToast(it.message ?: "Keep at least one engine enabled",3_500L)}
                updatingEngines=true
                sendmeEngineToggle?.isChecked=AppSettings.engineEnabled(this@showSettings,"Sendme")
                crocEngineToggle?.isChecked=AppSettings.engineEnabled(this@showSettings,"Croc")
                easySendMeEngineToggle?.isChecked=AppSettings.engineEnabled(this@showSettings,"EasySendMe")
                defaultEngineButton?.text="Default engine · ${AppSettings.defaultEngine(this@showSettings)}"
                updatingEngines=false
            }
        }
    }
    sendmeEngineToggle=toggle("Sendme");crocEngineToggle=toggle("Croc")
    easySendMeEngineToggle=toggle("EasySendMe")
    label(transfers,"Quick actions, QR codes, and saved transfers can still use hidden engines.").textSize=12f
    label(transfers,"EasySendMe uses Croc and Sendme internally.").textSize=12f
    fun <T> singleChoiceSettingButton(
        parent:LinearLayout,title:String,items:()->List<T>,labelOf:(T)->String,currentIndex:(List<T>)->Int,
        errorFallback:String="Could not save $title",onSelect:(T)->Unit,
    ):Button{
        lateinit var btn:Button
        btn=actionButton(parent,"",MainActivity.ButtonTone.SECONDARY,MainActivity.ButtonSize.STANDARD,singleLine=false){
            val list=items()
            AlertDialog.Builder(this).setTitle(title)
                .setSingleChoiceItems(list.map(labelOf).toTypedArray(),currentIndex(list)){dialog,index->
                    runCatching{onSelect(list[index])}
                        .onSuccess{val fresh=items();btn.text="$title · ${labelOf(fresh[currentIndex(fresh)])}"}
                        .onFailure{alert(it.message ?: errorFallback)}
                    dialog.dismiss()
                }.setNegativeButton("Cancel",null).show()
        }
        val initial=items()
        btn.text="$title · ${labelOf(initial[currentIndex(initial)])}"
        settingsConfiguration.add(btn)
        return btn
    }
    defaultEngineButton=singleChoiceSettingButton(
        transfers,"Default engine",{AppSettings.modes(this)},{it},{it.indexOf(AppSettings.defaultEngine(this))},
        errorFallback="Could not save the default engine",{AppSettings.setDefaultEngine(this,it)},
    )
    singleChoiceSettingButton(
        transfers,"Croc file routing",{CrocRoutePreference.entries},{it.label},{AppSettings.crocRoutePreference(this).ordinal},
    ){AppSettings.setCrocRoutePreference(this,it)}
    label(transfers,"Auto uses Tailcat remotely for 128 MiB+. Prefer Direct tries Tailcat at any size. Prefer Relay (keep LAN) keeps LAN Direct. Always Relay skips Direct.").textSize=12f
    singleChoiceSettingButton(
        transfers,"Connection wait timeout",{ConnectionDelayMode.entries},{it.label},{AppSettings.connectionDelayMode(this).ordinal},
    ){AppSettings.setConnectionDelayMode(this,it);updateVpnBadges()}
    label(transfers,"Auto uses 7s normally, or 30s on local/peer VPN, slow paths, or for 3 transfers after a 7s timeout.").textSize=12f
    settingSwitch(transfers,"Skip identical files when sending",AppSettings.skipDuplicateFiles(this)){
        AppSettings.setSkipDuplicateFiles(this,it)
    }
    label(transfers,"Applies to individually selected files. Folder contents are kept.").textSize=12f

    val relays=section("relays","Relays & diagnostics")
    val customRelaysHeader=label(relays,"Custom Croc relays").apply{textSize=14f;setTypeface(typeface,android.graphics.Typeface.BOLD)}
    val customRelaysContainer=LinearLayout(this).apply{
        orientation=LinearLayout.VERTICAL
        relays.addView(this,LinearLayout.LayoutParams(-1,-2))
    }
    fun openCustomRelayEditor(existing:AppSettings.SavedCustomCrocRelay?){
        customRelayDialog?.dismiss()
        val body=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL
            setPadding(dp(20),dp(12),dp(20),0)
        }
        val endpointInput=EditText(this).apply{
            hint="host:port"
            setSingleLine();setText(existing?.endpoint.orEmpty())
            body.addView(this)
        }
        val howToUse=TextView(this).apply{
            text="How to use"
            setTextColor(ThemeTokens.accentText(accent));textSize=13f
            setPadding(0,dp(2),0,dp(6))
            setOnClickListener{
                AlertDialog.Builder(this@showSettings)
                    .setTitle("Custom relay address")
                    .setMessage("Enter the relay as host:port. The port is required; IPv6 addresses must be in brackets. Private/LAN addresses are allowed — no https://, paths, or spaces.\n\nValid examples:\n- relay.example.com:9009\n- 192.168.1.50:9009\n- myrelay:9009\n- [2001:db8::1]:9009\n- localhost:9009")
                    .setPositiveButton("OK",null)
                    .show()
            }
            body.addView(this)
        }
        val passwordInput=EditText(this).apply{
            hint="Relay password (required for private relays)"
            setSingleLine()
            inputType=android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD
            setText(existing?.password.orEmpty())
            body.addView(this)
        }
        val showPass=CheckBox(this).apply{
            text="Show password"
            setOnCheckedChangeListener{_,checked->
                val sel=passwordInput.selectionEnd
                passwordInput.inputType=if(checked)
                    android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                else
                    android.text.InputType.TYPE_CLASS_TEXT or android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD
                if(sel>=0)passwordInput.setSelection(sel.coerceAtMost(passwordInput.text.length))
            }
            body.addView(this)
        }
        TextView(this).apply{
            text="Public and loopback Croc relays allow a blank password; private relays require a matching password on both devices. Saving verifies the password first."
            textSize=12f
            setPadding(0,dp(4),0,dp(4))
            body.addView(this)
        }
        val errorLabel=TextView(this).apply{
            setTextColor(ThemeTokens.errorText);textSize=12f;visibility=View.GONE
            body.addView(this)
        }
        val dlg=AlertDialog.Builder(this)
            .setTitle(if(existing==null)"Add custom Croc relay" else "Edit custom Croc relay")
            .setView(body)
            .setNegativeButton("Cancel",null)
            .setPositiveButton("Save",null)
            .create()
        customRelayDialog=dlg
        var verifyCancelled:java.util.concurrent.atomic.AtomicBoolean?=null
        dlg.setOnDismissListener{
            verifyCancelled?.set(true)
            if(customRelayDialog===dlg)customRelayDialog=null
        }
        dlg.show()
        dlg.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener{
            // Save-time verification is mandatory: pre-validate locally, then
            // ask the relay to accept the entered password, and only persist
            // the entry after the relay has accepted it.
            val endpointResult=RelayRecovery.validateCustomRelayEndpoint(endpointInput.text.toString())
            if(endpointResult.isFailure){
                errorLabel.text=endpointResult.exceptionOrNull()?.message ?: "Invalid custom relay"
                errorLabel.visibility=View.VISIBLE
                return@setOnClickListener
            }
            val endpoint=endpointResult.getOrThrow()
            val password=passwordInput.text.toString().trim()
            if(AppSettings.customRelayRequiresPassword(endpoint) && password.isEmpty()){
                errorLabel.text="Password is required for custom non-public Croc relays."
                errorLabel.visibility=View.VISIBLE
                return@setOnClickListener
            }
            if(AppSettings.savedCustomRelays(this).any{it.endpoint.equals(endpoint,true) && existing?.id!=it.id}){
                errorLabel.text="Relay $endpoint is already in your saved list."
                errorLabel.visibility=View.VISIBLE
                return@setOnClickListener
            }
            val saveButton=dlg.getButton(AlertDialog.BUTTON_POSITIVE)
            saveButton.isEnabled=false;saveButton.text="Verifying…"
            endpointInput.isEnabled=false;passwordInput.isEnabled=false;showPass.isEnabled=false;howToUse.isEnabled=false
            errorLabel.visibility=View.GONE
            val cancelled=java.util.concurrent.atomic.AtomicBoolean(false)
            verifyCancelled=cancelled
            Thread{
                val verified=RelayRecovery.verifyCustomRelayPassword(
                    endpoint,password,
                    File(applicationInfo.nativeLibraryDir,"libcroc.so").absolutePath,
                    cacheDir,filesDir,
                    stopped={cancelled.get() || isFinishing || isDestroyed},
                )
                runOnUiThread{
                    if(isDestroyed || !dlg.isShowing)return@runOnUiThread
                    saveButton.isEnabled=true;saveButton.text="Save"
                    endpointInput.isEnabled=true;passwordInput.isEnabled=true;showPass.isEnabled=true;howToUse.isEnabled=true
                    verified.onSuccess{
                        val res=AppSettings.upsertCustomRelay(this@showSettings,existing?.id,endpoint,password)
                        res.onSuccess{saved->
                            customRelayHealth.remove(saved.id)
                            dlg.dismiss()
                            renderCustomRelaysList()
                            updatePanels()
                        }.onFailure{err->
                            errorLabel.text=err.message ?: "Invalid custom relay"
                            errorLabel.visibility=View.VISIBLE
                        }
                    }.onFailure{err->
                        errorLabel.text=err.message ?: "Could not verify the relay password"
                        errorLabel.visibility=View.VISIBLE
                    }
                }
            }.start()
        }
    }
    renderCustomRelaysList=render@{
        settingsConfiguration.removeAll(dynamicRelaySettingsViews)
        dynamicRelaySettingsViews.clear()
        customRelaysContainer.removeAllViews()
        if(!AppSettings.isProProfile(this)) return@render
        val saved=AppSettings.savedCustomRelays(this)
        val activeId=AppSettings.activeCustomRelayId(this)
        val locked=configurationLocked()
        val noneRadio=android.widget.RadioButton(this).apply{
            text="None (Auto public relays)"
            isChecked=activeId==null
            setTextColor(ink)
            buttonTintList=tintOf()
            setOnClickListener{
                if(configurationLocked())return@setOnClickListener
                AppSettings.selectCustomRelay(this@showSettings,null)
                renderCustomRelaysList()
                updatePanels()
            }
        }
        customRelaysContainer.addView(noneRadio)
        dynamicRelaySettingsViews.add(noneRadio)
        for(entry in saved){
            val rowRadio=android.widget.RadioButton(this).apply{
                val isPublic=RelayRecovery.isKnownPublicRelay(entry.endpoint)
                val isLoopback=RelayDns.isLoopbackEndpoint(entry.endpoint)
                val tag=when{
                    entry.password.isNotBlank()->"(Password set)"
                    isPublic->"(Default password)"
                    isLoopback->"(No password)"
                    else->"(Password required)"
                }
                text="${entry.endpoint} $tag"
                isChecked=entry.id==activeId
                setTextColor(if(!isPublic && !isLoopback && entry.password.isBlank())ThemeTokens.warningText else ink)
                buttonTintList=tintOf()
                setOnClickListener{
                    if(configurationLocked())return@setOnClickListener
                    AppSettings.selectCustomRelay(this@showSettings,entry.id)
                    renderCustomRelaysList()
                    updatePanels()
                }
            }
            customRelaysContainer.addView(rowRadio)
            dynamicRelaySettingsViews.add(rowRadio)
            val statusLabel=label(customRelaysContainer,"").apply{textSize=12f;visibility=View.GONE}
            if(checkingCustomRelayId==entry.id){
                statusLabel.visibility=View.VISIBLE
                statusLabel.setTextColor(ThemeTokens.textSecondary)
                statusLabel.text="Checking ${entry.endpoint}…"
            } else customRelayHealth[entry.id]?.let{health->
                statusLabel.visibility=View.VISIBLE
                health.onSuccess{ms->
                    statusLabel.text=if(ms!=null)"Reachable · ${ms}ms" else "Unreachable"
                    statusLabel.setTextColor(if(ms!=null)ThemeTokens.successText else ThemeTokens.warningText)
                }.onFailure{err->
                    statusLabel.text=err.message ?: "Check failed"
                    statusLabel.setTextColor(ThemeTokens.warningText)
                }
            }
            val btnRow=wrappingActionRow(customRelaysContainer,bottomMarginDp=4)
            val checkOne=actionButton(btnRow,if(checkingCustomRelayId==entry.id)"Checking…" else "Check",MainActivity.ButtonTone.INFO,MainActivity.ButtonSize.SMALL){
                val host=RelayDns.parseEndpoint(entry.endpoint)?.first ?: entry.endpoint
                val allowOffline=NetworkStatus.isPrivateOrLocalRelayHost(host) || RelayDns.isLoopbackEndpoint(entry.endpoint)
                if(!allowOffline && !ensureOnlineForAction())return@actionButton
                checkingCustomRelayId=entry.id
                customRelayHealth.remove(entry.id)
                renderCustomRelaysList()
                Thread{
                    val res=RelayRecovery.checkCustomRelayForSettingsTimed(entry.endpoint,stopped={isDestroyed})
                    runOnUiThread{
                        if(isFinishing || isDestroyed)return@runOnUiThread
                        if(checkingCustomRelayId==entry.id)checkingCustomRelayId=null
                        if(AppSettings.savedCustomRelays(this@showSettings).any{it.id==entry.id}){
                            customRelayHealth[entry.id]=res
                        }
                        renderCustomRelaysList()
                    }
                }.start()
            }
            val editBtn=actionButton(btnRow,"Edit",MainActivity.ButtonTone.SECONDARY,MainActivity.ButtonSize.SMALL){openCustomRelayEditor(entry)}
            val delBtn=actionButton(btnRow,"Delete",MainActivity.ButtonTone.DESTRUCTIVE,MainActivity.ButtonSize.LINK){
                AppSettings.deleteCustomRelay(this@showSettings,entry.id)
                customRelayHealth.remove(entry.id)
                if(checkingCustomRelayId==entry.id)checkingCustomRelayId=null
                renderCustomRelaysList()
                updatePanels()
            }
            dynamicRelaySettingsViews.addAll(listOf(checkOne,editBtn,delBtn))
        }
        val addRelay=actionButton(customRelaysContainer,"+ Add custom relay",MainActivity.ButtonTone.SECONDARY,MainActivity.ButtonSize.SMALL){openCustomRelayEditor(null)}
        dynamicRelaySettingsViews.add(addRelay)
        settingsConfiguration.addAll(dynamicRelaySettingsViews)
        for(v in dynamicRelaySettingsViews){
            val busyCheck=checkingCustomRelayId!=null && v is Button
            v.isEnabled=!locked && !busyCheck
            v.alpha=if(locked).45f else 1f
        }
    }
    val customRelaysNote=label(relays,"Applies strictly to non-browser Croc transfers (Send to browser uses public relays; EasySendMe uses public/ESM relays except loopback).").apply{textSize=12f}
    val customIrohHeader=label(relays,"Custom Iroh relay (Sendme)").apply{
        textSize=14f;setTypeface(typeface,android.graphics.Typeface.BOLD)
        setPadding(0,dp(12),0,dp(2))
    }
    val customIrohContainer=LinearLayout(this).apply{
        orientation=LinearLayout.VERTICAL
        relays.addView(this,LinearLayout.LayoutParams(-1,-2))
    }
    var customIrohCheckGen=0
    var customIrohChecking=false
    var customIrohHealth:Result<Triple<Boolean,String,Long?>>?=null
    val dynamicIrohSettingsViews=mutableListOf<View>()
    lateinit var renderCustomIrohRelay:()->Unit
    fun openCustomIrohRelayEditor(existingUrl:String){
        customRelayDialog?.dismiss()
        val body=LinearLayout(this).apply{
            orientation=LinearLayout.VERTICAL
            setPadding(dp(20),dp(12),dp(20),0)
        }
        val urlInput=EditText(this).apply{
            hint="https://relay.example.com"
            setSingleLine()
            setText(existingUrl)
            body.addView(this)
        }
        val errorLabel=TextView(this).apply{
            textSize=12f
            setTextColor(ThemeTokens.warningText)
            setPadding(0,dp(8),0,0)
            visibility=View.GONE
            body.addView(this)
        }
        val verifyGen=++customIrohCheckGen
        var activeGen=verifyGen
        val dlg=AlertDialog.Builder(this)
            .setTitle(if(existingUrl.isNotEmpty())"Edit custom Iroh relay" else "Add custom Iroh relay")
            .setView(body)
            .setNegativeButton("Cancel",null)
            .setPositiveButton("Save",null)
            .create()
        customRelayDialog=dlg
        dlg.setOnDismissListener{
            activeGen=++customIrohCheckGen
            if(customRelayDialog===dlg)customRelayDialog=null
        }
        dlg.show()
        dlg.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener{
            val validated=AppSettings.validateCustomIrohRelayUrl(urlInput.text.toString())
            if(validated.isFailure){
                errorLabel.text=validated.exceptionOrNull()?.message ?: "Invalid custom Iroh relay URL."
                errorLabel.visibility=View.VISIBLE
                return@setOnClickListener
            }
            val normalized=validated.getOrThrow()
            val host=runCatching{java.net.URI(normalized).host.orEmpty()}.getOrDefault("")
            if(!AppSettings.isLocalIrohRelayHost(host) && !ensureOnlineForAction())return@setOnClickListener
            val saveButton=dlg.getButton(AlertDialog.BUTTON_POSITIVE)
            saveButton.isEnabled=false;saveButton.text="Verifying…"
            urlInput.isEnabled=false
            errorLabel.visibility=View.GONE
            val gen=++customIrohCheckGen
            activeGen=gen
            Thread{
                val outcome=runCatching{JSONObject(NativeBridge.checkCustomSendmeRelay(normalized))}
                runOnUiThread{
                    if(isFinishing || isDestroyed || !dlg.isShowing || gen!=activeGen)return@runOnUiThread
                    saveButton.isEnabled=true;saveButton.text="Save"
                    urlInput.isEnabled=true
                    val result=outcome.getOrNull()
                    if(result?.optBoolean("reachable")==true){
                        val verifiedUrl=result.optString("url",normalized)
                        runCatching{AppSettings.saveCustomIrohRelay(this@showSettings,verifiedUrl).getOrThrow()}
                            .onSuccess{
                                customIrohChecking=false
                                customIrohHealth=null
                                dlg.dismiss()
                                renderCustomIrohRelay()
                            }
                            .onFailure{err->
                                errorLabel.text=err.message ?: "Could not save custom Iroh relay."
                                errorLabel.visibility=View.VISIBLE
                            }
                    } else {
                        val reason=result?.optString("message")?.takeIf{it.isNotBlank()}
                            ?: outcome.exceptionOrNull()?.message
                            ?: "Could not connect to custom Iroh relay."
                        errorLabel.text="Could not save · $reason"
                        errorLabel.visibility=View.VISIBLE
                    }
                }
            }.start()
        }
    }
    renderCustomIrohRelay=render@{
        settingsConfiguration.removeAll(dynamicIrohSettingsViews)
        dynamicIrohSettingsViews.clear()
        customIrohContainer.removeAllViews()
        if(!AppSettings.isProProfile(this))return@render
        val saved=AppSettings.savedCustomIrohRelay(this@showSettings)
        val active=saved.isNotEmpty() && AppSettings.isCustomIrohRelayEnabled(this@showSettings)
        val locked=configurationLocked()
        val noneRadio=RadioButton(this@showSettings).apply{
            text="None (Default public Iroh relays)"
            isChecked=!active
            setTextColor(ink)
            buttonTintList=tintOf()
            setOnClickListener{
                if(configurationLocked())return@setOnClickListener
                customIrohCheckGen++
                customIrohChecking=false
                customIrohHealth=null
                runCatching{AppSettings.setCustomIrohRelayEnabled(this@showSettings,false)}
                    .onSuccess{renderCustomIrohRelay()}
                    .onFailure{err->alert(err.message ?: "Could not update custom Iroh relay.")}
            }
        }
        customIrohContainer.addView(noneRadio)
        dynamicIrohSettingsViews.add(noneRadio)
        if(saved.isNotEmpty()){
            val savedRadio=RadioButton(this@showSettings).apply{
                text=saved
                isChecked=active
                setTextColor(ink)
                buttonTintList=tintOf()
                setOnClickListener{
                    if(configurationLocked())return@setOnClickListener
                    customIrohCheckGen++
                    customIrohChecking=false
                    customIrohHealth=null
                    runCatching{AppSettings.setCustomIrohRelayEnabled(this@showSettings,true)}
                        .onSuccess{renderCustomIrohRelay()}
                        .onFailure{err->alert(err.message ?: "Could not update custom Iroh relay.")}
                }
            }
            customIrohContainer.addView(savedRadio)
            dynamicIrohSettingsViews.add(savedRadio)
            val statusLabel=label(customIrohContainer,"").apply{textSize=12f;visibility=View.GONE;setTextIsSelectable(true)}
            if(customIrohChecking){
                statusLabel.visibility=View.VISIBLE
                statusLabel.setTextColor(ThemeTokens.textSecondary)
                statusLabel.text="Checking $saved…"
            } else customIrohHealth?.let{health->
                statusLabel.visibility=View.VISIBLE
                health.onSuccess{(ok,msg,ms)->
                    statusLabel.text=if(ok){if(ms!=null)"Reachable · ${ms}ms" else "Reachable"} else "Unreachable · $msg"
                    statusLabel.setTextColor(if(ok)ThemeTokens.successText else ThemeTokens.warningText)
                }.onFailure{err->
                    statusLabel.text="Check failed: ${err.message}"
                    statusLabel.setTextColor(ThemeTokens.warningText)
                }
            }
            val btnRow=wrappingActionRow(customIrohContainer,bottomMarginDp=4)
            val checkBtn=actionButton(btnRow,if(customIrohChecking)"Checking…" else "Check",MainActivity.ButtonTone.INFO,MainActivity.ButtonSize.SMALL){
                val host=runCatching{java.net.URI(saved).host.orEmpty()}.getOrDefault("")
                if(!AppSettings.isLocalIrohRelayHost(host) && !ensureOnlineForAction())return@actionButton
                val gen=++customIrohCheckGen
                customIrohChecking=true
                customIrohHealth=null
                renderCustomIrohRelay()
                Thread{
                    val outcome=runCatching{JSONObject(NativeBridge.checkCustomSendmeRelay(saved))}
                    runOnUiThread{
                        if(isFinishing || isDestroyed || gen!=customIrohCheckGen)return@runOnUiThread
                        customIrohChecking=false
                        customIrohHealth=outcome.map{result->
                            val ms=if(result.has("elapsedMs") && !result.isNull("elapsedMs"))result.optLong("elapsedMs") else null
                            Triple(result.optBoolean("reachable")==true,result.optString("message","Could not connect to custom Iroh relay."),ms)
                        }
                        renderCustomIrohRelay()
                    }
                }.start()
            }
            val editBtn=actionButton(btnRow,"Edit",MainActivity.ButtonTone.SECONDARY,MainActivity.ButtonSize.SMALL){openCustomIrohRelayEditor(saved)}
            val delBtn=actionButton(btnRow,"Delete",MainActivity.ButtonTone.DESTRUCTIVE,MainActivity.ButtonSize.LINK){
                customIrohCheckGen++
                customIrohChecking=false
                customIrohHealth=null
                runCatching{AppSettings.clearCustomIrohRelay(this@showSettings)}
                    .onSuccess{renderCustomIrohRelay()}
                    .onFailure{err->alert(err.message ?: "Could not delete custom Iroh relay.")}
            }
            dynamicIrohSettingsViews.addAll(listOf(checkBtn,editBtn,delBtn))
        } else {
            val addBtn=actionButton(customIrohContainer,"+ Add custom Iroh relay",MainActivity.ButtonTone.SECONDARY,MainActivity.ButtonSize.SMALL){openCustomIrohRelayEditor("")}
            dynamicIrohSettingsViews.add(addBtn)
        }
        settingsConfiguration.addAll(dynamicIrohSettingsViews)
        for(v in dynamicIrohSettingsViews){
            val busyCheck=customIrohChecking && v is Button
            v.isEnabled=!locked && !busyCheck
            v.alpha=if(locked).45f else 1f
        }
    }
    renderCustomIrohRelay()
    val customIrohNote=label(relays,"Applies to Sendme transfers (and EasySendMe payload only). Pairing and EasySendMe's Croc handoff are unaffected.").apply{textSize=12f}
    if(!isPro){
        customRelaysHeader.visibility=View.GONE
        customRelaysContainer.visibility=View.GONE
        customRelaysNote.visibility=View.GONE
        customIrohHeader.visibility=View.GONE
        customIrohContainer.visibility=View.GONE
        customIrohNote.visibility=View.GONE
    }
    renderCustomRelaysList()
    val results=label(relays,"").apply{visibility=View.GONE;textSize=13f;setTextIsSelectable(true)}
    val check=actionButton(relays,"Check Croc public relays",MainActivity.ButtonTone.INFO,MainActivity.ButtonSize.STANDARD,iconRes=R.drawable.ic_globe){}
    check.setOnClickListener{
        if(!ensureOnlineForAction())return@setOnClickListener
        check.isEnabled=false;results.visibility=View.VISIBLE;results.text="Checking Croc public relays…"
        Thread{
            val outcome=runCatching{
                val publicSnapshot=RelayRecovery.relays
                val esmSnapshot=RelayRecovery.esmRelays.filter{it !in publicSnapshot}
                val healthyPublic=RelayRecovery.healthyForCheckTimed(stopped={isDestroyed})
                val healthyEsm=RelayRecovery.healthyEsmForCheckTimed(esmSnapshot,stopped={isDestroyed})
                Triple(publicSnapshot to esmSnapshot,healthyPublic,healthyEsm)
            }
            runOnUiThread{
                if(isFinishing || isDestroyed)return@runOnUiThread
                check.isEnabled=true
                results.text=outcome.fold({(pools,healthyPublic,healthyEsm)->
                    val (publicList,esmList)=pools
                    val publicLines=publicList.map{ep->
                        val ms=healthyPublic[ep]
                        if(ms!=null)"$ep · Reachable · ${ms}ms" else "$ep · Unreachable"
                    }
                    val esmLines=esmList.map{ep->
                        val ms=healthyEsm[ep]
                        if(ms!=null)"$ep (ESM) · Reachable · ${ms}ms" else "$ep (ESM) · Unreachable"
                    }
                    val allLines=publicLines+esmLines
                    allLines.joinToString("\n")+"\n\n"+
                    if(healthyPublic.isEmpty() && healthyEsm.isEmpty())"No public relay reachable. Use Sendme instead." else "Reachability from this device; a transfer may still fail later."
                },{"Check failed: ${it.message}"})
                results.text=relayResultColors(results.text)
            }
        }.start()
    }
    val sendmeResults=label(relays,"").apply{visibility=View.GONE;textSize=13f;setTextIsSelectable(true)}
    val checkSendme=actionButton(relays,"Check Sendme public relay",MainActivity.ButtonTone.INFO,MainActivity.ButtonSize.STANDARD,iconRes=R.drawable.ic_globe){}
    checkSendme.setOnClickListener{
        if(!ensureOnlineForAction())return@setOnClickListener
        checkSendme.isEnabled=false;sendmeResults.visibility=View.VISIBLE;sendmeResults.text="Connecting to a Sendme public relay…"
        Thread{
            val outcome=runCatching{JSONObject(NativeBridge.checkSendmeRelay())}
            runOnUiThread{
                if(isDestroyed)return@runOnUiThread
                checkSendme.isEnabled=true
                sendmeResults.text=outcome.fold({result->
                    if(result.optBoolean("reachable")){
                        val relaysText=result.getJSONArray("relays").let{a->(0 until a.length()).joinToString(", "){a.getString(it)}}
                        val ms=if(result.has("elapsedMs") && !result.isNull("elapsedMs"))" · ${result.optLong("elapsedMs")}ms" else ""
                        "Reachable · $relaysText$ms\nIroh relay connection established. Transfers may use Direct or Relay."
                    }
                    else "Unreachable · "+result.optString("message","Sendme relay could not be reached.")
                },{"Check failed: ${it.message}"})
                sendmeResults.setTextColor(if(outcome.getOrNull()?.optBoolean("reachable")==true)ThemeTokens.successText else ThemeTokens.warningText)
            }
        }.start()
    }
    val footerRow=wrappingActionRow(panel,topMarginDp=12)
    actionButton(footerRow,"Privacy policy",MainActivity.ButtonTone.LINK,MainActivity.ButtonSize.LINK){
        openExternalUrl(MainActivity.PRIVACY_POLICY_URL,"Could not open privacy policy")
    }
    settingsConfiguration.add(actionButton(footerRow,"Reset to defaults",MainActivity.ButtonTone.DESTRUCTIVE,MainActivity.ButtonSize.SMALL,iconRes=R.drawable.ic_trash){
        require(!configurationLocked() && !TransferService.isBusy()){"End the current transfer before resetting settings."}
        AlertDialog.Builder(this).setTitle("Reset settings?")
            .setMessage("Restores default preferences, deletes saved custom relays, and clears 2FA checkboxes. Transfer history, saved files, and partial downloads are kept.")
            .setNegativeButton("Cancel",null).setPositiveButton("Reset"){_,_->
                runCatching{
                    require(!configurationLocked() && !TransferService.isBusy()){"End the current transfer before resetting settings."}
                    resettingDefaults=true
                    AppSettings.resetDefaults(this)
                    quickActionReturn=null
                    quickActionTargetTab=""
                    quickCrocRelayKeepLan=false
                    browserSend=false
                    sendKind="files"
                    basicCustomCodeExpanded=false
                    customRelayHealth.clear()
                    checkingCustomRelayId=null
                    clearSendSasToken()
                    clearSavedSasToken("send")
                    clearSavedSasToken("receive")
                    TransferCleanup.enqueue{
                        TransferCleanup.clearSasTokens(applicationContext,"send")
                        TransferCleanup.clearSasTokens(applicationContext,"receive")
                    }
                    broadcastChoice.isChecked=AppSettings.broadcast(this)
                    setVerifySasChecked(true,AppSettings.verifySas(this,"send"),persist=false)
                    setVerifySasChecked(false,AppSettings.verifySas(this,"receive"),persist=false)
                    refreshEngines(AppSettings.defaultEngine(this))
                    updateSaveLocation()
                    showSettings()
                }.onFailure{resettingDefaults=false;alert(it.message ?: "Could not reset settings")}
            }.show()
    })
    @Suppress("DEPRECATION") val version=packageManager.getPackageInfo(packageName,0).versionName.orEmpty()
    label(panel,"v$version").apply{textSize=12f;contentDescription="Version $version";setTextColor(ThemeTokens.textMuted);setPadding(0,dp(14),0,dp(4))}
    selectTab("settings")
    lockConfiguration(configurationLocked(),force=true)
    if(hasExpandedLowerSection)scrollToBottom()
}
internal fun isLowStorageError(message:String):Boolean {
    val lower=message.lowercase()
    return lower.contains("not enough free space") ||
        lower.contains("not enough free device space") ||
        lower.contains("not enough storage space") ||
        lower.contains("no space left")
}
internal fun MainActivity.showStorageCleanup(manual:Boolean){
    if(configurationLocked() || TransferService.isBusy()){
        if(manual)alert("End the active or paused connection before cleaning transfer storage.");return
    }
    if(cleanupScanning || cleanupDialog?.isShowing==true)return
    val extra=sources.filter{it.scheme=="file"}.mapNotNull{it.path}
    cleanupScanning=true
    if(manual)showTopToast("Checking transfer storage…",2_200L)
    Thread{
        val result=runCatching{TransferCleanup.scan(this,extra,runMaintenance=!manual)}
        runOnUiThread{
            cleanupScanning=false;if(isDestroyed || isFinishing || configurationLocked() || TransferService.isBusy())return@runOnUiThread
            result.onFailure{if(manual)alert(it.message ?: "Could not check transfer storage")}.onSuccess{report->
                if(!manual)cleanupScanned=true
                val isBasic=AppSettings.isBasicProfile(this)
                val basicLaunchThreshold=1024L*1024L*1024L
                val candidates=when{
                    manual -> report.candidates
                    isBasic -> if(report.candidates.sumOf{it.bytes}>=basicLaunchThreshold) report.candidates else emptyList()
                    else -> report.candidates.filter{it.bytes>1024*1024}
                }
                val available=if(!manual && isBasic) emptyList() else report.receives.filter{it.mode in AppSettings.modes(this)}
                val bytes=candidates.sumOf{it.bytes}
                if(!manual && candidates.isEmpty() && available.isEmpty()){
                    if(!isBasic && report.reclaimed>0)showTopToast("Freed ${ProgressEvents.size(report.reclaimed)} of saved working copies",3_500L)
                    return@onSuccess
                }
                val message=if(isBasic){
                    val head=if(candidates.isEmpty())"No extra unused data to clear right now."
                        else "Unused transfer data: ${ProgressEvents.size(bytes)}."
                    "$head\n\nSaved files and paused downloads stay safe. To free more space, remove old unfinished items in History."
                } else {
                    buildString{
                        if(!manual || report.reclaimed>0L)append("Freed ${ProgressEvents.size(report.reclaimed)} automatically.\n")
                        append("Incomplete transfer data: ${ProgressEvents.size(bytes)}.\n")
                        append("Kept for resume/restart: ${ProgressEvents.size(report.protectedBytes)}.\n\n")
                        append("Deleting removes older caches and temporary copies; saved files stay intact.\n\n")
                        append("To remove protected resume data, delete its entry in History → Incoming first.")
                    }
                }
                val title=if(isBasic)"Free up space" else "Transfer storage"
                val dismissLabel=if(candidates.isEmpty())"Close" else "Keep"
                val deleteLabel=if(isBasic)"Free up space" else "Delete incomplete data"
                val dialog=AlertDialog.Builder(this).setTitle(title).setMessage(message).setNegativeButton(dismissLabel,null)
                if(available.isNotEmpty())dialog.setNeutralButton("Continue transfer"){_,_->continueSavedReceive(available)}
                if(candidates.isNotEmpty())dialog.setPositiveButton(deleteLabel){_,_->
                    cleanupBusy=true;lockConfiguration(true)
                    Thread{
                        val removed=runCatching{TransferCleanup.deleteUnused(this,candidates,extra)}
                        runOnUiThread{cleanupBusy=false;if(!isFinishing && !isDestroyed){lockConfiguration(configurationLocked());removed.onSuccess{alert("Freed ${ProgressEvents.size(it)}. Saved files and paused downloads were kept.")}.onFailure{alert(it.message ?: "Cleanup could not finish")}}}
                    }.start()
                }
                cleanupDialog=dialog.create().apply{setOnDismissListener{cleanupDialog=null};show()}
            }
        }
    }.start()
}
internal fun MainActivity.continueSavedReceive(receives:List<TransferCleanup.ReceiveDraft>){
    if(!ensureOnlineForTransfer(false))return
    fun populate(draft:TransferCleanup.ReceiveDraft){
        if(configurationLocked() || TransferService.isBusy())return
        val restored=TransferCleanup.savedReceive(this,draft.id)
        if(restored==null){alert("This saved transfer is no longer available.");return}
        TransferService.saveState(this,restored,sync=true)
        selectMode(draft.mode)
        selectTab("transfer")
        code.setText(draft.input)
        previous="";render()
        screenScroll.smoothScrollTo(0,0)
    }
    if(receives.size==1){populate(receives.single());return}
    val labels=receives.map{draft->
        val name=if(draft.mode=="EasySendMe")"${draft.mode} · ${draft.input}" else draft.mode
        if(draft.updatedAt>0)"$name · ${formatTimestamp(draft.updatedAt)}" else name
    }
    AlertDialog.Builder(this).setTitle("Continue which receive?").setItems(labels.toTypedArray()){_,index->populate(receives[index])}
        .setNegativeButton("Cancel",null).show()
}

