package io.github.chinrw.shuku.pico

import org.junit.Assert.*
import org.junit.Test

class ReadingPreferencesTest {
    private val saved = mutableMapOf<String, String>()

    private fun reopen() = ReadingOptions(saved.toMap()) { key, value -> saved[key] = value }

    @Test fun defaultsDoNotWriteOrEnableRemoteProcessing() {
        val options = reopen()
        assertFalse(options.paired)
        assertTrue(options.rtl)
        assertEquals(TurnSide.Follow, options.direction)
        assertFalse(options.fitWidth)
        assertTrue(options.original)
        assertFalse(options.upscale)
        assertEquals(2, options.upscalePrefetch)
        assertEquals(TapMode.Directional, options.taps)
        assertEquals(0, options.rotation)
        assertFalse(options.dim)
        assertTrue(saved.isEmpty())
    }

    @Test fun changesSurviveRestartWithoutClosingThePanel() {
        reopen().apply {
            paired = true
            rtl = false
            direction = TurnSide.Left
            rotation = -90
            taps = TapMode.Minimal
            dim = true
            fitWidth = true
            original = false
            upscale = true
            upscalePrefetch = 5
        }
        val restored = reopen()
        assertTrue(restored.paired)
        assertFalse(restored.rtl)
        assertEquals(TurnSide.Left, restored.direction)
        assertTrue(restored.direction.forwardOnLeft(restored.rtl))
        assertEquals(-90, restored.rotation)
        assertEquals(TapMode.Minimal, restored.taps)
        assertTrue(restored.dim)
        assertTrue(restored.fitWidth)
        assertFalse(restored.original)
        assertTrue(restored.upscale)
        assertEquals(5, restored.upscalePrefetch)

        restored.rotation = 90
        restored.taps = TapMode.BothEdges
        restored.upscalePrefetch = 0
        restored.upscale = false
        val next = reopen()
        assertEquals(90, next.rotation)
        assertEquals(TapMode.BothEdges, next.taps)
        assertEquals(0, next.upscalePrefetch)
        assertFalse(next.upscale)
        assertTrue(next.paired)
    }

    @Test fun unsupportedValuesFallBackIndependently() {
        saved.putAll(mapOf("rotation" to "45", "direction" to "unknown", "rtl" to "false",
            "upscalePrefetch" to "50", "original" to "unrecognized", "dim" to "true"))
        val restored = reopen()
        assertEquals(0, restored.rotation)
        assertEquals(TurnSide.Follow, restored.direction)
        assertFalse(restored.rtl)
        assertEquals(2, restored.upscalePrefetch)
        assertTrue(restored.original)
        assertTrue(restored.dim)
    }
}
