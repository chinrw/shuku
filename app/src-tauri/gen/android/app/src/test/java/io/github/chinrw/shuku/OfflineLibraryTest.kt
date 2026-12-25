package io.github.chinrw.shuku

import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.Closeable
import java.io.File
import java.io.IOException
import java.net.InetAddress
import java.net.ServerSocket
import java.net.SocketException
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.CancellationException
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

class OfflineLibraryTest {
    @get:Rule val files = TemporaryFolder()

    private data class Reply(val code: Int, val type: String, val body: ByteArray, val location: String? = null)

    // 通过真实回环 HTTP 验证授权头、跳转、流传输和断开；不依赖 Android 模拟器或公网。
    private class Server(val responder: (String, String?) -> Reply) : Closeable {
        private val socket = ServerSocket(0, 10, InetAddress.getByName("127.0.0.1"))
        val origin = "http://127.0.0.1:${socket.localPort}"
        val requests = ConcurrentLinkedQueue<String>()
        private val worker = thread(isDaemon = true) {
            while (!socket.isClosed) {
                val client = try { socket.accept() } catch (e: SocketException) {
                    if (socket.isClosed) break else throw e
                }
                client.use {
                    val reader = it.getInputStream().bufferedReader()
                    val path = reader.readLine().split(' ')[1]
                    requests.add(path)
                    var auth: String? = null
                    while (true) {
                        val line = reader.readLine() ?: break
                        if (line.isEmpty()) break
                        if (line.substringBefore(':').equals("Authorization", true)) auth = line.substringAfter(':').trim()
                    }
                    val result = responder(path, auth)
                    val redirect = result.location?.let { url -> "Location: $url\r\n" }.orEmpty()
                    val headers = "HTTP/1.1 ${result.code} Fixture\r\nContent-Type: ${result.type}\r\n" +
                        "Content-Length: ${result.body.size}\r\nConnection: close\r\n${redirect}\r\n"
                    it.getOutputStream().write(headers.toByteArray() + result.body)
                }
            }
        }
        override fun close() { socket.close(); worker.join(3000) }
    }

    private fun bmp(color: Int): ByteArray = ByteBuffer.allocate(58).order(ByteOrder.LITTLE_ENDIAN).apply {
        put('B'.code.toByte()); put('M'.code.toByte())
        putInt(58); putInt(0); putInt(54); putInt(40); putInt(1); putInt(1)
        putShort(1); putShort(24); putInt(0); putInt(4); repeat(4) { putInt(0) }
        putInt(color)
    }.array()

    private class Fixture(val pixels: List<ByteArray>, val token: String? = null) {
        var secondUrl = "/api/archives/1/pages/1?v=fixture"
        var secondReply: Reply? = null
        fun reply(path: String, auth: String?): Reply {
            if (auth != token?.let { "Bearer $it" }) return Reply(401, "text/plain", byteArrayOf())
            val prefix = "/api/archives/1"
            fun json(value: JSONObject) = Reply(200, "application/json", value.toString().toByteArray())
            return when (path) {
                prefix -> json(JSONObject().put("id", 1).put("title", "同名卷").put("page_count", 2))
                "$prefix/pages" -> json(JSONObject().put("pages", JSONArray().apply {
                    listOf("$prefix/pages/0?v=fixture", secondUrl).forEachIndexed { i, url ->
                        put(JSONObject().put("url", url).put("size", pixels[i].size))
                    }
                }))
                "$prefix/pages/0?v=fixture" -> Reply(200, "image/bmp", pixels[0])
                "$prefix/pages/1?v=fixture" -> secondReply ?: Reply(200, "image/bmp", pixels[1])
                else -> Reply(404, "text/plain", byteArrayOf())
            }
        }
    }

