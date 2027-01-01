package io.github.chinrw.shuku.pico

import java.io.File
import java.util.concurrent.TimeUnit
import java.util.zip.ZipFile
import kotlinx.coroutines.runBlocking
import okhttp3.Request
import org.junit.Assert.*
import org.junit.Assume.assumeNotNull
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class ServerTest {
    @get:Rule val temp = TemporaryFolder()

    @Test fun readAndResumeAgainstShuku() {
        val binary = System.getenv("SHUKU_TEST_BIN")
        assumeNotNull(binary)
        val books = temp.newFolder("books")
        val sample = File("test/Pico Sample.cbz").copyTo(File(books, "Pico Sample.cbz"))
        val log = temp.newFile("server.log")
        val process = ProcessBuilder(binary, "--content-dir", books.path, "--data-dir",
            temp.newFolder("data").path, "--listen", "127.0.0.1:0")
            .redirectErrorStream(true).redirectOutput(log).start()
        try {
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(30)
            var address: String? = null
            while (address == null) {
                val output = log.readText()
                check(process.isAlive && System.nanoTime() < deadline) { output }
                address = Regex("""listen=(127\.0\.0\.1:[0-9]+)""").find(output)?.groupValues?.get(1)
                if (address == null) Thread.sleep(100)
            }
            val api = Library(address, "")
            runBlocking {
                api.name()
                assertTrue(api.picoUpdates)
                assertTrue(api.list(null).books.isEmpty())
                var booksFound = api.list("Pico Sample").books
                while (booksFound.isEmpty()) {
                    check(System.nanoTime() < deadline) { log.readText() }
                    Thread.sleep(100)
                    booksFound = api.list("Pico Sample").books
                }
                val book = booksFound.single()
                assertEquals(8, book.count)
                val pages = api.pages(book.id)
                assertEquals(listOf(0..0, 1..2, 3..3, 4..5, 6..7), spreads(pages, true))
                ZipFile(sample).use { archive ->
                    for (page in pages) {
                        val request = Request.Builder().url(page.url).build()
                        assertNotNull(request.url.queryParameter("v"))
                        api.client.newCall(request).execute().use {
                            assertEquals(200, it.code)
                            val entry = archive.getEntry("${page.number}.png")
                            assertArrayEquals(archive.getInputStream(entry).use { stream -> stream.readBytes() },
                                it.body!!.bytes())
                        }
                    }
                }
                assertTrue(api.list(null).books.isEmpty())
                val now = System.currentTimeMillis()
                assertTrue(api.report(book.id, Turn(2, now)))
                assertFalse(api.report(book.id, Turn(0, now - 1)))
                val home = api.shelves("", 0, ShelfOptions())
                assertEquals(2, home.recent.single().page)
                assertEquals(2, home.results.books.single().page)
                val filtered = api.shelves("", 0, ShelfOptions(filter = ShelfFilter.Unread))
                assertTrue(filtered.recent.isEmpty())
                assertEquals(0, filtered.results.total)
                assertEquals(book.id, api.random("Pico", ShelfOptions()).id)
            }
        } finally {
            process.destroy()
            if (!process.waitFor(5, TimeUnit.SECONDS)) process.destroyForcibly().waitFor()
        }
    }
}
