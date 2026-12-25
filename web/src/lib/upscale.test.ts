import { afterEach, describe, expect, it, vi } from 'vitest';
import { pageUrl, type UpscaleInfo } from './api';
import { effectiveProgress, forgetFinished, rememberProgress } from './finished.svelte';
import { clearRememberedUpscale, loadUpscale, rememberUpscale } from './load';
import { resumePage } from './progress';
import { forAll } from './prop.test-util';
import { parseSettings } from './settings.svelte';
import {
	canonicalPageUrl,
	DEFAULT_UPSCALE_PREFETCH,
	didUpscaleGrow,
	hasPendingUpscale,
	isUpscaleBadgeVisible,
	isUpscalePrefetch,
	nextChapterUpscaleQueue,
	pageDisplayWidth,
	pagedForwardRemainingBudget,
	pagedPrefetchQueue,
	pageImageUrl,
	pageVariantUrl,
	progressiveDisplayUrl,
	readerPageUrl,
	SCROLL_MAX_WIDTH,
	scrollForwardRemainingBudget,
	scrollUpscaleAnchor,
	scrollVisibleUpscaleOrder,
	shouldUpscalePage,
	stalePrefetchUrls,
	UPSCALE_PREFETCH_OPTIONS,
	upscaleConcurrency,
	upscaleScale,
	upscaleStatusFromHeaders,
	upscaleStatusFromResourceEntry,
	type PageLayoutContext
} from './upscale';

const enabledCap: UpscaleInfo = { enabled: true, scale: 2, max_edge: 1600 };
const disabledCap: UpscaleInfo = { enabled: false, scale: 2, max_edge: 1600 };

afterEach(() => {
	clearRememberedUpscale();
	forgetFinished();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

describe('shouldUpscalePage', () => {
	it('enables upscaling only when user, server, dimensions and max_edge all allow it', () => {
		expect(shouldUpscalePage(true, enabledCap, 800, 1200)).toBe(true);
		expect(shouldUpscalePage(true, enabledCap, 1600, 1200)).toBe(true);
		expect(shouldUpscalePage(true, enabledCap, 1200, 1600)).toBe(true);
		expect(shouldUpscalePage(true, enabledCap, 1600, 1600)).toBe(true);
	});

	it('bypasses high-res pages strictly above max_edge', () => {
		expect(shouldUpscalePage(true, enabledCap, 1601, 1200)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, 1200, 1601)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, 2400, 3400)).toBe(false);
	});

	it('bypasses when user toggle is off, server disables upscaling, or capability is missing', () => {
		expect(shouldUpscalePage(false, enabledCap, 800, 1200)).toBe(false);
		expect(shouldUpscalePage(true, disabledCap, 800, 1200)).toBe(false);
		expect(shouldUpscalePage(true, undefined, 800, 1200)).toBe(false);
	});

	it('rejects missing, zero, negative, or non-finite dimensions and limits', () => {
		expect(shouldUpscalePage(true, enabledCap, 0, 1200)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, 800, 0)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, -800, 1200)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, Number.NaN, 1200)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, Number.POSITIVE_INFINITY, 1200)).toBe(false);
		expect(shouldUpscalePage(true, { enabled: true, scale: 2, max_edge: 0 }, 800, 1200)).toBe(false);
	});

	it('bypasses animated and broken pages regardless of dimensions or capability', () => {
		expect(shouldUpscalePage(true, enabledCap, 800, 1200, true)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, 400, 600, true)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, 1000, 1414, false, true)).toBe(false);
		expect(shouldUpscalePage(true, enabledCap, 800, 1200, false, false)).toBe(true);
		expect(shouldUpscalePage(true, enabledCap, 800, 1200, undefined)).toBe(true);
	});

	it('property: matches exact threshold predicate across arbitrary dimensions', () => {
		forAll(
			'should-upscale-page',
			(rng) => ({
				enabled: rng.bool(),
				cap: rng.pick([
					undefined,
					disabledCap,
					enabledCap,
					{ enabled: true, scale: 2, max_edge: rng.int(256, 4096) }
				]),
				width: rng.pick([0, -10, rng.int(1, 5000)]),
				height: rng.pick([0, -10, rng.int(1, 5000)]),
				animated: rng.pick([undefined, false, true])
			}),
			({ enabled, cap, width, height, animated }) => {
				const expected = Boolean(
					enabled &&
						cap?.enabled &&
						!animated &&
						width > 0 &&
						height > 0 &&
						Math.max(width, height) <= cap.max_edge
				);
				expect(shouldUpscalePage(enabled, cap, width, height, animated)).toBe(expected);
			},
			{ runs: 300 }
		);
	});
});

