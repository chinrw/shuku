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

    @Test
    fun offlineBitmapSampleSizeEnforcesPixelAndEdgeCapsWithoutOverflow() {
        // Normal phone-sized page needs no downsampling.
        assertEquals(1, offlineBitmapSampleSize(1200, 1700, 1080, 2400))
        // Wide spreads exceeding 4 MiPx budget downsample by powers of two.
        val spreadSample = offlineBitmapSampleSize(4800, 3400, 1080, 2400)
        assertEquals(2, spreadSample)
        assertTrue((4800L / spreadSample) * (3400L / spreadSample) <= OFFLINE_BITMAP_MAX_PIXELS)
        val largeSpreadSample = offlineBitmapSampleSize(5000, 4000, 1080, 2400)
        assertEquals(4, largeSpreadSample)
        assertTrue((5000L / largeSpreadSample) * (4000L / largeSpreadSample) <= OFFLINE_BITMAP_MAX_PIXELS)

        // Small screen caps long edge to 2x viewport long edge.
        val tinyScreenSample = offlineBitmapSampleSize(1600, 1200, 100, 200)
        assertEquals(4, tinyScreenSample)
        assertTrue(1600L / tinyScreenSample <= 400L)

        // Zero, negative, and extreme Int.MAX_VALUE dimensions always terminate safely with power-of-2 >= 1.
        assertEquals(1, offlineBitmapSampleSize(0, 1000, 1080, 2400))
        assertEquals(1, offlineBitmapSampleSize(1000, -5, 1080, 2400))
        val zeroScreen = offlineBitmapSampleSize(2000, 3000, 0, 0)
        assertTrue(zeroScreen >= 1 && (zeroScreen and (zeroScreen - 1)) == 0)
        val huge = offlineBitmapSampleSize(Int.MAX_VALUE, Int.MAX_VALUE, 1080, 2400)
        assertTrue(huge >= 1 && (huge and (huge - 1)) == 0)
        assertTrue((Int.MAX_VALUE.toLong() / huge) * (Int.MAX_VALUE.toLong() / huge) <= OFFLINE_BITMAP_MAX_PIXELS)
    }

    @Test
    fun offlineBackActionFinishesFromDownloadOrShelfAndReturnsToShelfFromReader() {
        assertEquals(OfflineBackAction.FINISH_ACTIVITY, offlineBackAction(OfflineScreen.SHELF))
        assertEquals(OfflineBackAction.FINISH_ACTIVITY, offlineBackAction(OfflineScreen.DOWNLOAD))
        assertEquals(OfflineBackAction.SHOW_SHELF, offlineBackAction(OfflineScreen.READER))
    }
}
