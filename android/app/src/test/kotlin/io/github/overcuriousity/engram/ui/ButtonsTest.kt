package io.github.overcuriousity.engram.ui

import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File

/** A button looks like one: a box, never a bare word. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35])
class ButtonsTest {
    @get:Rule val compose = createComposeRule()

    /** Material's text button is a word with nothing round it, and its others are pills. */
    @Test fun everyButtonIsOneOfOurs() {
        val material = Regex("""material3\.(\*|(?!Radio)\w*Button\w*)""")
        val found = File("src/main/kotlin").walk().filter { it.extension == "kt" && it.name != "Buttons.kt" }
            .flatMap { f -> material.findAll(f.readText()).map { "${f.name}: ${it.value}" } }.toList()
        assertEquals(emptyList<String>(), found)
    }

    @Test fun bothKindsAreThumbSized() {
        compose.setContent {
            EngramTheme {
                androidx.compose.foundation.layout.Column {
                    ActionButton(onClick = {}) { Text("Done") }
                    PrimaryButton(onClick = {}) { Text("Capture") }
                }
            }
        }
        for (word in listOf("Done", "Capture")) {
            val target = compose.onNodeWithText(word).fetchSemanticsNode().touchBoundsInRoot
            assertTrue("$word is ${target.height} high", target.height >= with(compose.density) { 48.dp.toPx() })
        }
    }

    @Test fun theOpenTabIsMarkedAndTheOthersAreNot() {
        var at by mutableStateOf<String?>("search")
        compose.setContent { EngramTheme(paper = true) { TabBar(BAR, at) { at = it.route } } }
        compose.onNodeWithText("Search").assertIsSelected()
        compose.onNodeWithText("Today").assertIsNotSelected().performClick()
        compose.onNodeWithText("Today").assertIsSelected()
        compose.onNodeWithText("Search").assertIsNotSelected()
    }
}
