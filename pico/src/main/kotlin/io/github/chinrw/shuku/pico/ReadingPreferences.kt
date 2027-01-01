package io.github.chinrw.shuku.pico

import android.content.Context
import android.content.SharedPreferences
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlin.properties.ReadWriteProperty
import kotlin.reflect.KProperty

internal val prefetchCounts = listOf(0, 1, 2, 3, 5)

// Device preferences are written at the point of change, including toolbar shortcuts.
// Zoom focus, pan and immersive state describe the current view, not future books.
@Stable
class ReadingOptions internal constructor(
    private val initial: Map<String, *>,
    private val save: (String, String) -> Unit
) {
    constructor(context: Context) : this(context.getSharedPreferences("reader", Context.MODE_PRIVATE))

    private constructor(prefs: SharedPreferences) : this(
        prefs.all, { name, value -> prefs.edit().putString(name, value).apply() }
    )

    var rotation by option("rotation", 0, listOf(-90, 0, 90))
    var dim by toggle("dim")
    var taps by option("taps", TapMode.Directional, TapMode.entries)
    var paired by toggle("paired")
    var rtl by toggle("rtl", true)
    var direction by option("direction", TurnSide.Follow, TurnSide.entries)
    var fitWidth by toggle("fitWidth")
    var original by toggle("original", true)
    var upscale by toggle("upscale")
    var upscalePrefetch by option("upscalePrefetch", 2, prefetchCounts)

    private fun toggle(key: String, default: Boolean = false) = option(key, default, listOf(false, true))

    private fun <T> option(key: String, default: T, choices: List<T>): ReadWriteProperty<Any?, T> =
        object : ReadWriteProperty<Any?, T> {
            private var current by mutableStateOf(choices.firstOrNull { it.toString() == initial[key] } ?: default)

            override fun getValue(thisRef: Any?, property: KProperty<*>) = current

            override fun setValue(thisRef: Any?, property: KProperty<*>, value: T) {
                if (current == value) return
                current = value
                save(key, value.toString())
            }
        }
}