    @Test fun anonymousAndProtectedVolumesWithSameIdReopenAfterServersStop() {
        val library = OfflineLibrary(files.root)
        val samples = listOf(Fixture(listOf(bmp(1), bmp(2))), Fixture(listOf(bmp(3), bmp(4)), "fixture-token"))
        samples.forEachIndexed { i, fixture ->
            Server(fixture::reply).use { server ->
                val progress = mutableListOf<Pair<Int, Int>>()
                // 启动器编辑现有保存项时保留 ID；换过地址也不能认成旧服务器上的同号卷。
                val book = library.download("same-profile", "书库$i", server.origin, 1, fixture.token) { done, total ->
                    progress += done to total
                    assertEquals(i, library.books().size)
                }
                assertEquals(listOf(0 to 2, 1 to 2, 2 to 2), progress)
                assertEquals("同名卷", book.title)
                assertEquals(4, server.requests.size)
                val sameOrigin = server.origin.replaceFirst("http:", "HTTP:") + "/"
                assertEquals(book, library.download("same-profile", "书库$i", sameOrigin, 1, fixture.token) { _, _ -> })
                assertEquals(5, server.requests.size)
                assertEquals(1, server.requests.count { it == "/api/archives/1/pages" })
            }
        }
        val offline = OfflineLibrary(files.root)
        val books = offline.books()
        assertEquals(2, books.size)
        books.forEachIndexed { i, book ->
            samples[i].pixels.forEachIndexed { page, bytes ->
                assertArrayEquals(bytes, offline.page(book, page).readBytes())
            }
        }
        offline.remove(books[0])
        assertEquals(listOf(books[1]), offline.books())
    }

    @Test fun brokenShortAndCancelledPagesNeverPublishAndCanBeRetried() {
        val fixture = Fixture(listOf(bmp(1), bmp(2)))
        val library = OfflineLibrary(files.root)
        Server(fixture::reply).use { server ->
            fun download(progress: (Int, Int) -> Unit = { _, _ -> }) =
                library.download("p", "测试", server.origin, 1, null, progress)
            for (reply in listOf(Reply(422, "application/json", byteArrayOf()), Reply(200, "image/bmp", byteArrayOf(0)))) {
                fixture.secondReply = reply
                assertThrows(IOException::class.java) { download() }
                assertTrue(library.books().isEmpty())
            }
            fixture.secondReply = null
            assertThrows(CancellationException::class.java) {
                download { done, total -> if (done == total) throw CancellationException() }
            }
            assertTrue(files.root.resolve("offline-books").listFiles()!!.isEmpty())
            assertEquals(2, download().pageCount)
        }
    }

    @Test fun tokenIsNeverSentToAnotherOriginOrFollowingARedirect() {
        val fixture = Fixture(listOf(bmp(1), bmp(2)), "secret-for-fixture-only")
        val library = OfflineLibrary(files.root)
        Server { _, _ -> Reply(200, "image/bmp", bmp(1)) }.use { other ->
            Server(fixture::reply).use { server ->
                fun download() = library.download("p", "测试", server.origin, 1, fixture.token) { _, _ -> }
                fixture.secondUrl = other.origin + "/api/archives/1/pages/1?v=fixture"
                assertThrows(IllegalArgumentException::class.java) { download() }
                fixture.secondUrl = "/api/archives/1/pages/1"
                assertThrows(IllegalArgumentException::class.java) { download() }
                fixture.secondUrl += "?v=fixture"
                fixture.secondReply = Reply(302, "text/plain", byteArrayOf(), other.origin + "/page")
                assertThrows(IOException::class.java) { download() }
                assertTrue(other.requests.isEmpty())
                assertTrue(library.books().isEmpty())
            }
        }
    }

