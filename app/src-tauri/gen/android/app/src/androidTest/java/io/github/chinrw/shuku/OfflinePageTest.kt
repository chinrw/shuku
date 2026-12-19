package io.github.chinrw.shuku

import android.content.Context
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.view.View
import androidx.exifinterface.media.ExifInterface
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File

@RunWith(AndroidJUnit4::class)
class OfflinePageTest {
    @Test
    fun rotatedPortraitStaysWholeAndRealSpreadFollowsReadingDirection() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val file = File.createTempFile("orientation-", ".jpg", context.cacheDir)
        try {
            val original = Bitmap.createBitmap(800, 400, Bitmap.Config.ARGB_8888)
            Canvas(original).apply {
                drawColor(Color.RED)
                clipRect(400, 0, 800, 400)
                drawColor(Color.BLUE)
            }
            file.outputStream().use { assertTrue(original.compress(Bitmap.CompressFormat.JPEG, 96, it)) }
            original.recycle()
            val portrait = Configuration(context.resources.configuration).apply {
                orientation = Configuration.ORIENTATION_PORTRAIT
            }
            val portraitContext: Context = context.createConfigurationContext(portrait)
            val spread = readOfflineBitmap(file, 320, 640)
            val slightlyWide = Bitmap.createBitmap(440, 400, Bitmap.Config.ARGB_8888)
            ExifInterface(file.path).apply {
                setAttribute(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_ROTATE_90.toString())
                saveAttributes()
            }
            val rotated = readOfflineBitmap(file, 320, 640)
            val small = readOfflineBitmap(file, 80, 120)
            assertEquals(400, rotated.width)
            assertEquals(800, rotated.height)
            assertTrue(small.width < rotated.width && small.height < rotated.height)
            instrumentation.runOnMainSync {
                val view = OfflinePageView(portraitContext) {}
                val rendered = Bitmap.createBitmap(320, 640, Bitmap.Config.ARGB_8888)
                val canvas = Canvas(rendered)
                try {
                    view.measure(
                        View.MeasureSpec.makeMeasureSpec(320, View.MeasureSpec.EXACTLY),
                        View.MeasureSpec.makeMeasureSpec(640, View.MeasureSpec.EXACTLY),
                    )
                    view.layout(0, 0, 320, 640)
                    view.bitmap = rotated
                    assertFalse(view.split)
                    assertFalse(view.splittable)
                    view.bitmap = slightlyWide
                    assertFalse(view.split)
                    assertFalse(view.splittable)
                    view.bitmap = spread
                    assertTrue(view.split)
                    assertTrue(view.splittable)
                    view.turnDirection = ReadingDirection.LTR
                    for (bookDirection in listOf(ReadingDirection.RTL, ReadingDirection.LTR)) {
                        for (second in listOf(false, true)) {
                            view.bookDirection = bookDirection
                            view.secondHalf = second
                            view.draw(canvas)
                            val center = rendered.getPixel(160, 320)
                            val expectRight = (bookDirection == ReadingDirection.RTL) != second
                            assertEquals(expectRight, Color.blue(center) > Color.red(center))
                        }
                    }
                    view.wholePage = true
                    assertFalse(view.split)
                    assertTrue(view.splittable)
                } finally {
                    view.bitmap = null
                    rendered.recycle()
                }
            }
            small.recycle()
            rotated.recycle()
            slightlyWide.recycle()
            spread.recycle()
        } finally {
            file.delete()
        }
    }
}
