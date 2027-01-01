package io.github.chinrw.shuku.pico

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import coil.ImageLoader
import coil.request.ImageRequest
import coil.size.Precision
import coil.size.Scale
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.windows.Toolbar
import com.pico.spatial.ui.platform.containers.LocalSpatialNavigator
import com.pico.spatial.ui.platform.containers.OpenStageResult
import com.pico.spatial.ui.platform.containers.StageStyle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlin.math.roundToInt

@Composable
fun Reader(
    book: Book, api: Library, loader: ImageLoader, options: ReadingOptions,
    immersive: Boolean, leave: () -> Unit
) {
    val scope = rememberCoroutineScope()
    val navigator = LocalSpatialNavigator.current
    var busy by remember { mutableStateOf(false) }
    var message by remember { mutableStateOf("") }
    var pages by remember { mutableStateOf(emptyList<Page>()) }
    var reload by remember { mutableIntStateOf(0) }
    var page by remember { mutableIntStateOf(book.page ?: 0) }
    val paired = options.paired
    val rtl = options.rtl
    var panel by remember { mutableStateOf(false) }
    var view by remember(page, paired, rtl) { mutableStateOf(Viewport()) }
    val minimal = options.taps == TapMode.Minimal
    var controls by remember { mutableStateOf(!minimal) }
    var saving by remember { mutableStateOf<Job?>(null) }
    val progress = remember(book.id) { Progress() }
    var syncFailed by remember { mutableStateOf(false) }
    val forwardLeft = options.direction.forwardOnLeft(rtl)

    LaunchedEffect(reload) {
        message = "加载中…"
        try {
            val result = api.pages(book.id)
            message = if (result.isEmpty()) "没有可读页面" else ""
            page = page.coerceIn(0, result.lastIndex.coerceAtLeast(0))
            pages = result
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) { message = "无法加载页面，请重试" }
    }

    val groups = remember(pages, paired) { spreads(pages, paired) }
    // Read the latest page even when two releases land before the next frame.
    val index by remember(groups) { derivedStateOf { groups.indexOfFirst { page in it } } }
    val visible = groups.getOrNull(index)
    val context = LocalContext.current
    // Match visible and prefetched decodes, even before the window is enlarged.
    fun request(scan: Page): ImageRequest {
        val (w, h) = scan.decodeSize()
        return ImageRequest.Builder(context).data(scan.url)
            .size(w, h).scale(Scale.FIT).precision(Precision.EXACT).build()
    }

    DisposableEffect(pages, index, paired) {
        val next = groups.getOrNull(index + 1)
        val requests = next?.filterNot { pages[it].broken }?.map {
            loader.enqueue(request(pages[it]))
        }
        onDispose { requests?.forEach { it.dispose() } }
    }

    fun save() {
        if (saving?.isActive == true) return
        syncFailed = false
        saving = scope.launch {
            while (true) {
                val event = progress.pending ?: break
                try {
                    val accepted = api.report(book.id, event)
                    progress.acknowledge(event, accepted)
                    message = if (accepted) "" else "其他设备的进度更新"
                } catch (e: CancellationException) {
                    throw e
                } catch (e: Exception) {
                    if (progress.pending == event) {
                        syncFailed = true
                        controls = true
                        panel = false
                        break
                    }
                }
            }
        }
    }

    fun turn(delta: Int) {
        if (busy) return
        val target = groups.getOrNull(index + delta)
        if (target == null) {
            if (minimal) controls = true
            return
        }
        page = target.last
        progress.turn(page, pages.lastIndex)
        save()
    }

    fun changeSpace(exit: Boolean, discard: Boolean = false) {
        if (busy) return
        busy = true
        scope.launch {
            try {
                if (exit && !discard) {
                    saving?.join()
                    if (syncFailed) return@launch
                }
                if (immersive) navigator.closeStage()
                else if (!exit && navigator.openStage(STAGE, StageStyle.Full) !is OpenStageResult.Allowed)
                    message = "当前无法进入沉浸模式"
                if (exit) leave()
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                message = "空间切换失败，请重试"
            } finally { busy = false }
        }
    }

    val backdrop = LocalBackdrop.current
    val acceptBackground = immersive && minimal && !controls && view.zoom == 1f &&
        visible != null && !panel && !busy && !syncFailed && message.isEmpty()
    val advance by rememberUpdatedState { turn(1) }
    DisposableEffect(backdrop, acceptBackground) {
        if (acceptBackground) backdrop.value = { advance() }
        onDispose { backdrop.value = null }
    }

    fun closePanel() {
        panel = false
        if (options.taps == TapMode.Minimal) controls = false
    }

    val sideways = options.rotation != 0
    @Composable fun LayoutAndZoom() {
        Action(if (paired) "改单页" else "改双页") { options.paired = !paired }
        val label = if (view.zoom == 1f) "放大" else "还原 ${(view.zoom * 100).roundToInt()}%"
        Action(label, selected = view.zoom > 1f) {
            view = if (view.zoom == 1f) Viewport(2f) else Viewport()
        }
    }

    @Composable fun Space() {
        Action(if (immersive) "退出沉浸" else "沉浸", !busy, selected = !immersive) { changeSpace(false) }
    }

    @Composable fun Dock() {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Action("书库", !busy && !syncFailed) { changeSpace(true) }
            if (visible == null) Action("重试") { reload++ }
            else {
                val range = if (visible.first == visible.last) "${visible.last + 1}"
                    else "${visible.first + 1}–${visible.last + 1}"
                @Composable fun Step(forward: Boolean) {
                    val enabled = if (forward) index < groups.lastIndex else index > 0
                    Action(if (forward) "下一屏" else "上一屏", !busy && enabled) {
                        turn(if (forward) 1 else -1)
                    }
                }
                Step(forwardLeft)
                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                    Text("$range / ${pages.size}", fontSize = 21.sp,
                        color = if (sideways) Color.White else Color(0xFF12222B))
                    ProgressLine((visible.last + 1f) / pages.size, Modifier.width(88.dp), forwardLeft, !sideways)
                }
                Step(!forwardLeft)
                if (!sideways) LayoutAndZoom()
                Action("调节") { panel = true }
                if (!sideways) Space()
            }
        }
    }

    Box(Modifier.fillMaxSize().readingAxes(options.rotation), contentAlignment = Alignment.Center) {
        val showDock = (controls || visible == null) && !panel
        if (visible != null) {
            val scans = remember(visible, pages, rtl) {
                (if (rtl) visible.reversed() else visible).map { pages[it] }
            }
            // Reserve the part of the PICO toolbar that overlaps the paper.
            val inset = if (!controls) 0.dp else if (sideways) 180.dp else 72.dp
            key(reload, options.rotation, visible) {
                Box(Modifier.fillMaxSize().padding(bottom = inset)) {
                    ReadingSurface(scans, loader, ::request, view, { view = it }, forwardLeft,
                        options.taps, options.dim, controls, { controls = !controls }, { turn(it) }, { reload++ })
                }
            }
        }
        if (showDock && sideways) {
            Column(Modifier.align(Alignment.BottomCenter).then(glass).padding(14.dp),
                horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Dock()
                if (visible != null) Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    LayoutAndZoom()
                    Space()
                }
            }
        } else if (showDock) {
            Toolbar { Dock() }
        }
        if (panel) {
            Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.42f))
                .clickable { closePanel() }, contentAlignment = Alignment.Center) {
                ReadingPanel(options, view, { view = it }) { closePanel() }
            }
        }
        if (syncFailed) {
            Row(Modifier.background(Color.Black).padding(16.dp),
                horizontalArrangement = Arrangement.spacedBy(16.dp),
                verticalAlignment = Alignment.CenterVertically) {
                Text("进度未同步", color = Color.White)
                Action("重试同步", !busy) { save() }
                Action("不保存返回", !busy) { changeSpace(true, discard = true) }
            }
        } else if (message.isNotEmpty()) {
            Text(message, Modifier.background(Color.Black).padding(12.dp), color = Color.White)
        }
    }
}
