package io.github.chinrw.shuku.pico

import kotlinx.coroutines.runBlocking
import okhttp3.Request
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class LibraryTest {
    @Test fun coverAndLandscapeStayAlone() {
        val pages = listOf(false, false, false, true, false, true, false).map { if (it) Page("", 3, 2) else Page("", 2, 3) }
        assertEquals(listOf(0..0, 1..2, 3..3, 4..4, 5..5, 6..6), spreads(pages, true))
        assertEquals(pages.indices.map { it..it }, spreads(pages, false))
        assertTrue(spreads(emptyList(), true).isEmpty())
    }

    @Test fun searchAndReadWithToken() = runBlocking {
        MockWebServer().use { server ->
            server.enqueue(MockResponse().setBody("""{"items":[{"id":9,"title":"A","page_count":4,
                "progress":{"page":1},"cover_url":"/api/cover?v=1"}],"total":41}"""))
            server.enqueue(MockResponse().setBody("""{"pages":[{"width":3,"height":2,
                "url":"/api/archives/9/pages/0?v=A%2FB"}]}"""))
            server.enqueue(MockResponse().setBody("image"))
            val api = Library(server.url("/").toString(), "test")
            val shelf = api.list("A & B", 30)
            assertEquals(41, shelf.total)
            assertEquals(1, shelf.books.single().page)
            val page = api.pages(9).single()
            assertTrue(page.wide)
            api.client.newCall(Request.Builder().url(page.url).build()).execute().close()
            val search = server.takeRequest()
            assertEquals("A & B", search.requestUrl!!.queryParameter("q"))
            assertEquals("30", search.requestUrl!!.queryParameter("offset"))
            val manifest = server.takeRequest()
            val image = server.takeRequest()
            assertEquals("/api/archives/9/pages/0?v=A%2FB", image.path)
            for (request in listOf(search, manifest, image)) {
                assertEquals("Bearer test", request.getHeader("Authorization"))
                assertFalse(request.path!!.contains("test"))
            }
        }
    }

    @Test fun refusesRedirectsAndInvalidToken() {
        MockWebServer().use { server ->
            val api = Library(server.url("/").toString(), "test")
            server.enqueue(MockResponse().setResponseCode(302).setHeader("Location", "/other"))
            server.enqueue(MockResponse().setResponseCode(401))
            for (code in listOf(302, 401)) {
                val error = assertThrows(HttpError::class.java) { runBlocking { api.list(null) } }
                assertEquals(code, error.status)
            }
            assertEquals(2, server.requestCount)
            assertThrows(IllegalArgumentException::class.java) { api.image("//other/path") }
            assertThrows(IllegalArgumentException::class.java) { Library("http://user:pass@host", "") }
        }
    }

    @Test fun progressKeepsOriginalTimesAndRespectsNewerDevice() = runBlocking {
        MockWebServer().use { server ->
            val api = Library(server.url("/").toString(), "")
            server.enqueue(MockResponse().setBody("""{"accepted":false}"""))
            assertFalse(api.report(42, Turn(1, 900, 800)))
            val request = server.takeRequest()
            assertEquals("/api/archives/42/progress", request.path)
            assertEquals("PUT", request.method)
            assertNull(request.getHeader("Authorization"))
            val body = JSONObject(request.body.readUtf8())
            assertEquals(1, body.getInt("page"))
            assertEquals(900, body.getLong("client_time"))
            assertEquals(800, body.getLong("last_page_time"))
        }
    }

    @Test fun localizedAddressFromSpatialKeyboard() {
        val address = normalizeAddress("http：／／127。0。0。1：18352")
        assertEquals("http://127.0.0.1:18352/", Library(address, "").origin.toString())
    }

    @Test fun sampleSpreadAndTapDirectionsAreIndependent() {
        val pages = List(8) { Page("", if (it == 3) 2400 else 1200, 1700) }
        assertEquals(listOf(0..0, 1..2, 3..3, 4..5, 6..7), spreads(pages, true))
        for (rtl in listOf(true, false)) {
            assertEquals(rtl, TurnSide.Follow.forwardOnLeft(rtl))
            assertTrue(TurnSide.Left.forwardOnLeft(rtl))
            assertFalse(TurnSide.Right.forwardOnLeft(rtl))
        }
    }

    @Test fun fastTurnsKeepFinishTimeUntilAcknowledged() {
        val progress = Progress()
        assertNull(progress.pending)
        progress.turn(7, 7, 900)
        val last = progress.pending!!
        progress.turn(5, 7, 800)
        assertEquals(Turn(5, 901, 900), progress.pending)
        progress.acknowledge(last, true)
        assertEquals(Turn(5, 901), progress.pending)
        progress.turn(7, 7, 920)
        progress.acknowledge(last, true)
        assertEquals(Turn(7, 920, 920), progress.pending)
        progress.acknowledge(progress.pending!!, false)
        assertNull(progress.pending)
    }

    @Test fun manifestRefreshKeepsVersionAndMarksBrokenScans() = runBlocking {
        MockWebServer().use { server ->
            val api = Library(server.url("/").toString(), "")
            for (version in listOf("A", "B")) {
                server.enqueue(MockResponse().setBody("""{"pages":[{"width":1000,"height":1414,
                    "broken":${version == "A"},"url":"/api/archives/5/pages/0?v=$version%2F1"}]}"""))
                val page = api.pages(5).single()
                assertEquals(version == "A", page.broken)
                assertTrue(page.url.endsWith("?v=$version%2F1"))
            }
        }
    }

    @Test fun zoomKeepsTargetUnderFingerAndClampsPan() {
        val paper = Paper(1200f, 800f, 1.5f)
        val view = paper.scale(Viewport(), 2f, 900f, 200f)
        assertEquals(Viewport(2f, 0.625f, 0.375f), view)
        assertEquals(Viewport(2f, 0.25f, 0.75f), paper.move(view, 3000f, -2000f))
        assertEquals(Viewport(), paper.scale(view, 0.5f))
        assertEquals(4f, paper.scale(view, 8f).zoom)
        assertEquals(view, paper.scale(view, Float.NaN))
    }

    @Test fun portraitMarginsNeverPanIntoEmptySpace() {
        val portrait = Paper(1600f, 800f, 0.5f)
        assertEquals(400f, portrait.fitWidth)
        val view = portrait.move(Viewport(2f), 999f, 400f)
        assertEquals(Viewport(2f, 0.5f, 0.25f), view)
        val sideways = Paper(800f, 1600f, 0.5f)
        assertEquals(800f, sideways.fitWidth)
        assertEquals(view, sideways.clamp(view))
    }

    @Test fun swipesAndRelaxedTapsRespectReadingAxes() {
        for (rtl in listOf(true, false)) {
            val dx = if (rtl) 120f else -120f
            assertEquals(1, swipe(dx, 12f, 80f, rtl))
            assertEquals(-1, swipe(-dx, 12f, 80f, rtl))
            assertEquals(0, swipe(dx, 110f, 80f, rtl))
            assertEquals(0, swipe(20f, 8f, 80f, rtl))
            assertEquals(1, edgeTap(if (rtl) 0.1f else 0.9f, 0.3f, rtl, false))
            assertEquals(-1, edgeTap(if (rtl) 0.9f else 0.1f, 0.3f, rtl, false))
            assertEquals(1, edgeTap(0.9f, 0.3f, rtl, true))
            assertEquals(1, edgeTap(0.1f, 0.3f, rtl, true))
            assertEquals(0, edgeTap(0.5f, 0.3f, rtl, true))
        }
    }

    @Test fun originalTypeChartFitsAndExtremeScansStayBounded() {
        assertEquals(2160 to 3060, Page("", 2160, 3060).decodeSize())
        assertEquals(2400 to 1700, Page("", 2400, 1700).decodeSize())
        val (w, h) = Page("", 10000, 10000).decodeSize()
        assertTrue(w * h <= 12_000_000)
        assertEquals(6144, Page("", 1000, 30000).decodeSize().second)
    }

    @Test fun minimalPinchIsLocationIndependentButReservesOtherGestures() {
        fun release(x: Float = 0.5f, held: Long = 160, zoomed: Boolean = false,
                    drag: Boolean = false, dx: Float = 0f, dy: Float = 0f, controls: Boolean = false) =
            releaseGesture(TapMode.Minimal, controls, zoomed, held, drag, dx, dy, 80f, x, 0.25f, true)
        for (x in listOf(0f, 0.1f, 0.5f, 0.85f, 1f)) {
            assertEquals(ReadingGesture.Next, release(x))
            assertEquals(ReadingGesture.Controls, release(x, zoomed = true))
            assertEquals(ReadingGesture.Controls, release(x, controls = true))
            assertEquals(ReadingGesture.Magnify, release(x, held = HOLD_MS))
        }
        assertEquals(ReadingGesture.None, release(drag = true))
        assertEquals(ReadingGesture.None, release(drag = true, dx = 96f, dy = 96f))
        assertEquals(ReadingGesture.Controls, release(drag = true, dy = -110f))
        assertEquals(ReadingGesture.Previous, release(drag = true, dx = -120f))
        assertEquals(ReadingGesture.None, release(drag = true, dx = 150f, zoomed = true))
        assertEquals(ReadingGesture.None, release(drag = true, dy = 150f, zoomed = true))
    }

    @Test fun ordinaryCenterPinchStillTogglesTheToolbar() {
        for (mode in listOf(TapMode.Directional, TapMode.BothEdges)) {
            assertEquals(ReadingGesture.Controls, releaseGesture(mode, false, false, 160,
                false, 0f, 0f, 80f, 0.5f, 0.36f, false))
        }
    }
}
