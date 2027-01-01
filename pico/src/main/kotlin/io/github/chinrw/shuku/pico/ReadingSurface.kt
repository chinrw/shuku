package io.github.chinrw.shuku.pico

import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.Drawable
import androidx.compose.foundation.Image
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.onLongClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import coil.ImageLoader
import coil.compose.SubcomposeAsyncImage
import coil.compose.SubcomposeAsyncImageContent
import coil.request.ImageRequest
import coil.request.SuccessResult
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.foundation.gesture.detectSpatialScaleGesture
import kotlin.math.roundToInt
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first

// Measure in the reader's own axes. The system window and its move handle stay put.
fun Modifier.readingAxes(degrees: Int): Modifier = if (degrees == 0) this else
    layout { measurable, constraints ->
        val w = constraints.maxWidth
        val h = constraints.maxHeight
        val child = measurable.measure(Constraints.fixed(h, w))
        layout(w, h) { child.place((w - h) / 2, (h - w) / 2) }
    }.graphicsLayer { rotationZ = degrees.toFloat() }

@Composable
fun ReadingSurface(
    scans: List<Page>,
    loader: ImageLoader,
    request: (Page) -> ImageRequest,
    view: Viewport,
    onView: (Viewport) -> Unit,
    forwardLeft: Boolean,
    taps: TapMode,
    dim: Boolean,
    controls: Boolean,
    onControls: () -> Unit,
    onTurn: (Int) -> Unit,
    onRetry: () -> Unit,
    upscale: UpscaleInfo? = null,
    ahead: List<Page> = emptyList(),
    autoQuality: Boolean = false,
    fitWidth: Boolean = false,
    onUpscaled: (Boolean) -> Unit = {}
) {
    val context = LocalContext.current
    val settled = remember(scans) { mutableStateMapOf<String, Boolean>() }
    val enhanced = remember(scans, upscale) { mutableStateMapOf<String, ImageBitmap>() }
    LaunchedEffect(scans, upscale, ahead, loader) {
        if (upscale == null) return@LaunchedEffect
        // Don't compete with originals or replace a failed scan with an ambiguous result.
        snapshotFlow { scans.all { it.broken || it.url in settled } }.first { it }
        val visible = scans.filter { settled[it.url] == true }
        upscale.load(visible, ahead) { source, target ->
            val result = loader.execute(request(target)) as? SuccessResult
            val drawable = result?.drawable as? BitmapDrawable
            if (drawable != null && source in visible) {
                enhanced[source.url] = drawable.bitmap.asImageBitmap()
            }
        }
    }
    val report by rememberUpdatedState(onUpscaled)
    DisposableEffect(enhanced.isNotEmpty()) {
        report(enhanced.isNotEmpty())
        onDispose { report(false) }
    }
    val currentView by rememberUpdatedState(view)
    var holding by remember { mutableStateOf(false) }
    var hint by remember { mutableStateOf("") }
    LaunchedEffect(holding) {
        if (holding) {
            delay(HOLD_MS)
            hint = if (currentView.zoom > 1f) "松开还原" else "松开放大"
        }
    }
    val turn by rememberUpdatedState(onTurn)
    val toggle by rememberUpdatedState(onControls)
    val update by rememberUpdatedState(onView)
    BoxWithConstraints(Modifier.fillMaxSize().clipToBounds()) {
        val paper = remember(constraints, scans, fitWidth) {
            Paper(constraints.maxWidth.toFloat(), constraints.maxHeight.toFloat(),
                scans.sumOf { it.aspect.toDouble() }.toFloat(), fitWidth)
        }
        // Keep the two-hand detector independent; a scale must not finish as a tap.
        var scaleEpoch by remember { mutableIntStateOf(0) }
        val gestures = Modifier.semantics(mergeDescendants = true) {
            val advance = taps == TapMode.Minimal && !controls && view.zoom == 1f
            onClick(if (advance) "下一屏" else if (controls) "隐藏工具栏" else "显示工具栏") {
                if (advance) turn(1) else toggle()
                true
            }
            onLongClick(if (view.zoom > 1f) "还原" else "放大") {
                update(if (view.zoom > 1f) Viewport(y = view.y) else view.copy(zoom = 2f))
                true
            }
        }.pointerInput(paper) {
            detectSpatialScaleGesture(context, onScaleStart = { scaleEpoch++ }) {
                scaleEpoch++
                val old = currentView
                update(paper.scale(old, old.zoom * it.scaleValue,
                    it.centroid.x * paper.width, it.centroid.y * paper.height))
            }
        }.pointerInput(paper, controls, forwardLeft, taps) {
            val slop = maxOf(viewConfiguration.touchSlop, 12.dp.toPx())
            val threshold = (paper.width * 0.075f).coerceIn(54.dp.toPx(), 110.dp.toPx())
            awaitEachGesture {
                val down = awaitFirstDown()
                val epoch = scaleEpoch
                val start = down.position
                val initial = currentView
                val verticalPan = fitWidth && paper.fitHeight > paper.height
                var dragged = false
                holding = true
                try {
                    while (true) {
                        val event = awaitPointerEvent()
                        val change = event.changes.singleOrNull() ?: break
                        if (change.id != down.id || change.isConsumed || epoch != scaleEpoch) break
                        val delta = change.position - start
                        if (!dragged && delta.getDistance() > slop) {
                            dragged = true
                            holding = false
                            hint = ""
                        }
                        if (dragged && (initial.zoom > 1f || verticalPan)) {
                            update(paper.move(initial, delta.x, delta.y))
                        }
                        if (change.pressed) continue
                        val edge = paper.tapEdge(scans.size == 1 && !scans.first().wide)
                        val gesture = releaseGesture(taps, controls, initial.zoom > 1f,
                            change.uptimeMillis - down.uptimeMillis, dragged, delta.x, delta.y,
                            threshold, start.x / paper.width, edge, forwardLeft)
                        when (gesture) {
                            ReadingGesture.Next -> turn(1)
                            ReadingGesture.Previous -> turn(-1)
                            ReadingGesture.Controls -> if (!dragged || paper.canToggleOnDrag(initial, delta.y)) toggle()
                            ReadingGesture.Magnify -> update(if (initial.zoom > 1f) Viewport(y = initial.y)
                                else paper.scale(initial, 2f, start.x, start.y))
                            ReadingGesture.None -> Unit
                        }
                        break
                    }
                } finally {
                    holding = false
                    hint = ""
                }
            }
        }
        // Re-measure the image at the target size instead of stretching a screen-sized bitmap.
        Row(gestures.fillMaxSize().layout { measurable, limits ->
            val focus = paper.clamp(view)
            val w = (paper.fitWidth * focus.zoom).roundToInt().coerceAtLeast(1)
            val h = (paper.fitHeight * focus.zoom).roundToInt().coerceIn(1, 32766)
            val child = measurable.measure(Constraints.fixed(w, h))
            layout(limits.maxWidth, limits.maxHeight) {
                child.place((paper.width / 2 - w * focus.x).roundToInt(),
                    (paper.height / 2 - h * focus.y).roundToInt())
            }
        }.drawWithContent {
            drawContent()
            if (dim) drawRect(Color.Black.copy(alpha = 0.24f))
        }) {
            for (scan in scans) key(scan.url) {
                val frame = Modifier.weight(scan.aspect).fillMaxHeight()
                if (scan.broken) {
                    Box(frame, contentAlignment = Alignment.Center) {
                        Action("坏页 · 重试", click = onRetry)
                    }
                } else {
                    val bitmap = enhanced[scan.url]
                    val description = "第 ${scan.number} 页"
                    if (bitmap != null) {
                        Image(bitmap, description, modifier = frame, contentScale = ContentScale.Fit,
                            filterQuality = FilterQuality.Medium)
                    } else {
                        val targetWidth = (paper.fitHeight * scan.aspect).roundToInt()
                        val base = remember(scan, autoQuality, view.zoom > 1f, targetWidth) {
                            scan.displayPage(autoQuality, view.zoom > 1f, targetWidth)
                        }
                        var failedVariant by remember { mutableStateOf(false) }
                        var previous by remember { mutableStateOf<Drawable?>(null) }
                        val source = if (failedVariant) scan else base
                        SubcomposeAsyncImage(model = remember(source) {
                            request(source).newBuilder().placeholder(previous).build()
                        }, contentDescription = description, imageLoader = loader,
                            contentScale = ContentScale.Fit, filterQuality = FilterQuality.Medium,
                            modifier = frame,
                            onSuccess = {
                                previous = it.result.drawable
                                settled[scan.url] = true
                            },
                            onError = {
                                if (source != scan) failedVariant = true else settled[scan.url] = false
                            },
                            loading = {
                                if (previous != null) SubcomposeAsyncImageContent()
                                else Text("加载中…", color = Color.White)
                            },
                            error = { Action("重新加载", click = onRetry) })
                    }
                }
            }
        }
        if (hint.isNotEmpty()) {
            Text(hint, Modifier.align(Alignment.Center).then(glass).padding(horizontal = 32.dp, vertical = 20.dp),
                fontSize = 26.sp, color = mint)
        }
    }
}
