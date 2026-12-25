import { pageUrl, type PageInfo, type UpscaleInfo } from './api';
import { buildSpreads, isSplittableSpread, type PageDimensions } from './spreads';

export const DEFAULT_UPSCALE_SCALE = 2;

export const VARIANT_WIDTHS = [1440, 2160] as const;
export const MAX_VARIANT_PIXELS = 64_000_000;
/** Maximum column width (CSS px) for non-webtoon continuous scroll mode. */
export const SCROLL_MAX_WIDTH = 960;

export const UPSCALE_PREFETCH_OPTIONS = [0, 1, 2, 3, 5] as const;
export type UpscalePrefetch = (typeof UPSCALE_PREFETCH_OPTIONS)[number];
export const DEFAULT_UPSCALE_PREFETCH: UpscalePrefetch = 2;

export function isUpscalePrefetch(value: unknown): value is UpscalePrefetch {
	return typeof value === 'number' && UPSCALE_PREFETCH_OPTIONS.includes(value as UpscalePrefetch);
}

export interface PrefetchEntry {
	index: number;
	decode: boolean;
}

export interface PagedPrefetchOptions {
	spreads: readonly (readonly number[])[];
	spreadIndex: number;
	variants: boolean;
	upscaling: boolean;
	upscalePrefetch: UpscalePrefetch;
	isPageUpscaled: (index: number) => boolean;
}

/**
 * 计算翻页模式的预取队列：
 * - 未开启超分时，保持原有前后屏预取策略不变；
 * - 开启超分时，向前按 `upscalePrefetch` 取页，并在双页模式下补齐最后一屏的配对页，
 *   避免翻到双页时只预超了半屏；下一屏可提前解码，其余只下载；
 *   上一屏仅保留未超分的高清页，绝不向后触发预超分。
 */
export function pagedPrefetchQueue({
	spreads,
	spreadIndex,
	variants,
	upscaling,
	upscalePrefetch,
	isPageUpscaled
}: PagedPrefetchOptions): PrefetchEntry[] {
	const next = spreads[spreadIndex + 1] ?? [];
	const prev = spreads[spreadIndex - 1] ?? [];
	if (!upscaling) {
		const ahead = variants ? [2, 3] : [2];
		return [
			...next.map((index) => ({ index, decode: true })),
			...ahead
				.flatMap((offset) => spreads[spreadIndex + offset] ?? [])
				.map((index) => ({ index, decode: false })),
			...prev.map((index) => ({ index, decode: false }))
		];
	}

	const queue: PrefetchEntry[] = [];
	if (upscalePrefetch > 0) {
		for (let s = spreadIndex + 1; s < spreads.length && queue.length < upscalePrefetch; s++) {
			const decode = s === spreadIndex + 1;
			for (const index of spreads[s]) {
				queue.push({ index, decode });
			}
		}
	}
	for (const index of prev) {
		if (!isPageUpscaled(index)) queue.push({ index, decode: false });
	}
	return queue;
}

/** 返回服务端允许的超分预取并发度（单后端为 1，GPU+CPU 混合池为 2）。 */
export function upscaleConcurrency(capability: UpscaleInfo | undefined): number {
	if (!capability?.enabled) return 1;
	const raw = capability.concurrency;
	if (typeof raw !== 'number' || !Number.isFinite(raw)) return 1;
	return Math.max(1, Math.min(2, Math.floor(raw)));
}

/**
 * Resolve the active anchor page inside `visible` for scroll-mode upscaling.
 * - While a programmatic jump (`jumpingTo`) has not yet entered `visible`, returns `null`
 *   so stale pre-jump viewport pages neither trigger upscales nor prune in-flight requests.
 * - Once settled (`jumpingTo === null`), if a layout shift (e.g. `webtoonWidth` change or
 *   `measurePage` resize) moves `visible` off `current` without firing a `scroll` event,
 *   anchors on the visible page closest to `current` instead of deadlocking.
 */
export function scrollUpscaleAnchor(
	visible: ReadonlySet<number>,
	current: number,
	jumpingTo: number | null = null
): number | null {
	if (visible.size === 0) return null;
	if (jumpingTo !== null) {
		return visible.has(jumpingTo) ? jumpingTo : null;
	}
	if (visible.has(current)) return current;
	let closest: number | null = null;
	let bestDist = Infinity;
	for (const index of visible) {
		const dist = Math.abs(index - current);
		if (dist < bestDist || (dist === bestDist && closest !== null && index < closest)) {
			bestDist = dist;
			closest = index;
		}
	}
	return closest;
}

