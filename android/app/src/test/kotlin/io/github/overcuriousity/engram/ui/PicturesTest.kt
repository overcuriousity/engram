package io.github.overcuriousity.engram.ui

import android.graphics.Bitmap
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.unit.dp
import androidx.compose.ui.test.onAllNodesWithText
import io.github.overcuriousity.engram.core.read.Beside
import io.github.overcuriousity.engram.core.read.DueRow
import io.github.overcuriousity.engram.core.read.Examples
import io.github.overcuriousity.engram.core.read.Status
import io.github.overcuriousity.engram.core.read.Hit
import io.github.overcuriousity.engram.core.read.SetAsideRow
import io.github.overcuriousity.engram.core.read.Reach
import io.github.overcuriousity.engram.core.read.Read
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import java.io.File

private typealias St = io.github.overcuriousity.engram.core.contained.Progress.State

/**
 * Pictures of the screens' parts, written to `build/pictures/`. Not
 * assertions: there is no device in the loop while this is being built, and a
 * layout has to be looked at by somebody. Skipped unless asked for, because a
 * test that only writes files has no business slowing the suite.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [35], qualifiers = "w411dp-h891dp-xxhdpi")
class PicturesTest {
    @get:Rule val compose = createComposeRule()

    private fun save(name: String) {
        if (System.getProperty("engram.pictures") == null) return
        val dir = File("build/pictures").apply { mkdirs() }
        val bmp = compose.onRoot().captureToImage().asAndroidBitmap()
        File(dir, "$name.png").outputStream().use { bmp.compress(Bitmap.CompressFormat.PNG, 100, it) }
    }

    /** Home's one box, with the verbs under it. */
    @Test fun theBox() {
        compose.setContent {
            EngramTheme {
                Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.background)) {
                    HomeBox(text = "", onText = {})
                }
            }
        }
        save("home-box")
    }

    @Test fun homeOnAPhone() = home("home-phone")

    @Test @Config(qualifiers = "w360dp-h780dp-xxhdpi") fun homeOnANarrowPhone() = home("home-narrow", ThemeMode.Dark)

    /** The tablet of the BOOX screenshots: 1000 dp wide, on paper. */
    @Test @Config(qualifiers = "w1000dp-h1300dp-hdpi") fun homeOnAPaperTablet() = home("home-paper-tablet", paper = true)

    private fun home(name: String, mode: ThemeMode = ThemeMode.Light, paper: Boolean = false) {
        val engram = io.github.overcuriousity.engram.core.Engram.get(androidx.test.core.app.ApplicationProvider.getApplicationContext())
        val soon = System.currentTimeMillis() / 1000 + 7_200
        fun row(id: String, title: String, named: Boolean, rule: String?) =
            DueRow(io.github.overcuriousity.engram.core.read.Moment(id, id, soon, rule, source = "read"), title, named)
        compose.setContent {
            EngramTheme(mode, paper) {
                Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.background)) {
                    HomeBox(text = "", onText = {})
                    BoxHint(Status(examples = Examples(remind = "remind me tomorrow about the dentist")), onExample = {})
                    val settled = Settled()
                    DueLine(engram, row("a", "Daily reminder at noon for the dog's tablet", true, "FREQ=DAILY"), settled, {})
                    DueLine(engram, row("b", "Read up on the Hough transform, then segmentation and alpha matting", false, null), settled, {})
                    SearchVerdictBar(SearchVerdict()) {}
                    TabBar(BAR, "search") {}
                }
            }
        }
        compose.onAllNodesWithText("Later")[0].performClick()
        save(name)
    }

    /** An artifact's text, as text: the note from the screenshot that used to show its asterisks. */
    @Test fun anArtifactRendered() {
        compose.setContent {
            EngramTheme {
                Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.background)) {
                    Decisions(
                        chunk = io.github.overcuriousity.engram.core.read.Chunk(id = "a", text = "", status = "active"),
                        decided = null, onReactivate = {}, onDelete = {}, onUndo = {}, onWinner = {},
                    )
                    Markdown(
                        "## Öffnungszeiten Wertstoffhof Bad Aibling\n\n**Adresse:** Thürhamer Straße 21a, 83043 Bad Aibling\n\n" +
                            "**Öffnungszeiten:**\n- Montag: geschlossen\n- Dienstag: 08:00–12:30 Uhr und 14:00–18:00 Uhr\n- Samstag: 08:00–13:00 Uhr\n\n" +
                            "**Quelle:** https://www.rathaus-bad-aibling.de/adresse/Wertstoffhof-address509",
                        Modifier.padding(16.dp, 8.dp),
                    )
                }
            }
        }
        save("artifact")
    }

    /** The answer from #129 whose formulas the phone used to show as source, in both themes. */
    @Test fun anAnswerWithFormulasLight() = formulas(ThemeMode.Light, "math-light")

    @Test fun anAnswerWithFormulasDark() = formulas(ThemeMode.Dark, "math-dark")

    @Test fun anAnswerWithFormulasOnPaper() = formulas(ThemeMode.Dark, "math-paper", paper = true)

    private fun formulas(mode: ThemeMode, name: String, paper: Boolean = false) {
        val answer = "Die Lernregel des Perzeptrons:\n\n" +
            "\$\$w_i \\leftarrow w_i + \\eta \\cdot c \\cdot [h(x) - c(x)]\$\$\n\n" +
            "- **Lernrate \$\\eta\$:** bestimmt die Schrittweite, mit \$0 < \\eta \\le 1\$.\n" +
            "- Für \$h(x) = c(x)\$ bleibt \$w_i\$ gleich; sonst wandert es um \$\\frac{\\eta}{2}\$ und mehr.\n\n" +
            "Ein Preis von 5$ und 10$ bleibt Text, und \$\\undefinedthing\$ zeigt seine Quelle."
        compose.setContent {
            EngramTheme(mode, paper) {
                // A surface, as every screen has, so the text takes the
                // theme's colour and the formulas are seen to follow it.
                androidx.compose.material3.Surface(Modifier.fillMaxWidth(), color = MaterialTheme.colorScheme.background) {
                    Markdown(answer, Modifier.padding(16.dp, 8.dp))
                }
            }
        }
        save(name)
    }

    @Test fun aResultList() = results(paper = false)

    /** The same list in Paper mode, for e-ink: black on white, no tint. */
    @Test fun aResultListOnPaper() = results(paper = true)

    private fun results(paper: Boolean) {
        val hits = listOf(
            Hit("a", title = "Qdrant payload filters", text = "Filters narrow a search before the vectors are compared, and a payload index is what makes that fast.", primed = true),
            Hit("b", title = "Kapitel 3", borrowedName = true, text = "Der Vorgang setzt voraus, dass das Journal noch steht und nicht rotiert wurde."),
            Hit("c", title = "Reindexing after a model change", text = "Every artifact is embedded again; the old vectors are kept until the new ones are complete.", dueIn = "in 2 h"),
            Hit("d", title = "Backup rotation", text = "Seven dailies, four weeklies.", pastCliff = true, modelWritten = true, originCount = 3),
            Hit("e", title = "Pay rent", text = "Pay rent by the third.", pastCliff = true, weak = true, retired = true),
        )
        compose.setContent {
            EngramTheme(paper = paper) {
                Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.background)) {
                    ReadFrame(ReadState(Read(hits, 1_000L, Reach.Unreachable, loading = false)) {}) { Rail(railOf(it)) {} }
                }
            }
        }
        save(if (paper) "results-unreachable-paper" else "results-unreachable")
    }

    @Test fun nothingClose() {
        val hits = listOf(Hit("a", title = "One", text = "x y z", weak = true), Hit("b", text = "an untitled passage that opens like this", weak = true))
        compose.setContent {
            EngramTheme { Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.background)) { Rail(railOf(hits)) {} } }
        }
        save("results-all-loose")
    }

    @Test fun theJournal() {
        val rows = listOf(
            SetAsideRow(
                kind = "merged", subjectId = "m1", artifactId = "m1",
                label = "Payload filtering, in one place", named = true,
                subtitle = "17 Sep 19:01",
                why = "written from 2 artifacts, which are still stored — undoing brings them back and retires this",
                beside = listOf(Beside("s1", "c1", "Payload filters 0", true), Beside("s2", "c1", "Payload filters 1", true)),
                caveat = "a source has since been deleted",
            ),
            SetAsideRow(
                kind = "hidden", subjectId = "h1", artifactId = "h1",
                label = "Superseded", named = true, subtitle = "17 Sep 19:01 · an older way of saying it",
                why = "near-identical to the one beside it, so it is kept out of results — still stored, still readable",
                beside = listOf(Beside("m1", "", "Payload filtering, in one place", true)),
            ),
        )
        compose.setContent {
            EngramTheme {
                Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.background)) {
                    Journal(rows, capped = false, onAction = { _, _ -> "row" }, onUndo = { true }, onOpen = {}, modifier = Modifier)
                }
            }
        }
        save("journal")
    }

    /** A new install's first screen. */
    @Test fun theChooser() = chooser(paper = false)

    /** On paper its two choices are outlined: white cards on white would not show. */
    @Test fun theChooserOnPaper() = chooser(paper = true)

    private fun chooser(paper: Boolean) {
        compose.setContent {
            EngramTheme(paper = paper) {
                Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.background)) { ModeChooser(true, "334 MB", {}, {}) }
            }
        }
        save(if (paper) "mode-chooser-paper" else "mode-chooser")
    }

    /** The pairing question on paper: outlined, since a white dialog on white has no edge on e-ink. */
    @Test fun thePairOfferOnPaper() {
        compose.setContent {
            EngramTheme(paper = true) {
                Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.background)) {
                    PairOffer(io.github.overcuriousity.engram.core.PairUri.parse("engram://pair?o=https://engram.example&c=x&v=1.0.0")!!, "http://127.0.0.1:8080", {}, {})
                }
            }
        }
        save("pair-offer-paper")
    }

    /** A model's row in each thing it can be, then the offer on Ask. */
    @Test fun modelsAndTheAskOffer() = models(paper = false)

    @Test fun modelsAndTheAskOfferOnPaper() = models(paper = true)

    private fun models(paper: Boolean) {
        val all = io.github.overcuriousity.engram.core.contained.ModelManifest.all
        val embed = all[0]; val ask = all[1]; val large = all[2]
        fun p(bytes: Long, of: Long, st: io.github.overcuriousity.engram.core.contained.Progress.State, e: String? = null) =
            io.github.overcuriousity.engram.core.contained.Progress(bytes, of, st, e)
        compose.setContent {
            EngramTheme(paper = paper) {
                Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.background).padding(16.dp)) {
                    ModelRow(embed, p(embed.bytes, embed.bytes, St.Done), true, {}, {}, {})
                    ModelRow(ask, p(512_000_000, ask.bytes, St.Running), false, {}, {}, {})
                    ModelRow(large, p(0, large.bytes, St.Waiting), false, {}, {}, {})
                    ModelRow(ask, p(0, ask.bytes, St.Failed, "Qwen3.5-2B did not verify"), false, {}, {}, {})
                    AskOfferPane({ ModelRow(ask, p(0, ask.bytes, St.Idle), false, {}, {}, {}); ModelRow(large, p(0, large.bytes, St.Idle), false, {}, {}, {}) }, {}, {})
                }
            }
        }
        save(if (paper) "models-and-ask-offer-paper" else "models-and-ask-offer")
    }

    /** The reminder editor under an artifact, open on #133's misread one-off, in light and dark. */
    @Test fun theReminderEditor() {
        var dark by mutableStateOf(false)
        compose.setContent {
            EngramTheme(if (dark) ThemeMode.Dark else ThemeMode.Light) {
                Column(Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.background).padding(8.dp)) {
                    ReminderEditor(
                        io.github.overcuriousity.engram.core.read.Reminder("m", 1_793_822_400, "Europe/Berlin", "FREQ=DAILY;INTERVAL=1;BYDAY=TU"),
                        onSave = { _, _, _ -> }, onRemove = {},
                    )
                }
            }
        }
        compose.onNodeWithText("reminder · custom").performClick()
        save("reminder-editor")
        dark = true
        compose.waitForIdle()
        save("reminder-editor-dark")
    }
}
