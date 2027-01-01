package io.github.chinrw.shuku.pico

import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.Settings
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.FileProvider
import com.pico.spatial.ui.design.Text
import java.io.File
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

@Stable
class Updates(private val context: Context, private val library: Library?) {
    private val prefs = context.getSharedPreferences("shuku", 0)
    val connected = library != null
    val supportsRelay = library?.picoUpdates == true
    var viaLibrary by mutableStateOf(supportsRelay && prefs.getBoolean("relayUpdates", true))
        private set
    private fun source() = if (viaLibrary) UpdateFeed(requireNotNull(library)) else UpdateFeed()
    private var feed = source()
    private val installed = context.packageManager.getPackageInfo(context.packageName,
        PackageManager.PackageInfoFlags.of(PackageManager.GET_SIGNING_CERTIFICATES.toLong()))
    private val directory = File(context.cacheDir, "updates")
    val version = "${installed.versionName} · ${installed.longVersionCode}"
    // Earlier builds wrote Stable on every startup, even without an explicit choice.
    // Seed a Nightly install once, then preserve manual switches across updates.
    private val initialChannel = if (BuildConfig.NIGHTLY && !prefs.contains("updateChannel")) Channel.Nightly
        else Channel.entries.find { it.tag == prefs.getString("updateChannel", prefs.getString("channel", null)) }
            ?: Channel.Stable
    var channel by mutableStateOf(initialChannel)
        private set
    var available by mutableStateOf<Update?>(null)
        private set
    var checking by mutableStateOf(false)
        private set
    var downloading by mutableStateOf(false)
        private set
    var status by mutableStateOf("")
        private set
    var open by mutableStateOf(false)

    suspend fun start() {
        withContext(Dispatchers.IO) { directory.listFiles()?.forEach { it.delete() } }
        check()
    }

    suspend fun switchSource(relay: Boolean) {
        if (!supportsRelay || checking || downloading || relay == viaLibrary) return
        prefs.edit().putBoolean("relayUpdates", relay).apply()
        viaLibrary = relay
        feed = source()
        check()
    }

    suspend fun check(selected: Channel = channel) {
        if (checking || downloading) return
        checking = true
        channel = selected
        prefs.edit().putString("updateChannel", selected.tag).remove("channel").apply()
        available = null
        status = "正在检查更新…"
        try {
            available = feed.check(selected, installed.longVersionCode)
            status = available?.let { "可更新到 ${it.version} · ${it.code}" } ?: "已是最新版本"
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            status = when {
                e is HttpError && e.status == 404 -> "此渠道暂无发布版本"
                viaLibrary && e is HttpError && e.status == 401 -> "书库令牌已失效，请重新连接"
                viaLibrary -> "中转失败，请检查书库连接及服务器到 GitHub 的网络"
                else -> "检查失败，请稍后重试"
            }
        } finally { checking = false }
    }

    private var downloadJob: Job? = null

    fun cancelDownload() {
        val job = downloadJob ?: return
        job.cancel()
        feed.cancel()
    }

    suspend fun install() {
        val update = available ?: return
        if (downloading || checking) return
        downloading = true
        downloadJob = currentCoroutineContext()[Job]
        try {
            if (!context.packageManager.canRequestPackageInstalls()) {
                status = "允许 Shuku 安装应用后，返回此处再点一次下载"
                context.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                    Uri.parse("package:${context.packageName}")).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
                return
            }
            status = "正在下载并校验…"
            val apk = withContext(Dispatchers.IO) {
                directory.mkdirs()
                val file = File(directory, "${update.sha256}.apk")
                feed.download(channel, update, file) { received, length ->
                    withContext(Dispatchers.Main) {
                        val amount = if (length > 0) "${received * 100 / length}%"
                            else "${received / 1024} KB"
                        status = "正在下载 $amount"
                    }
                }
                try {
                    val info = requireNotNull(context.packageManager.getPackageArchiveInfo(file.path,
                        PackageManager.PackageInfoFlags.of(PackageManager.GET_SIGNING_CERTIFICATES.toLong())))
                    require(info.packageName == context.packageName && info.versionName == update.version &&
                        info.longVersionCode == update.code && info.longVersionCode > installed.longVersionCode)
                    val signer = requireNotNull(installed.signingInfo?.apkContentsSigners?.singleOrNull())
                    require(info.signingInfo?.apkContentsSigners?.singleOrNull() == signer)
                    file
                } catch (e: Exception) {
                    file.delete()
                    throw e
                }
            }
            currentCoroutineContext().ensureActive()
            val uri = FileProvider.getUriForFile(context, "${context.packageName}.updates", apk)
            context.startActivity(Intent(Intent.ACTION_VIEW)
                .setDataAndType(uri, "application/vnd.android.package-archive")
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK))
            status = "请在系统安装界面确认"
        } catch (e: CancellationException) {
            status = "已取消下载"
            throw e
        } catch (e: IllegalArgumentException) {
            status = "安装包校验失败，请确认版本和签名是否一致"
        } catch (e: Exception) {
            status = if (downloadJob?.isCancelled == true) "已取消下载"
                else "更新失败，请检查网络、安装权限或存储空间"
        } finally {
            downloadJob = null
            downloading = false
        }
    }
}

@Composable
fun UpdateButton(updates: Updates) {
    val latest = updates.available
    Action(latest?.let { "新版 ${it.version}" } ?: "更新", selected = latest != null) { updates.open = true }
}

@Composable
fun UpdatePanel(updates: Updates) {
    val scope = rememberCoroutineScope()
    val idle = !updates.downloading && !updates.checking
    Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.45f)).clickable { },
        contentAlignment = Alignment.Center) {
        UpdateCard(updates, idle) { job -> scope.launch { job() } }
    }
}

@Composable
private fun UpdateCard(updates: Updates, idle: Boolean, run: (suspend () -> Unit) -> Unit) {
    Column(glass.width(700.dp).padding(36.dp), verticalArrangement = Arrangement.spacedBy(24.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Shuku  ·  ${updates.version}", Modifier.weight(1f), color = Color.White, fontSize = 32.sp)
            Action("返回", !updates.downloading) { updates.open = false }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
            for (channel in Channel.entries) {
                Action(channel.name, idle, updates.channel == channel) {
                    run { updates.check(channel) }
                }
            }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(16.dp), verticalAlignment = Alignment.CenterVertically) {
            Text("更新来源", color = Color.White, fontSize = 22.sp)
            Action("书库中转", idle && updates.supportsRelay, selected = updates.viaLibrary) {
                run { updates.switchSource(true) }
            }
            Action("GitHub 直连", idle, selected = !updates.viaLibrary) {
                run { updates.switchSource(false) }
            }
        }
        if (!updates.supportsRelay) {
            Text(if (updates.connected) "当前书库不支持中转，请升级服务端。"
                else "连接支持中转的书库后即可从书库更新。", color = Color.LightGray, fontSize = 20.sp)
        }
        Text(updates.status, color = mint, fontSize = 24.sp)
        Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
            Action("检查更新", idle) { run { updates.check() } }
            if (updates.downloading) {
                Action("取消下载") { updates.cancelDownload() }
            } else if (updates.available != null) {
                Action("下载并安装", idle, true) { run { updates.install() } }
            }
        }
    }
}
