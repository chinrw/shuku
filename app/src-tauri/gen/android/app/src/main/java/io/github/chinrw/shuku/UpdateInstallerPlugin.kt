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
import android.os.Handler
import android.os.Looper
import android.provider.Settings
import androidx.activity.result.ActivityResult
import androidx.core.content.pm.PackageInfoCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.ProcessLifecycleOwner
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
import java.lang.ref.WeakReference
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit

@InvokeArg
class EnsureInstallPermissionArgs {
    var onProgress: Channel? = null
}

@InvokeArg
class InstallApkArgs {
    lateinit var path: String
    var expectedVersionCode: Long = 0
    var retainOnRetry: Boolean = false
    var onProgress: Channel? = null
}

@TauriPlugin
class UpdateInstallerPlugin(activity: Activity) : Plugin(activity) {
    private val appContext: Context = activity.applicationContext

    internal data class PendingInstall(
        val invoke: Invoke,
        val onProgress: Channel?,
        val apkFile: File?,
        val retainOnRetry: Boolean,
    )

    companion object {
        private const val COMMIT_CALLBACK_TIMEOUT_MS = 60_000L
        private const val DEFERRED_BACKGROUND_TIMEOUT_MS = 300_000L
        private const val CONFIRM_OVERALL_TIMEOUT_MS = 120_000L
        private const val POST_RESUME_GRACE_MS = 2_000L
        private const val POST_RESUME_IDLE_TIMEOUT_MS = 13_000L

        private val executor = Executors.newSingleThreadExecutor()
        private val scheduler = Executors.newSingleThreadScheduledExecutor()
        private val mainHandler = Handler(Looper.getMainLooper())
        private val timerLock = Any()
        private var phaseTimer: ScheduledFuture<*>? = null
        private var overallTimer: ScheduledFuture<*>? = null
        @Volatile
        private var resumedActivity: WeakReference<Activity>? = null
        private val coordinator = UpdateInstallCoordinator<PendingInstall, Intent>()

        internal fun onActivityResumed(activity: Activity) {
            resumedActivity = WeakReference(activity)
            when (val decision = coordinator.onForegroundResumed()) {
                ForegroundResumeDecision.None -> Unit
                is ForegroundResumeDecision.LaunchDeferred -> {
                    val context = activity.applicationContext
                    cancelPhaseTimer()
                    scheduleOverallTimeout(context, decision.sessionId, CONFIRM_OVERALL_TIMEOUT_MS)
                    sendStage(decision.token.onProgress, "confirming")
                    launchConfirmOnActivity(
                        context = context,
                        activity = activity,
                        sessionId = decision.sessionId,
                        confirmIntent = decision.confirmIntent,
                    )
                }
                is ForegroundResumeDecision.SchedulePostResumeCheck -> {
                    schedulePostResumeSettleCheck(activity.applicationContext, decision.sessionId)
                }
            }
        }

        internal fun onActivityPaused(activity: Activity) {
            if (resumedActivity?.get() === activity) {
                resumedActivity = null
                coordinator.onForegroundPaused()
            }
        }

        internal fun onActivityDestroyed(activity: Activity) {
            val activeRef = resumedActivity?.get()
            if (activeRef === activity) {
                resumedActivity = null
            } else if (activeRef != null && !activeRef.isFinishing && !activeRef.isDestroyed) {
                return
            }
            val cleanup = coordinator.onHostDestroyed() ?: return
            cancelAllTimers()
            if (cleanup.abandonSession) {
                abandonSessionQuietly(
                    activity.applicationContext.packageManager.packageInstaller,
                    cleanup.sessionId,
                )
            }
            cleanupApkIfUnretained(cleanup.token)
            cleanup.token.invoke.reject("应用窗口已关闭，请重试")
        }

        internal fun handleInstallCallback(
            context: Context,
            sessionId: Int,
            outcome: InstallOutcome,
            confirmIntent: Intent?,
        ) {
            val appCtx = context.applicationContext
            when (outcome) {
                InstallOutcome.PendingUserAction -> {
                    if (coordinator.peek(sessionId) == null) return
                    if (confirmIntent == null) {
                        val failed = coordinator.complete(sessionId)
                        cancelAllTimers()
                        abandonSessionQuietly(appCtx.packageManager.packageInstaller, sessionId)
                        failed?.let(::deletePendingApkQuietly)
                        failed?.invoke?.reject("系统未返回安装确认界面")
                        return
                    }
                    val host = foregroundResumedActivity()
                    when (
                        val decision =
                            coordinator.onPendingUserAction(sessionId, confirmIntent, host != null)
                    ) {
                        PendingUserActionDecision.Ignore -> return
                        is PendingUserActionDecision.Deferred -> {
                            sendStage(decision.token.onProgress, "waiting_foreground")
                            schedulePhaseTimeout(
                                context = appCtx,
                                sessionId = sessionId,
                                expectedPhase = UpdateInstallPhase.DEFERRED_BACKGROUND,
                                delayMs = DEFERRED_BACKGROUND_TIMEOUT_MS,
                                timeoutMessage = "等待返回应用确认安装已超时，请重试",
                            )
                        }
                        is PendingUserActionDecision.LaunchNow -> {
                            cancelPhaseTimer()
                            scheduleOverallTimeout(appCtx, sessionId, CONFIRM_OVERALL_TIMEOUT_MS)
                            sendStage(decision.token.onProgress, "confirming")
                            launchConfirmOnActivity(
                                context = appCtx,
                                activity = host!!,
                                sessionId = sessionId,
                                confirmIntent = decision.confirmIntent,
                            )
                        }
                    }
                }
                InstallOutcome.Installed -> {
                    val pending = coordinator.complete(sessionId) ?: return
                    cancelAllTimers()
                    deletePendingApkQuietly(pending)
                    pending.invoke.resolve(JSObject().apply { put("status", "installed") })
                }
                InstallOutcome.Aborted -> {
                    val pending = coordinator.complete(sessionId) ?: return
                    cancelAllTimers()
                    cleanupApkIfUnretained(pending)
                    pending.invoke.resolve(JSObject().apply { put("status", "aborted") })
                }
                is InstallOutcome.Failed -> {
                    val pending = coordinator.complete(sessionId) ?: return
                    cancelAllTimers()
                    deletePendingApkQuietly(pending)
                    pending.invoke.reject(outcome.message)
                }
            }
        }

        private fun foregroundResumedActivity(): Activity? {
            val activity = resumedActivity?.get()?.takeUnless { it.isFinishing || it.isDestroyed }
                ?: return null
            val activityResumed = (activity as? LifecycleOwner)
                ?.lifecycle
                ?.currentState
                ?.isAtLeast(Lifecycle.State.RESUMED)
                ?: true
            val processStarted = try {
                ProcessLifecycleOwner.get()
                    .lifecycle
                    .currentState
                    .isAtLeast(Lifecycle.State.STARTED)
            } catch (_: Exception) {
                true
            }
            return if (activityResumed && processStarted) activity else null
        }

        private fun launchConfirmOnActivity(
            context: Context,
            activity: Activity,
            sessionId: Int,
            confirmIntent: Intent,
        ) {
            val launch = Runnable {
                try {
                    activity.startActivity(confirmIntent)
                } catch (e: Exception) {
                    val failed = coordinator.complete(sessionId)
                    cancelAllTimers()
                    abandonSessionQuietly(context.packageManager.packageInstaller, sessionId)
                    failed?.let(::cleanupApkIfUnretained)
                    failed?.invoke?.reject(
                        e.message?.takeIf { it.isNotBlank() } ?: "无法打开系统安装确认界面"
                    )
                }
            }
            if (Looper.myLooper() == Looper.getMainLooper()) {
                launch.run()
            } else {
                mainHandler.post(launch)
            }
        }

        private fun schedulePhaseTimeout(
            context: Context,
            sessionId: Int,
            expectedPhase: UpdateInstallPhase,
            delayMs: Long,
            timeoutMessage: String,
        ) {
            synchronized(timerLock) {
                phaseTimer?.cancel(false)
                phaseTimer = scheduler.schedule(
                    {
                        val expired = coordinator.onTimeout(sessionId, expectedPhase) ?: return@schedule
                        cancelAllTimers()
                        abandonSessionQuietly(context.packageManager.packageInstaller, sessionId)
                        cleanupApkIfUnretained(expired)
                        expired.invoke.reject(timeoutMessage)
                    },
                    delayMs,
                    TimeUnit.MILLISECONDS,
                )
            }
        }

        private fun scheduleOverallTimeout(
            context: Context,
            sessionId: Int,
            delayMs: Long,
        ) {
            synchronized(timerLock) {
                overallTimer?.cancel(false)
                overallTimer = scheduler.schedule(
                    {
                        val expired = coordinator.onTimeout(sessionId, expectedPhase = null)
                            ?: return@schedule
                        cancelAllTimers()
                        abandonSessionQuietly(context.packageManager.packageInstaller, sessionId)
                        cleanupApkIfUnretained(expired)
                        expired.invoke.reject("安装确认已超时，请重试")
                    },
                    delayMs,
                    TimeUnit.MILLISECONDS,
                )
            }
        }

        private fun schedulePostResumeSettleCheck(context: Context, sessionId: Int) {
            synchronized(timerLock) {
                phaseTimer?.cancel(false)
                phaseTimer = scheduler.schedule(
                    {
                        val installer = context.packageManager.packageInstaller
                        val info = try {
                            installer.getSessionInfo(sessionId)
                        } catch (_: Exception) {
                            null
                        }
                        if (info == null) {
                            val settled = coordinator.onTimeout(
                                sessionId,
                                UpdateInstallPhase.CONFIRMING_RESUMED,
                            ) ?: return@schedule
                            cancelAllTimers()
                            cleanupApkIfUnretained(settled)
                            settled.invoke.resolve(JSObject().apply { put("status", "aborted") })
                            return@schedule
                        }
                        if (coordinator.phaseOf(sessionId) != UpdateInstallPhase.CONFIRMING_RESUMED) {
                            return@schedule
                        }
                        if (!info.isActive && info.progress <= 0f) {
                            scheduleIdlePostResumeAbandon(context, sessionId)
                        }
                    },
                    POST_RESUME_GRACE_MS,
                    TimeUnit.MILLISECONDS,
                )
            }
        }

        private fun scheduleIdlePostResumeAbandon(context: Context, sessionId: Int) {
            synchronized(timerLock) {
                phaseTimer?.cancel(false)
                phaseTimer = scheduler.schedule(
                    {
                        val installer = context.packageManager.packageInstaller
                        val latest = try {
                            installer.getSessionInfo(sessionId)
                        } catch (_: Exception) {
                            null
                        }
                        if (latest == null || (!latest.isActive && latest.progress <= 0f)) {
                            val settled = coordinator.onTimeout(
                                sessionId,
                                UpdateInstallPhase.CONFIRMING_RESUMED,
                            ) ?: return@schedule
                            cancelAllTimers()
                            abandonSessionQuietly(installer, sessionId)
                            cleanupApkIfUnretained(settled)
                            settled.invoke.resolve(JSObject().apply { put("status", "aborted") })
                        }
                    },
                    POST_RESUME_IDLE_TIMEOUT_MS,
                    TimeUnit.MILLISECONDS,
                )
            }
        }

        private fun cancelPhaseTimer() {
            synchronized(timerLock) {
                phaseTimer?.cancel(false)
                phaseTimer = null
            }
        }

        private fun cancelAllTimers() {
            synchronized(timerLock) {
                phaseTimer?.cancel(false)
                phaseTimer = null
                overallTimer?.cancel(false)
                overallTimer = null
            }
        }

        private fun sendStage(onProgress: Channel?, stage: String) {
            try {
                onProgress?.send(JSObject().apply { put("stage", stage) })
            } catch (_: Exception) {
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

        private fun deletePendingApkQuietly(pending: PendingInstall) {
            pending.apkFile?.let(::deleteQuietly)
        }

        private fun cleanupApkIfUnretained(pending: PendingInstall) {
            if (!pending.retainOnRetry) {
                deletePendingApkQuietly(pending)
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
        sendStage(args.onProgress, "permission_prompt")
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
                    if (args.retainOnRetry) apkFile = null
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

                // When the manifest has no SHA-256 (retainOnRetry == false), delete immediately
                // because PackageInstaller already holds its own copy. When retainOnRetry == true,
                // keep the SHA-256-verified APK until install succeeds or fails so a same-session
                // retry after cancellation avoids re-downloading the APK; startup cleanup still
                // wipes cache/updates on the next launch.
                val trackedApk = if (args.retainOnRetry) {
                    apkFile = null
                    resolvedApk
                } else {
                    deleteQuietly(resolvedApk)
                    apkFile = null
                    null
                }

                val pending = PendingInstall(
                    invoke = invoke,
                    onProgress = args.onProgress,
                    apkFile = trackedApk,
                    retainOnRetry = args.retainOnRetry,
                )
                val replaced = coordinator.register(id, pending)
                if (replaced != null) {
                    cancelAllTimers()
                    abandonSessionQuietly(packageInstaller, replaced.first)
                    cleanupApkIfUnretained(replaced.second)
                    replaced.second.invoke.resolve(JSObject().apply { put("status", "aborted") })
                }
                schedulePhaseTimeout(
                    context = context,
                    sessionId = id,
                    expectedPhase = UpdateInstallPhase.COMMITTED,
                    delayMs = COMMIT_CALLBACK_TIMEOUT_MS,
                    timeoutMessage = "系统安装器未响应，请重试",
                )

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
                        val cleared = coordinator.clearIfMatches(id)
                        cancelAllTimers()
                        cleared?.let(::deletePendingApkQuietly)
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
