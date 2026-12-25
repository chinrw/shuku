import { SvelteSet } from 'svelte/reactivity';
import {
	archive,
	pages as fetchPages,
	type ArchiveDetail,
	type Fetch,
	type PageInfo
} from './api';
import {
	canonicalPageUrl,
	didUpscaleGrow,
	stalePrefetchUrls,
	upscaleStatusFromResourceEntry,
	type UpscaleResourceTimingEntry,
	type UpscaleResponseStatus
} from './upscale';

export interface LoadedNextChapter {
	detail: ArchiveDetail;
	pages: PageInfo[];
	webtoon: boolean;
}

/**
 * Lazily load metadata and page list for the immediate next chapter in read-only mode.
 * Resolves canonical `detail.id` across redirects, ignores missing/empty/self-redirected
 * or failed archives, and never mutates reading progress or `is_new`.
 */
export async function loadNextChapterMetadata(
	fetchFn: Fetch,
	currentArchiveId: number,
	nextArchiveId: number
): Promise<LoadedNextChapter | null> {
	try {
		const detail = await archive(fetchFn, nextArchiveId);
		if (detail.missing || detail.id === currentArchiveId) return null;
		const list = await fetchPages(fetchFn, detail.id);
		if (list.pages.length === 0) return null;
		return { detail, pages: list.pages, webtoon: list.webtoon };
	} catch {
		return null;
	}
}

/**
 * Images above this pixel count skip offscreen `decode()` (~48 MiB RGBA) so mobile
 * browsers decode at display size instead of evicting the decode cache.
 */
export const PREDECODE_PIXELS = 12_000_000;

const DEFAULT_MAX_READY_URLS = 512;
const MAX_OBSERVED_STATUS = 1024;

export type DecodeMode = 'none' | 'background' | 'await';
export type PrefetchStatus = 'ready' | 'skipped' | 'failed' | 'aborted';

export interface PrefetchImage {
	src: string;
	readonly complete: boolean;
	readonly naturalWidth: number;
	readonly naturalHeight: number;
	addEventListener(
		type: 'load' | 'error',
		listener: () => void,
		options?: { signal?: AbortSignal }
	): void;
	decode?: () => Promise<void>;
}

export interface PrefetchLoadOptions {
	upscale: boolean;
	decode?: DecodeMode;
	sourceWidth?: number;
	sourceHeight?: number;
}

export interface PrefetchResult {
	status: PrefetchStatus;
	image: PrefetchImage;
}

interface InFlightEntry {
	image: PrefetchImage;
	aborted: boolean;
	upscale: boolean;
	decode: DecodeMode;
	sourceWidth?: number;
	sourceHeight?: number;
	promise: Promise<PrefetchResult>;
}

const DECODE_RANK: Record<DecodeMode, number> = {
	none: 0,
	background: 1,
	await: 2
};

/**
 * Resolves once an image finishes loading (or fails permanently). If an `onerror`
 * fallback reassigns `image.src`, `image.complete` becomes false again and this
 * waits for the replacement load as well.
 */
export function settledImage(image: PrefetchImage): Promise<void> {
	return new Promise((resolve) => {
		const check = () => {
			if (image.complete) {
				resolve();
				return;
			}
			const wait = new AbortController();
			const next = () => {
				wait.abort();
				check();
			};
			image.addEventListener('load', next, { signal: wait.signal });
			image.addEventListener('error', next, { signal: wait.signal });
		};
		check();
	});
}

function resolveResourceUrl(url: string): string {
	if (typeof globalThis.location?.href === 'string') {
		try {
			return new URL(url, globalThis.location.href).href;
		} catch {
			return url;
		}
	}
	return url;
}

/**
 * Coordinates in-flight image prefetches and ready upscaled URLs across Reader
 * remounts (`{#key data.archive.id}`) so chapter switches preserve in-flight
 * cross-chapter upscales, while leaving the reader route aborts all pending work.
 */
export class ReaderPrefetchStore {
	readonly readyUpscaleUrls = new SvelteSet<string>();
	readonly skippedUpscalePages = new SvelteSet<string>();
	readonly #inFlight = new Map<string, InFlightEntry>();
	readonly #observedStatus = new Map<string, UpscaleResponseStatus>();
	readonly #createImage: () => PrefetchImage;
	readonly #maxReadyUrls: number;
	readonly #inspectUpscale?: (url: string) => UpscaleResponseStatus;
	#resourceObserver: PerformanceObserver | null = null;
	#observerInitAttempted = false;
	#activeReaders = 0;
	#cleanupScheduled = false;

