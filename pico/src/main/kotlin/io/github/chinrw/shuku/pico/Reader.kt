package io.github.chinrw.shuku.pico

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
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
import kotlin.math.abs
import kotlin.math.roundToInt

// Only the live book survives a window replacement; a cold start uses server progress.
class ReadingRoute(val book: Book) {
    var page by mutableIntStateOf(book.page ?: 0)
    var viewport: Viewport? = null
    val progress = Progress()
}

@Composable
fun Reader(
    route: ReadingRoute, api: Library, loader: ImageLoader, options: ReadingOptions,
    immersive: Boolean, leave: () -> Unit
) {
    val book = route.book
    val scope = rememberCoroutineScope()
    val navigator = LocalSpatialNavigator.current
    var busy by remember { mutableStateOf(false) }
    var message by remember { mutableStateOf("") }
    var pages by remember { mutableStateOf(emptyList<Page>()) }
    var reload by remember { mutableIntStateOf(0) }
    val page = route.page
    val paired = options.paired
    val rtl = options.rtl
    var panel by remember { mutableStateOf(false) }
    var view by remember(page, paired, rtl, options.fitWidth) {
        mutableStateOf(if (options.fitWidth) Viewport(y = 0f) else Viewport())
    }
    val latestView by rememberUpdatedState(view)
    DisposableEffect(route) {
        route.viewport?.let { view = it }
        onDispose { route.viewport = latestView }
    }
    val minimal = options.taps == TapMode.Minimal
    var controls by remember { mutableStateOf(!minimal) }
    var saving by remember { mutableStateOf<Job?>(null) }
    val progress = route.progress
    var syncFailed by remember { mutableStateOf(progress.pending != null) }
    val forwardLeft = options.direction.forwardOnLeft(rtl)

    LaunchedEffect(reload) {
        message = "加载中…"
        try {
            val result = api.pages(book.id)
            message = if (result.isEmpty()) "没有可读页面" else ""
            route.page = route.page.coerceIn(0, result.lastIndex.coerceAtLeast(0))
            pages = result
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) { message = "无法加载页面，请重试" }
    }

    val groups = remember(pages, paired) { spreads(pages, paired) }
    // Read the latest page even when two releases land before the next frame.
    val index by remember(groups) { derivedStateOf { groups.indexOfFirst { route.page in it } } }
    val visible = groups.getOrNull(index)
    val context = LocalContext.current
    // Match visible and prefetched decodes, even before the window is enlarged.
    fun request(scan: Page): ImageRequest {
        val (w, h) = scan.decodeSize()
        return ImageRequest.Builder(context).data(scan.url)
            .size(w, h).scale(Scale.FIT).precision(Precision.EXACT).build()
    }

    val autoQuality = !options.original
    val upscale = api.upscale.takeIf { options.upscale }
    val ahead = remember(groups, pages, index, upscale, options.upscalePrefetch) {
        if (upscale == null) emptyList() else upscaleAhead(pages, groups, index, options.upscalePrefetch)
    }
    var enhanced by remember(visible) { mutableStateOf(false) }
    DisposableEffect(pages, index, paired, autoQuality) {
        val next = groups.getOrNull(index + 1)
        val requests = next?.filterNot { pages[it].broken }?.map {
            loader.enqueue(request(pages[it].displayPage(autoQuality, zoomed = false, targetWidth = 2160)))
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
        if (busy || panel || syncFailed || delta == 0) return
        val target = groups.getOrNull(index + delta)
        if (target == null) {
            if (minimal) controls = true
            return
        }
        route.page = target.last
        progress.turn(target.last, pages.lastIndex)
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
            view = if (view.zoom == 1f) view.copy(zoom = 2f) else Viewport(y = view.y)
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
                @Composable fun Step(forward: Boolean) {
                    val enabled = if (forward) index < groups.lastIndex else index > 0
                    Action(if (forward) "下一屏" else "上一屏", !busy && !syncFailed && enabled) {
                        turn(if (forward) 1 else -1)
                    }
                }
                Step(forwardLeft)
                PageMeter(groups, index, forwardLeft, sideways, !busy && !syncFailed) { target ->
                    turn(target - index)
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
                        options.taps, options.dim, controls, { controls = !controls }, { turn(it) }, { reload++ },
                        upscale = upscale, ahead = ahead, autoQuality = autoQuality,
                        fitWidth = options.fitWidth, onUpscaled = { enhanced = it })
                }
            }
        }
        if (showDock && enhanced) {
            Text("超分 2×", Modifier.align(Alignment.TopEnd).then(glass).padding(12.dp),
                color = mint, fontSize = 20.sp)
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
                ReadingPanel(options, view, { view = it }, upscaleAvailable = api.upscale != null) { closePanel() }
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

@Composable
private fun PageMeter(
    groups: List<IntRange>, index: Int, forwardLeft: Boolean, sideways: Boolean,
    enabled: Boolean, onJump: (Int) -> Unit
) {
    var preview by remember { mutableStateOf<Int?>(null) }
    val jump by rememberUpdatedState(onJump)
    val shown = preview?.let { groups.getOrNull(it) } ?: groups[index]
    val range = if (shown.first == shown.last) "${shown.last + 1}"
        else "${shown.first + 1}–${shown.last + 1}"
    val count = groups.last().last + 1
    // Use the whole page label as the grab target; a tap alone must never skip pages.
    Column(
        Modifier.width(if (sideways) 124.dp else 184.dp).height(56.dp)
            .pointerInput(groups, index, forwardLeft, enabled) {
                if (!enabled || groups.size < 2) return@pointerInput
                awaitEachGesture {
                    val down = awaitFirstDown()
                    try {
                        while (true) {
                            val change = awaitPointerEvent().changes.singleOrNull() ?: break
                            if (change.isConsumed || change.id != down.id) break
                            val delta = change.position - down.position
                            if (preview == null) {
                                if (delta.getDistance() <= viewConfiguration.touchSlop) {
                                    if (!change.pressed) break
                                    continue
                                }
                                if (abs(delta.x) <= abs(delta.y)) break
                            }
                            val target = scrubSpread(change.position.x / size.width, groups, forwardLeft)
                            change.consume()
                            if (!change.pressed) {
                                if (target != index) jump(target)
                                break
                            }
                            preview = target
                        }
                    } finally {
                        preview = null
                    }
                }
            },
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center
    ) {
        val text = if (preview == null) "$range / $count" else "跳至 $range"
        Text(text, fontSize = if (sideways && text.length > 11) 16.sp else 21.sp, maxLines = 1,
            color = if (preview != null) { if (sideways) mint else Color(0xFF137766) }
                else if (sideways) Color.White else ink)
        ProgressLine((shown.last + 1f) / count, Modifier.fillMaxWidth(), forwardLeft, !sideways)
    }
}