/** Prefetch beyond the last visible page, never into the previous viewport after a jump. */
export function scrollUpscalePrefetchQueue(
	visible: ReadonlySet<number>,
	current: number,
	last: number,
	prefetchAhead: number
): number[] {
	const ahead = Math.max(0, Math.floor(prefetchAhead));
	if (ahead === 0 || !visible.has(current)) return [];
	const bottom = Math.max(...visible);
	const end = Math.min(last, bottom + ahead);
	const queue: number[] = [];
	for (let i = bottom + 1; i <= end; i++) {
		queue.push(i);
	}
	return queue;
}

/** 挑出已经离开当前可见页和预取队列的在途请求地址，供阅读器仅中止真正失效的预取。 */
export function stalePrefetchUrls(
	inFlight: Iterable<string>,
	wanted: ReadonlySet<string>
): string[] {
	const stale: string[] = [];
	for (const url of inFlight) {
		if (!wanted.has(url)) stale.push(url);
	}
	return stale;
}

/**
 * 仅在用户开启、服务端启用、页面非动图、非坏页、尺寸有效且长边不超过服务端上限时启用超分。
 * 动图、坏页和高分辨率页保持原始地址，避免缓存碎片和无效的 GPU/422 调用。
 */
export function shouldUpscalePage(
	enabled: boolean,
	capability: UpscaleInfo | undefined,
	width: number,
	height: number,
	animated = false,
	broken = false
): boolean {
	if (!enabled || !capability?.enabled || animated || broken) return false;
	if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) return false;
	if (!Number.isFinite(capability.max_edge) || capability.max_edge <= 0) return false;
	return Math.max(width, height) <= capability.max_edge;
}

/** 返回服务端声明的超分倍率，缺省或非法时回落到 2。 */
export function upscaleScale(capability: UpscaleInfo | undefined): number {
	const scale = capability?.scale;
	return typeof scale === 'number' && Number.isFinite(scale) && scale > 0 ? scale : DEFAULT_UPSCALE_SCALE;
}

/** 结合超分开关与可选缩放宽度构造页面图片地址；动图、坏页、高清页或未启用时保持原地址。 */
export function readerPageUrl(
	base: string,
	width: number,
	height: number,
	enabled: boolean,
	capability: UpscaleInfo | undefined,
	variantWidth?: number,
	animated = false,
	broken = false
): string {
	const upscale = shouldUpscalePage(enabled, capability, width, height, animated, broken);
	return pageUrl(base, { w: variantWidth, upscale });
}

/**
 * 当前屏幕可见页中，是否存在已开启超分且对应超分地址尚未完成加载（或回退）的页面。
 */
export function hasPendingUpscale(
	indices: readonly number[],
	isUpscaled: (index: number) => boolean,
	urlFor: (index: number) => string,
	settledUrls: ReadonlySet<string>,
	failedUrls?: ReadonlySet<string>
): boolean {
	for (const index of indices) {
		if (!isUpscaled(index)) continue;
		const url = urlFor(index);
		if (url && !settledUrls.has(url) && !failedUrls?.has(url)) return true;
	}
	return false;
}

export type UpscaleResponseStatus = 'upscaled' | 'skipped' | 'fallback' | 'unknown';

export interface UpscaleResourceTimingEntry {
	serverTiming?: ReadonlyArray<{ name: string; description?: string }>;
	contentType?: string;
}

/**
 * Strip layout/zoom query parameters (`w`, `upscale`) so session-local skipped-upscale state
 * follows a page across touch variants and zoom upgrades while staying pinned to `v`.
 */
export function canonicalPageUrl(url: string): string {
	if (!url) return '';
	const queryIndex = url.indexOf('?');
	if (queryIndex < 0) return url;
	const path = url.slice(0, queryIndex);
	const params = new URLSearchParams(url.slice(queryIndex + 1));
	params.delete('w');
	params.delete('upscale');
	const query = params.toString();
	return query ? `${path}?${query}` : path;
}

/** Parse server `X-Shuku-Upscaled` / `Server-Timing` `shuku-upscaled` value. */
export function parseUpscaleHeader(value: string | null | undefined): UpscaleResponseStatus {
	const normalized = value?.trim().toLowerCase();
	if (normalized === '1') return 'upscaled';
	if (normalized === 'skipped') return 'skipped';
	if (normalized === 'fallback') return 'fallback';
	return 'unknown';
}