describe('pageUrl and readerPageUrl', () => {
	const versioned = '/api/archives/7/pages/3?v=abc123';

	it('preserves base URL identically when neither w nor upscale is requested', () => {
		expect(pageUrl(versioned)).toBe(versioned);
		expect(pageUrl(versioned, {})).toBe(versioned);
		expect(pageUrl(versioned, { upscale: false })).toBe(versioned);
		expect(pageUrl(versioned, { w: 0, upscale: false })).toBe(versioned);
	});

	it('appends w and upscale=1 cleanly alongside existing v query param or bare path', () => {
		expect(pageUrl(versioned, { upscale: true })).toBe('/api/archives/7/pages/3?v=abc123&upscale=1');
		expect(pageUrl(versioned, { w: 1440 })).toBe('/api/archives/7/pages/3?v=abc123&w=1440');
		expect(pageUrl(versioned, { w: 1440, upscale: true })).toBe(
			'/api/archives/7/pages/3?v=abc123&w=1440&upscale=1'
		);
		expect(pageUrl('/api/archives/7/pages/3', { upscale: true })).toBe('/api/archives/7/pages/3?upscale=1');
		expect(pageUrl('/api/archives/7/pages/3', { w: 2160, upscale: true })).toBe(
			'/api/archives/7/pages/3?w=2160&upscale=1'
		);
		// Does not duplicate params when already present.
		expect(pageUrl('/api/archives/7/pages/3?v=abc123&upscale=1', { upscale: true })).toBe(
			'/api/archives/7/pages/3?v=abc123&upscale=1'
		);
	});

	it('keeps high-res and disabled-server reader URLs completely unchanged', () => {
		expect(readerPageUrl(versioned, 800, 1200, true, enabledCap)).toBe(
			'/api/archives/7/pages/3?v=abc123&upscale=1'
		);
		expect(readerPageUrl(versioned, 1000, 1500, true, enabledCap, 1440)).toBe(
			'/api/archives/7/pages/3?v=abc123&w=1440&upscale=1'
		);
		// High-res page bypasses upscaling to avoid cache fragmentation.
		expect(readerPageUrl(versioned, 2000, 3000, true, enabledCap)).toBe(versioned);
		expect(readerPageUrl(versioned, 2000, 3000, true, enabledCap, 1440)).toBe(
			'/api/archives/7/pages/3?v=abc123&w=1440'
		);
		// Animated pages bypass upscaling even when dimensions are well below max_edge.
		expect(readerPageUrl(versioned, 800, 1200, true, enabledCap, undefined, true)).toBe(versioned);
		expect(readerPageUrl(versioned, 800, 1200, true, enabledCap, 1440, true)).toBe(
			'/api/archives/7/pages/3?v=abc123&w=1440'
		);
		// Disabled or missing server capability bypasses upscaling even when user preference is on.
		expect(readerPageUrl(versioned, 800, 1200, true, disabledCap)).toBe(versioned);
		expect(readerPageUrl(versioned, 800, 1200, true, undefined)).toBe(versioned);
		expect(upscaleScale(enabledCap)).toBe(2);
		expect(upscaleScale(undefined)).toBe(2);
		expect(upscaleScale({ enabled: true, scale: 4, max_edge: 1600 })).toBe(4);
	});
});

describe('hasPendingUpscale', () => {
	const urls = [
		'/api/archives/7/pages/1?v=1&upscale=1',
		'/api/archives/7/pages/2?v=1&upscale=1',
		'/api/archives/7/pages/3?v=1'
	];
	const isUp = (i: number) => i < 2;
	const urlFor = (i: number) => urls[i] ?? '';

	it('reports true when any visible upscaled page has not settled yet', () => {
		const settled = new Set<string>();
		expect(hasPendingUpscale([0], isUp, urlFor, settled)).toBe(true);
		expect(hasPendingUpscale([0, 1], isUp, urlFor, settled)).toBe(true);
		settled.add(urls[0]);
		expect(hasPendingUpscale([0], isUp, urlFor, settled)).toBe(false);
		expect(hasPendingUpscale([0, 1], isUp, urlFor, settled)).toBe(true);
		settled.add(urls[1]);
		expect(hasPendingUpscale([0, 1], isUp, urlFor, settled)).toBe(false);
	});

	it('ignores high-res or non-upscaled pages and empty indices', () => {
		const settled = new Set<string>();
		expect(hasPendingUpscale([], isUp, urlFor, settled)).toBe(false);
		expect(hasPendingUpscale([2], isUp, urlFor, settled)).toBe(false);
	});

	it('treats failed upscale URLs as settled so the indicator clears on offline fallback', () => {
		const ready = new Set<string>([urls[0]]);
		const failed = new Set<string>([urls[1]]);
		expect(hasPendingUpscale([0, 1], isUp, urlFor, ready)).toBe(true);
		expect(hasPendingUpscale([0, 1], isUp, urlFor, ready, failed)).toBe(false);
	});
});

