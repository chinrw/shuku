package io.github.chinrw.shuku

import android.app.Activity
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInfo
import android.content.pm.PackageInstaller
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.activity.result.ActivityResult
import androidx.core.content.pm.PackageInfoCompat
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import app.tauri.plugin.PluginManager
import java.io.File
import java.io.FileInputStream
import java.util.concurrent.Executors

@InvokeArg
class EnsureInstallPermissionArgs {
    var onProgress: Channel? = null
}

@InvokeArg
class InstallApkArgs {
    lateinit var path: String
    var expectedVersionCode: Long = 0
    var onProgress: Channel? = null
}

@TauriPlugin
class UpdateInstallerPlugin(activity: Activity) : Plugin(activity) {
    private val appContext: Context = activity.applicationContext

    internal data class PendingInstall(
        val invoke: Invoke,
        val onProgress: Channel?,
    )

    companion object {
        private val executor = Executors.newSingleThreadExecutor()
        private val pendingInstalls = PendingInstallRegistry<PendingInstall>()

        internal fun handleInstallCallback(
            context: Context,
            sessionId: Int,
            outcome: InstallOutcome,
            confirmIntent: Intent?,
        ) {
            when (outcome) {
                InstallOutcome.PendingUserAction -> {
                    val pending = pendingInstalls.peek(sessionId) ?: return
                    if (confirmIntent == null) {
                        val failed = pendingInstalls.complete(sessionId)
                        abandonSessionQuietly(context.packageManager.packageInstaller, sessionId)
                        failed?.invoke?.reject("系统未返回安装确认界面")
                        return
                    }
                    try {
                        pending.onProgress?.send(JSObject().apply { put("stage", "confirming") })
                    } catch (_: Exception) {
                    }
                    val activeActivity =
                        pending.invoke.activity?.takeUnless { it.isFinishing || it.isDestroyed }
                            ?: PluginManager.activity?.takeUnless { it.isFinishing || it.isDestroyed }
                    try {
                        if (activeActivity != null) {
                            activeActivity.startActivity(confirmIntent)
                        } else {
                            val launchIntent =
                                Intent(confirmIntent).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                            context.applicationContext.startActivity(launchIntent)
                        }
                    } catch (e: Exception) {
                        val failed = pendingInstalls.complete(sessionId)
                        abandonSessionQuietly(context.packageManager.packageInstaller, sessionId)
                        failed?.invoke?.reject(
                            e.message?.takeIf { it.isNotBlank() } ?: "无法打开系统安装确认界面"
                        )
                    }
                }
                InstallOutcome.Installed -> {
                    val pending = pendingInstalls.complete(sessionId) ?: return
                    pending.invoke.resolve(JSObject().apply { put("status", "installed") })
                }
                InstallOutcome.Aborted -> {
                    val pending = pendingInstalls.complete(sessionId) ?: return
                    pending.invoke.resolve(JSObject().apply { put("status", "aborted") })
                }
                is InstallOutcome.Failed -> {
                    val pending = pendingInstalls.complete(sessionId) ?: return
                    pending.invoke.reject(outcome.message)
                }
            }
        }

        private fun abandonSessionQuietly(installer: PackageInstaller, sessionId: Int) {
            try {
                installer.abandonSession(sessionId)
            } catch (_: Exception) {
            }
        }

        private fun deleteQuietly(file: File) {
            try {
                file.delete()
            } catch (_: Exception) {
            }
        }

        @Suppress("DEPRECATION")
        private fun getPackageArchiveInfoCompat(pm: PackageManager, path: String): PackageInfo? =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                pm.getPackageArchiveInfo(path, PackageManager.PackageInfoFlags.of(0L))
            } else {
                pm.getPackageArchiveInfo(path, 0)
            }

