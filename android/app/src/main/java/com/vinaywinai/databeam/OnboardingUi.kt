package com.vinaywinai.databeam

import android.graphics.Color
import android.graphics.Typeface
import android.view.Gravity
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView

/** Full-screen first-install chooser shown before OS permission prompts. */
internal fun MainActivity.buildOnboardingGate(): LinearLayout {
    val root = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        setBackgroundColor(ThemeTokens.bgWindow)
        visibility = android.view.View.GONE
    }
    val scroll = ScrollView(this).apply {
        isFillViewport = true
        setBackgroundColor(ThemeTokens.bgWindow)
    }
    val gate = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        gravity = Gravity.CENTER_VERTICAL
        setBackgroundColor(ThemeTokens.bgWindow)
        setPadding(dp(24), dp(32), dp(24), dp(32))
    }
    scroll.addView(gate, android.widget.FrameLayout.LayoutParams(-1, -2))
    root.addView(scroll, LinearLayout.LayoutParams(-1, -1))
    gate.addView(
        ImageView(this).apply {
            setImageResource(R.drawable.databeam_logo)
            contentDescription = "DataBeam logo"
        },
        LinearLayout.LayoutParams(dp(64), dp(64)).apply {
            gravity = Gravity.CENTER_HORIZONTAL
            bottomMargin = dp(16)
        },
    )
    gate.addView(
        TextView(this).apply {
            text = "Choose how DataBeam looks"
            textSize = 23f
            setTextColor(ink)
            gravity = Gravity.CENTER
            setTypeface(typeface, Typeface.BOLD)
        },
        LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(8) },
    )
    gate.addView(
        TextView(this).apply {
            text = "You can switch anytime in Settings."
            textSize = 14f
            setTextColor(ThemeTokens.textSecondary)
            gravity = Gravity.CENTER
        },
        LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(24) },
    )

    fun optionCard(
        title: String,
        badges: List<Pair<String, Int>>,
        body: String,
        emphasized: Boolean,
        profile: SettingsProfile,
    ) {
        val cardBox = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(18), dp(16), dp(18), dp(16))
            background = rippleRounded(
                ThemeTokens.bgCard,
                radiusDp = ThemeTokens.CARD_RADIUS_DP,
                strokeColor = if (emphasized) ThemeTokens.brandAccent else ThemeTokens.borderSubtle,
            )
            isClickable = true
            isFocusable = true
            setOnClickListener {
                runCatching { chooseInitialProfile(profile) }
                    .onFailure { err -> alert(err.message ?: "Could not save your choice. Please try again.") }
            }
        }
        val titleRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            cardBox.addView(this, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(6) })
        }
        titleRow.addView(
            TextView(this).apply {
                text = title
                textSize = 18f
                setTextColor(ink)
                setTypeface(typeface, Typeface.BOLD)
            },
            LinearLayout.LayoutParams(0, -2, 1f),
        )
        badges.forEachIndexed { idx, (label, badgeBg) ->
            titleRow.addView(
                TextView(this).apply {
                    text = label
                    textSize = 11f
                    setTextColor(ThemeTokens.contrastInk(badgeBg))
                    setTypeface(typeface, Typeface.BOLD)
                    setPadding(dp(10), dp(3), dp(10), dp(3))
                    background = rounded(badgeBg).apply { cornerRadius = dp(12).toFloat() }
                },
                LinearLayout.LayoutParams(-2, -2).apply {
                    if (idx < badges.lastIndex) marginEnd = dp(6)
                },
            )
        }
        cardBox.addView(
            TextView(this).apply {
                text = body
                textSize = 13.5f
                setTextColor(ThemeTokens.textSecondary)
                setLineSpacing(dp(2).toFloat(), 1f)
            },
        )
        gate.addView(cardBox, LinearLayout.LayoutParams(-1, -2).apply { bottomMargin = dp(14) })
    }

    optionCard(
        title = "Basic",
        badges = listOf("Recommended default" to ThemeTokens.brandAccent),
        body = "Send and receive files or text in a tap with opinionated defaults. Uses DataBeam codes for sending files, and Croc codes for sending text.",
        emphasized = true,
        profile = SettingsProfile.CASUAL,
    )
    optionCard(
        title = "Advanced",
        badges = listOf("Croc" to ThemeTokens.crocAccent, "Iroh Sendme" to ThemeTokens.sendmeAccent),
        body = "Exposes all engines (Croc, Sendme, EasySendMe) and options including routing, custom relays, 2FA code words, and diagnostics.",
        emphasized = false,
        profile = SettingsProfile.PRO,
    )
    return root
}

internal fun MainActivity.chooseInitialProfile(profile: SettingsProfile) {
    AppSettings.applySettingsProfile(this, profile)
    broadcastChoice.isChecked = AppSettings.broadcast(this)
    val preserveTextCroc = sendKind == "text" && message.text.isNotBlank()
    refreshEngines(if (preserveTextCroc) "Croc" else AppSettings.defaultEngine(this))
    if (preserveTextCroc) selectMode("Croc")
    updateSaveLocation()
    if (tab == "transfer" && profile == SettingsProfile.CASUAL) {
        val action = TransferService.state(this).optString("action")
        tab = if (action == "receive") "receive" else "send"
    }
    updatePanels()
    updateBackgroundStatus()
    promptNotificationsIfNeeded()
}