	constructor(
		createImage: () => PrefetchImage = () => new Image(),
		maxReadyUrls = DEFAULT_MAX_READY_URLS,
		inspectUpscale?: (url: string) => UpscaleResponseStatus
	) {
		this.#createImage = createImage;
		this.#maxReadyUrls = maxReadyUrls;
		this.#inspectUpscale = inspectUpscale;
	}

	get inFlightCount(): number {
		return this.#inFlight.size;
	}

	hasInFlight(url: string): boolean {
		return this.#inFlight.has(url);
	}

	isReady(url: string): boolean {
		return this.readyUpscaleUrls.has(url);
	}

	isSkipped(url: string): boolean {
		const key = canonicalPageUrl(url);
		return Boolean(key) && this.skippedUpscalePages.has(key);
	}

	markReady(url: string): void {
		if (!url || this.readyUpscaleUrls.has(url)) return;
		if (this.readyUpscaleUrls.size >= this.#maxReadyUrls) {
			const oldest = this.readyUpscaleUrls.values().next().value;
			if (oldest !== undefined) this.readyUpscaleUrls.delete(oldest);
		}
		this.readyUpscaleUrls.add(url);
	}

	markSkipped(url: string): void {
		const key = canonicalPageUrl(url);
		if (!key) return;
		this.readyUpscaleUrls.delete(url);
		if (this.skippedUpscalePages.has(key)) return;
		if (this.skippedUpscalePages.size >= this.#maxReadyUrls) {
			const oldest = this.skippedUpscalePages.values().next().value;
			if (oldest !== undefined) this.skippedUpscalePages.delete(oldest);
		}
		this.skippedUpscalePages.add(key);
	}

	unmarkReady(url: string): void {
		this.readyUpscaleUrls.delete(url);
	}

	#ensureResourceObserver(): void {
		if (this.#inspectUpscale || this.#observerInitAttempted) return;
		this.#observerInitAttempted = true;
		if (typeof PerformanceObserver !== 'function') return;
		try {
			const observer = new PerformanceObserver((list) => {
				this.#recordResourceEntries(list.getEntries());
			});
			observer.observe({ type: 'resource', buffered: true });
			this.#resourceObserver = observer;
		} catch {
			this.#resourceObserver = null;
		}
	}

