import { pageUrl, type UpscaleInfo } from './api';

export const DEFAULT_UPSCALE_SCALE = 2;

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
