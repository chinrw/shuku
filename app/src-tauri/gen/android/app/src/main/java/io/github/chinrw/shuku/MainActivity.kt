package io.github.chinrw.shuku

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
  private val historyClear = HistoryClearController()
  private var pendingClearProbe: Runnable? = null

  companion object {
    // Covers both fast LAN loads and slower cold Tailscale/SvelteKit hydration (~18.6s total).
    private val CLEAR_PROBE_DELAYS_MS = longArrayOf(0L, 120L, 300L, 700L, 1500L, 3000L, 5000L, 8000L)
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
    UpdateInstallerPlugin.onActivityResumed(this)
    activeWebView?.let { webView ->
      updateBackNavigation(webView)
      if (historyClear.armedOrigin != null && pendingClearProbe == null) {
        checkPendingHistoryClear(webView)
      }
    }
  }

  override fun onPause() {
    UpdateInstallerPlugin.onActivityPaused(this)
    super.onPause()
  }

  override fun onDestroy() {
    UpdateInstallerPlugin.onActivityDestroyed(this)
    disarmHistoryClear()
    webBackCallback.isEnabled = false
    activeWebView = null
    super.onDestroy()
  }

  fun armHistoryClear(origin: String, onDone: () -> Unit) {
    runOnUiThread {
      cancelClearProbe()
      historyClear.arm(origin)
      onDone()
    }
  }

  private data class HistorySnapshot(
    val currentUrl: String?,
    val previousUrl: String?,
    val currentIndex: Int,
  )

  private fun historySnapshot(webView: WebView): HistorySnapshot {
    val list = webView.copyBackForwardList()
    val idx = list.currentIndex
    val currentUrl = if (idx >= 0) list.getItemAtIndex(idx)?.url ?: webView.url else webView.url
    val previousUrl = if (idx > 0) list.getItemAtIndex(idx - 1)?.url else null
    return HistorySnapshot(currentUrl = currentUrl, previousUrl = previousUrl, currentIndex = idx)
  }

  private fun checkPendingHistoryClear(webView: WebView) {
    val snapshot = historySnapshot(webView)
    when (
      val action = historyClear.onHistoryChanged(
        currentUrl = snapshot.currentUrl,
        previousUrl = snapshot.previousUrl,
        currentIndex = snapshot.currentIndex,
      )
    ) {
      HistoryClearAction.None,
      HistoryClearAction.KeepArmed -> Unit
      HistoryClearAction.Disarm -> cancelClearProbe()
      is HistoryClearAction.StartProbing -> {
        cancelClearProbe()
        scheduleClearProbe(webView, action.token, 0)
      }
    }
  }

  private fun scheduleClearProbe(
    webView: WebView,
    token: Long,
    attempt: Int,
  ) {
    if (attempt >= CLEAR_PROBE_DELAYS_MS.size) {
      pendingClearProbe = null
      historyClear.onProbeExhausted(token)
      return
    }
    val probe = Runnable {
      if (isFinishing || isDestroyed || activeWebView !== webView) {
        return@Runnable
      }
      val before = historySnapshot(webView)
      when (
        historyClear.onProbeResult(
          token = token,
          ready = false,
          currentUrl = before.currentUrl,
          previousUrl = before.previousUrl,
          currentIndex = before.currentIndex,
        )
      ) {
        ProbeDecision.IGNORE -> return@Runnable
        ProbeDecision.DISARM -> {
          cancelClearProbe()
          return@Runnable
        }
        ProbeDecision.CONTINUE,
        ProbeDecision.CLEAR_HISTORY -> Unit
      }
      webView.evaluateJavascript(SHUKU_READY_JS) { raw ->
        if (isFinishing || isDestroyed || activeWebView !== webView) {
          return@evaluateJavascript
        }
        val after = historySnapshot(webView)
        when (
          historyClear.onProbeResult(
            token = token,
            ready = raw == "true",
            currentUrl = after.currentUrl,
            previousUrl = after.previousUrl,
            currentIndex = after.currentIndex,
          )
        ) {
          ProbeDecision.IGNORE -> Unit
          ProbeDecision.DISARM -> cancelClearProbe()
          ProbeDecision.CLEAR_HISTORY -> {
            cancelClearProbe()
            webView.clearHistory()
            // clearHistory() does not always emit doUpdateVisitedHistory; notify both this Activity
            // and Tauri's AppPlugin so canGoBack() and predictive back stay in sync.
            onWebViewHistoryChanged(webView)
          }
          ProbeDecision.CONTINUE -> scheduleClearProbe(webView, token, attempt + 1)
        }
      }
    }
    pendingClearProbe = probe
    val delay = CLEAR_PROBE_DELAYS_MS[attempt]
    if (delay == 0L) mainHandler.post(probe) else mainHandler.postDelayed(probe, delay)
  }

  private fun cancelClearProbe() {
    pendingClearProbe?.let(mainHandler::removeCallbacks)
    pendingClearProbe = null
  }

  private fun disarmHistoryClear() {
    historyClear.disarm()
    cancelClearProbe()
  }

  private fun updateBackNavigation(webView: WebView) {
    runOnUiThread {
      if (!isFinishing && !isDestroyed && activeWebView === webView) {
        webBackCallback.isEnabled = webView.canGoBack()
      }
    }
  }
}