	#disconnectResourceObserver(): void {
		if (this.#resourceObserver) {
			try {
				this.#resourceObserver.disconnect();
			} catch {
				// Ignore disconnect errors in partial environments.
			}
			this.#resourceObserver = null;
		}
		this.#observerInitAttempted = false;
	}

	#recordResourceEntries(entries: readonly PerformanceEntry[]): void {
		for (const entry of entries) {
			if (!entry.name.includes('upscale=')) continue;
			const status = upscaleStatusFromResourceEntry(
				entry as PerformanceEntry & UpscaleResourceTimingEntry
			);
			this.#observedStatus.delete(entry.name);
			if (this.#observedStatus.size >= MAX_OBSERVED_STATUS) {
				const oldest = this.#observedStatus.keys().next().value;
				if (oldest !== undefined) this.#observedStatus.delete(oldest);
			}
			this.#observedStatus.set(entry.name, status);
		}
	}

	#resolveUpscaleStatus(url: string): UpscaleResponseStatus {
		if (this.#inspectUpscale) return this.#inspectUpscale(url);
		if (this.#resourceObserver && typeof this.#resourceObserver.takeRecords === 'function') {
			try {
				this.#recordResourceEntries(this.#resourceObserver.takeRecords());
			} catch {
				// Ignore browsers without synchronous takeRecords support.
			}
		}
		const absolute = resolveResourceUrl(url);
		const observed = this.#observedStatus.get(absolute);
		if (observed !== undefined) return observed;
		if (typeof performance !== 'undefined' && typeof performance.getEntriesByName === 'function') {
			const entries = performance.getEntriesByName(absolute);
			const latest = entries[entries.length - 1] as
				| (PerformanceEntry & UpscaleResourceTimingEntry)
				| undefined;
			return upscaleStatusFromResourceEntry(latest);
		}
		return 'unknown';
	}

	/**
	 * Retain module-scoped in-flight prefetches while a Reader instance is mounted.
	 * On chapter switch, the next Reader mounts synchronously before the microtask
	 * runs and prunes only URLs outside its new window; on leaving `/a/[id]/read`,
	 * `#activeReaders` stays 0 and the microtask aborts all in-flight requests.
	 */
	enterSession(): () => void {
		this.#activeReaders += 1;
		let released = false;
		return () => {
			if (released) return;
			released = true;
			this.#activeReaders = Math.max(0, this.#activeReaders - 1);
			if (this.#activeReaders === 0 && !this.#cleanupScheduled) {
				this.#cleanupScheduled = true;
				queueMicrotask(() => {
					this.#cleanupScheduled = false;
					if (this.#activeReaders === 0) {
						this.abortAll();
						this.#disconnectResourceObserver();
					}
				});
			}
		};
	}

	abort(url: string): void {
		const entry = this.#inFlight.get(url);
		if (!entry) return;
		entry.aborted = true;
		this.#inFlight.delete(url);
		if (!entry.image.complete) entry.image.src = '';
	}

	abortAll(): void {
		for (const url of [...this.#inFlight.keys()]) this.abort(url);
	}

	prune(wanted: ReadonlySet<string>): void {
		for (const url of stalePrefetchUrls(this.#inFlight.keys(), wanted)) {
			this.abort(url);
		}
	}

	load(url: string, options: PrefetchLoadOptions): Promise<PrefetchResult> {
		const decode = options.decode ?? 'none';
		if (options.upscale) {
			if (this.isSkipped(url)) {
				return Promise.resolve({ status: 'skipped', image: this.#createImage() });
			}
			this.#ensureResourceObserver();
		}
		const existing = this.#inFlight.get(url);
		if (existing) {
			if (options.upscale) existing.upscale = true;
			if (DECODE_RANK[decode] > DECODE_RANK[existing.decode]) existing.decode = decode;
			if (existing.sourceWidth === undefined && options.sourceWidth !== undefined) {
				existing.sourceWidth = options.sourceWidth;
			}
			if (existing.sourceHeight === undefined && options.sourceHeight !== undefined) {
				existing.sourceHeight = options.sourceHeight;
			}
			return existing.promise;
		}

		const image = this.#createImage();
		const entry: InFlightEntry = {
			image,
			aborted: false,
			upscale: options.upscale,
			decode,
			sourceWidth: options.sourceWidth,
			sourceHeight: options.sourceHeight,
			promise: Promise.resolve({ status: 'aborted', image })
		};

		const run = async (): Promise<PrefetchResult> => {
			try {
				await settledImage(image);
				if (entry.aborted) return { status: 'aborted', image };
				if (image.naturalWidth > 0) {
					if (entry.upscale) {
						const upscaleStatus = this.#resolveUpscaleStatus(url);
						if (upscaleStatus === 'skipped') {
							this.markSkipped(url);
							return { status: 'skipped', image };
						}
						if (upscaleStatus === 'fallback') {
							return { status: 'failed', image };
						}
						if (
							upscaleStatus === 'unknown' &&
							!didUpscaleGrow(
								url,
								image.naturalWidth,
								image.naturalHeight,
								entry.sourceWidth,
								entry.sourceHeight
							)
						) {
							return { status: 'failed', image };
						}
					}
					const small = image.naturalWidth * image.naturalHeight <= PREDECODE_PIXELS;
					if (entry.decode === 'await') {
						if (small && typeof image.decode === 'function') {
							await image.decode().catch(() => {});
						}
						if (entry.aborted) return { status: 'aborted', image };
						if (entry.upscale) this.markReady(url);
					} else {
						if (entry.upscale) this.markReady(url);
						if (entry.decode === 'background' && small && typeof image.decode === 'function') {
							image.decode().catch(() => {});
						}
					}
					return { status: 'ready', image };
				}
				return { status: 'failed', image };
			} finally {
				if (this.#inFlight.get(url) === entry) {
					this.#inFlight.delete(url);
				}
			}
		};

		// Register before setting `src` so synchronous test/cache completions see the entry.
		this.#inFlight.set(url, entry);
		image.src = url;
		entry.promise = run();
		return entry.promise;
	}
}

export const readerPrefetch = new ReaderPrefetchStore();
