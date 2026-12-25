package io.github.chinrw.shuku

internal enum class ReadingDirection(val stored: String) {
    RTL("rtl"),
    LTR("ltr");

    companion object {
        fun parse(raw: String?, fallback: ReadingDirection = RTL): ReadingDirection =
            parseOptional(raw) ?: fallback

        fun parseOptional(raw: String?): ReadingDirection? = when (raw) {
            RTL.stored -> RTL
            LTR.stored -> LTR
            else -> null
        }
    }
}

internal enum class TurnDirection(val stored: String) {
    FOLLOW("follow"),
    RTL("rtl"),
    LTR("ltr");

    fun resolve(book: ReadingDirection): ReadingDirection = when (this) {
        FOLLOW -> book
        RTL -> ReadingDirection.RTL
        LTR -> ReadingDirection.LTR
    }

    companion object {
        fun parse(raw: String?, fallback: TurnDirection = FOLLOW): TurnDirection = when (raw) {
            FOLLOW.stored -> FOLLOW
            RTL.stored -> RTL
            LTR.stored -> LTR
            else -> fallback
        }
    }
}

internal data class OfflineDeviceDefaults(
    val bookDirection: ReadingDirection = ReadingDirection.RTL,
    val turnDirection: TurnDirection = TurnDirection.FOLLOW,
    val splitWide: Boolean = true,
)

internal data class OfflineBookOverrides(
    val bookDirection: ReadingDirection? = null,
    val splitWide: Boolean? = null,
)

internal data class OfflineResolvedSettings(
    val bookDirection: ReadingDirection,
    val turnDirection: ReadingDirection,
    val splitWide: Boolean,
)

internal fun resolveOfflineSettings(
    defaults: OfflineDeviceDefaults,
    overrides: OfflineBookOverrides,
): OfflineResolvedSettings {
    val book = overrides.bookDirection ?: defaults.bookDirection
    val turn = defaults.turnDirection.resolve(book)
    val split = overrides.splitWide ?: defaults.splitWide
    return OfflineResolvedSettings(book, turn, split)
}

/**
 * 兼容旧版离线阅读器写入的 `$key:rtl`：旧版每次打开书都会把默认值 `true` 落盘，
 * 因此仅在没有新版 `$key:bookDirection` 且旧值为 `false`（用户显式改过左→右）时视为单本覆盖。
 */
internal fun resolveBookDirectionOverride(rawDirection: String?, legacyRtl: Boolean?): ReadingDirection? {
    val explicit = ReadingDirection.parseOptional(rawDirection)
    if (explicit != null) return explicit
    return if (legacyRtl == false) ReadingDirection.LTR else null
}

/** 竖屏拆跨页：只拆宽高比 >= 1.2（6/5）的跨页图，避免误拆略宽或近方形单页。 */
internal fun isSplittableSpread(width: Int, height: Int): Boolean =
    height > 0 && width.toLong() * 5L >= height.toLong() * 6L

internal enum class SplitHalf { RIGHT, LEFT }

internal data class OfflinePagePosition(val page: Int, val secondHalf: Boolean)

internal fun offlinePageHalf(
    width: Int,
    height: Int,
    portrait: Boolean,
    splitEnabled: Boolean,
    wholePageOverride: Boolean,
    bookDirection: ReadingDirection,
    secondHalf: Boolean,
): SplitHalf? {
    if (!portrait || !splitEnabled || wholePageOverride || !isSplittableSpread(width, height)) {
        return null
    }
    val rtl = bookDirection == ReadingDirection.RTL
    return if (rtl != secondHalf) SplitHalf.RIGHT else SplitHalf.LEFT
}

internal fun stepOfflinePage(
    currentPage: Int,
    pageCount: Int,
    currentSplit: Boolean,
    secondHalf: Boolean,
    delta: Int,
    portrait: Boolean,
    splitEnabled: Boolean,
): OfflinePagePosition? {
    if (delta == 0 || pageCount <= 0) return null
    if (currentSplit && (delta > 0) != secondHalf) {
        return OfflinePagePosition(currentPage, !secondHalf)
    }
    val next = currentPage + delta
    if (next !in 0 until pageCount) return null
    return OfflinePagePosition(next, delta < 0 && portrait && splitEnabled)
}

internal const val OFFLINE_BITMAP_MAX_PIXELS = 4_194_304L
private const val MAX_SAMPLE_FACTOR = 1L shl 30

/**
 * Computes a power-of-two subsampling factor keeping decoded bitmaps within ~16 MiB and 2x the
 * viewport's long edge while guaranteeing termination without Int overflow for all inputs.
 */
internal fun offlineBitmapSampleSize(
    width: Int,
    height: Int,
    screenWidth: Int,
    screenHeight: Int,
): Int {
    if (width <= 0 || height <= 0) return 1
    val longScreen = maxOf(screenWidth.toLong(), screenHeight.toLong()).coerceAtLeast(1L)
    val target = longScreen * 2L
    val longEdge = maxOf(width.toLong(), height.toLong())
    var factor = 1L
    while (factor < MAX_SAMPLE_FACTOR && (
            longEdge / factor > target ||
                (width.toLong() / factor) * (height.toLong() / factor) > OFFLINE_BITMAP_MAX_PIXELS
            )
    ) {
        factor *= 2L
    }
    return factor.toInt()
}

internal enum class OfflineScreen {
    SHELF,
    DOWNLOAD,
    READER,
}

internal enum class OfflineBackAction {
    FINISH_ACTIVITY,
    SHOW_SHELF,
}

internal fun offlineBackAction(screen: OfflineScreen): OfflineBackAction = when (screen) {
    OfflineScreen.SHELF,
    OfflineScreen.DOWNLOAD -> OfflineBackAction.FINISH_ACTIVITY
    OfflineScreen.READER -> OfflineBackAction.SHOW_SHELF
}
