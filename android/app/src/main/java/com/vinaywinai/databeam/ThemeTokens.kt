package com.vinaywinai.databeam

/**
 * Shared visual tokens for DataBeam Android.
 * Kept pure-JVM (no android.graphics.Color calls) so unit tests run directly.
 * Palettes align with Desktop `src/theme.rs` (`DARK`, `LIGHT`, `ORIGINAL`).
 */
internal object ThemeTokens {
    private const val TRANSPARENT = 0
    private const val BLACK = 0xFF000000.toInt()
    private const val WHITE = 0xFFFFFFFF.toInt()

    private fun rgb(r: Int, g: Int, b: Int): Int =
        (0xFF shl 24) or ((r and 0xFF) shl 16) or ((g and 0xFF) shl 8) or (b and 0xFF)

    private fun argb(a: Int, r: Int, g: Int, b: Int): Int =
        ((a and 0xFF) shl 24) or ((r and 0xFF) shl 16) or ((g and 0xFF) shl 8) or (b and 0xFF)

    private fun red(color: Int): Int = (color ushr 16) and 0xFF
    private fun green(color: Int): Int = (color ushr 8) and 0xFF
    private fun blue(color: Int): Int = color and 0xFF

    enum class Mode(val wire: String, val label: String) {
        SYSTEM("system", "Follow system"),
        LIGHT("light", "Light"),
        DARK("dark", "Dark"),
        ORIGINAL("original", "Original (black)");

        companion object {
            fun fromWire(raw: String?): Mode =
                entries.firstOrNull { it.wire == raw?.trim()?.lowercase() } ?: DARK
        }
    }

    data class Palette(
        val dark: Boolean,
        val bgWindow: Int,
        val bgPanel: Int,
        val bgCard: Int,
        val bgCardHover: Int,
        val bgInput: Int,
        val borderSubtle: Int,
        val textPrimary: Int,
        val textSecondary: Int,
        val textMuted: Int,
        val successText: Int,
        val warningText: Int,
        val errorText: Int,
        val warningFill: Int,
        val quickHandleFill: Int,
    )

    val DARK_PALETTE = Palette(
        dark = true,
        bgWindow = rgb(13, 15, 20),
        bgPanel = rgb(19, 22, 29),
        bgCard = rgb(24, 28, 36),
        bgCardHover = rgb(34, 40, 51),
        bgInput = rgb(16, 19, 25),
        borderSubtle = rgb(48, 56, 70),
        textPrimary = rgb(242, 245, 249),
        textSecondary = rgb(206, 213, 224),
        textMuted = rgb(152, 162, 179),
        successText = rgb(116, 232, 155),
        warningText = rgb(255, 208, 123),
        errorText = rgb(255, 146, 154),
        warningFill = rgb(48, 38, 23),
        quickHandleFill = argb(215, 28, 34, 44),
    )

    val ORIGINAL_PALETTE = Palette(
        dark = true,
        bgWindow = rgb(8, 8, 8),
        bgPanel = rgb(12, 12, 12),
        bgCard = rgb(18, 18, 18),
        bgCardHover = rgb(28, 28, 28),
        bgInput = rgb(14, 14, 14),
        borderSubtle = rgb(66, 66, 66),
        textPrimary = rgb(245, 245, 245),
        textSecondary = rgb(220, 220, 220),
        textMuted = rgb(165, 165, 165),
        successText = rgb(116, 232, 155),
        warningText = rgb(255, 208, 123),
        errorText = rgb(255, 146, 154),
        warningFill = rgb(42, 32, 18),
        quickHandleFill = argb(225, 24, 24, 24),
    )

    val LIGHT_PALETTE = Palette(
        dark = false,
        bgWindow = rgb(243, 245, 249),
        bgPanel = rgb(233, 237, 244),
        bgCard = rgb(255, 255, 255),
        bgCardHover = rgb(237, 241, 247),
        bgInput = rgb(244, 246, 250),
        borderSubtle = rgb(204, 212, 224),
        textPrimary = rgb(20, 23, 28),
        textSecondary = rgb(64, 71, 84),
        textMuted = rgb(98, 108, 124),
        successText = rgb(16, 122, 40),
        warningText = rgb(156, 82, 4),
        errorText = rgb(184, 34, 34),
        warningFill = rgb(255, 244, 224),
        quickHandleFill = argb(230, 233, 237, 244),
    )

    @Volatile
    var active: Palette = DARK_PALETTE
        private set

    fun resolve(mode: Mode, systemDark: Boolean): Palette = when (mode) {
        Mode.DARK -> DARK_PALETTE
        Mode.ORIGINAL -> ORIGINAL_PALETTE
        Mode.LIGHT -> LIGHT_PALETTE
        Mode.SYSTEM -> if (systemDark) DARK_PALETTE else LIGHT_PALETTE
    }

    fun apply(mode: Mode, systemDark: Boolean): Palette = resolve(mode, systemDark).also { active = it }

    val isDark: Boolean get() = active.dark

    /** High-contrast foreground variant of an engine/brand accent for text and thin icons. */
    fun accentText(accent: Int): Int = when {
        !isDark && accent == crocAccent -> rgb(26, 128, 12)
        !isDark && accent == sendmeAccent -> rgb(8, 92, 168)
        !isDark && accent == brandAccent -> rgb(184, 48, 22)
        isDark && accent == brandAccent -> rgb(245, 118, 86)
        isDark && accent == sendmeAccent -> rgb(96, 178, 245)
        else -> accent
    }

    // Core surfaces
    val bgWindow: Int get() = active.bgWindow
    val bgPanel: Int get() = active.bgPanel
    val bgCard: Int get() = active.bgCard
    val bgCardHover: Int get() = active.bgCardHover
    val bgInput: Int get() = active.bgInput
    val borderSubtle: Int get() = active.borderSubtle

