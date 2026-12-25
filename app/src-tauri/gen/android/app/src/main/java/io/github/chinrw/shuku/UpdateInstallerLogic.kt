package io.github.chinrw.shuku

import java.io.File

internal const val UPDATE_CACHE_SUBDIR = "updates"

/**
 * Validates that [rawPath] points to a non-empty regular `.apk` file located directly inside
 * `<cacheDir>/updates`, using canonical paths to reject path traversal and escaping symlinks.
 */
internal fun resolveUpdateApkFile(cacheDir: File, rawPath: String): File {
    if (rawPath.isBlank()) {
        throw IllegalArgumentException("安装包路径无效")
    }
    val updatesRoot = File(cacheDir, UPDATE_CACHE_SUBDIR).canonicalFile
    val candidate = File(rawPath).canonicalFile
    val rootPrefix = updatesRoot.path.trimEnd(File.separatorChar) + File.separator
    if (!candidate.path.startsWith(rootPrefix) || candidate.parentFile != updatesRoot) {
        throw IllegalArgumentException("安装包路径超出允许的缓存目录")
    }
    if (!candidate.isFile || !candidate.name.endsWith(".apk") || candidate.length() <= 0L) {
        throw IllegalArgumentException("安装包文件不存在或无效")
    }
    return candidate
}

/**
 * Verifies that an APK archive belongs to this app, matches the manifest's expected versionCode,
 * and strictly upgrades the currently installed versionCode.
 */
internal fun validateArchiveMetadata(
    expectedPackageName: String,
    archivePackageName: String?,
    archiveVersionCode: Long?,
    expectedVersionCode: Long,
    installedVersionCode: Long,
) {
    if (archivePackageName.isNullOrEmpty() || archiveVersionCode == null) {
        throw IllegalArgumentException("无法解析安装包信息")
    }
    if (archivePackageName != expectedPackageName) {
        throw IllegalArgumentException("安装包应用标识与当前客户端不匹配")
    }
    if (expectedVersionCode <= 0L) {
        throw IllegalArgumentException("预期的安装包构建号无效")
    }
    if (archiveVersionCode != expectedVersionCode) {
        throw IllegalArgumentException("安装包构建号与更新清单不符")
    }
    if (expectedVersionCode <= installedVersionCode) {
        throw IllegalArgumentException("安装包版本不高于当前已安装版本")
    }
}

internal enum class PackageInstallStatusCode {
    PENDING_USER_ACTION,
    SUCCESS,
    FAILURE,
    FAILURE_BLOCKED,
    FAILURE_ABORTED,
    FAILURE_INVALID,
    FAILURE_CONFLICT,
    FAILURE_STORAGE,
    FAILURE_INCOMPATIBLE,
    FAILURE_TIMEOUT,
    UNKNOWN,
}

internal sealed class InstallOutcome {
    data object PendingUserAction : InstallOutcome()
    data object Installed : InstallOutcome()
    data object Aborted : InstallOutcome()
    data class Failed(val message: String) : InstallOutcome()
}

internal fun mapInstallOutcome(status: PackageInstallStatusCode, detail: String?): InstallOutcome =
    when (status) {
        PackageInstallStatusCode.PENDING_USER_ACTION -> InstallOutcome.PendingUserAction
        PackageInstallStatusCode.SUCCESS -> InstallOutcome.Installed
        PackageInstallStatusCode.FAILURE_ABORTED -> InstallOutcome.Aborted
        PackageInstallStatusCode.FAILURE_CONFLICT ->
            InstallOutcome.Failed("安装包签名或版本与当前客户端冲突；若此前安装的是调试包，请先卸载后重新安装。")
        PackageInstallStatusCode.FAILURE_STORAGE ->
            InstallOutcome.Failed("设备存储空间不足，无法安装更新。")
        PackageInstallStatusCode.FAILURE_INVALID ->
            InstallOutcome.Failed("安装包无效或已损坏，请重试。")
        PackageInstallStatusCode.FAILURE_INCOMPATIBLE ->
            InstallOutcome.Failed("当前设备或系统版本不兼容此安装包。")
        PackageInstallStatusCode.FAILURE_BLOCKED ->
            InstallOutcome.Failed("系统已阻止安装此更新。")
        PackageInstallStatusCode.FAILURE_TIMEOUT ->
            InstallOutcome.Failed("安装超时，请重试。")
        PackageInstallStatusCode.FAILURE, PackageInstallStatusCode.UNKNOWN -> {
            val cleaned = detail?.trim().orEmpty()
            if (cleaned.isNotEmpty()) {
                InstallOutcome.Failed("安装失败：$cleaned")
            } else {
                InstallOutcome.Failed("系统安装器返回失败，请重试。")
            }
        }
    }

internal enum class UpdateInstallPhase {
    COMMITTED,
    DEFERRED_BACKGROUND,
    CONFIRMING,
    CONFIRMING_RESUMED,
}

