package io.github.chinrw.shuku

import java.net.URI
import java.util.Locale

internal const val LAUNCHER_ORIGIN = "http://tauri.localhost"

/**
 * Extracts normalized `scheme://host[:port]` for `http`/`https` URLs without relying on
 * Android's `Uri` so navigation logic can be JVM unit-tested directly.
 */
internal fun normalizeHttpOrigin(url: String?): String? {
    if (url.isNullOrBlank()) return null
    val parsed = try {
        URI(url)
    } catch (_: Exception) {
        // Fallback when path/query contains unencoded characters: parse only the scheme+authority prefix.
        val schemeSep = url.indexOf("://")
        if (schemeSep <= 0) return null
        val authorityEnd = url.indexOfAny(charArrayOf('/', '?', '#'), startIndex = schemeSep + 3)
        val prefix = if (authorityEnd >= 0) url.substring(0, authorityEnd) else url
        try {
            URI(prefix)
        } catch (_: Exception) {
            return null
        }
    }
    val scheme = parsed.scheme?.lowercase(Locale.ROOT) ?: return null
    if (scheme != "http" && scheme != "https") return null
    val host = parsed.host?.lowercase(Locale.ROOT)?.takeIf { it.isNotEmpty() } ?: return null
    val port = parsed.port
    val defaultPort = if (scheme == "https") 443 else 80
    return if (port == -1 || port == defaultPort) "$scheme://$host" else "$scheme://$host:$port"
}

internal sealed class HistoryClearAction {
    data object None : HistoryClearAction()
    data object KeepArmed : HistoryClearAction()
    data object Disarm : HistoryClearAction()
    data class StartProbing(val targetOrigin: String, val token: Long) : HistoryClearAction()
}

internal enum class ProbeDecision {
    IGNORE,
    DISARM,
    CONTINUE,
    CLEAR_HISTORY,
}

/**
 * Pure state machine governing deferred Android WebView history clearing after opening a Shuku
 * server from the launcher. Keeps the armed target across settling launcher `history.back()`
 * transitions until the target origin is actually reached, and always disarms on probe exhaustion.
 */
internal class HistoryClearController {
    private var pendingTargetOrigin: String? = null
    private var reachedTarget: Boolean = false
    private var navToken: Long = 0L

    val armedOrigin: String?
        get() = pendingTargetOrigin

    fun arm(targetUrl: String?): Long? {
        navToken += 1L
        reachedTarget = false
        val origin = normalizeHttpOrigin(targetUrl)
        if (origin == null || origin == LAUNCHER_ORIGIN) {
            pendingTargetOrigin = null
            return null
        }
        pendingTargetOrigin = origin
        return navToken
    }

    fun disarm() {
        pendingTargetOrigin = null
        reachedTarget = false
        navToken += 1L
    }

    fun onHistoryChanged(
        currentUrl: String?,
        previousUrl: String?,
        currentIndex: Int,
    ): HistoryClearAction {
        val targetOrigin = pendingTargetOrigin ?: return HistoryClearAction.None
        val currentOrigin = normalizeHttpOrigin(currentUrl)
        if (currentOrigin == LAUNCHER_ORIGIN) {
            return if (!reachedTarget) {
                // Ignore settling launcher-side history transitions (e.g. async leaveForm() back)
                // before the outbound navigation to targetOrigin commits.
                HistoryClearAction.KeepArmed
            } else {
                disarm()
                HistoryClearAction.Disarm
            }
        }
        if (currentOrigin == null || currentOrigin != targetOrigin) {
            disarm()
            return HistoryClearAction.Disarm
        }
        if (!canClearEntry(currentUrl, previousUrl, currentIndex, targetOrigin)) {
            disarm()
            return HistoryClearAction.Disarm
        }
        reachedTarget = true
        navToken += 1L
        return HistoryClearAction.StartProbing(targetOrigin = targetOrigin, token = navToken)
    }

    fun onProbeResult(
        token: Long,
        ready: Boolean,
        currentUrl: String?,
        previousUrl: String?,
        currentIndex: Int,
    ): ProbeDecision {
        val targetOrigin = pendingTargetOrigin
        if (token != navToken || targetOrigin == null) return ProbeDecision.IGNORE
        if (!canClearEntry(currentUrl, previousUrl, currentIndex, targetOrigin)) {
            disarm()
            return ProbeDecision.DISARM
        }
        if (ready) {
            disarm()
            return ProbeDecision.CLEAR_HISTORY
        }
        return ProbeDecision.CONTINUE
    }

    fun onProbeExhausted(token: Long): Boolean {
        if (token != navToken || pendingTargetOrigin == null) return false
        disarm()
        return true
    }

    internal fun canClearEntry(
        currentUrl: String?,
        previousUrl: String?,
        currentIndex: Int,
        targetOrigin: String,
    ): Boolean {
        if (currentIndex <= 0) return false
        if (normalizeHttpOrigin(currentUrl) != targetOrigin) return false
        return normalizeHttpOrigin(previousUrl) != targetOrigin
    }
}
