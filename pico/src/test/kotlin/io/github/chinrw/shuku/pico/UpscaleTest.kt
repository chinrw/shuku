package io.github.chinrw.shuku.pico

import java.io.IOException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okhttp3.Request
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class UpscaleTest {
    private val page = Page("https://host/api/archives/1/pages/0?v=A%2FB%2B3", 1000, 1400)

    @Test fun onlyEligibleScansGetNewVersionedUrlsAndDoubleResolution() {
        val info = UpscaleInfo(1400, 1)
        assertEquals(page.copy(url = "${page.url}&upscale=1", width = 2000, height = 2800), info.enhanced(page))
        assertNull(info.enhanced(page.copy(animated = true)))
        assertNull(info.enhanced(page.copy(broken = true)))
        assertNull(info.enhanced(page.copy(height = 1401)))
        assertNull(info.enhanced(page.copy(width = 0)))
        assertNull(UpscaleInfo(8192, 1).enhanced(page.copy(width = 4000, height = 4001)))
        assertNull(UpscaleInfo.from(JSONObject()))
        assertNull(UpscaleInfo.from(JSONObject("""{"upscale":{"enabled":false,"max_edge":1400}}""")))
        assertNull(UpscaleInfo.from(JSONObject("""{"upscale":{"enabled":true,"max_edge":0}}""")))
    }

    @Test fun autoOnlyReducesOverlargeStaticPagesAtFit() {
        val large = page.copy(width = 3000, height = 4500)
        assertEquals(large.copy(url = "${page.url}&w=1440", width = 1440, height = 2160),
            large.displayPage(true, false, 1440))
        assertEquals("${page.url}&w=2160", large.displayPage(true, false, 1441).url)
        assertSame(large, large.displayPage(true, false, 2161))
        assertSame(large, large.displayPage(true, true, 1100))
        assertSame(large, large.displayPage(false, false, 1100))
        assertSame(page, page.displayPage(true, false, 850))
        assertEquals(page.url, large.copy(animated = true).displayPage(true, false, 800).url)
    }

    @Test fun skipsAndFallbacksCannotBecomeSuccessfulCoilResults() = runBlocking {
        MockWebServer().use { server ->
            val api = Library(server.url("/").toString(), "test")
            server.enqueue(MockResponse().setBody("""{"name":"Test","upscale":{
                "enabled":true,"scale":2,"max_edge":1600,"concurrency":4}}"""))
            server.enqueue(MockResponse().setBody("""{"pages":[
                {"url":"/api/page?v=A%2FB","width":800,"height":1200},
                {"url":"/api/image?v=2","width":300,"height":400,"animated":true}]}"""))
            assertEquals("Test", api.name())
            val capability = api.upscale!!
            assertEquals(2, capability.concurrency)
            val scans = api.pages(1)
            assertNull(capability.enhanced(scans.last()))
            val target = capability.enhanced(scans.first())!!
            server.takeRequest()
            server.takeRequest()
            for (header in listOf("skipped", "fallback", null, "1")) {
                val response = MockResponse().setBody("image")
                if (header != null) response.setHeader("X-Shuku-Upscaled", header)
                server.enqueue(response)
                val request = Request.Builder().url(target.url).build()
                if (header == "1") {
                    api.client.newCall(request).execute().use { assertTrue(it.isSuccessful) }
                } else {
                    assertThrows(IOException::class.java) { api.client.newCall(request).execute().close() }
                }
                val sent = server.takeRequest()
                assertEquals("/api/page?v=A%2FB&upscale=1", sent.path)
                assertEquals("Bearer test", sent.getHeader("Authorization"))
            }
            server.enqueue(MockResponse().setBody("original"))
            api.client.newCall(Request.Builder().url(scans.first().url).build()).execute().use {
                assertEquals("original", it.body!!.string())
            }
        }
    }

    @Test fun aheadOnlyMovesForwardAndCompletesTheLastSpread() {
        val pages = List(8) { page.copy(number = it + 1, width = if (it == 3) 2000 else 1000) }
        val spreads = spreads(pages, true)
        assertTrue(upscaleAhead(pages, spreads, -1, 2).isEmpty())
        assertTrue(upscaleAhead(pages, spreads, 0, 0).isEmpty())
        assertEquals(listOf(2, 3), upscaleAhead(pages, spreads, 0, 1).map { it.number })
        assertEquals(listOf(4, 5, 6), upscaleAhead(pages, spreads, 1, 2).map { it.number })
        assertTrue(upscaleAhead(pages, spreads, spreads.lastIndex, 5).isEmpty())
    }

    @Test fun visibleScansGoFirstAndCancellationReleasesWorkerSlots() = runBlocking {
        val info = UpscaleInfo(1600, 1)
        val pages = List(5) { page.copy(number = it + 1, animated = it == 3) }
        val started = CompletableDeferred<Unit>()
        val job = launch {
            info.load(pages.take(1), emptyList()) { _, _ ->
                started.complete(Unit)
                awaitCancellation()
            }
        }
        withTimeout(2000) { started.await() }
        job.cancelAndJoin()
        val seen = mutableListOf<Int>()
        var active = 0
        withTimeout(2000) {
            info.load(pages.take(2), pages.drop(2)) { source, _ ->
                assertEquals(1, ++active)
                delay(1)
                seen.add(source.number)
                active--
            }
        }
        assertEquals(listOf(1, 2, 3, 5), seen)
    }
}
