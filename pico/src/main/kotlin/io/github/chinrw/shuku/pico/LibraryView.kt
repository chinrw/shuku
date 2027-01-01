package io.github.chinrw.shuku.pico

import android.content.Context
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.grid.*
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import coil.ImageLoader
import coil.compose.AsyncImage
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.TextField
import com.pico.spatial.ui.foundation.hover.spatialHoverEffect
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch

// Only preferences persist. Searches and scroll positions stay in this session.
class LibraryPosition(context: Context, private val origin: String) {
    private val prefs = context.getSharedPreferences("shelves", Context.MODE_PRIVATE)
    private val sort = ShelfSort.entries.find { it.key == prefs.getString("$origin.sort", null) } ?: ShelfSort.Date
    var options by mutableStateOf(ShelfOptions(sort = sort,
        desc = prefs.getBoolean("$origin.desc", sort.defaultDesc),
        pageSize = prefs.getInt("$origin.size", 100),
        hideFinished = prefs.getBoolean("$origin.hide", false),
        groupSeries = prefs.getBoolean("$origin.series", true),
        groupEditions = prefs.getBoolean("$origin.editions", true)))
    var list by mutableStateOf(prefs.getBoolean("$origin.list", false))
    var query by mutableStateOf("")
    var offset by mutableIntStateOf(0)
    val grid = LazyGridState()

    fun forget() {
        val edit = prefs.edit()
        for (key in listOf("sort", "desc", "size", "hide", "series", "editions", "list")) {
            edit.remove("$origin.$key")
        }
        edit.apply()
    }

    fun save() {
        prefs.edit().putString("$origin.sort", options.sort.key)
            .putBoolean("$origin.desc", options.desc).putInt("$origin.size", options.pageSize)
            .putBoolean("$origin.hide", options.hideFinished).putBoolean("$origin.series", options.groupSeries)
            .putBoolean("$origin.editions", options.groupEditions).putBoolean("$origin.list", list).apply()
    }
}

data class Shelves(val results: Shelf, val recent: List<Book>)

suspend fun Library.shelves(q: String, start: Int, options: ShelfOptions): Shelves = coroutineScope {
    val recent = async {
        if (q.isNotEmpty() || options.filtered || start != 0) return@async emptyList()
        try {
            list(null, options = options).books
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            emptyList()
        }
    }
    Shelves(list(q, start, options), recent.await())
}

class Session(val api: Library, val name: String, val position: LibraryPosition, val initial: Shelves) {
    var reader by mutableStateOf<ReadingRoute?>(null)
}

