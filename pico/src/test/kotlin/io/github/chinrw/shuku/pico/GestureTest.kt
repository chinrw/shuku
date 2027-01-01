package io.github.chinrw.shuku.pico

import org.junit.Assert.assertEquals
import org.junit.Test

class GestureTest {
    private fun release(
        x: Float, mode: TapMode = TapMode.Directional, controls: Boolean = true, left: Boolean = true,
        zoomed: Boolean = false, held: Long = 150, dragged: Boolean = false,
        dx: Float = 0f, dy: Float = 0f, edge: Float = 0.25f
    ) = releaseGesture(mode, controls, zoomed, held, dragged, dx, dy, 80f, x, edge, left)

    @Test fun edgesTurnImmediatelyEvenWithControlsOpen() {
        for (controls in listOf(true, false)) for (left in listOf(true, false)) {
            val next = if (left) 0.1f else 0.9f
            assertEquals(ReadingGesture.Next, release(next, controls = controls, left = left))
            assertEquals(ReadingGesture.Previous, release(1f - next, controls = controls, left = left))
            for (mode in listOf(TapMode.Directional, TapMode.BothEdges)) {
                assertEquals(ReadingGesture.Controls, release(0.5f, mode, controls, left))
                assertEquals(ReadingGesture.Controls, release(0.25f, mode, controls, left))
                assertEquals(ReadingGesture.Controls, release(0.75f, mode, controls, left))
            }
            for (x in listOf(0.1f, 0.9f)) {
                assertEquals(ReadingGesture.Next, release(x, TapMode.BothEdges, controls, left))
            }
        }
    }

    @Test fun preserveMinimalTapAndZoomPriority() {
        for (x in listOf(0.05f, 0.5f, 0.95f)) {
            assertEquals(ReadingGesture.Controls, release(x, TapMode.Minimal))
            assertEquals(ReadingGesture.Next, release(x, TapMode.Minimal, controls = false))
            for (mode in TapMode.entries) for (controls in listOf(true, false)) {
                assertEquals(ReadingGesture.Controls, release(x, mode, controls, zoomed = true))
                assertEquals(ReadingGesture.Magnify, release(x, mode, controls, held = HOLD_MS))
                assertEquals(ReadingGesture.None, release(x, mode, controls, dragged = true))
                assertEquals(ReadingGesture.None, release(x, mode, controls, dragged = true, dx = 180f, zoomed = true))
            }
        }
    }

    @Test fun horizontalDragDoesNotAlsoTapTheStartingEdge() {
        for (controls in listOf(true, false)) {
            assertEquals(ReadingGesture.Previous, release(0.1f, controls = controls, dragged = true, dx = -110f))
            assertEquals(ReadingGesture.None, release(0.1f, controls = controls, dragged = true, dx = 15f))
            assertEquals(ReadingGesture.None, release(0.1f, controls = controls, dragged = true, dx = 99f, dy = 90f))
        }
    }

    @Test fun narrowPaperHasReachableTurnZonesInsideBothMargins() {
        val paper = Paper(1600f, 800f, 0.5f)
        val edge = paper.tapEdge(portrait = true)
        assertEquals(ReadingGesture.Next, release(0.40f, edge = edge))
        assertEquals(ReadingGesture.Controls, release(0.50f, edge = edge))
        assertEquals(ReadingGesture.Previous, release(0.60f, edge = edge))
        assertEquals(0.25f, Paper(1200f, 800f, 1.5f).tapEdge(false), 0.0001f)
    }

    @Test fun minimalWidthFitScrollsFirstAndRevealsControlsOnlyOnAnOutwardPull() {
        val paper = Paper(1200f, 800f, 0.5f, fillWidth = true)
        val top = Viewport(y = 0f)
        val middle = paper.move(top, 0f, -800f)
        val bottom = paper.move(middle, 0f, -1000f)
        assertEquals(2400f, paper.fitHeight, 0.01f)
        assertEquals(0.5f, middle.y, 0.001f)
        assertEquals(true, paper.canToggleOnDrag(top, 180f))
        assertEquals(false, paper.canToggleOnDrag(top, -180f))
        assertEquals(false, paper.canToggleOnDrag(middle, -1200f))
        assertEquals(true, paper.canToggleOnDrag(bottom, -180f))
        assertEquals(true, Paper(1200f, 800f, 0.5f).canToggleOnDrag(top, -180f))
        assertEquals(bottom, paper.scale(bottom.copy(zoom = 2f), 1f))
    }

    @Test fun scrubResolvesTheOriginalPageToItsSpreadInEitherDirection() {
        val pages = List(8) { Page("", if (it == 3) 2400 else 1200, 1700) }
        for (paired in listOf(true, false)) {
            val groups = spreads(pages, paired)
            for (left in listOf(true, false)) {
                fun seek(f: Float) = groups[scrubSpread(if (left) 1f - f else f, groups, left)]
                assertEquals(groups.first(), seek(-1f))
                assertEquals(groups.last(), seek(2f))
                for (group in groups) {
                    for (page in group) assertEquals(group, seek((page + 0.5f) / pages.size))
                    assertEquals(group, seek((group.last + 1f) / pages.size))
                }
            }
        }
    }
}
