package io.github.overcuriousity.engram.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.RowScope
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonColors
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp

/**
 * The manifest's default button: elevated fill and a border. Everything that
 * does something is one of these, a [PrimaryButton] or a chip; a word alone
 * does not say it can be pressed. [danger] is its red variant.
 */
@Composable
fun ActionButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    danger: Boolean = false,
    content: @Composable RowScope.() -> Unit,
) {
    val scheme = MaterialTheme.colorScheme
    val text = if (danger) scheme.error else scheme.onBackground
    BoxedButton(
        onClick, modifier, enabled,
        fill = scheme.surfaceVariant, text = text, border = if (danger) scheme.error else strongBorder(),
        // Paper cannot show a translucent word: a disabled one is a grey that still reads.
        fillOff = scheme.surfaceVariant, textOff = if (LocalPaper.current) muted() else text.copy(alpha = 0.4f),
        content = content,
    )
}

/** The accent fill, for the one thing a view is for. At most one per view. */
@Composable
fun PrimaryButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    content: @Composable RowScope.() -> Unit,
) {
    val scheme = MaterialTheme.colorScheme
    BoxedButton(
        onClick, modifier, enabled,
        fill = scheme.primary, text = scheme.onPrimary, border = scheme.primary,
        fillOff = if (LocalPaper.current) scheme.surfaceContainer else scheme.surfaceContainerHigh,
        textOff = if (LocalPaper.current) muted() else scheme.onSurfaceVariant,
        content = content,
    )
}

/** One of a few answers. The chosen one is tinted and takes the accent's edge. */
@Composable
fun ChoiceChip(selected: Boolean, onClick: () -> Unit, enabled: Boolean = true, label: @Composable () -> Unit) {
    val scheme = MaterialTheme.colorScheme
    FilterChip(
        selected = selected,
        onClick = onClick,
        enabled = enabled,
        label = label,
        shape = MaterialTheme.shapes.medium,
        colors = FilterChipDefaults.filterChipColors(
            containerColor = scheme.surfaceVariant, labelColor = scheme.onBackground,
            disabledContainerColor = scheme.surfaceVariant, disabledLabelColor = if (LocalPaper.current) muted() else scheme.onBackground.copy(alpha = 0.4f),
            selectedContainerColor = scheme.primaryContainer, selectedLabelColor = scheme.onBackground,
        ),
        border = when {
            !enabled -> BorderStroke(1.dp, scheme.outlineVariant)
            selected -> BorderStroke(2.dp, scheme.primary)
            else -> BorderStroke(1.dp, strongBorder())
        },
    )
}

/** Material keeps a 48 dp touch target around the 40 dp box. */
@Composable
private fun BoxedButton(
    onClick: () -> Unit,
    modifier: Modifier,
    enabled: Boolean,
    fill: Color,
    text: Color,
    border: Color,
    fillOff: Color,
    textOff: Color,
    content: @Composable RowScope.() -> Unit,
) = Button(
    onClick = onClick,
    modifier = modifier,
    enabled = enabled,
    shape = MaterialTheme.shapes.medium,
    colors = ButtonColors(containerColor = fill, contentColor = text, disabledContainerColor = fillOff, disabledContentColor = textOff),
    elevation = ButtonDefaults.buttonElevation(0.dp, 0.dp, 0.dp, 0.dp, 0.dp),
    border = BorderStroke(1.dp, if (enabled) border else MaterialTheme.colorScheme.outlineVariant),
    contentPadding = PaddingValues(horizontal = 14.dp, vertical = 8.dp),
    content = content,
)
