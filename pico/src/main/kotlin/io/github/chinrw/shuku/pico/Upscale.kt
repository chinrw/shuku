package io.github.chinrw.shuku.pico

import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit
import okhttp3.HttpUrl.Companion.toHttpUrl
import org.json.JSONObject

private const val MAX_PIXELS = 64_000_000L

class UpscaleInfo(val maxEdge: Int, val concurrency: Int) {
    private val slots = Semaphore(concurrency)

    fun enhanced(page: Page): Page? {
        if (page.broken || page.animated || page.width !in 1..maxEdge || page.height !in 1..maxEdge ||
            page.width.toLong() * page.height > MAX_PIXELS / 4) return null
        return page.copy(url = page.variant("upscale", "1"), width = page.width * 2, height = page.height * 2)
    }

    // Wait for this spread before starting any speculative work. Cancellation on turn
    // releases the same per-server slots used by the next spread.
    suspend fun load(
        visible: List<Page>, ahead: List<Page>, fetch: suspend (Page, Page) -> Unit
    ) {
        for (batch in listOf(visible, ahead)) coroutineScope {
            for (page in batch) {
                val target = enhanced(page) ?: continue
                launch { slots.withPermit { fetch(page, target) } }
            }
        }
    }

    companion object {
        fun from(info: JSONObject): UpscaleInfo? {
            val value = info.optJSONObject("upscale") ?: return null
            val limit = value.optInt("max_edge")
            if (!value.optBoolean("enabled") || value.optInt("scale", 2) != 2 || limit <= 0) return null
            return UpscaleInfo(limit, value.optInt("concurrency", 1).coerceIn(1, 2))
        }
    }
}

private fun Page.variant(name: String, value: String) =
    url.toHttpUrl().newBuilder().addQueryParameter(name, value).build().toString()

fun Page.displayPage(autoQuality: Boolean, zoomed: Boolean, targetWidth: Int): Page {
    if (!autoQuality || zoomed || animated || broken || targetWidth <= 0 ||
        width.toLong() * height > MAX_PIXELS) return this
    val tier = when {
        targetWidth <= 1440 -> 1440
        targetWidth <= 2160 -> 2160
        else -> return this
    }
    if (width <= tier) return this
    return copy(url = variant("w", tier.toString()), width = tier,
        height = maxOf(1, (height.toLong() * tier / width).toInt()))
}

// Never request a previous page; finish the pair if the budget ends mid-spread.
fun upscaleAhead(pages: List<Page>, groups: List<IntRange>, index: Int, limit: Int): List<Page> = buildList {
    if (index !in groups.indices || limit !in prefetchCounts) return@buildList
    for (i in index + 1 until groups.size) {
        if (size >= limit) break
        for (n in groups[i]) add(pages[n])
    }
}