    @Test fun jxlAndAvifUseAndroidReadableJpegWithItsOwnSize() {
        val prefix = "/api/archives/1/pages"
        val original = byteArrayOf(42, 43, 44, 45, 46)
        val jpeg = java.util.Base64.getDecoder().decode(
            "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4n" +
                "ICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAACP/EABQQ" +
                "AQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AP7//2Q=="
        )
        val list = JSONArray()
        for ((index, width) in listOf(2400, 320).withIndex()) {
            list.put(JSONObject().put("width", width).put("size", original.size)
                .put("url", "$prefix/$index?v=codec").put("thumbnail_url", "$prefix/$index/thumbnail?v=codec"))
        }
        Server { path, _ -> when (path) {
            "/api/archives/1" -> Reply(200, "application/json", """{"id":1,"title":"卷","page_count":2}""".toByteArray())
            prefix -> Reply(200, "application/json", JSONObject().put("pages", list).toString().toByteArray())
            "$prefix/0?v=codec" -> Reply(200, "image/jxl", original)
            "$prefix/1?v=codec" -> Reply(200, "image/avif", original)
            "$prefix/0?v=codec&w=2160", "$prefix/1/thumbnail?v=codec" -> Reply(200, "image/jpeg", jpeg)
            else -> Reply(404, "text/plain", byteArrayOf())
        } }.use { server ->
            val library = OfflineLibrary(files.root)
            val book = library.download("p", "测试", server.origin, 1, null) { _, _ -> }
            for (index in 0 until book.pageCount) {
                assertEquals("jpg", library.page(book, index).extension)
                assertArrayEquals(jpeg, library.page(book, index).readBytes())
            }
        }
    }

    @Test fun concurrentDownloadAndCancellationLeaveTheCompletedCopyIntact() {
        val fixture = Fixture(listOf(bmp(1), bmp(2)))
        val firstPage = CountDownLatch(1)
        val release = CountDownLatch(1)
        val library = OfflineLibrary(files.root)
        Server(fixture::reply).use { server ->
            val pending = java.util.concurrent.FutureTask {
                library.download("p", "测试", server.origin, 1, null) { done, _ ->
                    if (done == 1) {
                        firstPage.countDown()
                        release.await()
                        throw CancellationException()
                    }
                }
            }
            thread(isDaemon = true) { pending.run() }
            try {
                assertTrue(firstPage.await(3, TimeUnit.SECONDS))
                val reopened = OfflineLibrary(files.root)
                assertTrue(reopened.books().isEmpty())
                val complete = reopened.download("p", "测试", server.origin, 1, null) { _, _ -> }
                release.countDown()
                assertThrows(java.util.concurrent.ExecutionException::class.java) { pending.get(3, TimeUnit.SECONDS) }
                assertEquals(listOf(complete), library.books())
                assertArrayEquals(fixture.pixels[1], library.page(complete, 1).readBytes())
            } finally { release.countDown() }
        }
    }

    @Test fun canonicalArchiveRedirectStoresSingleCopyAndBlocksUnsafeRedirects() {
        val px = bmp(7)
        val library = OfflineLibrary(files.root)
        Server { _, _ -> Reply(200, "application/json", """{"id":99}""".toByteArray()) }.use { other ->
            Server { path, _ -> when (path) {
                "/api/archives/5" -> Reply(307, "text/plain", byteArrayOf(), "/api/archives/99")
                "/api/archives/99" -> Reply(200, "application/json", """{"id":99,"title":"合并卷","page_count":1}""".toByteArray())
                "/api/archives/99/pages" -> Reply(200, "application/json", JSONObject().put("pages", JSONArray().put(
                    JSONObject().put("url", "/api/archives/99/pages/0?v=c").put("size", px.size)
                )).toString().toByteArray())
                "/api/archives/99/pages/0?v=c" -> Reply(200, "image/bmp", px)
                "/api/archives/7" -> Reply(307, "text/plain", byteArrayOf(), other.origin + "/api/archives/99")
                "/api/archives/8" -> Reply(307, "text/plain", byteArrayOf(), "/api/archives/99/pages")
                else -> Reply(404, "text/plain", byteArrayOf())
            } }.use { server ->
                val book = library.download("p", "测试", server.origin, 5, null) { _, _ -> }
                assertEquals(99L, book.archiveId)
                assertEquals(1, library.books().size)
                assertThrows(IllegalArgumentException::class.java) {
                    library.download("p", "测试", server.origin, 7, null) { _, _ -> }
                }
                assertThrows(IllegalArgumentException::class.java) {
                    library.download("p", "测试", server.origin, 8, null) { _, _ -> }
                }
                assertTrue(other.requests.isEmpty())
            }
        }
    }

