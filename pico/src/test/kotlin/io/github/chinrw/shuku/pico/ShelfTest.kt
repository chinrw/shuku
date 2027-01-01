package io.github.chinrw.shuku.pico

import kotlinx.coroutines.runBlocking
import okhttp3.mockwebserver.Dispatcher
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import okhttp3.mockwebserver.RecordedRequest
import org.junit.Assert.*
import org.junit.Test

class ShelfTest {
    private val empty = """{"items":[],"total":0}"""

    @Test fun searchDefaultsAndSortDirectionsMatchTheWebLibrary() = runBlocking {
        MockWebServer().use { server ->
            val api = Library(server.url("/").toString(), "")
            server.enqueue(MockResponse().setBody(empty))
            api.list("")
            val first = server.takeRequest().requestUrl!!
            assertEquals("/api/search", first.encodedPath)
            assertEquals("date", first.queryParameter("sort"))
            assertEquals("desc", first.queryParameter("order"))
            assertEquals("100", first.queryParameter("limit"))
            assertEquals("series", first.queryParameter("group"))
            assertEquals("true", first.queryParameter("group_editions"))
            for (sort in ShelfSort.entries) {
                server.enqueue(MockResponse().setBody(empty))
                api.list("", options = ShelfOptions(sort))
                val url = server.takeRequest().requestUrl!!
                assertEquals(sort.key, url.queryParameter("sort"))
                assertEquals(if (sort == ShelfSort.Date) "desc" else "asc", url.queryParameter("order"))
            }
        }
    }

    @Test fun randomKeepsSearchScopeButOpensTheChosenArchive() = runBlocking {
        MockWebServer().use { server ->
            val api = Library(server.url("/").toString(), "")
            val options = ShelfOptions(sort = ShelfSort.Artist, desc = true, pageSize = 50,
                filter = ShelfFilter.Reading, hideFinished = true, category = 6,
                tags = setOf("artist:A & B", "长发"))
            server.enqueue(MockResponse().setBody(empty))
            server.enqueue(MockResponse().setBody("""{"id":17}"""))
            server.enqueue(MockResponse().setBody("""{"id":17,"title":"A","cover_url":"/api/x?v=1",
                "page_count":30,"progress":{"page":12},"editions":{"count":2,"resume":{"id":8}}}"""))
            api.list("a+b", 100, options)
            val chosen = api.random("a+b", options)
            assertEquals(17L, chosen.id)
            assertEquals(12, chosen.page)
            val search = server.takeRequest().requestUrl!!
            val random = server.takeRequest().requestUrl!!
            assertEquals("/api/random", random.encodedPath)
            assertEquals(setOf("q", "filter", "category", "tag"), random.queryParameterNames)
            assertEquals("/api/archives/17", server.takeRequest().path)
            for (url in listOf(search, random)) {
                assertEquals("a+b", url.queryParameter("q"))
                assertEquals("reading,unfinished", url.queryParameter("filter"))
                assertEquals("6", url.queryParameter("category"))
                assertEquals(options.tags.toList(), url.queryParameterValues("tag"))
            }
            assertEquals("ns:artist", search.queryParameter("sort"))
            assertEquals("desc", search.queryParameter("order"))
            assertEquals("100", search.queryParameter("offset"))
            assertEquals("50", search.queryParameter("limit"))
        }
    }

    @Test fun recentAndSearchResumeGroupsButExpandedCardsReadTheirOwnBook() = runBlocking {
        MockWebServer().use { server ->
            val api = Library(server.url("/").toString(), "")
            val response = """{"items":[{"id":3,"title":"A","page_count":10,"cover_url":"/api/a?v=1",
                "is_new":true,"date_added":1234,"series":{"name":"Series","volumes":4},
                "resume":{"id":4,"title":"B","page_count":18,"cover_url":"/api/b?v=2","progress":{"page":6}},
                "editions":{"count":2,"resume":{"id":5,"title":"C","page_count":12,
                "cover_url":"/api/c?v=3","progress":{"page":1,"finished":true}}}}]}"""
            repeat(3) { server.enqueue(MockResponse().setBody(response)) }
            val recent = api.list(null, options = ShelfOptions(hideFinished = true)).books.single()
            val url = server.takeRequest().requestUrl!!
            assertEquals("/api/recent", url.encodedPath)
            assertEquals(setOf("limit", "group", "group_editions"), url.queryParameterNames)
            assertEquals("20", url.queryParameter("limit"))
            assertEquals("series", url.queryParameter("group"))
            assertEquals(4L, recent.id)
            assertEquals(18, recent.count)
            assertEquals(6, recent.page)
            assertEquals("Series", recent.seriesName)
            assertEquals(4, recent.volumes)
            assertFalse(recent.isNew)
            val edition = api.list("", options = ShelfOptions(groupSeries = false)).books.single()
            assertNull(server.takeRequest().requestUrl!!.queryParameter("group"))
            assertEquals(5L, edition.id)
            assertEquals(2, edition.editions)
            assertTrue(edition.finished)
            assertTrue(edition.cover.endsWith("/api/c?v=3"))
            val expanded = api.list("", options = ShelfOptions(groupSeries = false, groupEditions = false))
            assertEquals("false", server.takeRequest().requestUrl!!.queryParameter("group_editions"))
            assertEquals(3L, expanded.books.single().id)
            assertEquals(1234L, expanded.books.single().dateAdded)
            assertTrue(expanded.books.single().isNew)
        }
    }

    @Test fun optionalFacetsDegradeIndependentlyAndSkipDuplicateCategories() = runBlocking {
        MockWebServer().use { server ->
            server.dispatcher = object : Dispatcher() {
                override fun dispatch(request: RecordedRequest): MockResponse {
                    return when (request.path) {
                        "/api/categories" -> MockResponse().setBody("""{"new_count":3,"categories":[
                            {"id":1,"name":"Books","count":5},{"id":2,"duplicates":true}]}""")
                        "/api/saved-tags" -> MockResponse().setResponseCode(404)
                        else -> MockResponse().setResponseCode(400)
                    }
                }
            }
            val api = Library(server.url("/").toString(), "")
            assertEquals(ShelfFacets(listOf(ShelfCategory(1, "Books", 5)), newCount = 3), api.facets())
            server.dispatcher = object : Dispatcher() {
                override fun dispatch(request: RecordedRequest) =
                    if (request.path == "/api/saved-tags") MockResponse().setBody("""{"tags":["x","artist:y"]}""")
                    else MockResponse().setResponseCode(503)
            }
            assertEquals(ShelfFacets(tags = listOf("x", "artist:y")), api.facets())
        }
    }
}
