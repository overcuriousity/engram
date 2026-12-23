package io.github.overcuriousity.engram.ui

import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.border
import androidx.compose.material3.AlertDialogDefaults
import androidx.compose.foundation.IndicationNodeFactory
import androidx.compose.foundation.LocalIndication
import androidx.compose.foundation.LocalOverscrollFactory
import androidx.compose.foundation.interaction.InteractionSource
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.LocalRippleConfiguration
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.node.DelegatableNode
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Shapes
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import io.github.overcuriousity.engram.R

/** assets/css/00-tokens.css, copied — not approximated. */
object EngramColors {
    val light = lightColorScheme(
        background = Color(0xFFF8F6F1), surface = Color(0xFFF2F0EA), surfaceVariant = Color(0xFFFFFFFF),
        surfaceContainer = Color(0xFFECE9E2), surfaceContainerHigh = Color(0xFFE2DED3),
        onBackground = Color(0xFF2D2D2D), onSurface = Color(0xFF2D2D2D), onSurfaceVariant = Color(0xFF5A5A5A),
        outline = Color(0xFFDDD8CC), outlineVariant = Color(0xFFEAE7DE),
        primary = Color(0xFF386889), onPrimary = Color(0xFFFFFFFF), primaryContainer = Color(0x1A386889),
        error = Color(0xFFB3382C), tertiary = Color(0xFF2B7048), secondary = Color(0xFF845B16),
    )
    val dark = darkColorScheme(
        background = Color(0xFF0E1015), surface = Color(0xFF14171D), surfaceVariant = Color(0xFF1B1E26),
        surfaceContainer = Color(0xFF262A34), surfaceContainerHigh = Color(0xFF2D3140),
        onBackground = Color(0xFFE2E4EC), onSurface = Color(0xFFE2E4EC), onSurfaceVariant = Color(0xFF9599B0),
        outline = Color(0xFF232636), outlineVariant = Color(0xFF191C26),
        primary = Color(0xFF5AA8B0), onPrimary = Color(0xFF0E1015), primaryContainer = Color(0x265AA8B0),
        error = Color(0xFFE77676), tertiary = Color(0xFF4CAF7D), secondary = Color(0xFFE8A839),
    )

    /** `--color-fg-muted`, `--color-due` and `--color-border-strong`, which Material has no slot for. */
    val mutedLight = Color(0xFF6C6C65)
    val mutedDark = Color(0xFF8185A3)
    val dueLight = Color(0xFFA15A1A)
    val dueDark = Color(0xFFE0A060)
    val strongLight = Color(0xFFC9C3B4)
    val strongDark = Color(0xFF2E3244)

    // Paper: e-ink shows a few greys and no hue, and a translucent fill not at
    // all. Every colour is opaque, text is black or a grey at 7:1 or better,
    // and a state is carried by a word, a weight or a border rather than a tint.
    private val ink = Color(0xFF000000)
    private val paperWhite = Color(0xFFFFFFFF)
    private val graphite = Color(0xFF333333)
    private val shade = Color(0xFFD9D9D9)
    private val tint = Color(0xFFEEEEEE)
    val paper = lightColorScheme(
        primary = ink, onPrimary = paperWhite, primaryContainer = shade, onPrimaryContainer = ink, inversePrimary = paperWhite,
        secondary = graphite, onSecondary = paperWhite, secondaryContainer = shade, onSecondaryContainer = ink,
        tertiary = graphite, onTertiary = paperWhite, tertiaryContainer = shade, onTertiaryContainer = ink,
        background = paperWhite, onBackground = ink, surface = paperWhite, onSurface = ink,
        surfaceVariant = paperWhite, onSurfaceVariant = graphite, surfaceTint = paperWhite,
        inverseSurface = ink, inverseOnSurface = paperWhite,
        error = ink, onError = paperWhite, errorContainer = shade, onErrorContainer = ink,
        outline = ink, outlineVariant = Color(0xFF808080), scrim = ink,
        surfaceBright = paperWhite, surfaceDim = shade,
        surfaceContainerLowest = paperWhite, surfaceContainerLow = paperWhite, surfaceContainer = tint,
        surfaceContainerHigh = paperWhite, surfaceContainerHighest = shade,
    )
    val mutedPaper = Color(0xFF4D4D4D)
    val duePaper = ink

