package io.github.chinrw.shuku

import android.app.AlertDialog
import android.content.Context
import android.graphics.Typeface
import android.os.Bundle
import android.text.TextUtils
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.ArrayAdapter
import android.widget.Button
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.ProgressBar
import android.widget.RadioButton
import android.widget.RadioGroup
import android.widget.ScrollView
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.activity.addCallback
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.doOnLayout
import java.util.concurrent.Executors
import java.util.concurrent.Future

/** 本机书架和阅读页不访问网络；只有用户从启动器发起下载才联系指定的书库。 */
class OfflineActivity : ComponentActivity() {
    private val library by lazy { OfflineLibrary(filesDir) }
    private lateinit var root: LinearLayout
    private val prefs by lazy { getSharedPreferences("offline-reading", Context.MODE_PRIVATE) }
    private val io = Executors.newSingleThreadExecutor()
    private var job: Future<*>? = null
    private var generation = 0
    private var screen = OfflineScreen.SHELF
    private var downloading: Download? = null

    private var currentBook: OfflineBook? = null
    private var settingsDialog: AlertDialog? = null
    private var pageIndex = 0
    private var loadingPage = false
    private lateinit var picture: OfflinePageView
    private lateinit var pageStatus: TextView
    private lateinit var counter: TextView
    private lateinit var left: Button
    private lateinit var right: Button
    private lateinit var splitToggle: Button

    private class Download(val server: String, val name: String, val origin: String, val id: Long, val token: String?)

    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        root = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        setContentView(root)
        ViewCompat.setOnApplyWindowInsetsListener(root) { view, insets ->
            val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
            view.setPadding(bars.left, bars.top, bars.right, bars.bottom)
            insets
        }
        onBackPressedDispatcher.addCallback(this) {
            when (offlineBackAction(screen)) {
                OfflineBackAction.FINISH_ACTIVITY -> {
                    cancelDownloadAndFinish()
                }
                OfflineBackAction.SHOW_SHELF -> showShelf()
            }
        }

        val server = intent.getStringExtra("serverId")
        val name = intent.getStringExtra("serverName")
        val origin = intent.getStringExtra("origin")
        val id = intent.getLongExtra("archiveId", 0)
        val token = intent.getStringExtra("token")
        // 令牌只交给当前下载，不进本机书架、偏好或重建 Activity 的 Bundle。
        intent.replaceExtras(null as Bundle?)
        if (savedInstanceState == null && server != null && name != null && origin != null && id > 0) {
            startDownload(Download(server, name, origin, id, token))
        } else {
            showShelf(savedInstanceState?.getString("server"), savedInstanceState?.getLong("archive"))
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        currentBook?.let {
            outState.putString("server", it.serverId)
            outState.putLong("archive", it.archiveId)
        }
    }

    override fun onStop() {
        super.onStop()
        downloading?.let {
            cancelJob()
            downloadFailed(it, "已离开下载页，未完成的下载已取消。")
        }
    }

    override fun onDestroy() {
        settingsDialog?.dismiss()
        settingsDialog = null
        cancelJob()
        io.shutdownNow()
        super.onDestroy()
    }

    private fun cancelJob() {
        generation++
        job?.cancel(true)
        job = null
    }

    private fun cancelDownloadAndFinish() {
        downloading = null
        cancelJob()
        finish()
    }

    private fun <T> runJob(work: () -> T, failed: (String) -> Unit, done: (T) -> Unit) {
        cancelJob()
        val ticket = generation
        job = io.submit {
            try {
                val result = work()
                runOnUiThread { if (generation == ticket) done(result) }
            } catch (e: Exception) {
                runOnUiThread { if (generation == ticket) failed(e.localizedMessage ?: "操作未完成") }
            } catch (_: OutOfMemoryError) {
                runOnUiThread { if (generation == ticket) failed("内存不足，无法解码此页") }
            }
        }
    }

