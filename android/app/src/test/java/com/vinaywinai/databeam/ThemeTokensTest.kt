package com.vinaywinai.databeam

import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ThemeTokensTest {
    @After
    fun resetTheme() {
        ThemeTokens.apply(ThemeTokens.Mode.DARK, systemDark = true)
    }

    @Test
    fun resolvesModesAndSystemPreference() {
        assertEquals(ThemeTokens.DARK_PALETTE, ThemeTokens.resolve(ThemeTokens.Mode.DARK, systemDark = false))
        assertEquals(ThemeTokens.ORIGINAL_PALETTE, ThemeTokens.resolve(ThemeTokens.Mode.ORIGINAL, systemDark = false))
        assertEquals(ThemeTokens.LIGHT_PALETTE, ThemeTokens.resolve(ThemeTokens.Mode.LIGHT, systemDark = true))
        assertEquals(ThemeTokens.LIGHT_PALETTE, ThemeTokens.resolve(ThemeTokens.Mode.SYSTEM, systemDark = false))
        assertEquals(ThemeTokens.DARK_PALETTE, ThemeTokens.resolve(ThemeTokens.Mode.SYSTEM, systemDark = true))
        assertEquals(ThemeTokens.Mode.DARK, ThemeTokens.Mode.fromWire("unknown"))
        assertEquals(ThemeTokens.Mode.LIGHT, ThemeTokens.Mode.fromWire("light"))
        assertEquals(ThemeTokens.Mode.ORIGINAL, ThemeTokens.Mode.fromWire("original"))
        assertEquals(ThemeTokens.Mode.SYSTEM, ThemeTokens.Mode.fromWire("system"))
    }

    @Test
    fun textAndToneContrastRemainReadableInAllThemes() {
        for ((mode, sysDark) in listOf(
            ThemeTokens.Mode.DARK to true,
            ThemeTokens.Mode.ORIGINAL to true,
            ThemeTokens.Mode.LIGHT to false,
        )) {
            val p = ThemeTokens.apply(mode, sysDark)
            assertEquals(mode != ThemeTokens.Mode.LIGHT, ThemeTokens.isDark)
            if (mode == ThemeTokens.Mode.LIGHT) assertFalse(p.dark)
            assertTrue("primary on card ($mode)", ThemeTokens.contrastRatio(p.textPrimary, p.bgCard) >= 4.5)
            assertTrue("secondary on card ($mode)", ThemeTokens.contrastRatio(p.textSecondary, p.bgCard) >= 4.5)
            assertTrue("muted on card ($mode)", ThemeTokens.contrastRatio(p.textMuted, p.bgCard) >= 4.2)
            for (tone in listOf(
                MainActivity.ButtonTone.PRIMARY,
                MainActivity.ButtonTone.SECONDARY,
                MainActivity.ButtonTone.INFO,
                MainActivity.ButtonTone.SUCCESS,
                MainActivity.ButtonTone.WARNING,
                MainActivity.ButtonTone.DESTRUCTIVE,
            )) {
                val st = ThemeTokens.tone(tone)
                assertTrue("tone $tone ($mode)", ThemeTokens.contrastRatio(st.ink, st.fill) >= 4.5)
            }
        }
    }
}
