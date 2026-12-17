package io.github.chinrw.shuku

import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge

class MainActivity : TauriActivity() {
  private var activeWebView: WebView? = null
  private var backCallbackRegistered = false
  private val mainHandler = Handler(Looper.getMainLooper())
  private var pendingClearOrigin: String? = null
  private var clearProbeGeneration = 0
  private var pendingClearProbe: Runnable? = null

  companion object {
    private const val LAUNCHER_ORIGIN = "http://tauri.localhost"
    private val CLEAR_PROBE_DELAYS_MS = longArrayOf(0L, 120L, 300L, 700L, 1500L, 3000L)
    private const val SHUKU_READY_JS =
      "(function(){var r=document.documentElement;if(r&&r.dataset&&r.dataset.shukuReady==='1')return true;return Boolean(document.querySelector('a[href^=\"http://tauri.localhost/index.html\"]'));})()"
  }

  // Tauri's process-wide AppPlugin binds its back callback to the first Activity only, so
  // Activity recreation in the same process (RunEvent::ActivityRequested) loses WebView back
  // navigation. Register a callback per Activity lifecycle and keep it enabled only while the
  // WebView can go back so Android's predictive back animation works at the root page.
  private val webBackCallback = object : OnBackPressedCallback(false) {
    override fun handleOnBackPressed() {
      val webView = activeWebView
      if (webView != null && webView.canGoBack()) {
        webView.goBack()
        updateBackNavigation(webView)
      } else {
        isEnabled = false
        onBackPressedDispatcher.onBackPressed()
      }
    }
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
  }

  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    activeWebView = webView
    if (!backCallbackRegistered) {
      onBackPressedDispatcher.addCallback(this, webBackCallback)
      backCallbackRegistered = true
    }
    updateBackNavigation(webView)
  }

  override fun onWebViewHistoryChanged(webView: WebView) {
    super.onWebViewHistoryChanged(webView)
    activeWebView = webView
    updateBackNavigation(webView)
    checkPendingHistoryClear(webView)
  }

  override fun onResume() {
    super.onResume()
    activeWebView?.let(::updateBackNavigation)
  }

  override fun onDestroy() {
    disarmHistoryClear()
    webBackCallback.isEnabled = false
    activeWebView = null
    super.onDestroy()
  }

  fun armHistoryClear(origin: String, onDone: () -> Unit) {
    runOnUiThread {
      cancelClearProbe()
      pendingClearOrigin = originOf(origin)
      onDone()
    }
  }

  private fun checkPendingHistoryClear(webView: WebView) {
    val targetOrigin = pendingClearOrigin ?: return
    val currentOrigin = originOf(webView.url)
    if (currentOrigin == null || currentOrigin == LAUNCHER_ORIGIN || currentOrigin != targetOrigin) {
      disarmHistoryClear()
      return
    }
    if (!canClearEntryOnTargetOrigin(webView, targetOrigin)) {
      disarmHistoryClear()
      return
    }
    cancelClearProbe()
    val generation = clearProbeGeneration
    scheduleClearProbe(webView, targetOrigin, generation, 0)
  }

  private fun canClearEntryOnTargetOrigin(webView: WebView, targetOrigin: String): Boolean {
    val list = webView.copyBackForwardList()
    val idx = list.currentIndex
    if (idx <= 0) return false
    val currentUrl = list.getItemAtIndex(idx)?.url ?: webView.url
    if (originOf(currentUrl) != targetOrigin) return false
    val prevUrl = list.getItemAtIndex(idx - 1)?.url
    return originOf(prevUrl) != targetOrigin
  }

  private fun scheduleClearProbe(
    webView: WebView,
    targetOrigin: String,
    generation: Int,
    attempt: Int,
  ) {
    if (attempt >= CLEAR_PROBE_DELAYS_MS.size) {
      if (generation == clearProbeGeneration) pendingClearProbe = null
      return
    }
    val probe = Runnable {
      if (generation != clearProbeGeneration || isFinishing || isDestroyed || activeWebView !== webView) {
        return@Runnable
      }
      if (pendingClearOrigin != targetOrigin || !canClearEntryOnTargetOrigin(webView, targetOrigin)) {
        disarmHistoryClear()
        return@Runnable
      }
      webView.evaluateJavascript(SHUKU_READY_JS) { raw ->
        if (generation != clearProbeGeneration || isFinishing || isDestroyed || activeWebView !== webView) {
          return@evaluateJavascript
        }
        if (pendingClearOrigin != targetOrigin || !canClearEntryOnTargetOrigin(webView, targetOrigin)) {
          disarmHistoryClear()
          return@evaluateJavascript
        }
        if (raw == "true") {
          disarmHistoryClear()
          webView.clearHistory()
          // clearHistory() does not always emit doUpdateVisitedHistory; notify both this Activity
          // and Tauri's AppPlugin so canGoBack() and predictive back stay in sync.
          onWebViewHistoryChanged(webView)
        } else {
          scheduleClearProbe(webView, targetOrigin, generation, attempt + 1)
        }
      }
    }
    pendingClearProbe = probe
    val delay = CLEAR_PROBE_DELAYS_MS[attempt]
    if (delay == 0L) mainHandler.post(probe) else mainHandler.postDelayed(probe, delay)
  }

  private fun cancelClearProbe() {
    clearProbeGeneration += 1
    pendingClearProbe?.let(mainHandler::removeCallbacks)
    pendingClearProbe = null
  }

  private fun disarmHistoryClear() {
    pendingClearOrigin = null
    cancelClearProbe()
  }

  private fun originOf(url: String?): String? {
    if (url.isNullOrEmpty()) return null
    val uri = Uri.parse(url)
    val scheme = uri.scheme?.lowercase() ?: return null
    if (scheme != "http" && scheme != "https") return null
    val host = uri.host?.lowercase() ?: return null
    val port = uri.port
    val defaultPort = if (scheme == "https") 443 else 80
    return if (port == -1 || port == defaultPort) "$scheme://$host" else "$scheme://$host:$port"
  }

  private fun updateBackNavigation(webView: WebView) {
    runOnUiThread {
      if (!isFinishing && !isDestroyed && activeWebView === webView) {
        webBackCallback.isEnabled = webView.canGoBack()
      }
    }
  }
}
