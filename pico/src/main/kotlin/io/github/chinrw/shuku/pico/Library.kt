package io.github.chinrw.shuku.pico

import java.io.IOException
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.withContext
import okhttp3.HttpUrl
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONException
import org.json.JSONObject

data class Book(
    val id: Long, val title: String, val cover: String, val count: Int, val page: Int?,
    val seriesName: String? = null, val volumes: Int = 0, val editions: Int = 0,
    val finished: Boolean = false, val isNew: Boolean = false, val dateAdded: Long = 0
)
data class Shelf(val books: List<Book>, val total: Int)
data class Page(val url: String, val width: Int, val height: Int, val broken: Boolean = false,
                val number: Int = 1, val animated: Boolean = false) {
    val wide get() = width > height
    val aspect get() = width.toFloat() / height
}
data class Turn(val page: Int, val time: Long, val finishedAt: Long? = null)
class HttpError(val status: Int) : IOException()

const val BATCH = 100
val PAGE_SIZES = listOf(50, BATCH, 200)

enum class ShelfSort(val key: String, val label: String) {
    Title("title", "标题"), Date("date", "加入时间"), Pages("pages", "页数"),
    Artist("ns:artist", "作者"), Group("ns:group", "社团"), Parody("ns:parody", "原作");

    val defaultDesc get() = this == Date
}

enum class ShelfFilter(val key: String, val label: String) {
    New("new", "新书"), Unread("unread", "没读过"), Reading("reading", "读了一半"),
    Finished("finished", "读完"), Untagged("untagged", "未打标签"), MissingSource("missing_source", "缺来源")
}

data class ShelfOptions(
    val sort: ShelfSort = ShelfSort.Date, val desc: Boolean = sort.defaultDesc,
    val pageSize: Int = BATCH, val filter: ShelfFilter? = null, val hideFinished: Boolean = false,
    val category: Long? = null, val tags: Set<String> = emptySet(),
    val groupSeries: Boolean = true, val groupEditions: Boolean = true
) {
    // Hiding finished books only affects the main list, not the recent row.
    val filtered get() = filter != null || category != null || tags.isNotEmpty()
}

data class ShelfCategory(val id: Long, val name: String, val count: Int)
data class ShelfFacets(
    val categories: List<ShelfCategory> = emptyList(),
    val tags: List<String> = emptyList(),
    val newCount: Int? = null
)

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
        val authorized = if (token.isEmpty()) request else
            request.newBuilder().header("Authorization", "Bearer $token").build()
        if (request.url.queryParameter("upscale") != "1") return@addInterceptor chain.proceed(authorized)
        // The server may retry a timed-out worker. Never let Coil cache an original
        // returned with HTTP 200 under the enhanced URL.
        val response = chain.withReadTimeout(120, TimeUnit.SECONDS).proceed(authorized)
        if (response.isSuccessful && response.header("X-Shuku-Upscaled") != "1") {
            response.close()
            throw IOException("Upscale not available")
        }
        response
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

    var picoUpdates: Boolean = false
        private set
    var upscale: UpscaleInfo? = null
        private set

    suspend fun name(): String {
        val info = json(origin.resolve("/api/info")!!)
        picoUpdates = info.optBoolean("pico_updates")
        upscale = UpscaleInfo.from(info)
        return info.getString("name")
    }

    private fun book(item: JSONObject, options: ShelfOptions? = null): Book {
        val series = item.optJSONObject("series")?.takeIf { options?.groupSeries == true }
        val editions = item.optJSONObject("editions")?.takeIf {
            options?.groupEditions == true && series == null && it.optInt("count") > 1
        }
        // Collapsed cards can represent a different volume or edition from the one to open.
        val target = series?.let { item.optJSONObject("resume") } ?: editions?.optJSONObject("resume") ?: item
        val progress = target.optJSONObject("progress")
        return Book(
            target.getLong("id"), target.getString("title"), image(target.getString("cover_url")),
            target.getInt("page_count"), progress?.getInt("page"),
            seriesName = series?.getString("name"), volumes = series?.optInt("volumes") ?: 0,
            editions = editions?.getInt("count") ?: 0, finished = progress?.optBoolean("finished") == true,
            isNew = item.optBoolean("is_new") && progress == null && item.optJSONObject("progress") == null,
            dateAdded = item.optLong("date_added")
        )
    }

    private fun scope(path: String, query: String, options: ShelfOptions) =
        origin.resolve(path)!!.newBuilder().apply {
            addQueryParameter("q", query)
            options.category?.let { addQueryParameter("category", it.toString()) }
            val filters = listOfNotNull(options.filter?.key, if (options.hideFinished) "unfinished" else null)
            if (filters.isNotEmpty()) addQueryParameter("filter", filters.joinToString(","))
            for (tag in options.tags) addQueryParameter("tag", tag)
        }

    suspend fun list(query: String?, offset: Int = 0, options: ShelfOptions = ShelfOptions()): Shelf {
        val url = if (query == null) {
            origin.resolve("/api/recent?limit=20")!!.newBuilder()
        } else {
            scope("/api/search", query, options)
                .addQueryParameter("sort", options.sort.key)
                .addQueryParameter("order", if (options.desc) "desc" else "asc")
                .addQueryParameter("offset", offset.toString())
                .addQueryParameter("limit", options.pageSize.toString())
        }
        if (options.groupSeries) url.addQueryParameter("group", "series")
        url.addQueryParameter("group_editions", options.groupEditions.toString())
        val result = json(url.build())
        val items = result.getJSONArray("items")
        val books = List(items.length()) { book(items.getJSONObject(it), options) }
        return Shelf(books, result.optInt("total", books.size))
    }

    suspend fun random(query: String, options: ShelfOptions): Book {
        val id = json(scope("/api/random", query, options).build()).getLong("id")
        return book(json(origin.resolve("/api/archives/$id")!!))
    }

    // A missing optional endpoint must not hide the other set of controls.
    private suspend fun <T> facet(path: String, parse: (JSONObject) -> T): T? = try {
        parse(json(origin.resolve(path)!!))
    } catch (_: IOException) {
        null
    } catch (_: JSONException) {
        null
    }

    suspend fun facets(): ShelfFacets = coroutineScope {
        val tags = async {
            facet("/api/saved-tags") { result ->
                val items = result.getJSONArray("tags")
                List(items.length()) { items.getString(it) }
            }
        }
        val categories = facet("/api/categories") { result ->
            val items = result.getJSONArray("categories")
            val shelves = buildList {
                for (i in 0 until items.length()) {
                    val item = items.getJSONObject(i)
                    if (!item.optBoolean("duplicates")) {
                        add(ShelfCategory(item.getLong("id"), item.getString("name"), item.getInt("count")))
                    }
                }
            }
            ShelfFacets(shelves, newCount = if (result.isNull("new_count")) null else result.getInt("new_count"))
        }
        (categories ?: ShelfFacets()).copy(tags = tags.await().orEmpty())
    }

    suspend fun pages(id: Long): List<Page> {
        val pages = json(origin.resolve("/api/archives/$id/pages")!!).getJSONArray("pages")
        return List(pages.length()) {
            val item = pages.getJSONObject(it)
            val width = item.getInt("width")
            val height = item.getInt("height")
            Page(image(item.getString("url")), width.coerceAtLeast(1), height.coerceAtLeast(1),
                item.optBoolean("broken") || width <= 0 || height <= 0, it + 1, item.optBoolean("animated"))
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
