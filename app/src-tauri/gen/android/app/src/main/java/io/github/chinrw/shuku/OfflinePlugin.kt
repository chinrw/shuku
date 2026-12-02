package io.github.chinrw.shuku

import android.app.Activity
import android.content.Intent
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
    fun openLibrary(invoke: Invoke) = open(invoke) {}

    @Command
    fun downloadBook(invoke: Invoke) {
        val args = invoke.parseArgs(DownloadBookArgs::class.java)
        if (args.archiveId <= 0) return invoke.reject("归档编号必须大于 0")
        open(invoke) {
            putExtra("serverId", args.serverId)
            putExtra("serverName", args.serverName)
            putExtra("origin", args.origin)
            putExtra("archiveId", args.archiveId)
            args.token?.let { putExtra("token", it) }
        }
    }

    private fun open(invoke: Invoke, configure: Intent.() -> Unit) {
        // 主窗口可以在同一进程中重建，不能一直从注册插件时的 Activity 跳转。
        val host = PluginManager.activity ?: return invoke.reject("书库窗口已关闭")
        host.startActivity(Intent(host, OfflineActivity::class.java).apply(configure))
        invoke.resolve()
    }
}