    @Test fun preExistingAliasDirectoryIsCleanedUpOnCanonicalRedirect() {
        val pxOld = bmp(3)
        val pxCanonical = bmp(9)
        var redirect = false
        val library = OfflineLibrary(files.root)
        Server { path, _ -> when (path) {
            "/api/archives/5" -> if (redirect) {
                Reply(307, "text/plain", byteArrayOf(), "/api/archives/99")
            } else {
                Reply(200, "application/json", """{"id":5,"title":"合并前","page_count":1}""".toByteArray())
            }
            "/api/archives/5/pages" -> Reply(200, "application/json", JSONObject().put("pages", JSONArray().put(
                JSONObject().put("url", "/api/archives/5/pages/0?v=old").put("size", pxOld.size)
            )).toString().toByteArray())
            "/api/archives/5/pages/0?v=old" -> Reply(200, "image/bmp", pxOld)
            "/api/archives/99" -> Reply(200, "application/json", """{"id":99,"title":"合并后","page_count":1}""".toByteArray())
            "/api/archives/99/pages" -> Reply(200, "application/json", JSONObject().put("pages", JSONArray().put(
                JSONObject().put("url", "/api/archives/99/pages/0?v=new").put("size", pxCanonical.size)
            )).toString().toByteArray())
            "/api/archives/99/pages/0?v=new" -> Reply(200, "image/bmp", pxCanonical)
            else -> Reply(404, "text/plain", byteArrayOf())
        } }.use { server ->
            val oldBook = library.download("p", "测试", server.origin, 5, null) { _, _ -> }
            assertEquals(5L, oldBook.archiveId)
            redirect = true
            val canonicalBook = library.download("p", "测试", server.origin, 5, null) { _, _ -> }
            assertEquals(99L, canonicalBook.archiveId)
            assertEquals("合并后", canonicalBook.title)
            assertEquals(listOf(canonicalBook), library.books())
            assertArrayEquals(pxCanonical, library.page(canonicalBook, 0).readBytes())
        }
    }

    @Test fun brokenOrMissingCanonicalManifestPreservesExistingAlias() {
        val pxOld = bmp(4)
        var redirect = false
        val library = OfflineLibrary(files.root)
        Server { path, _ -> when (path) {
            "/api/archives/5" -> if (redirect) {
                Reply(307, "text/plain", byteArrayOf(), "/api/archives/99")
            } else {
                Reply(200, "application/json", """{"id":5,"title":"合并前","page_count":1}""".toByteArray())
            }
            "/api/archives/5/pages" -> Reply(200, "application/json", JSONObject().put("pages", JSONArray().put(
                JSONObject().put("url", "/api/archives/5/pages/0?v=old").put("size", pxOld.size)
            )).toString().toByteArray())
            "/api/archives/5/pages/0?v=old" -> Reply(200, "image/bmp", pxOld)
            "/api/archives/99" -> Reply(200, "application/json", """{"id":99,"title":"合并后","page_count":1}""".toByteArray())
            else -> Reply(404, "text/plain", byteArrayOf())
        } }.use { server ->
            val oldBook = library.download("p", "测试", server.origin, 5, null) { _, _ -> }
            val shelfRoot = File(files.root, "offline-books")
            val oldDir = File(shelfRoot, "${oldBook.serverId}-5")
            val brokenCanonicalDir = File(shelfRoot, "${oldBook.serverId}-99")
            assertTrue(brokenCanonicalDir.mkdir())
            redirect = true

            // 1. 规范卷目录存在但缺少 book.json：抛 IOException 且旧别名目录完好保留。
            assertThrows(IOException::class.java) {
                library.download("p", "测试", server.origin, 5, null) { _, _ -> }
            }
            assertTrue(oldDir.isDirectory)
            assertArrayEquals(pxOld, library.page(oldBook, 0).readBytes())

            // 2. 规范卷目录 book.json 损坏：抛 JSONException 且旧别名目录完好保留。
            File(brokenCanonicalDir, "book.json").writeText("{broken")
            assertThrows(JSONException::class.java) {
                library.download("p", "测试", server.origin, 5, null) { _, _ -> }
            }
            assertTrue(oldDir.isDirectory)
            assertArrayEquals(pxOld, library.page(oldBook, 0).readBytes())

            // 3. 清理损坏规范目录后，原有书架仍完整可用。
            assertTrue(brokenCanonicalDir.deleteRecursively())
            assertEquals(listOf(oldBook), library.books())
        }
    }

