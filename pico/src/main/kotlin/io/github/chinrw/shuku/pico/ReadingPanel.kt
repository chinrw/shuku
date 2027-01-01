package io.github.chinrw.shuku.pico

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.pico.spatial.ui.design.Text

val mint = Color(0xFF95E8CC)
val ink = Color(0xFF12222B)
val glass = Modifier.background(Color(0xF018232E), RoundedCornerShape(38.dp))
    .border(1.dp, Color.White.copy(alpha = 0.16f), RoundedCornerShape(38.dp))

@Composable
fun ProgressLine(value: Float, modifier: Modifier, reverse: Boolean = false, light: Boolean = false) {
    Box(modifier.padding(top = 4.dp).height(4.dp).background(
        if (light) Color(0x55354755) else Color(0x40FFFFFF), RoundedCornerShape(2.dp))) {
        Box(Modifier.fillMaxHeight().fillMaxWidth(value.coerceIn(0f, 1f))
            .align(if (reverse) Alignment.CenterEnd else Alignment.CenterStart)
            .background(if (light) Color(0xFF137766) else mint, RoundedCornerShape(2.dp)))
    }
}

@Composable
fun ReadingPanel(
    options: ReadingOptions, view: Viewport, onView: (Viewport) -> Unit,
    upscaleAvailable: Boolean = false, close: () -> Unit
) {
    var quality by remember { mutableStateOf(false) }
    Column(glass.widthIn(max = 660.dp).padding(22.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(if (quality) "画质与超分" else "阅读调节", color = Color.White, fontSize = 28.sp)
                Text("自动保存到此设备", color = Color(0xFFCCDAE3), fontSize = 18.sp)
            }
            Action(if (quality) "返回调节" else "画质与超分") { quality = !quality }
            Action("完成", selected = true, click = close)
        }
        Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            if (quality) QualityOptions(options, upscaleAvailable)
            else PageOptions(options, view, onView, close)
        }
    }
}

@Composable
private fun QualityOptions(options: ReadingOptions, available: Boolean) {
    Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        Text("图片质量", color = mint, fontSize = 22.sp)
        Action("原图", selected = options.original) { options.original = true }
        Action("自动", selected = !options.original) { options.original = false }
    }
    Text("原图优先保留细节，自动按显示大小选图。", color = Color.White, fontSize = 21.sp)
    Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        Action("自动超分", selected = options.upscale) { options.upscale = !options.upscale }
        Text(if (options.upscale) "已开启" else "已关闭", color = mint, fontSize = 22.sp)
    }
    Text(if (available) "由服务器为符合条件的小图生成 2 倍超分，先显示原页。"
        else "当前书库未启用超分。设置会保留，暂时显示普通图片。",
        color = Color.White, fontSize = 21.sp)
    Text("超分预读页数", color = mint, fontSize = 22.sp)
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        for (count in prefetchCounts) {
            Action(if (count == 0) "不预读" else "$count 页", selected = options.upscalePrefetch == count) {
                options.upscalePrefetch = count
            }
        }
    }
    Text("预读越多，服务器的计算负担越大。", color = Color(0xFFCCDAE3), fontSize = 21.sp)
}

@Composable
private fun PageOptions(options: ReadingOptions, view: Viewport, onView: (Viewport) -> Unit, close: () -> Unit) {
    Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        Text("缩放", color = mint, fontSize = 22.sp)
        for (zoom in listOf(1f, 2f, 3f, 4f)) {
            val label = if (zoom == 1f) "整页" else "${zoom.toInt()}×"
            Action(label, selected = view.zoom == zoom) {
                onView(if (zoom == 1f) Viewport(y = view.y) else view.copy(zoom = zoom))
                close()
            }
        }
    }
    Column(Modifier.fillMaxWidth().background(Color.White.copy(alpha = 0.06f), RoundedCornerShape(18.dp))
        .padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        ZoomHint("单手", "看向小字，拇指和食指捏住约半秒。\n看到「松开放大」后松开，放大 2 倍。")
        ZoomHint("双手", "两手同时捏住，向外拉开放大，向内合拢缩小。")
        ZoomHint("放大后", "单手捏住拖动看细节，再次长捏还原整页。")
    }
    Row(horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
        Text("版式", color = mint, fontSize = 22.sp)
        Action("单页", selected = !options.paired) { options.paired = false }
        Action("双页", selected = options.paired) { options.paired = true }
        Action("适屏", selected = !options.fitWidth) { options.fitWidth = false }
        Action("适宽", selected = options.fitWidth) { options.fitWidth = true }
    }
    Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        Text("书本方向", color = mint, fontSize = 22.sp)
        Action("右开", selected = options.rtl) { options.rtl = true }
        Action("左开", selected = !options.rtl) { options.rtl = false }
        Text(if (options.rtl) "双页先读右页" else "双页先读左页", color = Color.White, fontSize = 21.sp)
    }
    Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        Text("翻页方向", color = mint, fontSize = 22.sp)
        for (side in TurnSide.entries) {
            Action(side.label, selected = options.direction == side) { options.direction = side }
        }
    }
    Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        Text("姿势", color = mint, fontSize = 22.sp)
        Action("左侧卧", selected = options.rotation == -90) { options.rotation = -90 }
        Action("正向", selected = options.rotation == 0) { options.rotation = 0 }
        Action("右侧卧", selected = options.rotation == 90) { options.rotation = 90 }
    }
    Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        Text("躺读", color = mint, fontSize = 22.sp)
        for ((mode, label) in listOf(TapMode.Minimal to "极简阅读", TapMode.BothEdges to "两侧前进")) {
            Action(label, selected = options.taps == mode) {
                options.taps = if (options.taps == mode) TapMode.Directional else mode
            }
        }
        Action("柔光", selected = options.dim) { options.dim = !options.dim }
    }
    Text("整页时横拖翻页，拖动工具栏页码快跳。",
        fontSize = 21.sp, color = Color(0xFFCCDAE3))
    Text(when (options.taps) {
        TapMode.Minimal -> if (options.fitWidth) "短捏前进。页顶下拉或页底上拉收放工具栏。"
            else "整页时随处短捏前进，上下拖动收放工具栏。"
        TapMode.BothEdges -> "整页时点任一侧前进，点中央收放工具栏。"
        TapMode.Directional -> if (options.direction.forwardOnLeft(options.rtl))
            "点左侧前进，右侧返回，中央收放工具栏。"
        else "点右侧前进，左侧返回，中央收放工具栏。"
    },
        fontSize = 21.sp, color = mint)
}

@Composable
private fun ZoomHint(label: String, text: String) {
    Row {
        Text(label, modifier = Modifier.width(84.dp), fontSize = 21.sp, color = mint)
        Text(text, modifier = Modifier.weight(1f), fontSize = 21.sp, color = Color.White)
    }
}