internal sealed class PendingUserActionDecision<out T : Any, out I : Any> {
    data object Ignore : PendingUserActionDecision<Nothing, Nothing>()
    data class LaunchNow<T : Any, I : Any>(val token: T, val confirmIntent: I) :
        PendingUserActionDecision<T, I>()
    data class Deferred<T : Any>(val token: T) : PendingUserActionDecision<T, Nothing>()
}

internal sealed class ForegroundResumeDecision<out T : Any, out I : Any> {
    data object None : ForegroundResumeDecision<Nothing, Nothing>()
    data class LaunchDeferred<T : Any, I : Any>(
        val sessionId: Int,
        val token: T,
        val confirmIntent: I,
    ) : ForegroundResumeDecision<T, I>()
    data class SchedulePostResumeCheck<T : Any>(
        val sessionId: Int,
        val token: T,
    ) : ForegroundResumeDecision<T, Nothing>()
}

internal data class HostDestroyCleanup<T : Any>(
    val sessionId: Int,
    val token: T,
    val abandonSession: Boolean,
)

/**
 * Coordinates the single active PackageInstaller session across background/foreground transitions,
 * deferred confirmation launches (avoiding Android 10+ BAL drops), host Activity destruction, and
 * bounded timeouts so each pending invoke settles at most once and never wedges `UPDATE_LOCK`.
 */
internal class UpdateInstallCoordinator<T : Any, I : Any>(
    initiallyForeground: Boolean = false,
) {
    private data class ActiveSession<T : Any, I : Any>(
        val sessionId: Int,
        val token: T,
        var phase: UpdateInstallPhase,
        var deferredConfirmIntent: I? = null,
    )

    private var foreground: Boolean = initiallyForeground
    private var active: ActiveSession<T, I>? = null

    @Synchronized
    fun register(sessionId: Int, token: T): Pair<Int, T>? {
        val previous = active?.let { it.sessionId to it.token }
        active = ActiveSession(
            sessionId = sessionId,
            token = token,
            phase = UpdateInstallPhase.COMMITTED,
        )
        return previous
    }

    @Synchronized
    fun peek(sessionId: Int): T? =
        active?.takeIf { it.sessionId == sessionId }?.token

    @Synchronized
    fun phaseOf(sessionId: Int): UpdateInstallPhase? =
        active?.takeIf { it.sessionId == sessionId }?.phase

    @Synchronized
    fun onPendingUserAction(
        sessionId: Int,
        confirmIntent: I,
        hostForeground: Boolean = foreground,
    ): PendingUserActionDecision<T, I> {
        val current = active ?: return PendingUserActionDecision.Ignore
        if (current.sessionId != sessionId) return PendingUserActionDecision.Ignore
        return if (foreground && hostForeground) {
            current.phase = UpdateInstallPhase.CONFIRMING
            current.deferredConfirmIntent = null
            PendingUserActionDecision.LaunchNow(current.token, confirmIntent)
        } else {
            current.phase = UpdateInstallPhase.DEFERRED_BACKGROUND
            current.deferredConfirmIntent = confirmIntent
            PendingUserActionDecision.Deferred(current.token)
        }
    }

    @Synchronized
    fun onForegroundResumed(): ForegroundResumeDecision<T, I> {
        foreground = true
        val current = active ?: return ForegroundResumeDecision.None
        return when (current.phase) {
            UpdateInstallPhase.DEFERRED_BACKGROUND -> {
                val intent = current.deferredConfirmIntent ?: return ForegroundResumeDecision.None
                current.deferredConfirmIntent = null
                current.phase = UpdateInstallPhase.CONFIRMING
                ForegroundResumeDecision.LaunchDeferred(current.sessionId, current.token, intent)
            }
            UpdateInstallPhase.CONFIRMING -> {
                current.phase = UpdateInstallPhase.CONFIRMING_RESUMED
                ForegroundResumeDecision.SchedulePostResumeCheck(current.sessionId, current.token)
            }
            UpdateInstallPhase.COMMITTED,
            UpdateInstallPhase.CONFIRMING_RESUMED -> ForegroundResumeDecision.None
        }
    }

    @Synchronized
    fun onForegroundPaused() {
        foreground = false
    }

    @Synchronized
    fun complete(sessionId: Int): T? {
        val current = active ?: return null
        if (current.sessionId != sessionId) return null
        active = null
        return current.token
    }

    @Synchronized
    fun clearIfMatches(sessionId: Int): T? = complete(sessionId)

    @Synchronized
    fun onTimeout(sessionId: Int, expectedPhase: UpdateInstallPhase? = null): T? {
        val current = active ?: return null
        if (current.sessionId != sessionId) return null
        if (expectedPhase != null && current.phase != expectedPhase) return null
        active = null
        return current.token
    }

    @Synchronized
    fun onHostDestroyed(): HostDestroyCleanup<T>? {
        foreground = false
        val current = active ?: return null
        active = null
        val abandon = current.phase == UpdateInstallPhase.COMMITTED ||
            current.phase == UpdateInstallPhase.DEFERRED_BACKGROUND
        return HostDestroyCleanup(
            sessionId = current.sessionId,
            token = current.token,
            abandonSession = abandon,
        )
    }
}
