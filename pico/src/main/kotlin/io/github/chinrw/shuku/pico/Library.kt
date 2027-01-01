package io.github.chinrw.shuku.pico

import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject

data class Book(val id: Long, val title: String, val cover: String, val count: Int, val page: Int?)
data class Shelf(val books: List<Book>, val total: Int)
data class Page(val url: String, val width: Int, val height: Int, val broken: Boolean = false, val number: Int = 1) {
    val wide get() = width > height
    val aspect get() = width.toFloat() / height
}
data class Turn(val page: Int, val time: Long, val finishedAt: Long? = null)
class HttpError(val status: Int) : IOException()

const val BATCH = 30

// Chinese IMEs can emit full-width delimiters even for a numeric LAN address.
fun normalizeAddress(value: String) = value.replace('。', '.').replace('．', '.')
    .replace('：', ':').replace('／', '/')

class Library(address: String, token: String) {
    val origin = (if ("://" in address) address else "http://$address").toHttpUrl().also {
        require(it.username.isEmpty() && it.password.isEmpty() && it.encodedPath == "/" &&
            it.query == null && it.fragment == null)
    }

    // Both Coil and the JSON client use this origin-bound transport.
    val client = OkHttpClient.Builder().followRedirects(false).addInterceptor { chain ->
        val request = chain.request()
        require(request.url.newBuilder().encodedPath("/").query(null).fragment(null).build() == origin)
        chain.proceed(if (token.isEmpty()) request else
            request.newBuilder().header("Authorization", "Bearer $token").build())
    }.build()

    fun image(path: String): String {
        require(path.startsWith("/api/"))
        return origin.resolve(path)!!.toString()
    }

    private suspend fun json(url: HttpUrl, body: JSONObject? = null) = withContext(Dispatchers.IO) {
        val request = Request.Builder().url(url)
        if (body != null) request.put(body.toString().toRequestBody("application/json".toMediaType()))
        client.newCall(request.build()).execute().use {
            if (!it.isSuccessful) throw HttpError(it.code)
            JSONObject(it.body!!.string())
        }
    }

    suspend fun name() = json(origin.resolve("/api/info")!!).getString("name")

    suspend fun list(query: String?, offset: Int = 0): Shelf {
        val url = if (query == null) origin.resolve("/api/recent?group_editions=false&limit=$BATCH")!!
        else origin.resolve("/api/search?group_editions=false&limit=$BATCH&offset=$offset")!!
            .newBuilder().addQueryParameter("q", query).build()
        val result = json(url)
        val items = result.getJSONArray("items")
        val books = List(items.length()) { index ->
            val item = items.getJSONObject(index)
            Book(item.getLong("id"), item.getString("title"), image(item.getString("cover_url")),
                item.getInt("page_count"), item.optJSONObject("progress")?.getInt("page"))
        }
        return Shelf(books, result.optInt("total", books.size))
    }

    suspend fun pages(id: Long): List<Page> {
        val pages = json(origin.resolve("/api/archives/$id/pages")!!).getJSONArray("pages")
        return List(pages.length()) {
            val item = pages.getJSONObject(it)
            Page(image(item.getString("url")), item.getInt("width").coerceAtLeast(1),
                item.getInt("height").coerceAtLeast(1), item.optBoolean("broken"), it + 1)
        }
    }

    suspend fun report(id: Long, turn: Turn): Boolean {
        val body = JSONObject().put("page", turn.page).put("client_time", turn.time)
        turn.finishedAt?.takeIf { it != turn.time }?.let { body.put("last_page_time", it) }
        return json(origin.resolve("/api/archives/$id/progress")!!, body).getBoolean("accepted")
    }
}

// Keep the cover and landscape scans alone, as in web/src/lib/spreads.ts.
fun spreads(pages: List<Page>, paired: Boolean): List<IntRange> = buildList {
    var i = 0
    while (i < pages.size) {
        val pair = paired && i > 0 && i < pages.lastIndex && !pages[i].wide && !pages[i + 1].wide
        val end = if (pair) i + 1 else i
        add(i..end)
        i = end + 1
    }
}

enum class TurnSide(val label: String) {
    Follow("翻页随书"), Left("点左前进"), Right("点右前进");

    fun forwardOnLeft(rtl: Boolean) = this == Left || (this == Follow && rtl)
}

// Only user turns advance the clock. A retry keeps its original timestamp.
class Progress {
    private var clock = 0L
    var pending: Turn? = null
        private set

    fun turn(page: Int, last: Int, now: Long = System.currentTimeMillis()) {
        clock = maxOf(clock + 1, now)
        pending = Turn(page, clock, if (page == last) clock else pending?.finishedAt)
    }

    fun acknowledge(sent: Turn, accepted: Boolean) {
        val current = pending ?: return
        if (current == sent) pending = null
        else if (accepted && sent.finishedAt == current.finishedAt) {
            pending = current.copy(finishedAt = null)
        }
    }
}