describe('progressiveDisplayUrl and scrollVisibleUpscaleOrder', () => {
	it('displays normal image until upscaled image is confirmed ready', () => {
		const normal = '/api/archives/7/pages/0?v=1';
		const upscaled = '/api/archives/7/pages/0?v=1&upscale=1';
		const ready = new Set<string>();

		expect(progressiveDisplayUrl(true, normal, upscaled, ready)).toBe(normal);
		expect(progressiveDisplayUrl(false, normal, upscaled, new Set([upscaled]))).toBe(normal);
		ready.add(upscaled);
		expect(progressiveDisplayUrl(true, normal, upscaled, ready)).toBe(upscaled);
	});

	it('prioritizes current page, then visible pages below, then visible pages above', () => {
		expect(scrollVisibleUpscaleOrder(new Set([0, 1, 2, 3, 4]), 0)).toEqual([0, 1, 2, 3, 4]);
		expect(scrollVisibleUpscaleOrder(new Set([2, 3, 4, 5, 6]), 4)).toEqual([4, 5, 6, 3, 2]);
		// Mid-jump: current is not in the old viewport yet.
		expect(scrollVisibleUpscaleOrder(new Set([5, 6]), 1)).toEqual([]);
	});

	it('canonicalizes page URLs, parses upscale headers/resource timing, and gates upscale badge on readiness', () => {
		expect(canonicalPageUrl('/api/archives/7/pages/3?v=abc.1&w=1440&upscale=1')).toBe(
			'/api/archives/7/pages/3?v=abc.1'
		);
		expect(canonicalPageUrl('/api/archives/7/pages/3?v=abc&upscale=1')).toBe(
			'/api/archives/7/pages/3?v=abc'
		);
		expect(canonicalPageUrl('/api/archives/7/pages/3?v=abc')).toBe('/api/archives/7/pages/3?v=abc');
		expect(canonicalPageUrl('/api/archives/7/pages/3')).toBe('/api/archives/7/pages/3');

		expect(upscaleStatusFromHeaders(new Headers({ 'x-shuku-upscaled': 'skipped' }))).toBe('skipped');
		expect(upscaleStatusFromHeaders(new Headers({ 'x-shuku-upscaled': 'fallback' }))).toBe('fallback');
		expect(upscaleStatusFromHeaders(new Headers({ 'x-shuku-upscaled': '1' }))).toBe('upscaled');
		expect(upscaleStatusFromHeaders(new Headers())).toBe('unknown');

		expect(
			upscaleStatusFromResourceEntry({
				serverTiming: [{ name: 'shuku-upscaled', description: 'skipped' }],
				contentType: 'image/jpeg'
			})
		).toBe('skipped');
		expect(
			upscaleStatusFromResourceEntry({
				serverTiming: [{ name: 'shuku-upscaled', description: 'fallback' }],
				contentType: 'image/png'
			})
		).toBe('fallback');
		expect(
			upscaleStatusFromResourceEntry({
				serverTiming: [{ name: 'shuku-upscaled', description: '1' }],
				contentType: 'image/jpeg'
			})
		).toBe('upscaled');
		expect(upscaleStatusFromResourceEntry({ contentType: 'image/gif' })).toBe('skipped');
		// Without Server-Timing (plain-HTTP LAN), static PNG/WebP transient fallback stays retryable instead of permanently skipped.
		expect(upscaleStatusFromResourceEntry({ contentType: 'image/webp' })).toBe('fallback');
		expect(upscaleStatusFromResourceEntry({ contentType: 'image/png; charset=binary' })).toBe('fallback');
		expect(upscaleStatusFromResourceEntry({ contentType: 'image/jpeg' })).toBe('unknown');

		// Plain-HTTP growth check catches un-upscaled JPEG fallbacks while allowing valid downscaled variants.
		expect(didUpscaleGrow('/p/0?v=1&upscale=1', 1600, 2400, 800, 1200)).toBe(true);
		expect(didUpscaleGrow('/p/0?v=1&upscale=1', 800, 1200, 800, 1200)).toBe(false);
		expect(didUpscaleGrow('/p/0?v=1&w=1440&upscale=1', 1440, 2160, 800, 1200)).toBe(true);
		expect(didUpscaleGrow('/p/0?v=1&w=1440&upscale=1', 800, 1200, 800, 1200)).toBe(false);
		expect(didUpscaleGrow('/p/0?v=1&w=1440&upscale=1', 1440, 1080, 1600, 1200)).toBe(true);
		expect(didUpscaleGrow('/p/0?v=1&upscale=1', 800, 1200)).toBe(true);

		// Scroll anchor suppresses stale pre-jump viewports while recovering after layout shifts off current.
		expect(scrollUpscaleAnchor(new Set([5, 6]), 5, null)).toBe(5);
		expect(scrollUpscaleAnchor(new Set([15, 16]), 1, 1)).toBeNull();
		expect(scrollUpscaleAnchor(new Set([1, 2]), 1, 1)).toBe(1);
		expect(scrollUpscaleAnchor(new Set([2, 3]), 5, null)).toBe(3);
		expect(scrollUpscaleAnchor(new Set(), 5, null)).toBeNull();

		const target = '/api/archives/7/pages/0?v=1&w=1440&upscale=1';
		const ready = new Set<string>();
		expect(isUpscaleBadgeVisible(true, target, ready)).toBe(false);
		ready.add(target);
		expect(isUpscaleBadgeVisible(true, target, ready)).toBe(true);
		expect(isUpscaleBadgeVisible(false, target, ready)).toBe(false);
	});
});