        @Suppress("DEPRECATION")
        private fun getPackageInfoCompat(pm: PackageManager, packageName: String): PackageInfo =
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                pm.getPackageInfo(packageName, PackageManager.PackageInfoFlags.of(0L))
            } else {
                pm.getPackageInfo(packageName, 0)
            }
    }

    @Command
    fun ensureInstallPermission(invoke: Invoke) {
        val args = invoke.parseArgs(EnsureInstallPermissionArgs::class.java)
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) {
            invoke.resolve(JSObject().apply { put("granted", true) })
            return
        }
        val host = currentActivity(invoke) ?: return invoke.reject("应用窗口已关闭")
        if (host.packageManager.canRequestPackageInstalls()) {
            invoke.resolve(JSObject().apply { put("granted", true) })
            return
        }
        try {
            args.onProgress?.send(JSObject().apply { put("stage", "permission_prompt") })
        } catch (_: Exception) {
        }
        val intent = Intent(
            Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
            Uri.parse("package:${host.packageName}"),
        )
        try {
            startActivityForResult(invoke, intent, "onInstallPermissionResult")
        } catch (e: Exception) {
            invoke.reject(e.message?.takeIf { it.isNotBlank() } ?: "无法打开未知来源应用安装设置")
        }
    }

    @ActivityCallback
    fun onInstallPermissionResult(
        invoke: Invoke,
        @Suppress("UNUSED_PARAMETER") result: ActivityResult,
    ) {
        val context = currentActivity(invoke)?.applicationContext ?: appContext
        val granted = Build.VERSION.SDK_INT < Build.VERSION_CODES.O ||
            context.packageManager.canRequestPackageInstalls()
        invoke.resolve(JSObject().apply { put("granted", granted) })
    }

    @Command
    fun installApk(invoke: Invoke) {
        val args = invoke.parseArgs(InstallApkArgs::class.java)
        val context = appContext
        executor.execute {
            var apkFile: File? = null
            var session: PackageInstaller.Session? = null
            var sessionId: Int? = null
            var committed = false
            try {
                val resolvedApk = resolveUpdateApkFile(context.cacheDir, args.path)
                apkFile = resolvedApk
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
                    !context.packageManager.canRequestPackageInstalls()
                ) {
                    invoke.resolve(JSObject().apply { put("status", "permission_required") })
                    return@execute
                }

                val pm = context.packageManager
                val archiveInfo = getPackageArchiveInfoCompat(pm, resolvedApk.path)
                val installedInfo = getPackageInfoCompat(pm, context.packageName)
                val installedVersionCode = PackageInfoCompat.getLongVersionCode(installedInfo)
                val archiveVersionCode = archiveInfo?.let { PackageInfoCompat.getLongVersionCode(it) }
                validateArchiveMetadata(
                    expectedPackageName = context.packageName,
                    archivePackageName = archiveInfo?.packageName,
                    archiveVersionCode = archiveVersionCode,
                    expectedVersionCode = args.expectedVersionCode,
                    installedVersionCode = installedVersionCode,
                )

                val packageInstaller = pm.packageInstaller
                val apkLength = resolvedApk.length()
                val params = PackageInstaller.SessionParams(
                    PackageInstaller.SessionParams.MODE_FULL_INSTALL,
                ).apply {
                    setAppPackageName(context.packageName)
                    setSize(apkLength)
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                        setInstallReason(PackageManager.INSTALL_REASON_USER)
                    }
                }
                val id = packageInstaller.createSession(params)
                sessionId = id
                val opened = packageInstaller.openSession(id)
                session = opened

                opened.openWrite("base.apk", 0L, apkLength).use { out ->
                    FileInputStream(resolvedApk).use { input ->
                        val buffer = ByteArray(64 * 1024)
                        while (true) {
                            val read = input.read(buffer)
                            if (read < 0) break
                            out.write(buffer, 0, read)
                        }
                    }
                    opened.fsync(out)
                }

                // PackageInstaller now holds its own staged copy; delete the temp APK immediately.
                deleteQuietly(resolvedApk)
                apkFile = null

                val pending = PendingInstall(invoke = invoke, onProgress = args.onProgress)
                val replaced = pendingInstalls.register(id, pending)
                if (replaced != null) {
                    abandonSessionQuietly(packageInstaller, replaced.first)
                    replaced.second.invoke.resolve(JSObject().apply { put("status", "aborted") })
                }

                // Android 14+ (targetSdk 37) requires an explicit Intent for FLAG_MUTABLE PendingIntent.
                val callbackIntent = Intent(context, UpdateInstallReceiver::class.java)
                val pendingIntentFlags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE
                } else {
                    PendingIntent.FLAG_UPDATE_CURRENT
                }
                val pendingIntent = PendingIntent.getBroadcast(
                    context,
                    id,
                    callbackIntent,
                    pendingIntentFlags,
                )
                opened.commit(pendingIntent.intentSender)
                committed = true
            } catch (e: Exception) {
                val id = sessionId
                if (!committed) {
                    if (id != null) {
                        pendingInstalls.clearIfMatches(id)
                    }
                    val openedSession = session
                    if (openedSession != null) {
                        try {
                            openedSession.abandon()
                        } catch (_: Exception) {
                            if (id != null) {
                                abandonSessionQuietly(context.packageManager.packageInstaller, id)
                            }
                        }
                    } else if (id != null) {
                        abandonSessionQuietly(context.packageManager.packageInstaller, id)
                    }
                    invoke.reject(e.message?.takeIf { it.isNotBlank() } ?: "准备安装更新失败")
                }
            } finally {
                try {
                    session?.close()
                } catch (_: Exception) {
                }
                apkFile?.let(::deleteQuietly)
            }
        }
    }

    private fun currentActivity(invoke: Invoke): Activity? =
        invoke.activity?.takeUnless { it.isFinishing || it.isDestroyed }
            ?: PluginManager.activity?.takeUnless { it.isFinishing || it.isDestroyed }
}
