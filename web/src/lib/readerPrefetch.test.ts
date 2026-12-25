import { describe, expect, it, vi } from 'vitest';
import {
	loadNextChapterMetadata,
	PREDECODE_PIXELS,
	ReaderPrefetchStore,
	settledImage,
	type PrefetchImage
} from './readerPrefetch.svelte';
import {
	hasPendingUpscale,
	isUpscaleBadgeVisible,
	progressiveDisplayUrl,
	shouldUpscalePage,
	upscaleStatusFromHeaders,
	type UpscaleResponseStatus
} from './upscale';

class FakeImage implements PrefetchImage {
	#src = '';
	complete = false;
	naturalWidth = 0;
	naturalHeight = 0;
	decodeCalls = 0;
	decodeGate: PromiseWithResolvers<void> | null = null;
	#listeners: Record<'load' | 'error', Set<() => void>> = {
		load: new Set(),
		error: new Set()
	};

	get src(): string {
		return this.#src;
	}

	set src(value: string) {
		this.#src = value;
		if (value === '') {
			this.complete = true;
			this.naturalWidth = 0;
			this.naturalHeight = 0;
			this.#emit('error');
		} else {
			this.complete = false;
		}
	}

	addEventListener(
		type: 'load' | 'error',
		listener: () => void,
		options?: { signal?: AbortSignal }
	): void {
		if (options?.signal?.aborted) return;
		this.#listeners[type].add(listener);
		options?.signal?.addEventListener('abort', () => this.#listeners[type].delete(listener), {
			once: true
		});
	}

	decode(): Promise<void> {
		this.decodeCalls += 1;
		return this.decodeGate ? this.decodeGate.promise : Promise.resolve();
	}

	succeed(width = 1600, height = 2400): void {
		this.complete = true;
		this.naturalWidth = width;
		this.naturalHeight = height;
		this.#emit('load');
	}

	fail(): void {
		this.complete = true;
		this.naturalWidth = 0;
		this.naturalHeight = 0;
		this.#emit('error');
	}

	#emit(type: 'load' | 'error'): void {
		for (const listener of [...this.#listeners[type]]) listener();
	}
}

function makeStore(
	maxReadyUrls?: number,
	inspectUpscale?: (url: string) => UpscaleResponseStatus
) {
	const created: FakeImage[] = [];
	const store = new ReaderPrefetchStore(
		() => {
			const img = new FakeImage();
			created.push(img);
			return img;
		},
		maxReadyUrls,
		inspectUpscale
	);
	return { store, created };
}