/** Inspect `X-Shuku-Upscaled` from a `Headers`-like object. */
export function upscaleStatusFromHeaders(
	headers: Pick<Headers, 'get'> | null | undefined
): UpscaleResponseStatus {
	return parseUpscaleHeader(headers?.get('x-shuku-upscaled'));
}

/**
 * Read upscale disposition from a browser `PerformanceResourceTiming` entry produced by an
 * `Image` load (avoiding a separate `fetch` that would miss Blink's image MemoryCache).
 * Prefers `Server-Timing: shuku-upscaled;desc=<1|skipped|fallback>`. When `Server-Timing`
 * is absent (such as plain-HTTP LAN origins), only `image/gif` is treated as permanently
 * `'skipped'`; static-or-animated `image/png` and `image/webp` (never emitted by the JPEG
 * upscaler) map to retryable `'fallback'` so transient failures never poison `skippedUpscalePages`.
 */
export function upscaleStatusFromResourceEntry(
	entry: UpscaleResourceTimingEntry | null | undefined
): UpscaleResponseStatus {
	if (!entry) return 'unknown';
	const timing = entry.serverTiming?.find((item) => item.name === 'shuku-upscaled');
	if (timing) {
		const parsed = parseUpscaleHeader(timing.description);
		if (parsed !== 'unknown') return parsed;
	}
	const mime = entry.contentType?.split(';', 1)[0].trim().toLowerCase();
	if (mime === 'image/gif') {
		return 'skipped';
	}
	if (mime === 'image/webp' || mime === 'image/png') {
		return 'fallback';
	}
	return 'unknown';
}

/**
 * When `Server-Timing` is unavailable (e.g. plain-HTTP LAN origins), verify that an
 * `?upscale=1` image load actually enlarged beyond the source dimensions whenever the
 * requested URL is not downscaled at or below the source's long edge.
 */
export function didUpscaleGrow(
	url: string,
	naturalWidth: number,
	naturalHeight: number,
	sourceWidth?: number,
	sourceHeight?: number
): boolean {
	if (
		!sourceWidth ||
		!sourceHeight ||
		!Number.isFinite(sourceWidth) ||
		!Number.isFinite(sourceHeight) ||
		sourceWidth <= 0 ||
		sourceHeight <= 0
	) {
		return true;
	}
	const sourceMax = Math.max(sourceWidth, sourceHeight);
	const naturalMax = Math.max(naturalWidth, naturalHeight);
	const queryIndex = url.indexOf('?');
	if (queryIndex >= 0) {
		const rawW = new URLSearchParams(url.slice(queryIndex + 1)).get('w');
		if (rawW !== null) {
			const w = Number(rawW);
			if (Number.isFinite(w) && w > 0 && w <= sourceMax) return true;
		}
	}
	return naturalMax > sourceMax;
}

/**
 * Whether the toolbar `· 超分 2x` badge should be shown for a page.
 * Driven by confirmed upscale readiness rather than `naturalWidth` (which mobile `w` variants
 * can downscale) and automatically hidden while pending, skipped, or failed.
 */
export function isUpscaleBadgeVisible(
	isUpscaled: boolean,
	targetUrl: string,
	readyUrls: ReadonlySet<string>
): boolean {
	return isUpscaled && Boolean(targetUrl) && readyUrls.has(targetUrl);
}

/**
 * Progressive image source for a reader `<img>`:
 * - Non-upscaled pages always use `normalUrl`.
 * - Upscaled pages display `normalUrl` immediately until `readyUrls` confirms
 *   `upscaleUrl` has finished loading cleanly, then seamlessly swap to `upscaleUrl`.
 */
export function progressiveDisplayUrl(
	isUpscaled: boolean,
	normalUrl: string,
	upscaleUrl: string,
	readyUrls: ReadonlySet<string>
): string {
	if (!isUpscaled) return normalUrl;
	return readyUrls.has(upscaleUrl) ? upscaleUrl : normalUrl;
}

/**
 * Prioritize visible scroll pages for upscaling: `current` first, then visible pages
 * below `current` in reading order, then visible pages above `current` closest to it.
 */