@Composable
fun LibraryView(
    session: Session, loader: ImageLoader, immersive: Boolean, updates: Updates,
    reading: ReadingOptions, warning: String, switch: () -> Unit
) {
    val scope = rememberCoroutineScope()
    val state = session.position
    var shelves by remember { mutableStateOf(session.initial) }
    var facets by remember { mutableStateOf(ShelfFacets()) }
    var search by remember { mutableStateOf(state.query) }
    var busy by remember { mutableStateOf(false) }
    var message by remember { mutableStateOf(warning) }
    var sortOpen by remember { mutableStateOf(false) }
    var filtersOpen by remember { mutableStateOf(false) }
    val options = state.options

    fun load(next: ShelfOptions = options, q: String = state.query, start: Int = 0, reset: Boolean = true) {
        if (busy) return
        busy = true
        scope.launch {
            try {
                val result = session.api.shelves(q, start, next)
                shelves = result
                state.query = q
                state.offset = start
                state.options = next
                state.save()
                message = ""
                if (reset) state.grid.scrollToItem(0)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                message = if (e is HttpError && e.status == 400) "搜索或筛选条件无效"
                    else "加载失败，请检查网络或切换服务器"
            } finally { busy = false }
        }
    }

    fun random() {
        if (busy) return
        busy = true
        scope.launch {
            try {
                session.reader = ReadingRoute(session.api.random(state.query, options))
                message = ""
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                message = if (e is HttpError && e.status == 404) "没有符合条件的书目" else "随机选书失败"
            } finally { busy = false }
        }
    }

    val route = session.reader
    if (route != null) {
        Reader(route, session.api, loader, reading, immersive) {
            session.reader = null
            load(start = state.offset, reset = false)
        }
        return
    }
    LaunchedEffect(session) {
        try {
            facets = session.api.facets()
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            // Categories and saved tags are optional on older servers.
        }
    }

    val shelf = shelves.results
    val entries = shelves.recent
    Column(Modifier.fillMaxSize().then(panel), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(session.name, Modifier.weight(1f).spatialHoverEffect().clickable(onClick = switch)
                .padding(vertical = 10.dp), color = Color.White, fontSize = 32.sp,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            Action("切换", click = switch)
            TextField(value = search, onValueChange = { search = it }, textStyle = inputStyle,
                modifier = Modifier.width(324.dp).then(field), placeholder = { Text("搜索书库", color = hint) })
            Action("搜索", !busy, state.query.isNotEmpty()) { load(q = search.trim()) }
            UpdateButton(updates)
        }
        LazyRow(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
            item {
                Action("全部", !busy, !options.filtered && state.query.isEmpty() && !options.hideFinished) {
                    search = ""
                    load(options.copy(category = null, tags = emptySet(), filter = null, hideFinished = false), "")
                }
            }
            item {
                val active = options.filter == ShelfFilter.New
                Action("新书" + (facets.newCount?.let { " $it" } ?: ""), !busy, active) {
                    load(options.copy(filter = if (active) null else ShelfFilter.New))
                }
            }
            item {
                Action("隐藏读完的", !busy, options.hideFinished) {
                    load(options.copy(hideFinished = !options.hideFinished,
                        filter = options.filter?.takeUnless { it == ShelfFilter.Finished }))
                }
            }
            item { Action("筛选", !busy, options.filtered) { filtersOpen = true } }
            items(facets.categories) { cat ->
                val active = options.category == cat.id
                Action("${cat.name}  ${cat.count}", !busy, active) {
                    load(options.copy(category = if (active) null else cat.id))
                }
            }
            items(facets.tags) { tag ->
                val active = tag in options.tags
                Action(tag, !busy, active) {
                    load(options.copy(tags = if (active) options.tags - tag else options.tags + tag))
                }
            }
        }
        if (message.isNotEmpty()) Text(message, color = Color(0xFFFFBA93), fontSize = 22.sp)
        LazyVerticalGrid(columns = if (state.list) GridCells.Fixed(1) else GridCells.Adaptive(180.dp),
            state = state.grid, horizontalArrangement = Arrangement.spacedBy(16.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp)) {
            if (entries.isNotEmpty()) {
                item(key = "recent", span = { GridItemSpan(maxLineSpan) }) {
                    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                        Text("最近阅读", fontSize = 26.sp, color = Color.White)
                        LazyRow(horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                            items(entries) { item ->
                                BookCard(item, loader, !busy, horizontal = true, recent = true) { session.reader = ReadingRoute(item) }
                            }
                        }
                    }
                }
            }
            item(key = "tools", span = { GridItemSpan(maxLineSpan) }) {
                Row(verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    val title = when {
                        state.query.isNotEmpty() -> "搜索结果"
                        options.filter != null -> options.filter.label
                        else -> "书库"
                    }
                    Text(if (busy) "加载中…" else "$title  ·  ${shelf.total} 本",
                        Modifier.weight(1f), fontSize = 26.sp, color = Color.White, maxLines = 1)
                    Action(options.sort.label, !busy) { sortOpen = true }
                    Action(if (options.desc) "降序" else "升序", !busy) { load(options.copy(desc = !options.desc)) }
                    Action("随机一本", !busy && shelf.total > 0) { random() }
                    Action(if (state.list) "封面" else "列表") { state.list = !state.list; state.save() }
                }
            }
            if (shelf.total > options.pageSize || state.offset > 0) {
                item(key = "pager", span = { GridItemSpan(maxLineSpan) }) {
                    Row(horizontalArrangement = Arrangement.spacedBy(16.dp), verticalAlignment = Alignment.CenterVertically) {
                        Action("上一页", !busy && state.offset > 0) {
                            load(start = maxOf(0, state.offset - options.pageSize))
                        }
                        Text("${state.offset / options.pageSize + 1} / ${(shelf.total + options.pageSize - 1) / options.pageSize}",
                            fontSize = 22.sp, color = mint)
                        Action("下一页", !busy && state.offset + options.pageSize < shelf.total) {
                            load(start = state.offset + options.pageSize)
                        }
                    }
                }
            }
            if (!busy && shelf.books.isEmpty()) {
                item(span = { GridItemSpan(maxLineSpan) }) {
                    Text(if (options.filtered || state.query.isNotEmpty() || options.hideFinished)
                        "没有找到相关书目，试试其他条件" else "书库还是空的", color = mint, fontSize = 24.sp)
                }
            }
            items(shelf.books) { item ->
                BookCard(item, loader, !busy, horizontal = state.list, recent = false) { session.reader = ReadingRoute(item) }
            }
        }
    }
    if (sortOpen || filtersOpen) {
        val close = { sortOpen = false; filtersOpen = false }
        Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.42f))
            .clickable { close() }, contentAlignment = Alignment.Center) {
            ShelfMenu(options, sortOpen, close) { next -> close(); load(next) }
        }
    }
}

