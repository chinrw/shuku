import { pageUrl, type UpscaleInfo } from './api';

export const DEFAULT_UPSCALE_SCALE = 2;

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
 * 仅在用户开启、服务端启用、页面尺寸有效且长边不超过服务端上限时启用超分。
 * 高分辨率页保持原始地址，避免缓存碎片和无效的 GPU 调用。
 */
export function shouldUpscalePage(
	enabled: boolean,
	capability: UpscaleInfo | undefined,
	width: number,
	height: number
): boolean {
	if (!enabled || !capability?.enabled) return false;
	if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) return false;
	if (!Number.isFinite(capability.max_edge) || capability.max_edge <= 0) return false;
	return Math.max(width, height) <= capability.max_edge;
}

/** 返回服务端声明的超分倍率，缺省或非法时回落到 2。 */
export function upscaleScale(capability: UpscaleInfo | undefined): number {
	const scale = capability?.scale;
	return typeof scale === 'number' && Number.isFinite(scale) && scale > 0 ? scale : DEFAULT_UPSCALE_SCALE;
}

/** 结合超分开关与可选缩放宽度构造页面图片地址；高清页或未启用时保持原地址。 */
export function readerPageUrl(
	base: string,
	width: number,
	height: number,
	enabled: boolean,
	capability: UpscaleInfo | undefined,
	variantWidth?: number
): string {
	const upscale = shouldUpscalePage(enabled, capability, width, height);
	return pageUrl(base, { w: variantWidth, upscale });
}

/**
 * 当前屏幕可见页中，是否存在已开启超分且对应超分地址尚未完成加载（或回退）的页面。
 */
export function hasPendingUpscale(
	indices: readonly number[],
	isUpscaled: (index: number) => boolean,
	urlFor: (index: number) => string,
	settledUrls: ReadonlySet<string>
): boolean {
	for (const index of indices) {
		if (!isUpscaled(index)) continue;
		const url = urlFor(index);
		if (url && !settledUrls.has(url)) return true;
	}
	return false;
}
