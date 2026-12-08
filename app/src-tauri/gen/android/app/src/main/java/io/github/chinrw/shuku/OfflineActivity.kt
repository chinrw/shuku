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
    private var atShelf = true
    private var downloading: Download? = null

    private var currentBook: OfflineBook? = null
    private var pageIndex = 0
    private var loadingPage = false
    private lateinit var picture: OfflinePageView
    private lateinit var pageStatus: TextView
    private lateinit var counter: TextView
    private lateinit var left: Button
    private lateinit var right: Button
    private lateinit var direction: Button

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
        onBackPressedDispatcher.addCallback(this) { if (atShelf) finish() else showShelf() }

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
        cancelJob()
        io.shutdownNow()
        super.onDestroy()
    }

    private fun cancelJob() {
        generation++
        job?.cancel(true)
        job = null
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
        atShelf = true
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
        atShelf = false
        downloading = request
        root.removeAllViews()
        heading("下载到本机")
        val status = text("正从 ${request.name} 读取书籍…")
        val progress = ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal).apply { isIndeterminate = true }
        root.addView(status)
        root.addView(progress)
        root.addView(button("取消下载") { showShelf() })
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

    private fun openBook(book: OfflineBook) {
        currentBook = book
        atShelf = false
        val key = key(book)
        pageIndex = prefs.getInt("$key:page", 0).coerceIn(0, book.pageCount - 1)
        root.removeAllViews()
        val top = row()
        top.addView(button("书架") { showShelf() })
        top.addView(text(book.title).apply { maxLines = 1; ellipsize = TextUtils.TruncateAt.END }, fillRow())
        top.addView(button("移除") { confirmRemove(book) })
        root.addView(top)

        val frame = FrameLayout(this)
        picture = OfflinePageView(this, ::turn).apply {
            rtl = prefs.getBoolean("$key:rtl", true)
            secondHalf = prefs.getBoolean("$key:half", false)
        }
        frame.addView(picture)
        pageStatus = text("").apply {
            gravity = Gravity.CENTER
            setTextColor(android.graphics.Color.WHITE)
        }
        frame.addView(pageStatus)
        root.addView(frame, fillColumn())

        val controls = row()
        left = button("") { turn(if (picture.rtl) 1 else -1) }
        right = button("") { turn(if (picture.rtl) -1 else 1) }
        counter = text("").apply { gravity = Gravity.CENTER }
        direction = button("") {
            picture.rtl = !picture.rtl
            picture.secondHalf = false
            savePosition(book)
            updateControls()
        }
        controls.addView(left)
        controls.addView(counter, fillRow())
        controls.addView(right)
        controls.addView(direction)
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
        pageStatus.visibility = View.VISIBLE
        pageStatus.text = "正在读取第 ${index + 1} 页…"
        updateControls()
        runJob({ readOfflineBitmap(library.page(book, index), w, h) }, { message ->
            loadingPage = false
            pageStatus.text = "第 ${index + 1} 页无法显示：$message"
            updateControls()
        }) { bitmap ->
            picture.bitmap = bitmap
            if (bitmap.width <= bitmap.height) picture.secondHalf = false
            loadingPage = false
            pageStatus.visibility = View.GONE
            savePosition(book)
            updateControls()
        }
    }

    private fun savePosition(book: OfflineBook) {
        val key = key(book)
        prefs.edit().putInt("$key:page", pageIndex).putBoolean("$key:half", picture.secondHalf)
            .putBoolean("$key:rtl", picture.rtl).apply()
    }

    private fun clearPosition(book: OfflineBook) {
        val key = key(book)
        prefs.edit().remove("$key:page").remove("$key:half").remove("$key:rtl").apply()
    }

    private fun turn(delta: Int) {
        val book = currentBook ?: return
        if (loadingPage) return
        if (picture.split && (delta > 0) != picture.secondHalf) {
            picture.secondHalf = !picture.secondHalf
            savePosition(book)
            updateControls()
            return
        }
        val next = pageIndex + delta
        if (next !in 0 until book.pageCount) return
        pageIndex = next
        picture.secondHalf = delta < 0 && resources.configuration.orientation ==
            android.content.res.Configuration.ORIENTATION_PORTRAIT
        savePosition(book)
        loadPage(book)
    }

    private fun updateControls() {
        val book = currentBook ?: return
        val half = if (!picture.split) "" else if (picture.rightHalf) "·右" else "·左"
        counter.text = "${pageIndex + 1}$half / ${book.pageCount}"
        picture.contentDescription = "第 ${pageIndex + 1} 页$half"
        val previous = !loadingPage && (pageIndex > 0 || (picture.split && picture.secondHalf))
        val next = !loadingPage && (pageIndex + 1 < book.pageCount || (picture.split && !picture.secondHalf))
        left.text = if (picture.rtl) "下一页" else "上一页"
        right.text = if (picture.rtl) "上一页" else "下一页"
        left.isEnabled = if (picture.rtl) next else previous
        right.isEnabled = if (picture.rtl) previous else next
        direction.text = if (picture.rtl) "右到左" else "左到右"
        direction.contentDescription = "阅读方向：${direction.text}，点按切换"
        picture.invalidate()
    }

    private fun confirmRemove(book: OfflineBook) {
        AlertDialog.Builder(this)
            .setTitle("移除《${book.title}》的离线副本？")
            .setMessage("只移除本机文件和本机阅读记录，服务器上的书不受影响。")
            .setNegativeButton("取消", null)
            .setPositiveButton("移除") { _, _ ->
                atShelf = true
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
