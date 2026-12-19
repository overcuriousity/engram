package io.github.overcuriousity.engram.ui

import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Modifier
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.channelFlow
import kotlinx.coroutines.launch

/**
 * A stream drawn at most once per [intervalMs]: the first value at once, a
 * [boundary] at once, anything between held and drawn when the interval is up,
 * and the last value always. On e-ink every redraw is a flash.
 */
fun <T> Flow<T>.paced(
    intervalMs: Long,
    now: () -> Long = { System.nanoTime() / 1_000_000 },
    boundary: (T) -> Boolean,
): Flow<T> = channelFlow {
    // Typed T, not T?: T may itself be nullable, and null is then a value to draw.
    @Suppress("UNCHECKED_CAST")
    var held: T = null as T
    var holding = false
    var lastAt = Long.MIN_VALUE / 2
    var flush: Job? = null
    collect { v ->
        val t = now()
        if (boundary(v) || t - lastAt >= intervalMs) {
            flush?.cancel()
            holding = false
            send(v)
            lastAt = t
        } else {
            held = v
            holding = true
            if (flush?.isActive != true) {
                flush = launch {
                    delay(lastAt + intervalMs - t)
                    if (holding) {
                        holding = false
                        send(held)
                        lastAt = now()
                    }
                }
            }
        }
    }
    flush?.cancel()
    if (holding) send(held)
}

/** [value] as drawn: on paper at most once per [intervalMs], elsewhere as it comes. */
@Composable
fun <T> pacedValue(value: T, intervalMs: Long): T {
    if (!LocalPaper.current) return value
    val latest by rememberUpdatedState(value)
    val drawn = remember { snapshotFlow { latest }.paced(intervalMs) { false } }
    return drawn.collectAsState(value).value
}

/** Something is being fetched or written. On paper a word, not a bar that moves. */
@Composable
fun Working(modifier: Modifier = Modifier) {
    if (LocalPaper.current) {
        Text("Working…", modifier, style = MaterialTheme.typography.bodySmall, color = muted())
    } else {
        LinearProgressIndicator(modifier)
    }
}
