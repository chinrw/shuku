package io.github.chinrw.shuku.pico

import android.app.Application
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.LifecycleStartEffect
import coil.ImageLoader
import coil.compose.AsyncImage
import com.pico.spatial.ui.design.Button
import com.pico.spatial.ui.design.ButtonDefaults
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.TextField
import com.pico.spatial.ui.foundation.dsl.DefaultWindowContainer
import com.pico.spatial.ui.foundation.dsl.Stage
import com.pico.spatial.ui.foundation.dsl.launch
import com.pico.spatial.ui.foundation.hover.spatialHoverEffect
import com.pico.spatial.ui.platform.stub.SpatialLaunchActivity
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

class LaunchActivity : SpatialLaunchActivity()

const val STAGE = "ReadingRoom"

class Shuku : Application() {
    override fun onCreate() {
        super.onCreate()
        val immersive = mutableStateOf(false)
        val backdrop = mutableStateOf<(() -> Unit)?>(null)
        launch {
            DefaultWindowContainer {
                PicoTheme {
                    Box(Modifier.windowConstraints(minWidth = 1120.dp, minHeight = 680.dp)
                        .fillMaxSize(), contentAlignment = Alignment.Center) {
                        CompositionLocalProvider(LocalBackdrop provides backdrop) {
                            Home(immersive.value)
                        }
                    }
                }
            }
            // Full with no skybox gives a black surround. Keep the book in its window.
            Stage(id = STAGE) {
                if (immersive.value && backdrop.value != null) {
                    Backdrop { backdrop.value?.invoke() }
                }
                // System Home can stop the Stage without disposing its composition.
                LifecycleStartEffect(Unit) {
                    immersive.value = true
                    onStopOrDispose { immersive.value = false }
                }
            }
        }
    }
}

private val panel = glass.padding(40.dp)
private val field = Modifier.background(Color(0xFFF2F6F6), RoundedCornerShape(24.dp))
private val inputStyle = TextStyle(color = Color(0xFF12202B), fontSize = 24.sp)
private val hint = Color(0xFF485762)

@Composable
fun Action(label: String, enabled: Boolean = true, selected: Boolean = false, click: () -> Unit) {
    Button(onClick = click, enabled = enabled, size = ButtonDefaults.Max,
        colors = ButtonDefaults.buttonColors(
            containerColor = if (selected) mint else Color(0xFF314454),
            contentColor = if (selected) ink else Color.White)) {
        Text(label, maxLines = 1)
    }
}

private class Session(val api: Library, val name: String, val recent: Shelf, val initial: Shelf)

@Composable
private fun Home(immersive: Boolean) {
    var session by remember { mutableStateOf<Session?>(null) }
    val context = LocalContext.current
    val updates = remember { Updates(context.applicationContext) }
    LaunchedEffect(updates) { updates.start() }
    val prefs = remember { context.getSharedPreferences("shuku", 0) }
    var address by remember { mutableStateOf(prefs.getString("server", "")!!) }
    val current = session
    if (current == null) {
        val scope = rememberCoroutineScope()
        var token by remember { mutableStateOf("") }
        var busy by remember { mutableStateOf(false) }
        var error by remember { mutableStateOf("") }
        Column(Modifier.width(820.dp).then(panel), verticalArrangement = Arrangement.spacedBy(24.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(20.dp)) {
                Image(painterResource(R.drawable.book), null, Modifier.size(88.dp).clip(RoundedCornerShape(24.dp)))
                Text("Shuku", fontSize = 46.sp, color = Color.White)
                Text("连接书库", Modifier.weight(1f), fontSize = 28.sp, color = mint)
                UpdateButton(updates)
            }
            TextField(value = address, onValueChange = { address = normalizeAddress(it) }, enabled = !busy,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                textStyle = inputStyle, modifier = Modifier.fillMaxWidth().then(field),
                placeholder = { Text("http://192.168.1.10:3002", color = hint) })
            TextField(value = token, onValueChange = { token = it }, enabled = !busy,
                visualTransformation = PasswordVisualTransformation(),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
                textStyle = inputStyle, modifier = Modifier.fillMaxWidth().then(field),
                placeholder = { Text("设备令牌（可选，仅本次使用）", color = hint) })
            if (error.isNotEmpty()) Text(error, color = Color(0xFFFFBA93))
            Button(modifier = Modifier.fillMaxWidth(), size = ButtonDefaults.Max,
                enabled = !busy && address.isNotBlank(), colors = ButtonDefaults.buttonColors(
                    containerColor = Color(0xFF95E8CC), contentColor = Color(0xFF10222D)), onClick = {
                busy = true
                error = ""
                scope.launch {
                    try {
                        val api = Library(address.trim(), token.trim())
                        val name = api.name()
                        val recent = api.list(null)
                        val first = if (recent.books.isEmpty()) api.list("") else recent
                        prefs.edit().putString("server", api.origin.toString()).apply()
                        session = Session(api, name, recent, first)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        error = if (e is HttpError && e.status == 401) "请检查设备令牌"
                            else "连接失败，请检查书库地址和网络"
                    } finally { busy = false }
                }
            }) { Text(if (busy) "正在连接…" else "进入书库") }
        }
        if (updates.open) UpdatePanel(updates)
        return
    }
    val loader = remember(current) {
        ImageLoader.Builder(context).okHttpClient(current.api.client).diskCache(null).build()
    }
    DisposableEffect(loader) { onDispose { loader.shutdown() } }
    LibraryView(current, loader, immersive, updates) { session = null }
}

