package com.vinaywinai.databeam

/**
 * Shared visual tokens for DataBeam Android.
 * Kept pure-JVM (no android.graphics.Color calls) so unit tests run directly,
 * and centralized so light / follow-system themes can be added later without
 * touching individual screens.
 */
internal object ThemeTokens {
    private const val TRANSPARENT = 0
    private const val BLACK = 0xFF000000.toInt()
    private const val WHITE = 0xFFFFFFFF.toInt()

    private fun rgb(r: Int, g: Int, b: Int): Int =
        (0xFF shl 24) or ((r and 0xFF) shl 16) or ((g and 0xFF) shl 8) or (b and 0xFF)

    private fun red(color: Int): Int = (color ushr 16) and 0xFF
    private fun green(color: Int): Int = (color ushr 8) and 0xFF
    private fun blue(color: Int): Int = color and 0xFF

    // Core surfaces (aligned with Desktop Palette::DARK)
    val bgWindow: Int = rgb(13, 15, 20)
    val bgPanel: Int = rgb(19, 22, 29)
    val bgCard: Int = rgb(24, 28, 36)
    val bgCardHover: Int = rgb(34, 40, 51)
    val bgInput: Int = rgb(16, 19, 25)
    val borderSubtle: Int = rgb(48, 56, 70)

    // Text hierarchy
    val textPrimary: Int = rgb(242, 245, 249)
    val textSecondary: Int = rgb(206, 213, 224)
    val textMuted: Int = rgb(152, 162, 179)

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

    fun contrastInk(color: Int): Int {
        fun ch(v: Int): Double {
            val s = v / 255.0
            return if (s <= 0.04045) s / 12.92 else Math.pow((s + 0.055) / 1.055, 2.4)
        }
        val lum = 0.2126 * ch(red(color)) + 0.7152 * ch(green(color)) + 0.0722 * ch(blue(color))
        return if ((lum + 0.05) / 0.05 >= 1.05 / (lum + 0.05)) BLACK else WHITE
    }

    fun tone(tone: MainActivity.ButtonTone, accentColor: Int = brandAccent): ToneStyle = when (tone) {
        MainActivity.ButtonTone.PRIMARY -> ToneStyle(
            fill = accentColor,
            stroke = null,
            ink = contrastInk(accentColor),
            bold = true,
        )
        MainActivity.ButtonTone.SECONDARY -> ToneStyle(
            fill = rgb(36, 43, 56),
            stroke = rgb(68, 80, 100),
            ink = textPrimary,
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
            ink = rgb(196, 204, 218),
        )
        MainActivity.ButtonTone.LINK -> ToneStyle(
            fill = TRANSPARENT,
            stroke = null,
            ink = rgb(132, 201, 255),
        )
    }
}
