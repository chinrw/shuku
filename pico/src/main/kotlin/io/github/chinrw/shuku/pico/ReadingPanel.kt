package io.github.chinrw.shuku.pico

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.pico.spatial.ui.design.Text

@Stable
class ReadingOptions {
    var rotation by mutableIntStateOf(0)
    var dim by mutableStateOf(false)
    var taps by mutableStateOf(TapMode.Directional)
    var paired by mutableStateOf(false)
    var rtl by mutableStateOf(true)
    var direction by mutableStateOf(TurnSide.Follow)
}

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
fun ReadingPanel(options: ReadingOptions, view: Viewport, onView: (Viewport) -> Unit, close: () -> Unit) {
    Column(glass.widthIn(max = 640.dp).padding(28.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text("阅读调节", Modifier.weight(1f), color = Color.White, fontSize = 30.sp)
            Action("完成", selected = true, click = close)
        }
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("小字", color = mint, fontSize = 22.sp)
            for (zoom in listOf(1f, 2f, 3f, 4f)) {
                val label = if (zoom == 1f) "整页" else "${zoom.toInt()}×"
                Action(label, selected = view.zoom == zoom) {
                    onView(if (zoom == 1f) Viewport() else view.copy(zoom = zoom))
                    close()
                }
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
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("翻页", color = mint, fontSize = 22.sp)
            Action(if (options.rtl) "右开" else "左开") { options.rtl = !options.rtl }
            Action(options.direction.label) {
                options.direction = TurnSide.entries[(options.direction.ordinal + 1) % TurnSide.entries.size]
            }
        }
        Text("长捏放大或还原，捏住拖动看细节。整页横拖翻页。",
            fontSize = 21.sp, color = Color(0xFFCCDAE3))
        Text(when (options.taps) {
            TapMode.Minimal -> "整页时随处短捏前进，上下拖动收放工具栏。"
            TapMode.BothEdges -> "点中央收起工具栏后，两侧都能前进。"
            TapMode.Directional -> "仰卧时，捏住窗口下方的系统把手向上拖动。"
        },
            fontSize = 21.sp, color = mint)
    }
}
