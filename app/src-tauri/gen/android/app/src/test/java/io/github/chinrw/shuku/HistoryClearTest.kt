package io.github.chinrw.shuku

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class HistoryClearTest {
    @Test
    fun normalizeHttpOriginNormalizesPortsCaseIpv6AndRejectsNonHttp() {
        assertEquals("http://nas.local", normalizeHttpOrigin("HTTP://NAS.LOCAL:80/a/1?x=1"))
        assertEquals("https://nas.example.ts.net", normalizeHttpOrigin("https://NAS.Example.ts.net:443/"))
        assertEquals("http://192.168.1.10:3002", normalizeHttpOrigin("http://192.168.1.10:3002/s/5"))
        assertEquals("http://[::1]:3002", normalizeHttpOrigin("http://[::1]:3002/a/1"))
        assertEquals("http://nas:3002", normalizeHttpOrigin("http://nas:3002/search?q=a b"))

        assertNull(normalizeHttpOrigin(null))
        assertNull(normalizeHttpOrigin(""))
        assertNull(normalizeHttpOrigin("file:///etc/passwd"))
        assertNull(normalizeHttpOrigin("javascript:alert(1)"))
        assertNull(normalizeHttpOrigin("tauri://localhost/index.html"))
        assertNull(normalizeHttpOrigin("not a url"))
    }

    @Test
    fun launcherBackBounceBeforeReachingTargetKeepsHistoryClearArmed() {
        val controller = HistoryClearController()
        assertNotNull(controller.arm("http://nas:3002"))
        assertEquals("http://nas:3002", controller.armedOrigin)

        // Settling leaveForm() history.back() on LAUNCHER_ORIGIN must NOT disarm before target commits.
        assertEquals(
            HistoryClearAction.KeepArmed,
            controller.onHistoryChanged(
                currentUrl = "$LAUNCHER_ORIGIN/index.html",
                previousUrl = null,
                currentIndex = 0,
            ),
        )
        assertEquals("http://nas:3002", controller.armedOrigin)

        // Target server initial entry commits -> begins probing with monotonic token.
        val action = controller.onHistoryChanged(
            currentUrl = "http://nas:3002/?_shuku_open=123",
            previousUrl = "$LAUNCHER_ORIGIN/index.html",
            currentIndex = 1,
        )
        assertTrue(action is HistoryClearAction.StartProbing)
        val probing = action as HistoryClearAction.StartProbing
        assertEquals("http://nas:3002", probing.targetOrigin)

        // Not hydrated yet -> continue probing.
        assertEquals(
            ProbeDecision.CONTINUE,
            controller.onProbeResult(
                token = probing.token,
                ready = false,
                currentUrl = "http://nas:3002/",
                previousUrl = "$LAUNCHER_ORIGIN/index.html",
                currentIndex = 1,
            ),
        )

        // Shuku UI ready -> clear history and disarm cleanly.
        assertEquals(
            ProbeDecision.CLEAR_HISTORY,
            controller.onProbeResult(
                token = probing.token,
                ready = true,
                currentUrl = "http://nas:3002/",
                previousUrl = "$LAUNCHER_ORIGIN/index.html",
                currentIndex = 1,
            ),
        )
        assertNull(controller.armedOrigin)

        // Duplicate/late callback with old token is ignored.
        assertEquals(
            ProbeDecision.IGNORE,
            controller.onProbeResult(
                token = probing.token,
                ready = true,
                currentUrl = "http://nas:3002/",
                previousUrl = "$LAUNCHER_ORIGIN/index.html",
                currentIndex = 1,
            ),
        )
    }

    @Test
    fun returningToLauncherAfterReachingTargetOrNavigatingDeeperDisarms() {
        val controller = HistoryClearController()

        // 1. User reaches target (e.g. 503 error page) and presses Back to launcher -> disarm.
        controller.arm("http://nas:3002")
        val started = controller.onHistoryChanged(
            currentUrl = "http://nas:3002/",
            previousUrl = "$LAUNCHER_ORIGIN/index.html",
            currentIndex = 1,
        ) as HistoryClearAction.StartProbing
        assertEquals(
            HistoryClearAction.Disarm,
            controller.onHistoryChanged(
                currentUrl = "$LAUNCHER_ORIGIN/index.html",
                previousUrl = null,
                currentIndex = 0,
            ),
        )
        assertNull(controller.armedOrigin)
        assertFalse(controller.onProbeExhausted(started.token))

        // 2. Navigating deeper within target origin (previousUrl also on target) disarms.
        controller.arm("http://nas:3002")
        assertEquals(
            HistoryClearAction.Disarm,
            controller.onHistoryChanged(
                currentUrl = "http://nas:3002/a/5",
                previousUrl = "http://nas:3002/",
                currentIndex = 2,
            ),
        )
        assertNull(controller.armedOrigin)

        // 3. Navigating to an unrelated non-launcher origin disarms.
        controller.arm("http://nas:3002")
        assertEquals(
            HistoryClearAction.Disarm,
            controller.onHistoryChanged(
                currentUrl = "https://other.example/page",
                previousUrl = "$LAUNCHER_ORIGIN/index.html",
                currentIndex = 1,
            ),
        )
        assertNull(controller.armedOrigin)
    }

    @Test
    fun probeExhaustionDisarmsCleanlyAndRejectsLauncherAsTarget() {
        val controller = HistoryClearController()
        assertNull(controller.arm("$LAUNCHER_ORIGIN/index.html"))
        assertNull(controller.armedOrigin)

        controller.arm("https://library.ts.net")
        val started = controller.onHistoryChanged(
            currentUrl = "https://library.ts.net/",
            previousUrl = "$LAUNCHER_ORIGIN/index.html",
            currentIndex = 1,
        ) as HistoryClearAction.StartProbing

        // Stale token cannot exhaust active probe.
        assertFalse(controller.onProbeExhausted(started.token - 1))
        assertEquals("https://library.ts.net", controller.armedOrigin)

        // Matching token exhausts and disarms so pendingTargetOrigin never stays stale.
        assertTrue(controller.onProbeExhausted(started.token))
        assertNull(controller.armedOrigin)
        assertFalse(controller.onProbeExhausted(started.token))
    }
}