describe('pageDisplayWidth, pageVariantUrl, and pageImageUrl', () => {
	const portraitLayout: PageLayoutContext = {
		mode: 'paged',
		stageWidth: 390,
		stageHeight: 800,
		columnWidth: SCROLL_MAX_WIDTH,
		fitWidth: false,
		splitPortrait: true
	};

	it('matches touch variant selection for normal, upscaled, split-wide, and high-pixel pages', () => {
		const page = { width: 800, height: 1200, url: '/api/archives/1/pages/0?v=a' };
		// 390 * 3 = 1170 -> tier 1440. Normal width 800 < 1440 (no variant); 2x width 1600 > 1440 (w=1440).
		expect(
			pageVariantUrl(page, portraitLayout, 1, {
				variants: true,
				devicePixelRatio: 3,
				upscale: false,
				upscaleFactor: 2
			})
		).toBeNull();
		expect(
			pageVariantUrl(page, portraitLayout, 1, {
				variants: true,
				devicePixelRatio: 3,
				upscale: true,
				upscaleFactor: 2
			})
		).toBe('/api/archives/1/pages/0?v=a&w=1440&upscale=1');
		// Upgraded (zoomed) always bypasses variant tier.
		expect(
			pageImageUrl(page, portraitLayout, 1, {
				variants: true,
				upgraded: true,
				devicePixelRatio: 3,
				upscale: true,
				upscaleFactor: 2
			})
		).toBe('/api/archives/1/pages/0?v=a&upscale=1');

		// Portrait splittable spread (ratio 1.6 >= 1.2) doubles displayed width.
		const wide = { width: 1280, height: 800, url: '/api/archives/1/pages/1?v=a' };
		expect(pageDisplayWidth(wide, portraitLayout, 1, true)).toBe(780);
		// 780 * 2 = 1560 -> tier 2160; 2x effective width 2560 > 2160 -> w=2160&upscale=1.
		expect(
			pageImageUrl(wide, portraitLayout, 1, {
				variants: true,
				devicePixelRatio: 2,
				upscale: true,
				upscaleFactor: 2
			})
		).toBe('/api/archives/1/pages/1?v=a&w=2160&upscale=1');

		// Broken pages (0x0 or server dummy 1000x1414 with broken: true) and oversized (>64MP) pages stay on base/full URL.
		expect(
			pageVariantUrl(
				{ width: 0, height: 0, url: '/p?v=a' },
				portraitLayout,
				1,
				{ variants: true, devicePixelRatio: 2, upscale: false, upscaleFactor: 2 }
			)
		).toBeNull();
		expect(
			pageVariantUrl(
				{ width: 1000, height: 1414, broken: true, url: '/p?v=a' },
				portraitLayout,
				1,
				{ variants: true, devicePixelRatio: 2, upscale: true, upscaleFactor: 2 }
			)
		).toBeNull();
		expect(
			pageVariantUrl(
				{ width: 9000, height: 9000, url: '/p?v=a' },
				portraitLayout,
				1,
				{ variants: true, devicePixelRatio: 2, upscale: false, upscaleFactor: 2 }
			)
		).toBeNull();
	});
});