    // Text hierarchy
    val textPrimary: Int get() = active.textPrimary
    val textSecondary: Int get() = active.textSecondary
    val textMuted: Int get() = active.textMuted
    val successText: Int get() = active.successText
    val warningText: Int get() = active.warningText
    val errorText: Int get() = active.errorText
    val warningFill: Int get() = active.warningFill
    val quickHandleFill: Int get() = active.quickHandleFill

    // Unified brand accent (#D64224, >= 4.5:1 contrast with white & black)
    val brandAccent: Int = rgb(214, 66, 36)
    val crocAccent: Int = rgb(87, 214, 36)
    val sendmeAccent: Int = rgb(11, 131, 230)
    val easySendMeAccent: Int = brandAccent

    // Radii (dp)
    const val CARD_RADIUS_DP = 14
    const val BUTTON_RADIUS_DP = 10
    const val PILL_RADIUS_DP = 20
    const val INPUT_RADIUS_DP = 8
    const val MIN_TOUCH_TARGET_DP = 48

    data class ToneStyle(
        val fill: Int,
        val stroke: Int?,
        val ink: Int,
        val bold: Boolean = false,
    )

    internal fun relativeLuminance(color: Int): Double {
        fun ch(v: Int): Double {
            val s = v / 255.0
            return if (s <= 0.04045) s / 12.92 else Math.pow((s + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * ch(red(color)) + 0.7152 * ch(green(color)) + 0.0722 * ch(blue(color))
    }

    internal fun contrastRatio(a: Int, b: Int): Double {
        val la = relativeLuminance(a)
        val lb = relativeLuminance(b)
        val (hi, lo) = if (la >= lb) la to lb else lb to la
        return (hi + 0.05) / (lo + 0.05)
    }

    fun contrastInk(color: Int): Int {
        val lum = relativeLuminance(color)
        return if ((lum + 0.05) / 0.05 >= 1.05 / (lum + 0.05)) BLACK else WHITE
    }

    fun tone(tone: MainActivity.ButtonTone, accentColor: Int = brandAccent): ToneStyle {
        val p = active
        return if (p.dark) {
            when (tone) {
                MainActivity.ButtonTone.PRIMARY -> ToneStyle(
                    fill = accentColor,
                    stroke = null,
                    ink = contrastInk(accentColor),
                    bold = true,
                )
                MainActivity.ButtonTone.SECONDARY -> ToneStyle(
                    fill = rgb(36, 43, 56),
                    stroke = rgb(68, 80, 100),
                    ink = p.textPrimary,
                )
                MainActivity.ButtonTone.INFO -> ToneStyle(
                    fill = rgb(21, 40, 60),
                    stroke = rgb(46, 106, 158),
                    ink = rgb(132, 201, 255),
                )
                MainActivity.ButtonTone.SUCCESS -> ToneStyle(
                    fill = rgb(22, 44, 32),
                    stroke = rgb(46, 125, 74),
                    ink = rgb(116, 232, 155),
                )
                MainActivity.ButtonTone.WARNING -> ToneStyle(
                    fill = rgb(48, 38, 23),
                    stroke = rgb(140, 99, 36),
                    ink = rgb(255, 208, 123),
                )
                MainActivity.ButtonTone.DESTRUCTIVE -> ToneStyle(
                    fill = rgb(48, 26, 30),
                    stroke = rgb(112, 54, 62),
                    ink = rgb(255, 146, 154),
                )
                MainActivity.ButtonTone.GHOST -> ToneStyle(
                    fill = TRANSPARENT,
                    stroke = rgb(54, 64, 82),
                    ink = p.textSecondary,
                )
                MainActivity.ButtonTone.LINK -> ToneStyle(
                    fill = TRANSPARENT,
                    stroke = null,
                    ink = rgb(132, 201, 255),
                )
            }
        } else {
            when (tone) {
                MainActivity.ButtonTone.PRIMARY -> ToneStyle(
                    fill = accentColor,
                    stroke = null,
                    ink = contrastInk(accentColor),
                    bold = true,
                )
                MainActivity.ButtonTone.SECONDARY -> ToneStyle(
                    fill = rgb(235, 239, 246),
                    stroke = rgb(184, 194, 210),
                    ink = p.textPrimary,
                )
                MainActivity.ButtonTone.INFO -> ToneStyle(
                    fill = rgb(225, 239, 255),
                    stroke = rgb(98, 152, 208),
                    ink = rgb(11, 86, 158),
                )
                MainActivity.ButtonTone.SUCCESS -> ToneStyle(
                    fill = rgb(224, 246, 229),
                    stroke = rgb(78, 160, 98),
                    ink = rgb(16, 114, 38),
                )
                MainActivity.ButtonTone.WARNING -> ToneStyle(
                    fill = rgb(255, 243, 220),
                    stroke = rgb(206, 148, 56),
                    ink = rgb(136, 70, 4),
                )
                MainActivity.ButtonTone.DESTRUCTIVE -> ToneStyle(
                    fill = rgb(254, 232, 234),
                    stroke = rgb(210, 116, 124),
                    ink = rgb(164, 30, 38),
                )
                MainActivity.ButtonTone.GHOST -> ToneStyle(
                    fill = TRANSPARENT,
                    stroke = rgb(184, 194, 210),
                    ink = p.textSecondary,
                )
                MainActivity.ButtonTone.LINK -> ToneStyle(
                    fill = TRANSPARENT,
                    stroke = null,
                    ink = rgb(11, 86, 158),
                )
            }
        }
    }
}
