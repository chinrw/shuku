package io.github.chinrw.shuku

import android.app.Activity
import android.net.Uri
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.Plugin
import app.tauri.plugin.PluginManager

@InvokeArg
class ArmHistoryClearArgs {
    lateinit var origin: String
}

@TauriPlugin
class NavigationPlugin(activity: Activity) : Plugin(activity) {
    @Command
    fun armHistoryClear(invoke: Invoke) {
        val args = invoke.parseArgs(ArmHistoryClearArgs::class.java)
        val parsed = Uri.parse(args.origin)
        val scheme = parsed.scheme?.lowercase()
        val host = parsed.host
        if ((scheme != "http" && scheme != "https") || host.isNullOrEmpty()) {
            invoke.reject("无效的服务器地址")
            return
        }
        val origin = invoke.activity?.takeUnless { it.isFinishing || it.isDestroyed }
        val fallback = PluginManager.activity?.takeUnless { it.isFinishing || it.isDestroyed }
        val main = (origin ?: fallback) as? MainActivity
        if (main == null) {
            invoke.resolve()
            return
        }
        main.armHistoryClear(args.origin) { invoke.resolve() }
    }
}