describe('cross-chapter upscale prefetch budgets and nextChapterUpscaleQueue', () => {
	const makePages = (archiveId: number, dims: [number, number][]) =>
		dims.map(([width, height], i) => ({
			width,
			height,
			url: `/api/archives/${archiveId}/pages/${i}?v=rev1`
		}));

	const basePrefs = {
		mode: 'paged' as const,
		fit: 'screen' as const,
		spread: true,
		splitWide: true,
		webtoonWidth: 800,
		webtoon: {} as Record<number, boolean>,
		bookSplitWide: {} as Record<number, boolean>,
		upscale: true
	};

	it('computes exact remaining forward budget in paged and scroll modes', () => {
		const single = [[0], [1], [2], [3], [4]];
		expect(pagedForwardRemainingBudget(single, 1, true, 3)).toBe(0);
		expect(pagedForwardRemainingBudget(single, 2, true, 3)).toBe(1);
		expect(pagedForwardRemainingBudget(single, 3, true, 3)).toBe(2);
		expect(pagedForwardRemainingBudget(single, 4, true, 3)).toBe(3);
		expect(pagedForwardRemainingBudget(single, 4, true, 0)).toBe(0);
		expect(pagedForwardRemainingBudget(single, 4, false, 3)).toBe(0);

		const dual = [[0], [1, 2], [3, 4], [5]];
		expect(pagedForwardRemainingBudget(dual, 1, true, 3)).toBe(0);
		expect(pagedForwardRemainingBudget(dual, 2, true, 3)).toBe(2);
		expect(pagedForwardRemainingBudget(dual, 3, true, 3)).toBe(3);
		expect(pagedForwardRemainingBudget(dual, 1, true, 1)).toBe(0);

		// Scroll mode: leftover after viewport bottom, 0 during jumps when current isn't visible.
		expect(scrollForwardRemainingBudget(new Set([5, 6]), 5, 9, true, 3)).toBe(0);
		expect(scrollForwardRemainingBudget(new Set([6, 7]), 7, 9, true, 3)).toBe(1);
		expect(scrollForwardRemainingBudget(new Set([8, 9]), 8, 9, true, 3)).toBe(3);
		expect(scrollForwardRemainingBudget(new Set([8, 9]), 1, 9, true, 3)).toBe(0);
		// Short chapter where all pages fit in one viewport spills full budget into next chapter.
		expect(scrollForwardRemainingBudget(new Set([0, 1]), 0, 1, true, 2)).toBe(2);
	});

	it('completes the last spread in paired paged mode, respects resume startPage, and skips high-res pages', () => {
		// Spreads in paired landscape: [0], [1, 2], [3, 4], [5]
		const nextPages = makePages(20, [
			[800, 1200],
			[800, 1200],
			[2400, 3200], // high-res -> skipped
			[800, 1200],
			[800, 1200],
			[800, 1200]
		]).map((page, index) => (index === 4 ? { ...page, animated: true } : page));

		// Unread chapter (startPage=0), budget=2 -> spread [0] (1) + spread [1, 2] (completes pair!), skipping high-res page 2.
		expect(
			nextChapterUpscaleQueue({
				archiveId: 20,
				pages: nextPages,
				detectedWebtoon: false,
				startPage: 0,
				budget: 2,
				decodeFirstScreen: true,
				prefs: basePrefs,
				upscale: enabledCap,
				landscape: true,
				stageWidth: 1440,
				stageHeight: 900,
				variants: false,
				devicePixelRatio: 1
			})
		).toEqual([
			{ index: 0, url: '/api/archives/20/pages/0?v=rev1&upscale=1', decode: true, width: 800, height: 1200 },
			{ index: 1, url: '/api/archives/20/pages/1?v=rev1&upscale=1', decode: false, width: 800, height: 1200 }
		]);

		// Broken pages with server dummy 1000x1414 dimensions never enter cross-chapter upscale queue.
		const withBroken = makePages(21, [
			[1000, 1414],
			[800, 1200]
		]).map((page, index) => (index === 0 ? { ...page, broken: true } : page));
		expect(
			nextChapterUpscaleQueue({
				archiveId: 21,
				pages: withBroken,
				detectedWebtoon: true,
				startPage: 0,
				budget: 2,
				decodeFirstScreen: false,
				prefs: basePrefs,
				upscale: enabledCap,
				landscape: false,
				stageWidth: 390,
				stageHeight: 800,
				variants: false,
				devicePixelRatio: 1
			})
		).toEqual([
			{ index: 1, url: '/api/archives/21/pages/1?v=rev1&upscale=1', decode: false, width: 800, height: 1200 }
		]);

		// Previously read chapter resuming at page 4 (inside spread [3, 4]) with budget=1 -> completes whole spread [3, 4], skipping animated page 4.
		expect(
			nextChapterUpscaleQueue({
				archiveId: 20,
				pages: nextPages,
				detectedWebtoon: false,
				startPage: 4,
				budget: 1,
				decodeFirstScreen: true,
				prefs: basePrefs,
				upscale: enabledCap,
				landscape: true,
				stageWidth: 1440,
				stageHeight: 900,
				variants: false,
				devicePixelRatio: 1
			})
		).toEqual([
			{ index: 3, url: '/api/archives/20/pages/3?v=rev1&upscale=1', decode: true, width: 800, height: 1200 }
		]);

		// Session-local skipped pages (e.g. legacy animated book detected via skipped header) are also excluded.
		expect(
			nextChapterUpscaleQueue({
				archiveId: 20,
				pages: nextPages,
				detectedWebtoon: false,
				startPage: 0,
				budget: 2,
				decodeFirstScreen: true,
				prefs: basePrefs,
				upscale: enabledCap,
				isSkipped: (url) => url === '/api/archives/20/pages/1?v=rev1',
				landscape: true,
				stageWidth: 1440,
				stageHeight: 900,
				variants: false,
				devicePixelRatio: 1
			})
		).toEqual([
			{ index: 0, url: '/api/archives/20/pages/0?v=rev1&upscale=1', decode: true, width: 800, height: 1200 }
		]);
	});

	it('respects canonical ID per-book webtoon/splitWide overrides and touch variant widths', () => {
		const nextPages = makePages(42, [
			[1280, 800], // splittable spread (ratio 1.6)
			[800, 1200],
			[800, 1200]
		]);

		// Portrait touch paged mode with bookSplitWide[42] = false (no split):
		// page 0 display width = min(390, 800 * 1280/800) = 390; needed = 390 * 2 = 780 -> tier 1440 (< 2560).
		expect(
			nextChapterUpscaleQueue({
				archiveId: 42,
				pages: nextPages,
				detectedWebtoon: false,
				startPage: 0,
				budget: 1,
				decodeFirstScreen: false,
				prefs: { ...basePrefs, bookSplitWide: { 42: false } },
				upscale: enabledCap,
				landscape: false,
				stageWidth: 390,
				stageHeight: 800,
				variants: true,
				devicePixelRatio: 2
			})
		).toEqual([
			{
				index: 0,
				url: '/api/archives/42/pages/0?v=rev1&w=1440&upscale=1',
				decode: false,
				width: 1280,
				height: 800
			}
		]);

		// With bookSplitWide[42] = true (split): display width = 780; needed = 780 * 2 = 1560 -> tier 2160 (< 2560).
		expect(
			nextChapterUpscaleQueue({
				archiveId: 42,
				pages: nextPages,
				detectedWebtoon: false,
				startPage: 0,
				budget: 1,
				decodeFirstScreen: false,
				prefs: { ...basePrefs, bookSplitWide: { 42: true } },
				upscale: enabledCap,
				landscape: false,
				stageWidth: 390,
				stageHeight: 800,
				variants: true,
				devicePixelRatio: 2
			})
		).toEqual([
			{
				index: 0,
				url: '/api/archives/42/pages/0?v=rev1&w=2160&upscale=1',
				decode: false,
				width: 1280,
				height: 800
			}
		]);

		// Per-book webtoon override forces scroll mode and caps lookahead at chapter length (never beyond).
		expect(
			nextChapterUpscaleQueue({
				archiveId: 42,
				pages: nextPages,
				detectedWebtoon: false,
				startPage: 1,
				budget: 5,
				decodeFirstScreen: true,
				prefs: { ...basePrefs, webtoon: { 42: true } },
				upscale: enabledCap,
				landscape: true,
				stageWidth: 1440,
				stageHeight: 900,
				variants: false,
				devicePixelRatio: 1
			})
		).toEqual([
			{ index: 1, url: '/api/archives/42/pages/1?v=rev1&upscale=1', decode: false, width: 800, height: 1200 },
			{ index: 2, url: '/api/archives/42/pages/2?v=rev1&upscale=1', decode: false, width: 800, height: 1200 }
		]);
	});

	it('computes starting page from resumePage(canonicalId, effectiveProgress(...)) for unread and resumed next chapters', () => {
		const nextPages = makePages(77, [
			[800, 1200],
			[800, 1200],
			[800, 1200],
			[800, 1200]
		]);

		// Unread chapter: starts at page 0.
		const unreadStart = resumePage(77, effectiveProgress(77, null, nextPages.length));
		expect(unreadStart).toBe(0);
		expect(
			nextChapterUpscaleQueue({
				archiveId: 77,
				pages: nextPages,
				detectedWebtoon: true,
				startPage: unreadStart,
				budget: 2,
				decodeFirstScreen: false,
				prefs: basePrefs,
				upscale: enabledCap,
				landscape: false,
				stageWidth: 390,
				stageHeight: 844,
				variants: false,
				devicePixelRatio: 1
			}).map((t) => t.index)
		).toEqual([0, 1]);

		// Previously read chapter (saved progress overridden locally by newer rememberProgress): starts at page 2.
		rememberProgress(77, { page: 2, client_time: 200, finished: false });
		const resumedStart = resumePage(
			77,
			effectiveProgress(77, { page: 1, client_time: 100, finished: false }, nextPages.length)
		);
		expect(resumedStart).toBe(2);
		expect(
			nextChapterUpscaleQueue({
				archiveId: 77,
				pages: nextPages,
				detectedWebtoon: true,
				startPage: resumedStart,
				budget: 2,
				decodeFirstScreen: false,
				prefs: basePrefs,
				upscale: enabledCap,
				landscape: false,
				stageWidth: 390,
				stageHeight: 844,
				variants: false,
				devicePixelRatio: 1
			}).map((t) => t.index)
		).toEqual([2, 3]);
	});

	it('property: nextChapterUpscaleQueue stays within chapter bounds and emits only upscaled URLs', () => {
		forAll(
			'next-chapter-upscale',
			(rng) => {
				const count = rng.int(1, 10);
				const pages = makePages(
					99,
					Array.from({ length: count }, () => [rng.pick([0, 600, 900, 1280, 2200]), rng.pick([0, 800, 1200, 3000])])
				);
				return {
					pages,
					detectedWebtoon: rng.bool(),
					startPage: rng.int(-2, count + 2),
					budget: rng.pick([0, 1, 2, 3, 5]),
					mode: rng.pick(['paged', 'scroll'] as const),
					landscape: rng.bool(),
					variants: rng.bool()
				};
			},
			({ pages, detectedWebtoon, startPage, budget, mode, landscape, variants }) => {
				const targets = nextChapterUpscaleQueue({
					archiveId: 99,
					pages,
					detectedWebtoon,
					startPage,
					budget,
					decodeFirstScreen: rngBool(mode === 'paged'),
					prefs: { ...basePrefs, mode },
					upscale: enabledCap,
					landscape,
					stageWidth: landscape ? 1280 : 390,
					stageHeight: landscape ? 800 : 844,
					variants,
					devicePixelRatio: variants ? 2 : 1
				});
				if (budget === 0) expect(targets).toEqual([]);
				for (const target of targets) {
					expect(target.index).toBeGreaterThanOrEqual(0);
					expect(target.index).toBeLessThan(pages.length);
					expect(target.url).toContain('upscale=1');
					const page = pages[target.index];
					expect(shouldUpscalePage(true, enabledCap, page.width, page.height)).toBe(true);
				}
			},
			{ runs: 200 }
		);
	});
});

