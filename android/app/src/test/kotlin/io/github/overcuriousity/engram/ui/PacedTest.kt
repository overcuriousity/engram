package io.github.overcuriousity.engram.ui

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.toList
import kotlinx.coroutines.test.currentTime
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test

/** On e-ink every redraw flashes: a stream is drawn at most every so often, at its boundaries, and at its end. */
@OptIn(ExperimentalCoroutinesApi::class)
class PacedTest {
    /** One value every [gap] ms, then the stream ends. */
    private fun ticks(n: Int, gap: Long) = flow { for (i in 1..n) { delay(gap); emit(i) } }

    @Test fun aFastStreamIsDrawnAboutOncePerIntervalAndAlwaysAtItsEnd() = runTest {
        ticks(30, 100).paced(700, now = { currentTime }) { false }.toList().let { out ->
            // 30 values over 3 s: the first, about one per 700 ms after it, and the last.
            assertEquals(1, out.first())
            assertEquals(30, out.last())
            assertEquals(out.distinct(), out)
            assert(out.size in 5..7) { "drawn ${out.size} times: $out" }
        }
    }

    @Test fun aValueHeldBackIsDrawnWhenTheStreamPausesRatherThanWaitingForTheNext() = runTest {
        val times = mutableListOf<Pair<Int, Long>>()
        val src = flow { emit(1); delay(100); emit(2); delay(5_000); emit(3) }
        src.paced(700, now = { currentTime }) { false }.collect { times += it to currentTime }
        assertEquals(listOf(1 to 0L, 2 to 700L, 3 to 5_100L), times)
    }

    @Test fun aBoundaryIsDrawnAtOnce() = runTest {
        val times = mutableListOf<Pair<Int, Long>>()
        val src = flow { emit(1); delay(100); emit(2); delay(100); emit(10) }
        src.paced(700, now = { currentTime }) { it >= 10 }.collect { times += it to currentTime }
        assertEquals(listOf(1 to 0L, 10 to 200L), times)
    }

    @Test fun aSlowStreamPassesUnchanged() = runTest {
        assertEquals((1..5).toList(), ticks(5, 1_000).paced(700, now = { currentTime }) { false }.toList())
    }
}