export function scrollVisibleUpscaleOrder(
	visible: ReadonlySet<number>,
	current: number
): number[] {
	if (!visible.has(current)) return [];
	const ahead: number[] = [];
	const behind: number[] = [];
	for (const index of visible) {
		if (index === current) continue;
		if (index > current) ahead.push(index);
		else behind.push(index);
	}
	ahead.sort((a, b) => a - b);
	behind.sort((a, b) => b - a);
	return [current, ...ahead, ...behind];
}

export interface PageLayoutContext {
	mode: 'paged' | 'scroll';
	stageWidth: number;
	stageHeight: number;
	columnWidth: number;
	fitWidth: boolean;
	splitPortrait: boolean;
}

/** Displayed CSS width of a page under the active reader layout. */
export function pageDisplayWidth(
	size: PageDimensions,
	layout: PageLayoutContext,
	spreadLength: number,
	allowSplit = true
): number {
	if (layout.mode === 'scroll') return Math.min(layout.stageWidth, layout.columnWidth);
	const isSplit = layout.splitPortrait && allowSplit && isSplittableSpread(size);
	const across = isSplit ? layout.stageWidth * 2 : layout.stageWidth / Math.max(1, spreadLength);
	if (layout.fitWidth || size.height <= 0 || size.width <= 0) return across;
	return Math.min(across, (layout.stageHeight * size.width) / size.height);
}

/** Scaled touch variant URL for a page, or `null` when original/full dimensions should be used. */
export function pageVariantUrl(
	page: Pick<PageInfo, 'width' | 'height' | 'url' | 'broken'>,
	layout: PageLayoutContext,
	spreadLength: number,
	options: {
		variants: boolean;
		devicePixelRatio: number;
		upscale: boolean;
		upscaleFactor: number;
	}
): string | null {
	if (!options.variants || page.broken || page.width <= 0 || page.height <= 0) return null;
	const scale = options.upscale ? options.upscaleFactor : 1;
	const effectiveWidth = page.width * scale;
	const effectiveHeight = page.height * scale;
	if (effectiveWidth * effectiveHeight > MAX_VARIANT_PIXELS) return null;
	const needed = pageDisplayWidth(page, layout, spreadLength, true) * options.devicePixelRatio;
	const width = VARIANT_WIDTHS.find((tier) => tier >= needed);
	return width && width < effectiveWidth
		? pageUrl(page.url, { w: width, upscale: options.upscale })
		: null;
}

/** Resolve the exact page URL respecting touch variant selection and upscale state. */
export function pageImageUrl(
	page: Pick<PageInfo, 'width' | 'height' | 'url' | 'broken'>,
	layout: PageLayoutContext,
	spreadLength: number,
	options: {
		variants: boolean;
		upgraded?: boolean;
		devicePixelRatio: number;
		upscale: boolean;
		upscaleFactor: number;
	}
): string {
	const variant = !options.upgraded
		? pageVariantUrl(page, layout, spreadLength, options)
		: null;
	return variant ?? pageUrl(page.url, { upscale: options.upscale });
}

/** Remaining forward upscale prefetch budget past the end of the current chapter in paged mode. */
export function pagedForwardRemainingBudget(
	spreads: readonly (readonly number[])[],
	spreadIndex: number,
	upscaling: boolean,
	upscalePrefetch: UpscalePrefetch
): number {
	if (!upscaling || upscalePrefetch <= 0 || spreads.length === 0) return 0;
	let queued = 0;
	for (let s = spreadIndex + 1; s < spreads.length && queued < upscalePrefetch; s++) {
		queued += spreads[s].length;
	}
	return Math.max(0, upscalePrefetch - queued);
}

/** Remaining forward upscale prefetch budget past the end of the current chapter in scroll mode. */
export function scrollForwardRemainingBudget(
	visible: ReadonlySet<number>,
	current: number,
	last: number,
	upscaling: boolean,
	upscalePrefetch: UpscalePrefetch
): number {
	if (!upscaling || upscalePrefetch <= 0 || !visible.has(current)) return 0;
	const inChapter = scrollUpscalePrefetchQueue(visible, current, last, upscalePrefetch).length;
	return Math.max(0, upscalePrefetch - inChapter);
}

export interface NextChapterPrefetchTarget {
	index: number;
	url: string;
	decode: boolean;
	width?: number;
	height?: number;
}