    private fun dp(value: Int) = (value * resources.displayMetrics.density + 0.5f).toInt()
    private fun text(value: String, size: Float = 16f) = TextView(this).apply {
        text = value
        textSize = size
        gravity = Gravity.CENTER_VERTICAL
    }
    private fun button(value: String, action: () -> Unit) = Button(this).apply {
        text = value
        maxLines = 1
        minWidth = dp(48)
        minimumWidth = dp(48)
        setPadding(dp(8), 0, dp(8), 0)
        setOnClickListener { action() }
    }
    private fun row() = LinearLayout(this).apply { gravity = Gravity.CENTER_VERTICAL }
    private fun fillRow() = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
    private fun fillColumn() = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f)

    private fun heading(value: String) {
        root.addView(text(value, 22f).apply {
            setTypeface(typeface, Typeface.BOLD)
            setPadding(dp(16), dp(12), dp(16), dp(12))
        })
    }

    private fun showShelf(restoreServer: String? = null, restoreArchive: Long? = null) {
        settingsDialog?.dismiss()
        settingsDialog = null
        screen = OfflineScreen.SHELF
        currentBook = null
        downloading = null
        if (::picture.isInitialized) picture.bitmap = null
        root.removeAllViews()
        heading("离线书架")
        runJob({ library.books() }, { message ->
            root.addView(text("读取书架失败：$message"))
            root.addView(button("重试") { showShelf() })
        }) { books ->
            val restore = books.find { it.serverId == restoreServer && it.archiveId == restoreArchive }
            if (restore != null) {
                openBook(restore)
            } else if (books.isEmpty()) {
                root.addView(text("还没有离线书。在书的详情或阅读器中点“保存到离线书架”。").apply {
                    setPadding(dp(16), 0, dp(16), 0)
                })
            } else {
                val list = ListView(this)
                list.adapter = object : ArrayAdapter<OfflineBook>(this, android.R.layout.simple_list_item_2, android.R.id.text1, books) {
                    override fun getView(position: Int, recycled: View?, parent: ViewGroup): View {
                        val view = super.getView(position, recycled, parent)
                        val book = books[position]
                        view.findViewById<TextView>(android.R.id.text1).text = book.title
                        view.findViewById<TextView>(android.R.id.text2).text = "${book.serverName} · ${book.pageCount} 页"
                        return view
                    }
                }
                list.setOnItemClickListener { _, _, position, _ -> openBook(books[position]) }
                root.addView(list, fillColumn())
            }
        }
    }

    private fun startDownload(request: Download) {
        screen = OfflineScreen.DOWNLOAD
        downloading = request
        root.removeAllViews()
        heading("下载到本机")
        val status = text("正从 ${request.name} 读取书籍…")
        val progress = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply { isIndeterminate = true }
        root.addView(status)
        root.addView(progress)
        root.addView(button("取消下载") { cancelDownloadAndFinish() })
        runJob({
            library.download(request.server, request.name, request.origin, request.id, request.token) { completed, total ->
                runOnUiThread {
                    if (status.isAttachedToWindow) {
                        progress.isIndeterminate = false
                        progress.max = total
                        progress.progress = completed
                        status.text = "已下载 $completed / $total 页"
                    }
                }
            }
        }, { message -> downloadFailed(request, "下载失败：$message") }) { book ->
            downloading = null
            root.removeAllViews()
            heading(book.title)
            root.addView(text("已保存 ${book.pageCount} 页，可离线阅读。"))
            root.addView(button("打开阅读") { openBook(book) })
            root.addView(button("离线书架") { showShelf() })
        }
    }

    private fun downloadFailed(request: Download, message: String) {
        downloading = null
        root.removeAllViews()
        heading("下载到本机")
        root.addView(text(message))
        root.addView(button("重试") { startDownload(request) })
        root.addView(button("离线书架") { showShelf() })
    }

    private fun key(book: OfflineBook) = "${book.serverId}:${book.archiveId}"

    private fun readDeviceDefaults() = OfflineDeviceDefaults(
        bookDirection = ReadingDirection.parse(prefs.getString("default:bookDirection", null)),
        turnDirection = TurnDirection.parse(prefs.getString("default:turnDirection", null)),
        splitWide = prefs.getBoolean("default:splitWide", true),
    )

    private fun readBookOverrides(book: OfflineBook): OfflineBookOverrides {
        val key = key(book)
        val rawDirection = prefs.getString("$key:bookDirection", null)
        val legacyRtl = if (prefs.contains("$key:rtl")) prefs.getBoolean("$key:rtl", true) else null
        val splitOverride = if (prefs.contains("$key:splitWide")) prefs.getBoolean("$key:splitWide", true) else null
        return OfflineBookOverrides(
            bookDirection = resolveBookDirectionOverride(rawDirection, legacyRtl),
            splitWide = splitOverride,
        )
    }

    private fun applyReadingSettings(book: OfflineBook, resetHalfOnDirectionChange: Boolean = false) {
        val previousBookDirection = picture.bookDirection
        val previousSplitWide = picture.splitWide
        val resolved = resolveOfflineSettings(readDeviceDefaults(), readBookOverrides(book))
        picture.bookDirection = resolved.bookDirection
        picture.turnDirection = resolved.turnDirection
        picture.splitWide = resolved.splitWide
        if (!resolved.splitWide) {
            picture.wholePage = false
            picture.secondHalf = false
        } else if (
            (resetHalfOnDirectionChange && previousBookDirection != resolved.bookDirection) ||
            (!previousSplitWide && resolved.splitWide)
        ) {
            picture.secondHalf = false
        }
        if (picture.bitmap != null && !picture.split) picture.secondHalf = false
        savePosition(book)
        updateControls()
    }

    private fun <T> addChoiceGroup(
        container: LinearLayout,
        label: String,
        options: List<Pair<T, String>>,
        selected: T,
        hint: String? = null,
        stacked: Boolean = false,
        onSelect: (T) -> Unit,
    ) {
        container.addView(text(label, 14f).apply {
            setPadding(0, dp(10), 0, dp(2))
        })
        if (hint != null) {
            container.addView(text(hint, 12f).apply { alpha = 0.72f })
        }
        val group = RadioGroup(this).apply {
            orientation = if (stacked) LinearLayout.VERTICAL else LinearLayout.HORIZONTAL
        }
        val items = options.map { (value, title) -> Triple(View.generateViewId(), value, title) }
        for ((id, value, title) in items) {
            val radio = RadioButton(this).apply {
                this.id = id
                text = title
            }
            if (stacked) {
                group.addView(radio, ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
            } else {
                group.addView(radio, RadioGroup.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
            }
            if (value == selected) group.check(id)
        }
        group.setOnCheckedChangeListener { _, checkedId ->
            val picked = items.firstOrNull { it.first == checkedId } ?: return@setOnCheckedChangeListener
            onSelect(picked.second)
        }
        container.addView(
            group,
            LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT),
        )
    }

    private fun showSettings(book: OfflineBook) {
        val key = key(book)
        val defaults = readDeviceDefaults()
        val overrides = readBookOverrides(book)
        val content = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(20), dp(12), dp(20), dp(8))
        }
        fun sectionHeading(title: String, topPadding: Int) {
            content.addView(text(title, 16f).apply {
                setTypeface(typeface, Typeface.BOLD)
                setPadding(0, dp(topPadding), 0, dp(2))
            })
        }

        sectionHeading("这本书", 0)
        addChoiceGroup(
            container = content,
            label = "书本方向",
            options = listOf(
                null to "跟随",
                ReadingDirection.RTL to "右→左",
                ReadingDirection.LTR to "左→右",
            ),
            selected = overrides.bookDirection,
        ) { picked ->
            prefs.edit().apply {
                if (picked == null) remove("$key:bookDirection") else putString("$key:bookDirection", picked.stored)
                remove("$key:rtl")
            }.apply()
            applyReadingSettings(book, resetHalfOnDirectionChange = true)
        }
        addChoiceGroup(
            container = content,
            label = "竖屏拆跨页",
            options = listOf(
                null to "跟随",
                true to "自动",
                false to "关",
            ),
            selected = overrides.splitWide,
        ) { picked ->
            prefs.edit().apply {
                if (picked == null) remove("$key:splitWide") else putBoolean("$key:splitWide", picked)
            }.apply()
            applyReadingSettings(book)
        }

        sectionHeading("这台设备", 16)
        addChoiceGroup(
            container = content,
            label = "书本方向",
            hint = "决定竖屏拆跨页的左右顺序",
            options = listOf(
                ReadingDirection.RTL to "右→左",
                ReadingDirection.LTR to "左→右",
            ),
            selected = defaults.bookDirection,
        ) { picked ->
            prefs.edit().putString("default:bookDirection", picked.stored).apply()
            applyReadingSettings(book, resetHalfOnDirectionChange = true)
        }
        addChoiceGroup(
            container = content,
            label = "翻页方向",
            hint = "选择如何翻到下一页。“跟随”按书本方向翻页。",
            stacked = true,
            options = listOf(
                TurnDirection.FOLLOW to "跟随",
                TurnDirection.RTL to "点左侧 / 右滑",
                TurnDirection.LTR to "点右侧 / 左滑",
            ),
            selected = defaults.turnDirection,
        ) { picked ->
            prefs.edit().putString("default:turnDirection", picked.stored).apply()
            applyReadingSettings(book)
        }
        addChoiceGroup(
            container = content,
            label = "竖屏拆跨页",
            hint = "仅拆分宽高比 ≥ 1.2 的跨页图，略宽单页保持整张",
            options = listOf(
                true to "自动",
                false to "关",
            ),
            selected = defaults.splitWide,
        ) { picked ->
            prefs.edit().putBoolean("default:splitWide", picked).apply()
            applyReadingSettings(book)
        }

        val scroll = ScrollView(this).apply { addView(content) }
        settingsDialog?.dismiss()
        settingsDialog = AlertDialog.Builder(this)
            .setTitle("阅读设置")
            .setView(scroll)
            .setPositiveButton("完成", null)
            .setOnDismissListener { settingsDialog = null }
            .show()
    }

    private fun openBook(book: OfflineBook) {
        if (book.pageCount <= 0) {
            showShelf()
            AlertDialog.Builder(this)
                .setMessage("《${book.title}》没有可显示的页面。")
                .setPositiveButton("关闭", null)
                .show()
            return
        }
        currentBook = book
        screen = OfflineScreen.READER
        val key = key(book)
        pageIndex = prefs.getInt("$key:page", 0).coerceIn(0, book.pageCount - 1)
        val resolved = resolveOfflineSettings(readDeviceDefaults(), readBookOverrides(book))
        root.removeAllViews()
        val top = row()
        top.addView(button("书架") { showShelf() })
        top.addView(text(book.title).apply { maxLines = 1; ellipsize = TextUtils.TruncateAt.END }, fillRow())
        top.addView(button("设置") { showSettings(book) })
        top.addView(button("移除") { confirmRemove(book) })
        root.addView(top)

        val frame = FrameLayout(this)
        picture = OfflinePageView(this, ::turn).apply {
            bookDirection = resolved.bookDirection
            turnDirection = resolved.turnDirection
            splitWide = resolved.splitWide
            wholePage = false
            secondHalf = resolved.splitWide && prefs.getBoolean("$key:half", false)
        }
        frame.addView(picture)
        pageStatus = text("").apply {
            gravity = Gravity.CENTER
            setTextColor(android.graphics.Color.WHITE)
        }
        frame.addView(pageStatus)
        root.addView(frame, fillColumn())

        val controls = row()
        left = button("") { turn(if (picture.turnDirection == ReadingDirection.RTL) 1 else -1) }
        right = button("") { turn(if (picture.turnDirection == ReadingDirection.RTL) -1 else 1) }
        counter = text("").apply {
            gravity = Gravity.CENTER
            maxLines = 1
            ellipsize = TextUtils.TruncateAt.END
        }
        splitToggle = button("") {
            if (loadingPage || !picture.splittable) return@button
            picture.wholePage = !picture.wholePage
            picture.secondHalf = false
            savePosition(book)
            updateControls()
        }
        controls.addView(left)
        controls.addView(counter, fillRow())
        controls.addView(splitToggle)
        controls.addView(right)
        root.addView(controls)
        picture.onResize = { updateControls() }
        loadingPage = true
        updateControls()
        picture.doOnLayout { if (currentBook == book) loadPage(book) }
    }

    private fun loadPage(book: OfflineBook) {
        val index = pageIndex
        val w = picture.width
        val h = picture.height
        loadingPage = true
        picture.bitmap = null
        pageStatus.setOnClickListener(null)
        pageStatus.isClickable = false
        pageStatus.visibility = View.VISIBLE
        pageStatus.text = "正在读取第 ${index + 1} 页…"
        updateControls()
        runJob({ readOfflineBitmap(library.page(book, index), w, h) }, { message ->
            loadingPage = false
            pageStatus.text = "第 ${index + 1} 页无法显示：$message\n点此重试"
            pageStatus.setOnClickListener {
                if (!loadingPage && currentBook == book) loadPage(book)
            }
            updateControls()
        }) { bitmap ->
            picture.bitmap = bitmap
            if (!picture.split) picture.secondHalf = false
            loadingPage = false
            pageStatus.setOnClickListener(null)
            pageStatus.isClickable = false
            pageStatus.visibility = View.GONE
            savePosition(book)
            updateControls()
        }
    }

    private fun savePosition(book: OfflineBook) {
        val key = key(book)
        prefs.edit().putInt("$key:page", pageIndex).putBoolean("$key:half", picture.secondHalf).apply()
    }

    private fun clearPosition(book: OfflineBook) {
        val key = key(book)
        prefs.edit()
            .remove("$key:page")
            .remove("$key:half")
            .remove("$key:rtl")
            .remove("$key:bookDirection")
            .remove("$key:splitWide")
            .apply()
    }

    private fun turn(delta: Int) {
        val book = currentBook ?: return
        if (loadingPage) return
        val next = stepOfflinePage(
            currentPage = pageIndex,
            pageCount = book.pageCount,
            currentSplit = picture.split,
            secondHalf = picture.secondHalf,
            delta = delta,
            portrait = picture.portrait,
            splitEnabled = picture.splitWide,
        ) ?: return
        if (next.page == pageIndex) {
            picture.secondHalf = next.secondHalf
            savePosition(book)
            updateControls()
            return
        }
        pageIndex = next.page
        picture.wholePage = false
        picture.secondHalf = next.secondHalf
        savePosition(book)
        loadPage(book)
    }

    private fun updateControls() {
        val book = currentBook ?: return
        val half = when (picture.half) {
            SplitHalf.RIGHT -> "·右"
            SplitHalf.LEFT -> "·左"
            null -> ""
        }
        counter.text = "${pageIndex + 1}$half / ${book.pageCount}"
        picture.contentDescription = "第 ${pageIndex + 1} 页$half"
        val previous = !loadingPage && (pageIndex > 0 || (picture.split && picture.secondHalf))
        val next = !loadingPage && (pageIndex + 1 < book.pageCount || (picture.split && !picture.secondHalf))
        val turnRtl = picture.turnDirection == ReadingDirection.RTL
        left.text = if (turnRtl) "下一页" else "上一页"
        right.text = if (turnRtl) "上一页" else "下一页"
        left.isEnabled = if (turnRtl) next else previous
        right.isEnabled = if (turnRtl) previous else next
        if (!loadingPage && picture.splittable) {
            splitToggle.visibility = View.VISIBLE
            splitToggle.text = if (picture.wholePage) "拆开" else "整页"
            splitToggle.contentDescription = if (picture.wholePage) "恢复拆分当前跨页" else "临时以整页查看当前跨页"
        } else {
            splitToggle.visibility = View.GONE
        }
        picture.invalidate()
    }

    private fun confirmRemove(book: OfflineBook) {
        AlertDialog.Builder(this)
            .setTitle("移除《${book.title}》的离线副本？")
            .setMessage("只移除本机文件和本机阅读记录，服务器上的书不受影响。")
            .setNegativeButton("取消", null)
            .setPositiveButton("移除") { _, _ ->
                screen = OfflineScreen.SHELF
                currentBook = null
                root.removeAllViews()
                heading("正在移除本机副本…")
                runJob({ library.remove(book) { clearPosition(book) } }, { message ->
                    showShelf()
                    AlertDialog.Builder(this).setMessage("移除失败：$message").setPositiveButton("关闭", null).show()
                }) {
                    showShelf()
                }
            }.show()
    }
}
