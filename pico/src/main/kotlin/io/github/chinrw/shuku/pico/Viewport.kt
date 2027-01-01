package io.github.chinrw.shuku.pico

import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.min

// Focus is a point in the spread, independent of window size and display density.
data class Viewport(val zoom: Float = 1f, val x: Float = 0.5f, val y: Float = 0.5f)

class Paper(val width: Float, val height: Float, aspect: Float, fillWidth: Boolean = false) {
    // Leave room for 4× zoom within Compose's packed height constraints.
    val fitHeight = min(if (fillWidth) 8191f else height, width / aspect)
    val fitWidth = min(width, fitHeight * aspect)

    // A page-scroll gesture cannot also toggle the dock. Pull again from a boundary.
    fun canToggleOnDrag(view: Viewport, dy: Float) =
        move(view, 0f, dy).y == clamp(view).y

    // On a wide window, put the turn targets on the paper as well as in its margins.
    fun tapEdge(portrait: Boolean): Float {
        val base = if (portrait) 0.36f else 0.25f
        return (0.5f - 0.25f * fitWidth / width).coerceIn(base, 0.44f)
    }

    private fun bound(focus: Float, span: Float, window: Float): Float {
        val margin = min(0.5f, window / (2 * span))
        return focus.coerceIn(margin, 1f - margin)
    }

    fun clamp(view: Viewport) = Viewport(view.zoom,
        bound(view.x, fitWidth * view.zoom, width),
        bound(view.y, fitHeight * view.zoom, height))

    fun move(view: Viewport, dx: Float, dy: Float): Viewport {
        val focus = clamp(view)
        return clamp(Viewport(view.zoom, focus.x - dx / (fitWidth * view.zoom),
            focus.y - dy / (fitHeight * view.zoom)))
    }

    fun scale(view: Viewport, zoom: Float, x: Float = width / 2, y: Float = height / 2): Viewport {
        if (!zoom.isFinite() || zoom <= 0f) return view
        val next = zoom.coerceIn(1f, 4f)
        if (next == 1f) return clamp(Viewport(y = view.y))
        val focus = clamp(view)
        val delta = 1 / view.zoom - 1 / next
        return clamp(Viewport(next, focus.x + (x - width / 2) * delta / fitWidth,
            focus.y + (y - height / 2) * delta / fitHeight))
    }
}

// A single release can advance at most one spread. Drag the paper towards the
// trailing edge to advance; an edge tap uses the opposite side.
fun swipe(dx: Float, dy: Float, threshold: Float, forwardLeft: Boolean): Int = when {
    abs(dx) < threshold || abs(dx) < abs(dy) * 1.5f -> 0
    (dx > 0) == forwardLeft -> 1
    else -> -1
}

fun edgeTap(x: Float, edge: Float, forwardLeft: Boolean, relaxed: Boolean): Int = when {
    x in edge..(1f - edge) -> 0
    relaxed || (x < edge) == forwardLeft -> 1
    else -> -1
}

// The meter represents original pages, not a count of spreads. Its filled edge
// maps to the last page of the visible spread in either reading direction.
fun scrubSpread(x: Float, groups: List<IntRange>, forwardLeft: Boolean): Int {
    val count = groups.last().last + 1
    val fraction = if (forwardLeft) 1f - x else x
    val page = ceil(fraction * count).toInt().coerceIn(1, count) - 1
    return groups.indexOfFirst { page in it }
}

// Keep small type at source resolution within a bounded per-scan decode budget.
fun Page.decodeSize(): Pair<Int, Int> {
    val ratio = minOf(1.0, 6144.0 / maxOf(width, height),
        kotlin.math.sqrt(12_000_000.0 / (width.toDouble() * height)))
    return maxOf(1, (width * ratio).toInt()) to maxOf(1, (height * ratio).toInt())
}

enum class TapMode { Directional, BothEdges, Minimal }

const val HOLD_MS = 550L

// Decide only on release. A drag that returns to its starting point is still a drag.
enum class ReadingGesture { None, Next, Previous, Controls, Magnify }

fun releaseGesture(
    mode: TapMode, controls: Boolean, zoomed: Boolean, heldMs: Long,
    dragged: Boolean, dx: Float, dy: Float, threshold: Float,
    x: Float, edge: Float, forwardLeft: Boolean
): ReadingGesture {
    if (dragged) {
        if (zoomed) return ReadingGesture.None
        if (mode == TapMode.Minimal && abs(dy) >= threshold && abs(dy) >= 1.5f * abs(dx)) {
            return ReadingGesture.Controls
        }
        return when (swipe(dx, dy, threshold, forwardLeft)) {
            1 -> ReadingGesture.Next
            -1 -> ReadingGesture.Previous
            else -> ReadingGesture.None
        }
    }
    if (heldMs >= HOLD_MS) return ReadingGesture.Magnify
    if (zoomed) return ReadingGesture.Controls
    if (mode == TapMode.Minimal) {
        return if (controls) ReadingGesture.Controls else ReadingGesture.Next
    }
    return when (edgeTap(x, edge, forwardLeft, mode == TapMode.BothEdges)) {
        1 -> ReadingGesture.Next
        -1 -> ReadingGesture.Previous
        else -> ReadingGesture.Controls
    }
}