export interface NextChapterPrefetchOptions {
	/** Canonical archive ID of the next chapter (`detail.id` after any redirect). */
	archiveId: number;
	pages: readonly Pick<PageInfo, 'width' | 'height' | 'url' | 'animated' | 'broken'>[];
	/** Server-detected webtoon flag from `/api/archives/{id}/pages`. */
	detectedWebtoon: boolean;
	/** Exact starting page from `resumePage(canonicalId, effectiveProgress(...))`. */
	startPage: number;
	/** Remaining forward prefetch budget from the current chapter (`> 0`). */
	budget: number;
	/** Whether the next chapter's starting screen is immediately next (+1 spread in paged mode). */
	decodeFirstScreen: boolean;
	prefs: {
		mode: 'paged' | 'scroll';
		fit: 'screen' | 'width';
		spread: boolean;
		splitWide: boolean;
		webtoonWidth: number;
		webtoon: Readonly<Record<number, boolean>>;
		bookSplitWide: Readonly<Record<number, boolean>>;
		upscale: boolean;
	};
	upscale: UpscaleInfo | undefined;
	/** Optional session-local skipped-upscale check (e.g. legacy animated pages detected via response headers). */
	isSkipped?: (pageUrl: string) => boolean;
	landscape: boolean;
	stageWidth: number;
	stageHeight: number;
	variants: boolean;
	devicePixelRatio: number;
}

/**
 * Allocate remaining forward upscale prefetch budget into the immediate next chapter
 * (at most one chapter ahead), computing the exact URLs `Reader.svelte` will request
 * when that chapter opens.
 */
export function nextChapterUpscaleQueue(
	options: NextChapterPrefetchOptions
): NextChapterPrefetchTarget[] {
	const { archiveId, pages, budget, prefs, upscale, landscape } = options;
	if (budget <= 0 || pages.length === 0 || !prefs.upscale || !upscale?.enabled) return [];

	const nextLast = pages.length - 1;
	const start = Number.isInteger(options.startPage)
		? Math.min(Math.max(options.startPage, 0), nextLast)
		: 0;
	const nextWebtoon = prefs.webtoon[archiveId] ?? options.detectedWebtoon;
	const nextMode: 'paged' | 'scroll' = nextWebtoon ? 'scroll' : prefs.mode;
	const nextColumnWidth = !nextWebtoon
		? SCROLL_MAX_WIDTH
		: !landscape
			? Infinity
			: prefs.webtoonWidth;
	const nextPaired = nextMode === 'paged' && prefs.spread && landscape;
	const nextSpreads = nextPaired
		? buildSpreads(pages.slice())
		: pages.map((_, index) => [index]);
	const nextSplitWide = prefs.bookSplitWide[archiveId] ?? prefs.splitWide;
	const layout: PageLayoutContext = {
		mode: nextMode,
		stageWidth: options.stageWidth,
		stageHeight: options.stageHeight,
		columnWidth: nextColumnWidth,
		fitWidth: prefs.fit === 'width',
		splitPortrait: nextMode === 'paged' && !landscape && nextSplitWide
	};

	const factor = upscaleScale(upscale);
	const selected: { index: number; spreadLength: number; decode: boolean }[] = [];

	if (nextMode === 'paged') {
		let startSpread = 0;
		for (let s = 0; s < nextSpreads.length; s++) {
			if (nextSpreads[s].includes(start)) {
				startSpread = s;
				break;
			}
		}
		for (let s = startSpread; s < nextSpreads.length && selected.length < budget; s++) {
			const spread = nextSpreads[s];
			const decode = options.decodeFirstScreen && s === startSpread;
			for (const index of spread) {
				selected.push({ index, spreadLength: spread.length, decode });
			}
		}
	} else {
		const end = Math.min(nextLast, start + budget - 1);
		for (let index = start; index <= end; index++) {
			selected.push({ index, spreadLength: 1, decode: false });
		}
	}

	const targets: NextChapterPrefetchTarget[] = [];
	for (const { index, spreadLength, decode } of selected) {
		const page = pages[index];
		const animated = Boolean(page.animated || options.isSkipped?.(page.url));
		if (
			!shouldUpscalePage(
				prefs.upscale,
				upscale,
				page.width,
				page.height,
				animated,
				Boolean(page.broken)
			)
		) {
			continue;
		}
		const url = pageImageUrl(page, layout, spreadLength, {
			variants: options.variants,
			upgraded: false,
			devicePixelRatio: options.devicePixelRatio,
			upscale: true,
			upscaleFactor: factor
		});
		targets.push({ index, url, decode, width: page.width, height: page.height });
	}
	return targets;
}
