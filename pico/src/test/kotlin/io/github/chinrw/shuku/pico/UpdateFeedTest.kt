package io.github.chinrw.shuku.pico

import java.io.File
import java.io.IOException
import java.security.MessageDigest
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import okio.Buffer
import okhttp3.mockwebserver.MockResponse
import okhttp3.mockwebserver.MockWebServer
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class UpdateFeedTest {
    @get:Rule val temp = TemporaryFolder()
    private val bytes = "sample-apk"
    private val hash = MessageDigest.getInstance("SHA-256").digest(bytes.toByteArray())
        .joinToString("") { "%02x".format(it) }

    private fun manifest(id: String = "io.github.chinrw.shuku.pico", digest: String = hash) =
        MockResponse().setBody("""{"package":"$id","versionName":"0.4.0","versionCode":4,
            "sha256":"$digest","url":"https://untrusted.invalid/app.apk"}""")

    @Test fun onlyUpgradeAndDownloadTheSelectedPicoAsset() = runBlocking {
        MockWebServer().use { server ->
            val feed = UpdateFeed(server.url("/").toString().removeSuffix("/"))
            repeat(3) { server.enqueue(manifest()) }
            assertNull(feed.check(Channel.Stable, 4))
            assertNull(feed.check(Channel.Stable, 5))
            val update = feed.check(Channel.Nightly, 3)!!
            assertEquals(Update("0.4.0", 4, hash), update)
            val apk = temp.newFile()
            server.enqueue(MockResponse().setBody(bytes))
            feed.download(Channel.Nightly, update, apk)
            assertEquals(bytes, apk.readText())
            for (path in listOf("/pico-stable/pico-update.json", "/pico-stable/pico-update.json",
                "/pico-nightly/pico-update.json", "/pico-nightly/shuku-pico-arm64.apk")) {
                val request = server.takeRequest()
                assertEquals(path, request.path)
                assertNull(request.getHeader("Authorization"))
            }
        }
    }

    @Test fun cancellationRemovesPartialBytesAndAllowsAnotherDownload() = runBlocking {
        MockWebServer().use { server ->
            val feed = UpdateFeed(server.url("/").toString().removeSuffix("/"))
            val file = File(temp.root, "update.apk")
            val started = CompletableDeferred<Unit>()
            val large = ByteArray(256 * 1024)
            server.enqueue(MockResponse().setBody(Buffer().write(large))
                .throttleBody(128 * 1024, 1, java.util.concurrent.TimeUnit.SECONDS))
            val task = launch(Dispatchers.IO) {
                try {
                    feed.download(Channel.Nightly, Update("0.6.2", 10002, hash), file) { bytes, length ->
                        assertEquals(large.size.toLong(), length)
                        assertTrue(bytes in 1L until length)
                        started.complete(Unit)
                    }
                } catch (_: IOException) {
                    // A blocked socket can report cancellation as an I/O failure.
                }
            }
            withTimeout(5000) {
                started.await()
                task.cancel()
                feed.cancel()
                task.join()
            }
            assertFalse(file.exists())
            server.enqueue(MockResponse().setBody(bytes))
            var last = 0L
            feed.download(Channel.Nightly, Update("0.6.2", 10002, hash), file) { count, _ -> last = count }
            assertEquals(bytes.length.toLong(), last)
            assertEquals(bytes, file.readText())
        }
    }

    @Test fun laterNightlyBuildCanKeepTheSameDisplayVersion() = runBlocking {
        MockWebServer().use { server ->
            val feed = UpdateFeed(server.url("/").toString().removeSuffix("/"))
            repeat(3) {
                server.enqueue(MockResponse().setBody("""{"package":"io.github.chinrw.shuku.pico",
                    "versionName":"0.6.1","versionCode":10002,"sha256":"$hash","commit":"sample"}"""))
            }
            assertEquals(Update("0.6.1", 10002, hash), feed.check(Channel.Nightly, 10001))
            assertNull(feed.check(Channel.Nightly, 10002))
            assertNull(feed.check(Channel.Stable, 10003))
        }
    }

    @Test fun refusesWrongPackagesMissingChecksumsAndCorruptDownloads() {
        MockWebServer().use { server ->
            val feed = UpdateFeed(server.url("/").toString().removeSuffix("/"))
            server.enqueue(manifest(id = "io.github.chinrw.shuku"))
            server.enqueue(manifest(digest = ""))
            repeat(2) {
                assertThrows(IllegalArgumentException::class.java) {
                    runBlocking { feed.check(Channel.Stable, 3) }
                }
            }
            server.enqueue(MockResponse().setBody("wrong-apk"))
            val file = File(temp.root, "update.apk")
            assertThrows(IllegalArgumentException::class.java) {
                runBlocking { feed.download(Channel.Stable, Update("0.4.0", 4, hash), file) }
            }
            assertFalse(file.exists())
        }
    }
}
