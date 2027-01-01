package io.github.chinrw.shuku.pico

import java.io.File
import java.io.IOException
import java.security.MessageDigest
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import okhttp3.Call
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.ResponseBody
import org.json.JSONObject

enum class Channel(val tag: String) { Stable("pico-stable"), Nightly("pico-nightly") }

data class Update(val version: String, val code: Long, val sha256: String)

class UpdateFeed private constructor(private val root: String, private val client: OkHttpClient) {
    // The public feed must never inherit a library's bearer interceptor.
    constructor(root: String = "https://github.com/chinrw/shuku/releases/download") : this(
        root, OkHttpClient.Builder().followSslRedirects(false).readTimeout(30, TimeUnit.SECONDS).build()
    )

    // The relay is always same-origin. Do not follow redirects to an external APK.
    constructor(library: Library) : this(
        library.image("/api/updates"),
        library.client.newBuilder().followRedirects(false).readTimeout(30, TimeUnit.SECONDS).build()
    )

    // This transport belongs only to the update panel, which runs one request at a time.
    @Volatile private var activeCall: Call? = null
    fun cancel() = activeCall?.cancel()

    private suspend fun <T> get(
        channel: Channel, asset: String, timeoutSeconds: Long, read: suspend (ResponseBody) -> T
    ): T = withContext(Dispatchers.IO) {
        val request = Request.Builder().url("$root/${channel.tag}/$asset").build()
        val call = client.newCall(request)
        call.timeout().timeout(timeoutSeconds, TimeUnit.SECONDS)
        activeCall = call
        try {
            currentCoroutineContext().ensureActive()
            call.execute().use { response ->
                if (!response.isSuccessful) throw HttpError(response.code)
                read(response.body!!)
            }
        } finally {
            activeCall = null
        }
    }

    suspend fun check(channel: Channel, installed: Long): Update? =
        get(channel, "pico-update.json", 30) { body ->
            val text = body.source().use {
                require(!it.request(16 * 1024L))
                it.readUtf8()
            }
            val json = JSONObject(text)
            val update = Update(json.getString("versionName"), json.getLong("versionCode"),
                json.getString("sha256"))
            require(json.getString("package") == "io.github.chinrw.shuku.pico")
            require(update.version.matches(Regex("""[0-9]+\.[0-9]+\.[0-9]+""")))
            require(update.sha256.matches(Regex("[0-9a-f]{64}")))
            update.takeIf { it.code > installed }
        }

    suspend fun download(
        channel: Channel, update: Update, file: File,
        progress: suspend (Long, Long) -> Unit = { _, _ -> }
    ) {
        try {
            // A 25 MB APK can take well over three minutes on a slow link. Bound
            // stalls with the read timeout independently of the overall transfer.
            get(channel, "shuku-pico-arm64.apk", 30 * 60L) { body ->
                val length = body.contentLength()
                var reported = 0L
                val digest = MessageDigest.getInstance("SHA-256")
                var total = 0L
                val buffer = ByteArray(64 * 1024)
                val input = body.byteStream()
                file.outputStream().use { output ->
                    while (true) {
                        currentCoroutineContext().ensureActive()
                        val count = input.read(buffer)
                        if (count < 0) break
                        total += count
                        if (total > 256L * 1024 * 1024) throw IOException("APK too large")
                        digest.update(buffer, 0, count)
                        output.write(buffer, 0, count)
                        if (total - reported >= 128 * 1024) {
                            progress(total, length)
                            reported = total
                        }
                    }
                }
                if (reported != total) progress(total, length)
                val hash = digest.digest().joinToString("") { "%02x".format(it) }
                require(total > 0 && hash == update.sha256) { "Invalid APK digest" }
            }
        } catch (e: Exception) {
            file.delete()
            throw e
        }
    }
}
