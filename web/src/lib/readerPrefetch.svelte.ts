import { SvelteSet } from 'svelte/reactivity';
import {
	archive,
	pages as fetchPages,
	type ArchiveDetail,
	type Fetch,
	type PageInfo
} from './api';
import { stalePrefetchUrls } from './upscale';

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

export type DecodeMode = 'none' | 'background' | 'await';
export type PrefetchStatus = 'ready' | 'failed' | 'aborted';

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

/**
 * Coordinates in-flight image prefetches and ready upscaled URLs across Reader
 * remounts (`{#key data.archive.id}`) so chapter switches preserve in-flight
 * cross-chapter upscales, while leaving the reader route aborts all pending work.
 */
export class ReaderPrefetchStore {
	readonly readyUpscaleUrls = new SvelteSet<string>();
	readonly #inFlight = new Map<string, InFlightEntry>();
	readonly #createImage: () => PrefetchImage;
	readonly #maxReadyUrls: number;
	#activeReaders = 0;
	#cleanupScheduled = false;

	constructor(
		createImage: () => PrefetchImage = () => new Image(),
		maxReadyUrls = DEFAULT_MAX_READY_URLS
	) {
		this.#createImage = createImage;
		this.#maxReadyUrls = maxReadyUrls;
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

	markReady(url: string): void {
		if (!url || this.readyUpscaleUrls.has(url)) return;
		if (this.readyUpscaleUrls.size >= this.#maxReadyUrls) {
			const oldest = this.readyUpscaleUrls.values().next().value;
			if (oldest !== undefined) this.readyUpscaleUrls.delete(oldest);
		}
		this.readyUpscaleUrls.add(url);
	}

	unmarkReady(url: string): void {
		this.readyUpscaleUrls.delete(url);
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
					if (this.#activeReaders === 0) this.abortAll();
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
		const existing = this.#inFlight.get(url);
		if (existing) {
			if (options.upscale) existing.upscale = true;
			if (DECODE_RANK[decode] > DECODE_RANK[existing.decode]) existing.decode = decode;
			return existing.promise;
		}

		const image = this.#createImage();
		const entry: InFlightEntry = {
			image,
			aborted: false,
			upscale: options.upscale,
			decode,
			promise: Promise.resolve({ status: 'aborted', image })
		};

		const run = async (): Promise<PrefetchResult> => {
			try {
				await settledImage(image);
				if (entry.aborted) return { status: 'aborted', image };
				if (image.naturalWidth > 0) {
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
