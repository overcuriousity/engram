package io.github.overcuriousity.engram.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.luminance
import io.github.overcuriousity.engram.core.paperByDefault
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Paper mode: the look for an e-ink screen, on by default on a BOOX (Onyx) device. */
class PaperTest {
    private fun contrast(a: Color, b: Color): Double {
        val (hi, lo) = listOf(a.luminance(), b.luminance()).sortedDescending()
        return (hi + 0.05) / (lo + 0.05)
    }

    @Test fun anOnyxDeviceStartsInPaperMode() {
        assertTrue(paperByDefault("ONYX", "MAX"))
        assertTrue(paperByDefault("Unknown", "onyx"))
        assertTrue(paperByDefault("Onyx", null))
    }

    @Test fun anyOtherDeviceDoesNot() {
        assertFalse(paperByDefault("Google", "google"))
        assertFalse(paperByDefault(null, null))
        assertFalse(paperByDefault("Onyxian", "x"))
    }

    @Test fun everyPaperColourIsOpaque() {
        for ((slot, c) in EngramColors.paperSlots()) assertEquals("$slot is translucent", 1f, c.alpha)
        assertEquals(1f, EngramColors.mutedPaper.alpha)
        assertEquals(1f, EngramColors.duePaper.alpha)
    }

    @Test fun paperSurfacesAreWhiteAndItsTextBlack() {
        val s = EngramColors.paper
        for (c in listOf(s.background, s.surface, s.surfaceVariant)) assertEquals(Color.White, c)
        assertEquals(Color.Black, s.onBackground)
        assertEquals(Color.Black, s.onSurface)
    }

    @Test fun everyTextColourReadsAtSevenToOneOnPaper() {
        val s = EngramColors.paper
        val text = mapOf(
            "onSurfaceVariant" to s.onSurfaceVariant, "muted" to EngramColors.mutedPaper, "due" to EngramColors.duePaper,
            "primary" to s.primary, "error" to s.error, "secondary" to s.secondary, "tertiary" to s.tertiary,
        )
        for ((name, c) in text) assertTrue("$name at ${contrast(c, Color.White)}:1", contrast(c, Color.White) >= 7.0)
        // A highlighted line keeps its text legible too.
        assertTrue(contrast(s.onSurface, s.primaryContainer) >= 7.0)
        assertTrue(contrast(s.onSecondaryContainer, s.secondaryContainer) >= 7.0)
    }

    @Test fun everyPaperSizeIsTwoPointsLarger() {
        for ((screen, paper) in sizes(EngramType).zip(sizes(PaperType))) assertEquals(screen + 2, paper)
    }

    @Test fun nothingIsSetBelowFourteen() {
        assertEquals(14f, sizes(EngramType).min())
        assertEquals(16f, sizes(PaperType).min())
    }

    /** The slots the app sets; the rest are Material's own. */
    private fun sizes(t: androidx.compose.material3.Typography) =
        listOf(t.labelSmall, t.bodySmall, t.bodyMedium, t.bodyLarge, t.titleMedium, t.titleLarge, t.labelMedium, t.labelLarge).map { it.fontSize.value }
}