function rngBool(v: boolean) {
	return v;
}

describe('upscalePrefetch and pagedPrefetchQueue', () => {
	const singleSpreads = Array.from({ length: 10 }, (_, i) => [i]);
	const dualSpreads = [[0], [1, 2], [3, 4], [5, 6], [7, 8], [9]];

	it('accepts only allowed upscalePrefetch values', () => {
		for (const value of UPSCALE_PREFETCH_OPTIONS) expect(isUpscalePrefetch(value)).toBe(true);
		for (const bad of [-1, 4, 6, 10, 1.5, Number.NaN, '2', true, null, undefined]) {
			expect(isUpscalePrefetch(bad)).toBe(false);
		}
		expect(DEFAULT_UPSCALE_PREFETCH).toBe(2);
	});

	it('preserves exact non-upscaling paged prefetch behavior for both original and variant modes', () => {
		expect(
			pagedPrefetchQueue({
				spreads: singleSpreads,
				spreadIndex: 2,
				variants: false,
				upscaling: false,
				upscalePrefetch: 0,
				isPageUpscaled: () => true
			})
		).toEqual([
			{ index: 3, decode: true },
			{ index: 4, decode: false },
			{ index: 1, decode: false }
		]);
		expect(
			pagedPrefetchQueue({
				spreads: singleSpreads,
				spreadIndex: 2,
				variants: true,
				upscaling: false,
				upscalePrefetch: 0,
				isPageUpscaled: () => true
			})
		).toEqual([
			{ index: 3, decode: true },
			{ index: 4, decode: false },
			{ index: 5, decode: false },
			{ index: 1, decode: false }
		]);
		expect(
			pagedPrefetchQueue({
				spreads: dualSpreads,
				spreadIndex: 1,
				variants: false,
				upscaling: false,
				upscalePrefetch: 0,
				isPageUpscaled: () => true
			})
		).toEqual([
			{ index: 3, decode: true },
			{ index: 4, decode: true },
			{ index: 5, decode: false },
			{ index: 6, decode: false },
			{ index: 0, decode: false }
		]);
	});

	it('caps forward upscale prefetch strictly to 0/1/2/3/5 pages in single-page mode and skips upscaled prev pages', () => {
		const cases: Record<(typeof UPSCALE_PREFETCH_OPTIONS)[number], { index: number; decode: boolean }[]> = {
			0: [],
			1: [{ index: 3, decode: true }],
			2: [
				{ index: 3, decode: true },
				{ index: 4, decode: false }
			],
			3: [
				{ index: 3, decode: true },
				{ index: 4, decode: false },
				{ index: 5, decode: false }
			],
			5: [
				{ index: 3, decode: true },
				{ index: 4, decode: false },
				{ index: 5, decode: false },
				{ index: 6, decode: false },
				{ index: 7, decode: false }
			]
		};
		for (const limit of UPSCALE_PREFETCH_OPTIONS) {
			expect(
				pagedPrefetchQueue({
					spreads: singleSpreads,
					spreadIndex: 2,
					variants: true,
					upscaling: true,
					upscalePrefetch: limit,
					isPageUpscaled: () => true
				})
			).toEqual(cases[limit]);
		}
		// Previous spread still prefetches only non-upscaled (high-res) pages.
		expect(
			pagedPrefetchQueue({
				spreads: singleSpreads,
				spreadIndex: 2,
				variants: false,
				upscaling: true,
				upscalePrefetch: 0,
				isPageUpscaled: (i) => i !== 1
			})
		).toEqual([{ index: 1, decode: false }]);
	});

	it('completes whole dual-page spreads for forward upscale prefetch with decode=true only on next spread', () => {
		const cases: Record<(typeof UPSCALE_PREFETCH_OPTIONS)[number], { index: number; decode: boolean }[]> = {
			0: [],
			1: [
				{ index: 3, decode: true },
				{ index: 4, decode: true }
			],
			2: [
				{ index: 3, decode: true },
				{ index: 4, decode: true }
			],
			3: [
				{ index: 3, decode: true },
				{ index: 4, decode: true },
				{ index: 5, decode: false },
				{ index: 6, decode: false }
			],
			5: [
				{ index: 3, decode: true },
				{ index: 4, decode: true },
				{ index: 5, decode: false },
				{ index: 6, decode: false },
				{ index: 7, decode: false },
				{ index: 8, decode: false }
			]
		};
		for (const limit of UPSCALE_PREFETCH_OPTIONS) {
			expect(
				pagedPrefetchQueue({
					spreads: dualSpreads,
					spreadIndex: 1,
					variants: false,
					upscaling: true,
					upscalePrefetch: limit,
					isPageUpscaled: () => true
				})
			).toEqual(cases[limit]);
		}
		// Previous dual spread keeps only non-upscaled page, while forward spread stays intact.
		expect(
			pagedPrefetchQueue({
				spreads: dualSpreads,
				spreadIndex: 2,
				variants: false,
				upscaling: true,
				upscalePrefetch: 1,
				isPageUpscaled: (i) => i !== 2
			})
		).toEqual([
			{ index: 5, decode: true },
			{ index: 6, decode: true },
			{ index: 2, decode: false }
		]);
	});

	it('derives concurrency and stale in-flight URLs', () => {
		expect(upscaleConcurrency(undefined)).toBe(1);
		expect(upscaleConcurrency(disabledCap)).toBe(1);
		expect(upscaleConcurrency(enabledCap)).toBe(1);
		expect(upscaleConcurrency({ ...enabledCap, mode: 'gpu', concurrency: 1 })).toBe(1);
		expect(upscaleConcurrency({ ...enabledCap, mode: 'hybrid', concurrency: 2 })).toBe(2);
		expect(upscaleConcurrency({ ...enabledCap, mode: 'hybrid', concurrency: 9 })).toBe(2);

		// Keep URLs still in visible or new prefetch queue; abort only truly abandoned URLs.
		const inFlight = ['/p/1?upscale=1', '/p/2?upscale=1', '/p/10?upscale=1'];
		const wanted = new Set(['/p/2?upscale=1', '/p/3?upscale=1']);
		expect(stalePrefetchUrls(inFlight, wanted)).toEqual(['/p/1?upscale=1', '/p/10?upscale=1']);
	});
});

