package io.github.overcuriousity.engram.ui

import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** What Paper mode changes on screen, composed. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class PaperScreensTest {
    @get:Rule val compose = createComposeRule()
    private val aBar = SemanticsMatcher.keyIsDefined(SemanticsProperties.ProgressBarRangeInfo)

    @Test fun paperIsLightEvenWhenDarkWasChosen() {
        var background = Color.Unspecified
        var muted = Color.Unspecified
        compose.setContent { EngramTheme(ThemeMode.Dark, paper = true) { background = MaterialTheme.colorScheme.background; muted = muted() } }
        compose.waitForIdle()
        assertEquals(Color.White, background)
        assertEquals(EngramColors.mutedPaper, muted)
    }

    @Test fun workOnPaperIsAWordAndNoMovingBar() {
        compose.setContent { EngramTheme(paper = true) { Working() } }
        compose.onNodeWithText("Working…").assertExists()
        compose.onNode(aBar).assertDoesNotExist()
    }

    @Test fun workElsewhereIsTheBar() {
        compose.setContent { EngramTheme(paper = false) { Working() } }
        compose.onNode(aBar).assertExists()
        compose.onNodeWithText("Working…").assertDoesNotExist()
    }
}
