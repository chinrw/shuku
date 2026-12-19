package io.github.chinrw.shuku

import android.content.Context
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.ImageDecoder
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Rect
import android.graphics.RectF
import android.os.Build
import android.view.GestureDetector
import android.view.MotionEvent
import android.view.View
import androidx.exifinterface.media.ExifInterface
import java.io.File
import java.io.IOException
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min

/** 最多保留约 16 MiB 的页图，同时避免为小屏解码远大于显示区域的原图。 */
internal fun readOfflineBitmap(file: File, screenWidth: Int, screenHeight: Int): Bitmap {
    fun sample(width: Int, height: Int): Int {
        val target = max(screenWidth, screenHeight).coerceAtLeast(1) * 2L
        var factor = 1
        while (max(width, height) / factor > target ||
            (width.toLong() / factor) * (height.toLong() / factor) > 4_194_304
        ) {
            factor *= 2
        }
        return factor
    }

    if (Build.VERSION.SDK_INT >= 28) {
        return ImageDecoder.decodeBitmap(ImageDecoder.createSource(file)) { decoder, info, _ ->
            // ImageDecoder 在采样时也会应用文件自身的 EXIF 方向。
            decoder.setTargetSampleSize(sample(info.size.width, info.size.height))
            decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
        }
    }

    val options = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeFile(file.path, options)
    if (options.outWidth <= 0 || options.outHeight <= 0) throw IOException("设备不支持这张图片")
    options.inSampleSize = sample(options.outWidth, options.outHeight)
    options.inJustDecodeBounds = false
    val bitmap = BitmapFactory.decodeFile(file.path, options) ?: throw IOException("图片解码失败")
    // 能解码但没有 EXIF（例如 GIF）时按正常方向显示。
    val orientation = try {
        ExifInterface(file.path).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)
    } catch (_: IOException) {
        ExifInterface.ORIENTATION_NORMAL
    }
    val matrix = Matrix()
    when (orientation) {
        ExifInterface.ORIENTATION_FLIP_HORIZONTAL -> matrix.setScale(-1f, 1f)
        ExifInterface.ORIENTATION_ROTATE_180 -> matrix.setRotate(180f)
        ExifInterface.ORIENTATION_FLIP_VERTICAL -> matrix.setScale(1f, -1f)
        ExifInterface.ORIENTATION_TRANSPOSE -> { matrix.setRotate(90f); matrix.postScale(-1f, 1f) }
        ExifInterface.ORIENTATION_ROTATE_90 -> matrix.setRotate(90f)
        ExifInterface.ORIENTATION_TRANSVERSE -> { matrix.setRotate(270f); matrix.postScale(-1f, 1f) }
        ExifInterface.ORIENTATION_ROTATE_270 -> matrix.setRotate(270f)
        else -> return bitmap
    }
    return Bitmap.createBitmap(bitmap, 0, 0, bitmap.width, bitmap.height, matrix, true).also {
        if (it !== bitmap) bitmap.recycle()
    }
}

/** 只在绘制时裁半张，不为左右页拷贝两张位图。 */
internal class OfflinePageView(context: Context, private val turn: (Int) -> Unit) : View(context) {
    var bitmap: Bitmap? = null
        set(value) { field = value; invalidate() }
    /** 书本排版方向，决定竖屏拆跨页时先看右半边还是左半边。 */
    var bookDirection: ReadingDirection = ReadingDirection.RTL
    /** 翻页操作方向，决定点按两侧和左右滑动哪边是下一页。 */
    var turnDirection: ReadingDirection = ReadingDirection.RTL
    var splitWide = true
    var wholePage = false
    var secondHalf = false
    var onResize: (() -> Unit)? = null
    val portrait: Boolean
        get() = resources.configuration.orientation == Configuration.ORIENTATION_PORTRAIT
    val splittable: Boolean
        get() = portrait && splitWide && bitmap?.let { isSplittableSpread(it.width, it.height) } == true
    val half: SplitHalf?
        get() = bitmap?.let {
            offlinePageHalf(it.width, it.height, portrait, splitWide, wholePage, bookDirection, secondHalf)
        }
    val split: Boolean get() = half != null
    val rightHalf: Boolean get() = half == SplitHalf.RIGHT
    private val turnRtl: Boolean get() = turnDirection == ReadingDirection.RTL

    private val paint = Paint(Paint.FILTER_BITMAP_FLAG)
    private val source = Rect()
    private val target = RectF()
    private val gestures = GestureDetector(context, object : GestureDetector.SimpleOnGestureListener() {
        override fun onDown(e: MotionEvent) = true
        override fun onSingleTapUp(e: MotionEvent): Boolean {
            performClick()
            when {
                e.x < width / 3f -> turn(if (turnRtl) 1 else -1)
                e.x > width * 2 / 3f -> turn(if (turnRtl) -1 else 1)
            }
            return true
        }
        override fun onFling(e1: MotionEvent?, e2: MotionEvent, vx: Float, vy: Float): Boolean {
            if (e1 == null) return false
            val dx = e2.x - e1.x
            if (abs(dx) < 40 * resources.displayMetrics.density || abs(dx) < abs(e2.y - e1.y)) return false
            turn(if ((dx > 0) == turnRtl) 1 else -1)
            return true
        }
    })

    init { setBackgroundColor(Color.BLACK) }

    override fun onTouchEvent(event: MotionEvent): Boolean = gestures.onTouchEvent(event)
    override fun performClick(): Boolean = super.performClick()
    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w, h, oldw, oldh)
        onResize?.invoke()
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val page = bitmap ?: return
        source.set(0, 0, page.width, page.height)
        when (half) {
            SplitHalf.RIGHT -> source.left = page.width / 2
            SplitHalf.LEFT -> source.right = page.width / 2
            null -> Unit
        }
        val scale = min(width.toFloat() / source.width(), height.toFloat() / source.height())
        val w = source.width() * scale
        val h = source.height() * scale
        target.set((width - w) / 2, (height - h) / 2, (width + w) / 2, (height + h) / 2)
        canvas.drawBitmap(page, source, target, paint)
    }
}