describe('upscale settings and capability loading', () => {
	it('defaults upscale and upscalePrefetch and ignores invalid stored values', () => {
		expect(parseSettings(null).upscale).toBe(false);
		expect(parseSettings('{}').upscale).toBe(false);
		expect(parseSettings('{"upscale":true}').upscale).toBe(true);
		expect(parseSettings('{"upscale":false}').upscale).toBe(false);
		expect(parseSettings('{"upscale":"true"}').upscale).toBe(false);
		expect(parseSettings('{"upscale":1}').upscale).toBe(false);

		expect(parseSettings(null).upscalePrefetch).toBe(DEFAULT_UPSCALE_PREFETCH);
		expect(parseSettings('{}').upscalePrefetch).toBe(DEFAULT_UPSCALE_PREFETCH);
		for (const value of UPSCALE_PREFETCH_OPTIONS) {
			expect(parseSettings(JSON.stringify({ upscalePrefetch: value })).upscalePrefetch).toBe(value);
		}
		for (const invalid of [-1, 4, 6, '2', null, true]) {
			expect(parseSettings(JSON.stringify({ upscalePrefetch: invalid })).upscalePrefetch).toBe(
				DEFAULT_UPSCALE_PREFETCH
			);
		}
	});

	it('loads server upscale info, tolerates missing field, and falls back to last seen capability offline', async () => {
		vi.spyOn(console, 'warn').mockImplementation(() => {});

		const oldServer = vi.fn().mockResolvedValue(
			Response.json({ name: '书库', version: '0.1', archives: 1, require_token: false })
		);
		expect(await loadUpscale(oldServer)).toBeNull();

		const enabledServer = vi.fn().mockResolvedValue(
			Response.json({ name: '书库', version: '0.1', archives: 1, require_token: false, upscale: enabledCap })
		);
		expect(await loadUpscale(enabledServer)).toEqual(enabledCap);

		const offline = vi.fn().mockRejectedValue(new TypeError('offline'));
		expect(await loadUpscale(offline)).toEqual(enabledCap);

		const disabledServer = vi.fn().mockResolvedValue(
			Response.json({ name: '书库', version: '0.1', archives: 1, require_token: false, upscale: disabledCap })
		);
		expect(await loadUpscale(disabledServer)).toEqual(disabledCap);

		rememberUpscale(undefined);
		expect(await loadUpscale(offline)).toBeNull();
	});

	it('reconstructs the same mobile image URL after an offline cold start until disabled', async () => {
		vi.spyOn(console, 'warn').mockImplementation(() => {});
		const storage = new Map<string, string>();
		vi.stubGlobal('localStorage', {
			getItem: (key: string) => storage.get(key) ?? null,
			setItem: (key: string, value: string) => storage.set(key, value),
			removeItem: (key: string) => storage.delete(key)
		});
		const coldStart = async () => {
			vi.resetModules();
			const { loadUpscale } = await import('./load');
			return loadUpscale(vi.fn().mockRejectedValue(new TypeError('offline')));
		};
		rememberUpscale({ ...enabledCap, max_edge: 1800, mode: 'hybrid' });
		const cap = await coldStart();
		expect(readerPageUrl('/p?v=1', 1000, 1700, true, cap ?? undefined, 1440))
			.toBe('/p?v=1&w=1440&upscale=1');
		rememberUpscale(disabledCap);
		expect(await coldStart()).toBeNull();
	});
});