    /** Every slot of [paper] by name, for the test that none is translucent. */
    internal fun paperSlots(): Map<String, Color> = with(paper) {
        mapOf(
            "primary" to primary, "onPrimary" to onPrimary, "primaryContainer" to primaryContainer, "onPrimaryContainer" to onPrimaryContainer,
            "inversePrimary" to inversePrimary, "secondary" to secondary, "onSecondary" to onSecondary,
            "secondaryContainer" to secondaryContainer, "onSecondaryContainer" to onSecondaryContainer,
            "tertiary" to tertiary, "onTertiary" to onTertiary, "tertiaryContainer" to tertiaryContainer, "onTertiaryContainer" to onTertiaryContainer,
            "background" to background, "onBackground" to onBackground, "surface" to surface, "onSurface" to onSurface,
            "surfaceVariant" to surfaceVariant, "onSurfaceVariant" to onSurfaceVariant, "surfaceTint" to surfaceTint,
            "inverseSurface" to inverseSurface, "inverseOnSurface" to inverseOnSurface,
            "error" to error, "onError" to onError, "errorContainer" to errorContainer, "onErrorContainer" to onErrorContainer,
            "outline" to outline, "outlineVariant" to outlineVariant, "scrim" to scrim,
            "surfaceBright" to surfaceBright, "surfaceDim" to surfaceDim, "surfaceContainerLowest" to surfaceContainerLowest,
            "surfaceContainerLow" to surfaceContainerLow, "surfaceContainer" to surfaceContainer,
            "surfaceContainerHigh" to surfaceContainerHigh, "surfaceContainerHighest" to surfaceContainerHighest,
        )
    }
}

val Atkinson = FontFamily(
    Font(R.font.atkinson_next_400, FontWeight.Normal),
    Font(R.font.atkinson_next_500, FontWeight.Medium),
    Font(R.font.atkinson_next_600, FontWeight.SemiBold),
)
val Mono = FontFamily(Font(R.font.jetbrains_mono_400, FontWeight.Normal))

/**
 * The tokens' roles, each a step larger than on the web: a phone and a tablet
 * are held further off than their pixels suggest. Micro, dense, ui, prose,
 * section, page, mono, and the words on buttons.
 */
val EngramType = Typography(
    labelSmall = TextStyle(fontFamily = Atkinson, fontSize = 14.sp),
    bodySmall = TextStyle(fontFamily = Atkinson, fontSize = 15.sp),
    bodyMedium = TextStyle(fontFamily = Atkinson, fontSize = 16.sp),
    bodyLarge = TextStyle(fontFamily = Atkinson, fontSize = 18.sp),
    titleMedium = TextStyle(fontFamily = Atkinson, fontSize = 20.sp, fontWeight = FontWeight.Medium),
    titleLarge = TextStyle(fontFamily = Atkinson, fontSize = 24.sp, fontWeight = FontWeight.SemiBold),
    labelMedium = TextStyle(fontFamily = Mono, fontSize = 15.sp),
    labelLarge = TextStyle(fontFamily = Atkinson, fontSize = 16.sp, fontWeight = FontWeight.Medium),
)

private fun TextStyle.larger() = copy(fontSize = (fontSize.value + 2).sp)