describe('ReaderPrefetchStore', () => {
	it('preserves in-flight next-chapter prefetches across chapter remounts and prunes stale ones', async () => {
		const { store, created } = makeStore();
		const leaveChapter1 = store.enterSession();

		const oldUrl = '/api/archives/1/pages/9?v=a&upscale=1';
		const nextUrl = '/api/archives/2/pages/0?v=b&upscale=1';
		const pOld = store.load(oldUrl, { upscale: true, decode: 'none' });
		const pNext = store.load(nextUrl, { upscale: true, decode: 'none' });
		expect(created).toHaveLength(2);
		expect(store.inFlightCount).toBe(2);

		// Simulate `{#key data.archive.id}` swapping Reader 1 -> Reader 2 synchronously in one flush.
		leaveChapter1();
		const leaveChapter2 = store.enterSession();
		await Promise.resolve();

		// Neither was blindly aborted during the chapter swap.
		expect(store.hasInFlight(oldUrl)).toBe(true);
		expect(store.hasInFlight(nextUrl)).toBe(true);

		// Reader 2 prunes URLs outside its new window: chapter 1 is aborted, chapter 2 stays alive.
		store.prune(new Set([nextUrl, '/api/archives/2/pages/1?v=b&upscale=1']));
		expect(store.hasInFlight(oldUrl)).toBe(false);
		expect(store.hasInFlight(nextUrl)).toBe(true);
		expect(created[0].src).toBe('');
		expect((await pOld).status).toBe('aborted');
		expect(store.isReady(oldUrl)).toBe(false);

		// Reader 2 attaches to the existing in-flight next-chapter request with zero duplicate fetch.
		const decodeGate = Promise.withResolvers<void>();
		created[1].decodeGate = decodeGate;
		const pAttached = store.load(nextUrl, { upscale: true, decode: 'await' });
		expect(created).toHaveLength(2);
		expect(pAttached).toBe(pNext);

		// Visible swap waits for decode() before marking ready so the DOM img updates flicker-free.
		created[1].succeed(1600, 2400);
		await Promise.resolve();
		await Promise.resolve();
		expect(created[1].decodeCalls).toBe(1);
		expect(store.isReady(nextUrl)).toBe(false);

		decodeGate.resolve();
		expect((await pAttached).status).toBe('ready');
		expect(store.isReady(nextUrl)).toBe(true);
		expect(store.inFlightCount).toBe(0);

		leaveChapter2();
	});

	it('aborts all in-flight prefetches when leaving the reader route completely', async () => {
		const { store, created } = makeStore();
		const leave = store.enterSession();
		const url = '/api/archives/2/pages/0?v=b&upscale=1';
		const pending = store.load(url, { upscale: true });
		expect(store.inFlightCount).toBe(1);

		// Unmount with no replacement Reader mounting -> microtask aborts everything.
		leave();
		await Promise.resolve();
		expect(store.inFlightCount).toBe(0);
		expect(created[0].src).toBe('');
		expect((await pending).status).toBe('aborted');
		expect(store.isReady(url)).toBe(false);
	});

	it('distinguishes real load failures from aborts and allows fresh retry after abort', async () => {
		const { store, created } = makeStore();
		const leave = store.enterSession();
		const url = '/api/archives/5/pages/3?v=c&upscale=1';

		// First attempt is pruned when user scrolls past quickly.
		const abortedLoad = store.load(url, { upscale: true });
		store.prune(new Set());
		expect((await abortedLoad).status).toBe('aborted');
		expect(store.isReady(url)).toBe(false);

		// Scrolling back retries cleanly; real network/offline error reports 'failed' without marking ready.
		const failedLoad = store.load(url, { upscale: true });
		expect(created).toHaveLength(2);
		created[1].fail();
		expect((await failedLoad).status).toBe('failed');
		expect(store.isReady(url)).toBe(false);

		leave();
	});

	it('handles background pre-decode without blocking and skips decode above PREDECODE_PIXELS', async () => {
		const { store, created } = makeStore();
		const leave = store.enterSession();

		// Small image in 'background' mode marks ready immediately without waiting for decode().
		const smallUrl = '/api/archives/3/pages/1?v=d&upscale=1';
		const pSmall = store.load(smallUrl, { upscale: true, decode: 'background' });
		const gate = Promise.withResolvers<void>();
		created[0].decodeGate = gate;
		created[0].succeed(1600, 2400);
		expect((await pSmall).status).toBe('ready');
		expect(store.isReady(smallUrl)).toBe(true);
		expect(created[0].decodeCalls).toBe(1);
		gate.resolve();

		// Huge image (> PREDECODE_PIXELS) skips offscreen decode even in 'await' mode.
		const hugeUrl = '/api/archives/3/pages/2?v=d&upscale=1';
		const pHuge = store.load(hugeUrl, { upscale: true, decode: 'await' });
		const edge = Math.ceil(Math.sqrt(PREDECODE_PIXELS)) + 100;
		created[1].succeed(edge, edge);
		expect((await pHuge).status).toBe('ready');
		expect(store.isReady(hugeUrl)).toBe(true);
		expect(created[1].decodeCalls).toBe(0);

		leave();
	});

	it('marks ready even when an in-flight upscale finishes mid-transition before next Reader mounts', async () => {
		const { store, created } = makeStore();
		const leave1 = store.enterSession();
		const url = '/api/archives/8/pages/0?v=e&upscale=1';
		const p = store.load(url, { upscale: true, decode: 'none' });

		// Finishes while chapter 1 is still mounted / during route load before chapter 2 mounts.
		created[0].succeed(1600, 2400);
		await p;
		leave1();
		const leave2 = store.enterSession();
		expect(store.isReady(url)).toBe(true);
		leave2();
	});

	it('bounds readyUpscaleUrls by FIFO eviction and supports unmarkReady on fallback error', () => {
		const { store } = makeStore(3);
		store.markReady('/u/1');
		store.markReady('/u/2');
		store.markReady('/u/3');
		store.markReady('/u/4');
		expect(store.isReady('/u/1')).toBe(false);
		expect(store.isReady('/u/2')).toBe(true);
		expect(store.isReady('/u/3')).toBe(true);
		expect(store.isReady('/u/4')).toBe(true);
		store.unmarkReady('/u/3');
		expect(store.isReady('/u/3')).toBe(false);
	});

	it('settledImage waits through error-triggered fallback src reassignments (e.g. offline cached upscale)', async () => {
		const img = new FakeImage();
		img.src = '/api/archives/9/pages/0?v=f';
		img.addEventListener('error', () => {
			if (img.src.endsWith('?v=f')) {
				img.src = '/api/archives/9/pages/0?v=f&upscale=1';
			}
		});
		let done = false;
		const wait = settledImage(img).then(() => {
			done = true;
		});
		img.fail();
		await Promise.resolve();
		// Still waiting because error handler switched src to the cached upscaled URL.
		expect(done).toBe(false);
		expect(img.src).toBe('/api/archives/9/pages/0?v=f&upscale=1');
		img.succeed(322, 128);
		await wait;
		expect(done).toBe(true);
		expect(img.naturalWidth).toBe(322);
	});

	it('marks x-shuku-upscaled: skipped pages for the session, keeps normal src, clears spinner, and hides badge', async () => {
		const headersByUrl = new Map<string, Headers>([
			[
				'/api/archives/42/pages/1?v=abc&w=1440&upscale=1',
				new Headers({ 'x-shuku-upscaled': 'skipped' })
			],
			[
				'/api/archives/42/pages/2?v=abc&upscale=1',
				new Headers({ 'x-shuku-upscaled': '1' })
			]
		]);
		const { store, created } = makeStore(undefined, (url) =>
			upscaleStatusFromHeaders(headersByUrl.get(url))
		);
		const leave = store.enterSession();
		const cap = { enabled: true, scale: 2, max_edge: 1600 };
		const page1Base = '/api/archives/42/pages/1?v=abc';
		const page1UpscaleVariant = '/api/archives/42/pages/1?v=abc&w=1440&upscale=1';
		const page1UpscaleFull = '/api/archives/42/pages/1?v=abc&upscale=1';
		const page2Base = '/api/archives/42/pages/2?v=abc';
		const page2Upscale = '/api/archives/42/pages/2?v=abc&upscale=1';

		const isPage1Up = () =>
			shouldUpscalePage(true, cap, 800, 1200, store.isSkipped(page1Base));

		// Before response arrives: normal src shown, pending spinner active, badge NOT shown yet.
		expect(isPage1Up()).toBe(true);
		expect(progressiveDisplayUrl(isPage1Up(), page1Base, page1UpscaleVariant, store.readyUpscaleUrls)).toBe(
			page1Base
		);
		expect(hasPendingUpscale([1], () => isPage1Up(), () => page1UpscaleVariant, store.readyUpscaleUrls)).toBe(
			true
		);
		expect(isUpscaleBadgeVisible(isPage1Up(), page1UpscaleVariant, store.readyUpscaleUrls)).toBe(false);

		const p1 = store.load(page1UpscaleVariant, { upscale: true, decode: 'await' });
		created[0].succeed(800, 1200);
		expect((await p1).status).toBe('skipped');
		// Skipped page never decodes or enters readyUpscaleUrls.
		expect(created[0].decodeCalls).toBe(0);
		expect(store.isReady(page1UpscaleVariant)).toBe(false);
		// Canonical skipped status covers base URL, w=1440 variant, and zoomed full URL alike.
		expect(store.isSkipped(page1Base)).toBe(true);
		expect(store.isSkipped(page1UpscaleVariant)).toBe(true);
		expect(store.isSkipped(page1UpscaleFull)).toBe(true);

		// Session closure: stays on normal src, clears spinner, hides `· 超分 2x`, and skips re-requests.
		expect(isPage1Up()).toBe(false);
		expect(progressiveDisplayUrl(isPage1Up(), page1Base, page1UpscaleVariant, store.readyUpscaleUrls)).toBe(
			page1Base
		);
		expect(hasPendingUpscale([1], () => isPage1Up(), () => page1UpscaleVariant, store.readyUpscaleUrls)).toBe(
			false
		);
		expect(isUpscaleBadgeVisible(isPage1Up(), page1UpscaleVariant, store.readyUpscaleUrls)).toBe(false);
		const createdBeforeRetry = created.length;
		expect((await store.load(page1UpscaleFull, { upscale: true })).status).toBe('skipped');
		expect(created[createdBeforeRetry]?.src ?? '').toBe('');

		// Confirmed static upscaled page still marks ready and displays badge.
		const p2 = store.load(page2Upscale, { upscale: true, decode: 'await' });
		created[created.length - 1].succeed(1600, 2400);
		expect((await p2).status).toBe('ready');
		expect(store.isReady(page2Upscale)).toBe(true);
		expect(progressiveDisplayUrl(true, page2Base, page2Upscale, store.readyUpscaleUrls)).toBe(page2Upscale);
		expect(isUpscaleBadgeVisible(true, page2Upscale, store.readyUpscaleUrls)).toBe(true);

		leave();
	});

	it('treats x-shuku-upscaled: fallback as retryable failed without marking ready or permanently skipped', async () => {
		let headerValue = 'fallback';
		const { store, created } = makeStore(undefined, () =>
			upscaleStatusFromHeaders(new Headers({ 'x-shuku-upscaled': headerValue }))
		);
		const leave = store.enterSession();
		const url = '/api/archives/42/pages/3?v=abc&upscale=1';

		const first = store.load(url, { upscale: true, decode: 'await' });
		created[0].succeed(800, 1200);
		expect((await first).status).toBe('failed');
		expect(store.isReady(url)).toBe(false);
		expect(store.isSkipped(url)).toBe(false);
		expect(isUpscaleBadgeVisible(true, url, store.readyUpscaleUrls)).toBe(false);

		// Subsequent retry succeeds cleanly when upscaler recovers.
		headerValue = '1';
		const retry = store.load(url, { upscale: true, decode: 'await' });
		created[1].succeed(1600, 2400);
		expect((await retry).status).toBe('ready');
		expect(store.isReady(url)).toBe(true);
		expect(isUpscaleBadgeVisible(true, url, store.readyUpscaleUrls)).toBe(true);

		leave();
	});

	it('reads Server-Timing and contentType via PerformanceObserver when no custom inspector is supplied', async () => {
		const originalObserver = globalThis.PerformanceObserver;
		const queued: PerformanceEntry[] = [];
		class FakePerformanceObserver {
			observe() {}
			takeRecords() {
				return queued.splice(0, queued.length);
			}
			disconnect() {}
		}
		vi.stubGlobal('PerformanceObserver', FakePerformanceObserver);
		try {
			const { store, created } = makeStore();
			const leave = store.enterSession();
			const skippedUrl = '/api/archives/7/pages/0?v=r1&upscale=1';
			const mimeFallbackUrl = '/api/archives/7/pages/1?v=r1&upscale=1';
			const upscaledUrl = '/api/archives/7/pages/2?v=r1&upscale=1';

			const p0 = store.load(skippedUrl, { upscale: true });
			queued.push({
				name: skippedUrl,
				serverTiming: [{ name: 'shuku-upscaled', description: 'skipped' }],
				contentType: 'image/webp'
			} as unknown as PerformanceEntry);
			created[0].succeed(600, 800);
			expect((await p0).status).toBe('skipped');
			expect(store.isSkipped(skippedUrl)).toBe(true);

			// Proxy stripped Server-Timing -> non-JPEG animated MIME still classifies as skipped.
			const p1 = store.load(mimeFallbackUrl, { upscale: true });
			queued.push({
				name: mimeFallbackUrl,
				serverTiming: [],
				contentType: 'image/gif'
			} as unknown as PerformanceEntry);
			created[1].succeed(600, 800);
			expect((await p1).status).toBe('skipped');
			expect(store.isSkipped(mimeFallbackUrl)).toBe(true);

			// Upscaled JPEG with Server-Timing desc=1 marks ready normally.
			const p2 = store.load(upscaledUrl, { upscale: true });
			queued.push({
				name: upscaledUrl,
				serverTiming: [{ name: 'shuku-upscaled', description: '1' }],
				contentType: 'image/jpeg'
			} as unknown as PerformanceEntry);
			created[2].succeed(1200, 1600);
			expect((await p2).status).toBe('ready');
			expect(store.isReady(upscaledUrl)).toBe(true);

			// Plain-HTTP LAN transient fallback on static PNG stays retryable instead of poisoning skippedUpscalePages.
			const pngFallbackUrl = '/api/archives/7/pages/3?v=r1&upscale=1';
			const p3 = store.load(pngFallbackUrl, { upscale: true, sourceWidth: 600, sourceHeight: 800 });
			queued.push({
				name: pngFallbackUrl,
				serverTiming: [],
				contentType: 'image/png'
			} as unknown as PerformanceEntry);
			created[3].succeed(600, 800);
			expect((await p3).status).toBe('failed');
			expect(store.isSkipped(pngFallbackUrl)).toBe(false);
			expect(store.isReady(pngFallbackUrl)).toBe(false);

			// Plain-HTTP LAN transient fallback on JPEG does not fake ready/badge when dimensions did not grow.
			const jpegFallbackUrl = '/api/archives/7/pages/4?v=r1&upscale=1';
			const p4 = store.load(jpegFallbackUrl, { upscale: true, sourceWidth: 600, sourceHeight: 800 });
			queued.push({
				name: jpegFallbackUrl,
				serverTiming: [],
				contentType: 'image/jpeg'
			} as unknown as PerformanceEntry);
			created[4].succeed(600, 800);
			expect((await p4).status).toBe('failed');
			expect(store.isReady(jpegFallbackUrl)).toBe(false);
			expect(store.isSkipped(jpegFallbackUrl)).toBe(false);

			// Once JPEG upscaling succeeds (dimensions doubled), plain-HTTP marks ready cleanly.
			const p4Retry = store.load(jpegFallbackUrl, { upscale: true, sourceWidth: 600, sourceHeight: 800 });
			queued.push({
				name: jpegFallbackUrl,
				serverTiming: [],
				contentType: 'image/jpeg'
			} as unknown as PerformanceEntry);
			created[5].succeed(1200, 1600);
			expect((await p4Retry).status).toBe('ready');
			expect(store.isReady(jpegFallbackUrl)).toBe(true);

			leave();
		} finally {
			vi.stubGlobal('PerformanceObserver', originalObserver);
		}
	});

	it('disconnects PerformanceObserver when last active reader leaves and re-attaches on next session', async () => {
		const originalObserver = globalThis.PerformanceObserver;
		const observeCalls = vi.fn();
		const disconnectCalls = vi.fn();
		class TrackedPerformanceObserver {
			observe() {
				observeCalls();
			}
			takeRecords() {
				return [];
			}
			disconnect() {
				disconnectCalls();
			}
		}
		vi.stubGlobal('PerformanceObserver', TrackedPerformanceObserver);
		try {
			const { store, created } = makeStore();
			const leave1 = store.enterSession();
			const p1 = store.load('/api/archives/7/pages/0?v=r1&upscale=1', { upscale: true });
			created[0].succeed(1600, 2400);
			await p1;
			expect(observeCalls).toHaveBeenCalledTimes(1);
			expect(disconnectCalls).toHaveBeenCalledTimes(0);

			// Chapter remount keeps observer alive without churn.
			leave1();
			const leave2 = store.enterSession();
			await Promise.resolve();
			expect(disconnectCalls).toHaveBeenCalledTimes(0);

			// Leaving reader completely disconnects the observer.
			leave2();
			await Promise.resolve();
			expect(disconnectCalls).toHaveBeenCalledTimes(1);

			// Re-entering reader later re-attaches a fresh observer cleanly.
			const leave3 = store.enterSession();
			const p2 = store.load('/api/archives/7/pages/1?v=r1&upscale=1', { upscale: true });
			created[1].succeed(1600, 2400);
			await p2;
			expect(observeCalls).toHaveBeenCalledTimes(2);
			leave3();
			await Promise.resolve();
			expect(disconnectCalls).toHaveBeenCalledTimes(2);
		} finally {
			vi.stubGlobal('PerformanceObserver', originalObserver);
		}
	});
});

