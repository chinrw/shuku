package io.github.chinrw.shuku.pico

import android.app.Application
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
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
import com.pico.spatial.ui.design.Button
import com.pico.spatial.ui.design.ButtonDefaults
import com.pico.spatial.ui.design.PicoTheme
import com.pico.spatial.ui.design.Text
import com.pico.spatial.ui.design.TextField
import com.pico.spatial.ui.foundation.dsl.DefaultWindowContainer
import com.pico.spatial.ui.foundation.dsl.Stage
import com.pico.spatial.ui.foundation.dsl.launch
import com.pico.spatial.ui.foundation.hover.spatialHoverEffect
import com.pico.spatial.ui.platform.containers.LocalSpatialNavigator
import com.pico.spatial.ui.platform.stub.SpatialLaunchActivity
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

class LaunchActivity : SpatialLaunchActivity()

const val STAGE = "ReadingRoom"

class Shuku : Application() {
    override fun onCreate() {
        super.onCreate()
        val immersive = mutableStateOf(false)
        var retained: ReaderWindow? = null
        val restore = mutableStateOf(false)
        val backdrop = mutableStateOf<(() -> Unit)?>(null)
        launch {
            DefaultWindowContainer {
                val window = remember { retained ?: ReaderWindow(this@Shuku) }
                DisposableEffect(window) {
                    onDispose {
                        // The system × destroys the book window but leaves a separate Stage alive.
                        retained = window.takeIf { immersive.value }
                        restore.value = retained != null
                    }
                }
                PicoTheme {
                    Box(Modifier.windowConstraints(minWidth = 1120.dp, minHeight = 680.dp)
                        .fillMaxSize(), contentAlignment = Alignment.Center) {
                        CompositionLocalProvider(LocalBackdrop provides backdrop) {
                            Home(immersive.value, window)
                        }
                    }
                }
            }
            // Full with no skybox gives a black surround. Keep the book in its window.
            Stage(id = STAGE) {
                val navigator = LocalSpatialNavigator.current
                if (restore.value && immersive.value) {
                    // The dead window's scope cannot own recovery. Reopen it before closing this Stage.
                    LaunchedEffect(Unit) {
                        try {
                            navigator.openWindowContainer("Default")
                        } finally {
                            navigator.closeStage()
                        }
                    }
                } else if (immersive.value && backdrop.value != null) {
                    Backdrop { backdrop.value?.invoke() }
                }
                // System Home can stop the Stage without disposing its composition.
                LifecycleStartEffect(Unit) {
                    immersive.value = true
                    onStopOrDispose {
                        immersive.value = false
                        restore.value = false
                    }
                }
            }
        }
    }
}

internal val panel = glass.padding(40.dp)
internal val field = Modifier.background(Color(0xFFF2F6F6), RoundedCornerShape(24.dp))
internal val inputStyle = TextStyle(color = Color(0xFF12202B), fontSize = 24.sp)
internal val hint = Color(0xFF485762)

@Composable
fun Action(label: String, enabled: Boolean = true, selected: Boolean = false, click: () -> Unit) {
    Button(onClick = click, enabled = enabled, size = ButtonDefaults.Max,
        colors = ButtonDefaults.buttonColors(
            containerColor = if (selected) mint else Color(0xFF314454),
            contentColor = if (selected) ink else Color.White)) {
        Text(label, maxLines = 1)
    }
}

// Retain the session, not the disposed window's context, image loader or coroutine scope.
private class ReaderWindow(app: Application) {
    val profiles = ServerProfiles(app)
    val positions = mutableMapOf<String, LibraryPosition>()
    val session = mutableStateOf<Session?>(null)
}