    @Test fun startupSweepsAbandonedStagingAndTrashDirsOncePerRoot() {
        val shelfRoot = File(files.root, "offline-books").apply { mkdirs() }
        val staleDownload = File(shelfRoot, ".download-abandoned").apply {
            mkdirs()
            File(this, "0.bmp").writeBytes(bmp(1))
        }
        val staleRemove = File(shelfRoot, ".remove-abandoned").apply {
            mkdirs()
            File(this, "book.json").writeText("{}")
        }

        // First initialization for this root sweeps leftover staging/trash directories.
        val first = OfflineLibrary(files.root)
        assertFalse(staleDownload.exists())
        assertFalse(staleRemove.exists())
        assertTrue(first.books().isEmpty())

        // A second OfflineLibrary on the same root in the same process must NOT wipe an active
        // download staging directory belonging to another Activity.
        val activeDownload = File(shelfRoot, ".download-in-flight").apply { mkdirs() }
        val second = OfflineLibrary(files.root)
        assertTrue(activeDownload.isDirectory)
        assertTrue(second.books().isEmpty())
    }

    @Test fun removeInvokesCallbackImmediatelyAfterAtomicHideAndWhenAlreadyAbsent() {
        val fixture = Fixture(listOf(bmp(1), bmp(2)))
        val library = OfflineLibrary(files.root)
        val book = Server(fixture::reply).use { server ->
            library.download("p", "测试", server.origin, 1, null) { _, _ -> }
        }
        assertEquals(listOf(book), library.books())

        var booksSeenDuringCallback: List<OfflineBook>? = null
        var callbackCount = 0
        library.remove(book) {
            callbackCount += 1
            booksSeenDuringCallback = library.books()
        }
        assertEquals(1, callbackCount)
        assertEquals(emptyList<OfflineBook>(), booksSeenDuringCallback)
        assertTrue(library.books().isEmpty())

        // Removing an already-absent book still invokes onRemoved so SharedPreferences stays clean.
        library.remove(book) { callbackCount += 1 }
        assertEquals(2, callbackCount)
    }

    @Test fun booksIsolatesCorruptAndZeroPageDirectoriesWithoutBrickingHealthyShelf() {
        val fixture = Fixture(listOf(bmp(5), bmp(6)))
        val library = OfflineLibrary(files.root)
        val healthy = Server(fixture::reply).use { server ->
            library.download("p", "正常书库", server.origin, 1, null) { _, _ -> }
        }
        val shelfRoot = File(files.root, "offline-books")

        // 1. Missing book.json
        File(shelfRoot, "missing-manifest").mkdirs()
        // 2. Zero-byte truncated book.json
        File(shelfRoot, "empty-manifest").apply {
            mkdirs()
            File(this, "book.json").writeText("")
        }
        // 3. Malformed JSON
        File(shelfRoot, "corrupt-json").apply {
            mkdirs()
            File(this, "book.json").writeText("{not-json")
        }
        // 4. Valid JSON with 0 pages (must be rejected to avoid coerceIn(0, -1) crashes)
        File(shelfRoot, "zero-pages").apply {
            mkdirs()
            File(this, "book.json").writeText(
                JSONObject().apply {
                    put("serverId", healthy.serverId)
                    put("archiveId", 404L)
                    put("serverName", "损坏")
                    put("title", "零页书")
                    put("pages", JSONArray())
                }.toString(),
            )
        }
        // 5. Valid JSON with invalid serverId / archiveId <= 0
        File(shelfRoot, "bad-identity").apply {
            mkdirs()
            File(this, "book.json").writeText(
                JSONObject().apply {
                    put("serverId", "../escape")
                    put("archiveId", 0L)
                    put("serverName", "损坏")
                    put("title", "非法标识")
                    put("pages", JSONArray().put("jpg"))
                }.toString(),
            )
        }

        assertEquals(listOf(healthy), library.books())
        assertArrayEquals(fixture.pixels[0], library.page(healthy, 0).readBytes())
    }