@Composable
private fun LibraryView(session: Session, loader: ImageLoader, immersive: Boolean, updates: Updates,
                        disconnect: () -> Unit) {
    val scope = rememberCoroutineScope()
    var shelf by remember { mutableStateOf(session.initial) }
    var query by remember { mutableStateOf(if (session.recent.books.isEmpty()) "" else null) }
    var search by remember { mutableStateOf("") }
    var offset by remember { mutableIntStateOf(0) }
    var busy by remember { mutableStateOf(false) }
    var message by remember { mutableStateOf("") }
    val options = remember { ReadingOptions() }
    var selected by remember { mutableStateOf<Book?>(null) }

    fun load(q: String?, start: Int = 0) {
        if (busy) return
        busy = true
        scope.launch {
            try {
                shelf = session.api.list(q, start)
                query = q
                offset = start
                message = ""
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                message = "加载失败，请检查网络或重新连接"
            } finally { busy = false }
        }
    }

    val book = selected
    if (book != null) {
        Reader(book, session.api, loader, options, immersive) {
            selected = null
            load(query, offset)
        }
        return
    }
    Column(Modifier.fillMaxSize().then(panel), verticalArrangement = Arrangement.spacedBy(18.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(session.name, Modifier.weight(1f), color = Color.White, fontSize = 32.sp,
                maxLines = 1, overflow = TextOverflow.Ellipsis)
            Action("最近阅读", !busy, query == null) { search = ""; load(null) }
            Action("全部", !busy, query == "") { search = ""; load("") }
            TextField(value = search, onValueChange = { search = it }, textStyle = inputStyle,
                modifier = Modifier.width(280.dp).then(field), placeholder = { Text("搜索书库", color = hint) })
            Action("搜索", !busy, !query.isNullOrEmpty()) { load(search) }
            Action("切换", !busy, click = disconnect)
        }
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
            val label = when {
                busy -> "加载中…"
                message.isNotEmpty() -> message
                query == null -> "最近阅读 · ${shelf.books.size} 本"
                !query.isNullOrEmpty() -> "搜索结果 · ${shelf.total} 本"
                else -> "全部书目 · ${shelf.total} 本"
            }
            Text(label, Modifier.weight(1f), color = Color(0xFF95E8CC), fontSize = 22.sp)
            UpdateButton(updates)
            if (offset > 0) Action("上一批", !busy) { load(query, offset - BATCH) }
            if (offset + BATCH < shelf.total) Action("下一批", !busy) { load(query, offset + BATCH) }
        }
        if (!busy && shelf.books.isEmpty()) {
            val empty = when {
                query == null -> "暂无阅读记录，点「全部」浏览书库"
                query.isNullOrBlank() -> "书库还是空的"
                else -> "没有找到相关书目，试试其他关键词"
            }
            Text(empty, color = Color.White, fontSize = 24.sp)
        }
        key(query, offset) {
            LazyVerticalGrid(columns = GridCells.Adaptive(264.dp),
                horizontalArrangement = Arrangement.spacedBy(20.dp),
                verticalArrangement = Arrangement.spacedBy(24.dp)) {
                items(shelf.books, key = { it.id }) { item ->
                    Column(Modifier.clip(RoundedCornerShape(16.dp))
                        .background(Color.White.copy(alpha = 0.08f)).spatialHoverEffect()
                        .clickable(enabled = !busy) { selected = item }.padding(16.dp),
                        verticalArrangement = Arrangement.spacedBy(6.dp)) {
                        AsyncImage(item.cover, item.title, imageLoader = loader, contentScale = ContentScale.Fit,
                            modifier = Modifier.fillMaxWidth().aspectRatio(0.72f))
                        Text(item.title, fontSize = 26.sp, maxLines = 2, overflow = TextOverflow.Ellipsis, color = Color.White)
                        if (item.page != null && item.count > 0) {
                            ProgressLine((item.page + 1f) / item.count, Modifier.fillMaxWidth())
                        }
                        Text(item.page?.let { "${it + 1} / ${item.count}" } ?: "${item.count} 页",
                            color = Color(0xFF95E8CC), fontSize = 22.sp)
                    }
                }
            }
        }
    }
    if (updates.open) UpdatePanel(updates)
}
