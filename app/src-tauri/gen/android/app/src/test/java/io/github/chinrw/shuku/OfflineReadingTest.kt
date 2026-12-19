package io.github.chinrw.shuku

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class OfflineReadingTest {
    @Test
    fun splitThresholdSkipsSlightlyWideSinglePagesAndSplitsRealSpreads() {
        assertFalse(isSplittableSpread(1200, 1700))
        assertFalse(isSplittableSpread(1000, 1000))
        assertFalse(isSplittableSpread(1150, 1000))
        assertFalse(isSplittableSpread(1199, 1000))
        assertFalse(isSplittableSpread(1200, 0))
        assertFalse(isSplittableSpread(0, 1000))

        assertTrue(isSplittableSpread(1200, 1000))
        assertTrue(isSplittableSpread(2240, 1760))
        assertTrue(isSplittableSpread(2400, 1700))
        assertTrue(isSplittableSpread(800, 400))
    }

    @Test
    fun bookDirectionAndTurnDirectionResolveIndependentlyWithPerBookOverrides() {
        val deviceDefaults = OfflineDeviceDefaults(
            bookDirection = ReadingDirection.RTL,
            turnDirection = TurnDirection.LTR,
            splitWide = true,
        )
        val manga = resolveOfflineSettings(deviceDefaults, OfflineBookOverrides())
        assertEquals(ReadingDirection.RTL, manga.bookDirection)
        assertEquals(ReadingDirection.LTR, manga.turnDirection)
        assertTrue(manga.splitWide)

        val westernOverride = resolveOfflineSettings(
            deviceDefaults,
            OfflineBookOverrides(bookDirection = ReadingDirection.LTR, splitWide = false),
        )
        assertEquals(ReadingDirection.LTR, westernOverride.bookDirection)
        assertEquals(ReadingDirection.LTR, westernOverride.turnDirection)
        assertFalse(westernOverride.splitWide)

        val followDefaults = OfflineDeviceDefaults(
            bookDirection = ReadingDirection.RTL,
            turnDirection = TurnDirection.FOLLOW,
            splitWide = true,
        )
        val followOverride = resolveOfflineSettings(
            followDefaults,
            OfflineBookOverrides(bookDirection = ReadingDirection.LTR),
        )
        assertEquals(ReadingDirection.LTR, followOverride.bookDirection)
        assertEquals(ReadingDirection.LTR, followOverride.turnDirection)
    }

    @Test
    fun legacyRtlKeyMigratesExplicitLtrWithoutPinningDefaultRtl() {
        assertNull(resolveBookDirectionOverride(null, null))
        assertNull(resolveBookDirectionOverride(null, true))
        assertEquals(ReadingDirection.LTR, resolveBookDirectionOverride(null, false))
        assertEquals(ReadingDirection.RTL, resolveBookDirectionOverride("rtl", false))
        assertEquals(ReadingDirection.LTR, resolveBookDirectionOverride("ltr", true))
        assertNull(resolveBookDirectionOverride("invalid", true))
        assertEquals(ReadingDirection.LTR, resolveBookDirectionOverride("invalid", false))
    }

    @Test
    fun offlinePageHalfRespectsThresholdSplitSettingWholeOverrideAndBookDirection() {
        assertNull(offlinePageHalf(1150, 1000, portrait = true, splitEnabled = true, wholePageOverride = false, ReadingDirection.RTL, false))
        assertNull(offlinePageHalf(2400, 1700, portrait = false, splitEnabled = true, wholePageOverride = false, ReadingDirection.RTL, false))
        assertNull(offlinePageHalf(2400, 1700, portrait = true, splitEnabled = false, wholePageOverride = false, ReadingDirection.RTL, false))
        assertNull(offlinePageHalf(2400, 1700, portrait = true, splitEnabled = true, wholePageOverride = true, ReadingDirection.RTL, false))

        assertEquals(
            SplitHalf.RIGHT,
            offlinePageHalf(2400, 1700, portrait = true, splitEnabled = true, wholePageOverride = false, ReadingDirection.RTL, false),
        )
        assertEquals(
            SplitHalf.LEFT,
            offlinePageHalf(2400, 1700, portrait = true, splitEnabled = true, wholePageOverride = false, ReadingDirection.RTL, true),
        )
        assertEquals(
            SplitHalf.LEFT,
            offlinePageHalf(2400, 1700, portrait = true, splitEnabled = true, wholePageOverride = false, ReadingDirection.LTR, false),
        )
        assertEquals(
            SplitHalf.RIGHT,
            offlinePageHalf(2400, 1700, portrait = true, splitEnabled = true, wholePageOverride = false, ReadingDirection.LTR, true),
        )
    }

    @Test
    fun stepOfflinePageHandlesSplitHalvesWholePageOverrideAndDisabledSplit() {
        // Advancing across a split page reads the second half before turning.
        assertEquals(
            OfflinePagePosition(1, true),
            stepOfflinePage(1, 3, currentSplit = true, secondHalf = false, delta = 1, portrait = true, splitEnabled = true),
        )
        assertEquals(
            OfflinePagePosition(2, false),
            stepOfflinePage(1, 3, currentSplit = true, secondHalf = true, delta = 1, portrait = true, splitEnabled = true),
        )
        // Going backwards in portrait split mode requests the second half of the previous page.
        assertEquals(
            OfflinePagePosition(1, true),
            stepOfflinePage(2, 3, currentSplit = false, secondHalf = false, delta = -1, portrait = true, splitEnabled = true),
        )
        // Stepping back from second half returns to first half of the same page.
        assertEquals(
            OfflinePagePosition(1, false),
            stepOfflinePage(1, 3, currentSplit = true, secondHalf = true, delta = -1, portrait = true, splitEnabled = true),
        )
        // Temporary whole-page view (currentSplit = false) skips straight to the next page.
        assertEquals(
            OfflinePagePosition(2, false),
            stepOfflinePage(1, 3, currentSplit = false, secondHalf = false, delta = 1, portrait = true, splitEnabled = true),
        )
        // When split is disabled, stepping backwards never asks for secondHalf.
        assertEquals(
            OfflinePagePosition(1, false),
            stepOfflinePage(2, 3, currentSplit = false, secondHalf = false, delta = -1, portrait = true, splitEnabled = false),
        )
        // Boundaries stay clamped cleanly.
        assertNull(stepOfflinePage(0, 3, currentSplit = true, secondHalf = false, delta = -1, portrait = true, splitEnabled = true))
        assertNull(stepOfflinePage(2, 3, currentSplit = true, secondHalf = true, delta = 1, portrait = true, splitEnabled = true))
        assertEquals(
            OfflinePagePosition(2, true),
            stepOfflinePage(2, 3, currentSplit = true, secondHalf = false, delta = 1, portrait = true, splitEnabled = true),
        )
    }
}