/** Paper's type: every size 2 sp larger, since thin strokes break up on e-ink. */
val PaperType = EngramType.copy(
    labelSmall = EngramType.labelSmall.larger(),
    bodySmall = EngramType.bodySmall.larger(),
    bodyMedium = EngramType.bodyMedium.larger(),
    bodyLarge = EngramType.bodyLarge.larger(),
    titleMedium = EngramType.titleMedium.larger(),
    titleLarge = EngramType.titleLarge.larger(),
    labelMedium = EngramType.labelMedium.larger(),
    labelLarge = EngramType.labelLarge.larger(),
)

val EngramShapes = Shapes(
    small = RoundedCornerShape(3.dp),
    medium = RoundedCornerShape(6.dp),
    large = RoundedCornerShape(6.dp),
)

/** Whether the scheme in force is the dark one — the chosen theme, not the system's. */
@Composable
private fun isDark(): Boolean = MaterialTheme.colorScheme.background == EngramColors.dark.background

@Composable
fun muted(): Color = when {
    LocalPaper.current -> EngramColors.mutedPaper
    isDark() -> EngramColors.mutedDark
    else -> EngramColors.mutedLight
}

@Composable
fun due(): Color = when {
    LocalPaper.current -> EngramColors.duePaper
    isDark() -> EngramColors.dueDark
    else -> EngramColors.dueLight
}

/** The edge of a control, a step stronger than a card's. */
@Composable
fun strongBorder(): Color = when {
    LocalPaper.current -> MaterialTheme.colorScheme.outline
    isDark() -> EngramColors.strongDark
    else -> EngramColors.strongLight
}

/** Whether Paper mode is in force: the screens ask it where they would otherwise move or tint. */
val LocalPaper = staticCompositionLocalOf { false }

/** On paper a card is white on white, so it takes an outline; elsewhere its fill sets it apart. */
@Composable
fun cardBorder(): BorderStroke? = if (LocalPaper.current) BorderStroke(1.dp, MaterialTheme.colorScheme.outline) else null

/** On paper a dialog is white on white and the dim behind it may not show: it takes an outline, as BOOX's own do. */
@Composable
fun Modifier.dialogEdge(): Modifier =
    if (LocalPaper.current) border(1.dp, MaterialTheme.colorScheme.outline, AlertDialogDefaults.shape) else this

/** No ripple, no pressed shade: each would be a redraw, and e-ink flashes for every one. */
private object NoIndication : IndicationNodeFactory {
    override fun create(interactionSource: InteractionSource): DelegatableNode = object : Modifier.Node() {}
    override fun equals(other: Any?) = other === this
    override fun hashCode() = 0
}

/** The web's toggle: follow the system, or one of the two on purpose. */
enum class ThemeMode { System, Light, Dark }

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun EngramTheme(mode: ThemeMode = ThemeMode.System, paper: Boolean = false, content: @Composable () -> Unit) {
    // Paper is always light: e-ink has no dark that is not also slower to read.
    val dark = !paper && when (mode) {
        ThemeMode.System -> isSystemInDarkTheme()
        ThemeMode.Light -> false
        ThemeMode.Dark -> true
    }
    // The bars' icons follow the system unless told, and a light app on a dark
    // phone then has white icons on its light background.
    val activity = androidx.activity.compose.LocalActivity.current as? androidx.activity.ComponentActivity
    androidx.compose.runtime.LaunchedEffect(dark) {
        val style = androidx.activity.SystemBarStyle.auto(android.graphics.Color.TRANSPARENT, android.graphics.Color.TRANSPARENT) { dark }
        activity?.enableEdgeToEdge(style, style)
    }
    MaterialTheme(
        colorScheme = when {
            paper -> EngramColors.paper
            dark -> EngramColors.dark
            else -> EngramColors.light
        },
        typography = if (paper) PaperType else EngramType,
        shapes = EngramShapes,
    ) {
        if (paper) {
            CompositionLocalProvider(
                LocalPaper provides true,
                LocalRippleConfiguration provides null,
                LocalIndication provides NoIndication,
                LocalOverscrollFactory provides null,
                content = content,
            )
        } else {
            content()
        }
    }
}