    @Test fun redirectChainSupportsTwoHops307And308AndRejectsThreeHopsOrUnsafeLocations() {
        val px = bmp(8)
        val library = OfflineLibrary(files.root)
        Server { _, _ -> Reply(200, "image/bmp", px) }.use { other ->
            Server { path, auth ->
                if (auth != "Bearer secret-tok") return@Server Reply(401, "text/plain", byteArrayOf())
                when (path) {
                    // Valid 2-hop chain: 307 -> 308 -> 200
                    "/api/archives/10" -> Reply(307, "text/plain", byteArrayOf(), "/api/archives/20")
                    "/api/archives/20" -> Reply(308, "text/plain", byteArrayOf(), "/api/archives/30")
                    "/api/archives/30" -> Reply(200, "application/json", """{"id":30,"title":"两跳卷","page_count":1}""".toByteArray())
                    "/api/archives/30/pages" -> Reply(
                        200,
                        "application/json",
                        JSONObject().put(
                            "pages",
                            JSONArray().put(
                                JSONObject().put("url", "/api/archives/30/pages/0?v=r").put("size", px.size),
                            ),
                        ).toString().toByteArray(),
                    )
                    "/api/archives/30/pages/0?v=r" -> Reply(200, "image/bmp", px)
                    // 3-hop chain must fail
                    "/api/archives/11" -> Reply(307, "text/plain", byteArrayOf(), "/api/archives/12")
                    "/api/archives/12" -> Reply(308, "text/plain", byteArrayOf(), "/api/archives/13")
                    "/api/archives/13" -> Reply(307, "text/plain", byteArrayOf(), "/api/archives/30")
                    // Unsafe 308 targets: query, fragment, userinfo, leading-zero ID, missing Location
                    "/api/archives/41" -> Reply(308, "text/plain", byteArrayOf(), "/api/archives/30?x=1")
                    "/api/archives/42" -> Reply(308, "text/plain", byteArrayOf(), "/api/archives/30#frag")
                    "/api/archives/43" -> Reply(308, "text/plain", byteArrayOf(), "http://user:pw@127.0.0.1:1/api/archives/30")
                    "/api/archives/44" -> Reply(308, "text/plain", byteArrayOf(), "/api/archives/030")
                    "/api/archives/45" -> Reply(308, "text/plain", byteArrayOf(), null)
                    // Non-detail 308 redirect on /pages must never be followed
                    "/api/archives/50" -> Reply(200, "application/json", """{"id":50,"title":"坏跳转","page_count":1}""".toByteArray())
                    "/api/archives/50/pages" -> Reply(308, "text/plain", byteArrayOf(), other.origin + "/api/archives/30/pages")
                    else -> Reply(404, "text/plain", byteArrayOf())
                }
            }.use { server ->
                val book = library.download("p", "测试", server.origin, 10, "secret-tok") { _, _ -> }
                assertEquals(30L, book.archiveId)
                assertArrayEquals(px, library.page(book, 0).readBytes())

                val hopErr = assertThrows(IOException::class.java) {
                    library.download("p", "测试", server.origin, 11, "secret-tok") { _, _ -> }
                }
                assertTrue(hopErr.message.orEmpty().contains("跳转次数过多"))

                for (badId in listOf(41L, 42L, 43L, 44L)) {
                    assertThrows(IllegalArgumentException::class.java) {
                        library.download("p", "测试", server.origin, badId, "secret-tok") { _, _ -> }
                    }
                }
                assertThrows(IOException::class.java) {
                    library.download("p", "测试", server.origin, 45L, "secret-tok") { _, _ -> }
                }
                assertThrows(IOException::class.java) {
                    library.download("p", "测试", server.origin, 50L, "secret-tok") { _, _ -> }
                }
                assertTrue(other.requests.isEmpty())
            }
        }
    }
}