@Composable
private fun BookCard(item: Book, loader: ImageLoader, enabled: Boolean, horizontal: Boolean,
                     recent: Boolean, open: () -> Unit) {
    val frame = Modifier.then(if (recent) Modifier.width(344.dp) else Modifier.fillMaxWidth())
        .clip(RoundedCornerShape(18.dp)).background(Color.White.copy(alpha = 0.08f))
        .spatialHoverEffect().clickable(enabled = enabled, onClick = open).padding(12.dp)
    @Composable fun Cover(modifier: Modifier) {
        AsyncImage(item.cover, null, imageLoader = loader, contentScale = ContentScale.Fit,
            modifier = modifier.aspectRatio(0.72f).clip(RoundedCornerShape(8.dp)))
    }
    @Composable fun Details() {
        Text(item.seriesName ?: item.title, color = Color.White, fontSize = 23.sp, maxLines = 2,
            overflow = TextOverflow.Ellipsis)
        val count = when {
            item.volumes > 1 -> "${item.volumes} 本  ·  "
            item.editions > 1 -> "${item.editions} 版  ·  "
            else -> ""
        }
        val position = item.page?.let { "${it + 1} / ${item.count}" } ?: "${item.count} 页"
        Text((if (recent) "续读 " else "") + count + position + if (item.finished) "  已读完" else "",
            maxLines = 1, overflow = TextOverflow.Ellipsis, color = mint, fontSize = 19.sp)
        if (item.page != null && item.count > 0) ProgressLine((item.page + 1f) / item.count, Modifier.fillMaxWidth())
    }
    if (horizontal) {
        Row(frame, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
            Cover(Modifier.height(132.dp))
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(8.dp)) { Details() }
        }
    } else {
        Column(frame, verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Cover(Modifier.fillMaxWidth())
            Details()
        }
    }
}

@Composable
private fun ShelfMenu(options: ShelfOptions, sort: Boolean, close: () -> Unit, apply: (ShelfOptions) -> Unit) {
    Column(glass.width(770.dp).verticalScroll(rememberScrollState()).padding(30.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(if (sort) "排序方式" else "书库筛选", Modifier.weight(1f), color = Color.White, fontSize = 28.sp)
            Action("返回", click = close)
        }
        if (sort) {
            for (row in ShelfSort.entries.chunked(3)) Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                for (by in row) Action(by.label, selected = options.sort == by) {
                    apply(options.copy(sort = by, desc = if (by == options.sort) options.desc else by.defaultDesc))
                }
            }
        } else {
            for (row in ShelfFilter.entries.chunked(3)) Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                for (f in row) Action(f.label, selected = options.filter == f) {
                    apply(options.copy(filter = f.takeUnless { it == options.filter },
                        hideFinished = options.hideFinished && f != ShelfFilter.Finished))
                }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Action("合并系列", selected = options.groupSeries) { apply(options.copy(groupSeries = !options.groupSeries)) }
                Action("合并版本", selected = options.groupEditions) { apply(options.copy(groupEditions = !options.groupEditions)) }
            }
            Text("每页本数", color = mint, fontSize = 22.sp)
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                for (size in PAGE_SIZES) Action("$size 本", selected = options.pageSize == size) {
                    apply(options.copy(pageSize = size))
                }
            }
        }
    }
}
