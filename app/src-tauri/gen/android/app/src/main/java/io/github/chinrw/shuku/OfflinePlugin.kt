package io.github.chinrw.shuku

import android.app.Activity
import android.content.Intent
import androidx.activity.result.ActivityResult
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.Plugin
import app.tauri.plugin.PluginManager

@InvokeArg
class DownloadBookArgs {
    lateinit var serverId: String
    lateinit var serverName: String
    lateinit var origin: String
    var archiveId: Long = 0
    var token: String? = null
}

@TauriPlugin
class OfflinePlugin(activity: Activity) : Plugin(activity) {
    @Command
    fun openLibrary(invoke: Invoke) {
        val host = currentActivity(invoke) ?: return invoke.reject("书库窗口已关闭")
        host.startActivity(Intent(host, OfflineActivity::class.java))
        invoke.resolve()
    }

    @Command
    fun downloadBook(invoke: Invoke) {
        val args = invoke.parseArgs(DownloadBookArgs::class.java)
        if (args.archiveId <= 0) return invoke.reject("归档编号必须大于 0")
        val host = currentActivity(invoke) ?: return invoke.reject("书库窗口已关闭")
        val intent = Intent(host, OfflineActivity::class.java).apply {
            putExtra("serverId", args.serverId)
            putExtra("serverName", args.serverName)
            putExtra("origin", args.origin)
            putExtra("archiveId", args.archiveId)
            args.token?.let { putExtra("token", it) }
        }
        // Resolve only after OfflineActivity closes so the launcher can return straight back to
        // the originating online page with its WebView history stack intact.
        startActivityForResult(invoke, intent, "onDownloadClosed")
    }

    @ActivityCallback
    fun onDownloadClosed(invoke: Invoke, @Suppress("UNUSED_PARAMETER") result: ActivityResult) {
        invoke.resolve()
    }

    private fun currentActivity(invoke: Invoke): Activity? {
        // MainActivity can be recreated within the same process; avoid using the stale Activity
        // passed when the plugin was first registered.
        return invoke.activity?.takeUnless { it.isFinishing || it.isDestroyed }
            ?: PluginManager.activity?.takeUnless { it.isFinishing || it.isDestroyed }
    }
}