describe('loadNextChapterMetadata', () => {
	const detailPayload = (overrides: Record<string, unknown> = {}) => ({
		id: 2,
		title: 'Ch 2',
		page_count: 3,
		is_new: true,
		progress: null,
		cover_url: '/api/archives/2/thumbnail?v=a',
		date_added: 1,
		source_url: null,
		tags: [],
		categories: [],
		series: { id: 1, name: 'Series', previous: 1, next: 3, unit: 'chapter' },
		summary: '',
		file_size: 1000,
		path: 's/2.cbz',
		missing: false,
		deletable: false,
		...overrides
	});

	const pageListPayload = (archiveId: number, count = 2, webtoon = false) => ({
		webtoon,
		pages: Array.from({ length: count }, (_, i) => ({
			width: 800,
			height: 1200,
			url: `/api/archives/${archiveId}/pages/${i}?v=rev`,
			size: 100,
			thumbnail_url: `/api/archives/${archiveId}/pages/${i}/thumbnail?v=rev`
		}))
	});

	it('performs strictly read-only GETs and uses canonical detail.id after redirects', async () => {
		const calls: { url: string; method: string }[] = [];
		const fakeFetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
			const url = String(input);
			calls.push({ url, method: init?.method ?? 'GET' });
			if (url === '/api/archives/10') return Response.json(detailPayload({ id: 42 }));
			if (url === '/api/archives/42/pages') return Response.json(pageListPayload(42, 3, true));
			return new Response(null, { status: 404 });
		}) as unknown as typeof fetch;

		const loaded = await loadNextChapterMetadata(fakeFetch, 1, 10);
		expect(loaded?.detail.id).toBe(42);
		expect(loaded?.webtoon).toBe(true);
		expect(loaded?.pages).toHaveLength(3);
		expect(calls).toEqual([
			{ url: '/api/archives/10', method: 'GET' },
			{ url: '/api/archives/42/pages', method: 'GET' }
		]);
	});

	it('ignores missing, self-redirected, empty, and failed next archives', async () => {
		// Missing archive: stops after detail GET without requesting /pages.
		const missingFetch = vi.fn(async () =>
			Response.json(detailPayload({ id: 2, missing: true }))
		) as unknown as typeof fetch;
		expect(await loadNextChapterMetadata(missingFetch, 1, 2)).toBeNull();
		expect(missingFetch).toHaveBeenCalledTimes(1);

		// Self-redirect: stops after detail GET.
		const selfFetch = vi.fn(async () =>
			Response.json(detailPayload({ id: 1 }))
		) as unknown as typeof fetch;
		expect(await loadNextChapterMetadata(selfFetch, 1, 2)).toBeNull();
		expect(selfFetch).toHaveBeenCalledTimes(1);

		// Empty page list -> null.
		const emptyFetch = vi.fn(async (input: RequestInfo | URL) => {
			const url = String(input);
			if (url === '/api/archives/2') return Response.json(detailPayload({ id: 2 }));
			return Response.json(pageListPayload(2, 0));
		}) as unknown as typeof fetch;
		expect(await loadNextChapterMetadata(emptyFetch, 1, 2)).toBeNull();

		// Network error / 404 -> null without throwing.
		const offlineFetch = vi.fn(async () => {
			throw new TypeError('offline');
		}) as unknown as typeof fetch;
		expect(await loadNextChapterMetadata(offlineFetch, 1, 2)).toBeNull();

		const notFoundFetch = vi.fn(async () => new Response(null, { status: 404 })) as unknown as typeof fetch;
		expect(await loadNextChapterMetadata(notFoundFetch, 1, 2)).toBeNull();
	});
});
