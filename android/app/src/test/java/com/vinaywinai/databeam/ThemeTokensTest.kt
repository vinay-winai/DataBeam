package com.vinaywinai.databeam

import org.junit.Assert.assertTrue
import org.junit.Test

class ThemeTokensTest {
    private fun luminance(color: Int): Double {
        fun ch(v: Int): Double {
            val s = v / 255.0
            return if (s <= 0.04045) s / 12.92 else Math.pow((s + 0.055) / 1.055, 2.4)
        }
        return 0.2126 * ch((color ushr 16) and 0xFF) +
            0.7152 * ch((color ushr 8) and 0xFF) +
            0.0722 * ch(color and 0xFF)
    }

    private fun contrast(a: Int, b: Int): Double {
        val la = luminance(a)
        val lb = luminance(b)
        val hi = maxOf(la, lb)
        val lo = minOf(la, lb)
        return (hi + 0.05) / (lo + 0.05)
    }

    @Test
    fun allButtonTonesMeetWcagAaContrast() {
        for (tone in MainActivity.ButtonTone.values()) {
            val style = ThemeTokens.tone(tone)
            val bg = if (style.fill == 0) ThemeTokens.bgCard else style.fill
            val ratio = contrast(style.ink, bg)
            assertTrue("Contrast too low for $tone: $ratio", ratio >= 4.5)
        }
    }
}