@Composable
private fun Home(immersive: Boolean, window: ReaderWindow) {
    val context = LocalContext.current
    val profiles = window.profiles
    val positions = window.positions
    val reading = remember { ReadingOptions(context.applicationContext) }
    val scope = rememberCoroutineScope()
    var session by window.session
    val updates = remember(session?.api) { Updates(context.applicationContext, session?.api) }
    var switcher by remember { mutableStateOf(session == null) }
    var form by remember { mutableStateOf(profiles.servers.isEmpty()) }
    var editing by remember { mutableStateOf<ServerProfile?>(null) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf("") }
    var warning by remember { mutableStateOf("") }

    fun connect(address: String, label: String, entered: String?, rememberToken: Boolean) {
        if (busy) return
        busy = true
        error = ""
        scope.launch {
            try {
                val token = entered ?: profiles.token(address).orEmpty()
                val api = Library(address.trim(), token)
                val origin = api.origin.toString()
                val name = api.name().let { label.trim().ifBlank { it } }
                val position = positions.getOrPut(origin) { LibraryPosition(context.applicationContext, origin) }
                val data = try {
                    api.shelves(position.query, position.offset, position.options)
                } catch (e: HttpError) {
                    // A saved category may have been deleted since the last visit.
                    if (e.status != 400 || position.options.category == null) throw e
                    position.options = position.options.copy(category = null)
                    position.offset = 0
                    api.shelves(position.query, 0, position.options)
                }
                val saved = profiles.save(origin, name, token, rememberToken)
                warning = if (saved) "" else "无法加密保存令牌，本次连接仍可使用"
                session = Session(api, name, position, data)
                switcher = false
                editing = null
                form = false
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (e is HttpError && e.status == 401 && !form) {
                    editing = profiles.servers.find { it.address == address }
                    form = true
                }
                error = if (e is HttpError && e.status == 401) "请检查设备令牌"
                    else "连接失败，请检查书库地址和网络"
            } finally { busy = false }
        }
    }

    fun select(profile: ServerProfile) {
        if (profile.address == session?.api?.origin?.toString()) switcher = false
        else connect(profile.address, profile.name.takeUnless { it == profile.address }.orEmpty(),
            null, profile.remembersToken)
    }

    LaunchedEffect(Unit) {
        if (session == null) profiles.servers.firstOrNull()?.let { select(it) }
    }
    // Wait for the saved library's capability probe before contacting any update source.
    LaunchedEffect(updates) {
        if (session != null || profiles.servers.isEmpty()) updates.start()
    }
    val current = session
    if (current != null) key(current) {
        val loader = remember {
            ImageLoader.Builder(context).okHttpClient(current.api.client).diskCache(null).build()
        }
        DisposableEffect(loader) { onDispose { loader.shutdown() } }
        LibraryView(current, loader, immersive, updates, reading, warning) {
            error = ""
            switcher = true
        }
    }
    if (switcher) {
        val currentAddress = current?.api?.origin?.toString()
        Box(Modifier.fillMaxSize().then(if (current == null) Modifier else
            Modifier.background(Color.Black.copy(alpha = 0.55f)).clickable(enabled = !busy) {
                switcher = false
                form = false
                editing = null
            }), contentAlignment = Alignment.Center) {
            if (form) {
                ServerForm(editing, busy, error, updates, profiles.servers.isNotEmpty(),
                    close = { form = false; editing = null; error = "" },
                    remove = { profile ->
                        scope.launch {
                            profiles.remove(profile.address)
                            positions.remove(profile.address)?.forget()
                            if (profile.address == currentAddress) session = null
                            editing = null
                            form = profiles.servers.isEmpty()
                            error = ""
                        }
                    }, connect = ::connect)
            } else {
                Column(Modifier.width(930.dp).then(panel), verticalArrangement = Arrangement.spacedBy(18.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        Text("服务器", Modifier.weight(1f), fontSize = 34.sp, color = Color.White)
                        Action("添加服务器", !busy, selected = true) { editing = null; error = ""; form = true }
                        if (current != null) Action("返回书库", !busy) { switcher = false }
                        else UpdateButton(updates)
                    }
                    if (busy) Text("正在连接…", color = mint)
                    if (error.isNotEmpty()) Text(error, fontSize = 22.sp, color = Color(0xFFFFBA93))
                    LazyColumn(Modifier.heightIn(max = 428.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                        items(profiles.servers, key = { it.address }) { server ->
                            val active = currentAddress == server.address
                            Row(Modifier.fillMaxWidth().clip(RoundedCornerShape(22.dp))
                                .background(Color.White.copy(alpha = 0.08f)).padding(12.dp),
                                verticalAlignment = Alignment.CenterVertically) {
                                Column(Modifier.weight(1f).spatialHoverEffect()
                                    .clickable(enabled = !busy) { select(server) }.padding(10.dp)) {
                                    Text(server.name, fontSize = 25.sp, color = if (active) mint else Color.White,
                                        maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    Text(server.address, fontSize = 20.sp, color = Color(0xFFCCD5DE),
                                        maxLines = 1, overflow = TextOverflow.Ellipsis)
                                }
                                if (active) Text("当前  ", color = mint, fontSize = 20.sp)
                                Action("编辑", !busy) { editing = server; error = ""; form = true }
                            }
                        }
                    }
                }
            }
        }
    }
    if (updates.open) UpdatePanel(updates)
}

@Composable
private fun ServerForm(
    server: ServerProfile?, busy: Boolean, error: String, updates: Updates, hasProfiles: Boolean,
    close: () -> Unit, remove: (ServerProfile) -> Unit, connect: (String, String, String?, Boolean) -> Unit
) {
    var address by remember(server) { mutableStateOf(server?.address.orEmpty()) }
    var label by remember(server) { mutableStateOf(server?.name.orEmpty()) }
    var token by remember(server) { mutableStateOf("") }
    var keep by remember(server) { mutableStateOf(server?.remembersToken == true) }
    var reuse by remember(server) { mutableStateOf(server != null && error.isEmpty()) }
    var confirm by remember { mutableStateOf(false) }
    Column(Modifier.width(850.dp).verticalScroll(rememberScrollState()).then(panel),
        verticalArrangement = Arrangement.spacedBy(18.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
            Image(painterResource(R.drawable.book), null, Modifier.size(72.dp).clip(RoundedCornerShape(20.dp)))
            Text("Shuku", fontSize = 38.sp, color = Color.White)
            Text(if (server == null) "连接书库" else "编辑服务器", Modifier.weight(1f), fontSize = 26.sp, color = mint)
            if (hasProfiles) Action("返回", !busy, click = close) else UpdateButton(updates)
        }
        TextField(value = address, onValueChange = {
            address = normalizeAddress(it)
            token = ""
            reuse = false
            keep = false
        }, enabled = !busy && server == null, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
            textStyle = inputStyle, modifier = Modifier.fillMaxWidth().then(field),
            placeholder = { Text("http://192.168.1.10:3002", color = hint) })
        TextField(value = token, onValueChange = { token = it; reuse = false }, enabled = !busy,
            visualTransformation = PasswordVisualTransformation(),
            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password),
            textStyle = inputStyle, modifier = Modifier.fillMaxWidth().then(field),
            placeholder = { Text(if (reuse) "留空沿用原令牌" else "设备令牌（可选）", color = hint) })
        TextField(value = label, onValueChange = { label = it }, enabled = !busy, textStyle = inputStyle,
            modifier = Modifier.fillMaxWidth().then(field),
            placeholder = { Text("本机名称（默认使用书库名）", color = hint) })
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
            Action("记住令牌", !busy, keep) { keep = !keep }
            Text(if (keep) "在这台头显加密保存" else "仅在本次会话中使用", color = mint, fontSize = 20.sp)
            if (reuse) Action("清除令牌", !busy) { reuse = false; keep = false }
        }
        if (error.isNotEmpty()) Text(error, fontSize = 22.sp, color = Color(0xFFFFBA93))
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            if (server != null) {
                Action(if (confirm) "确认移除" else "移除服务器", !busy) {
                    if (confirm) remove(server) else confirm = true
                }
            }
            Button(modifier = Modifier.weight(1f), size = ButtonDefaults.Max,
                enabled = !busy && address.isNotBlank(), colors = ButtonDefaults.buttonColors(
                    containerColor = mint, contentColor = ink), onClick = {
                    connect(address.trim(), label, if (reuse) null else token.trim(), keep)
                }) { Text(if (busy) "正在连接…" else if (server != null) "保存并进入" else "进入书库") }
        }
    }
}
