export interface ScrubRect {
	left: number;
	top: number;
	width: number;
	height: number;
}

export interface ScrubOptions {
	rotated: boolean;
	rtl: boolean;
	pageCount: number;
}

function clampPage(page: number, pageCount: number): number {
	if (!Number.isFinite(pageCount) || pageCount <= 1) return 0;
	const last = Math.floor(pageCount) - 1;
	if (!Number.isFinite(page)) return 0;
	return Math.min(last, Math.max(0, Math.round(page)));
}

/**
 * Compute a 0-based page index from pointer coordinates over a scrubber track.
 * In 90° clockwise rotated mode (`.reader.rotated`), visual left→right runs along screen Y.
 */
export function scrubPageFromPoint(
	clientX: number,
	clientY: number,
	rect: ScrubRect,
	options: ScrubOptions
): number {
	if (!Number.isFinite(options.pageCount) || options.pageCount <= 1) return 0;
	const span = options.rotated ? rect.height : rect.width;
	if (!Number.isFinite(span) || span <= 0) return 0;
	const offset = options.rotated ? clientY - rect.top : clientX - rect.left;
	const raw = offset / span;
	const clamped = Number.isFinite(raw) ? Math.min(1, Math.max(0, raw)) : 0;
	const progress = options.rtl ? 1 - clamped : clamped;
	return Math.round(progress * (Math.floor(options.pageCount) - 1));
}

/** Progress fill percentage in [0, 100]: 0% at page 0, 100% at the last page (or single-page books). */
export function scrubProgressPercent(page: number, pageCount: number): number {
	if (!Number.isFinite(pageCount) || pageCount <= 1) return 100;
	const last = Math.floor(pageCount) - 1;
	return (clampPage(page, pageCount) / last) * 100;
}

/** Visual horizontal position in [0, 100] from the reader's left edge, honoring RTL. */
export function scrubVisualPercent(page: number, pageCount: number, rtl: boolean): number {
	if (!Number.isFinite(pageCount) || pageCount <= 1) return 50;
	const ratio = scrubProgressPercent(page, pageCount) / 100;
	return (rtl ? 1 - ratio : ratio) * 100;
}

/** Resolve keyboard slider navigation to a 0-based page index, or `null` if unhandled. */
export function scrubKeyTarget(
	key: string,
	current: number,
	pageCount: number,
	rtl: boolean
): number | null {
	if (!Number.isFinite(pageCount) || pageCount <= 1) return null;
	const last = Math.floor(pageCount) - 1;
	const base = clampPage(current, pageCount);
	const bigStep = Math.max(5, Math.round(last * 0.1));
	switch (key) {
		case 'ArrowLeft':
			return clampPage(base + (rtl ? 1 : -1), pageCount);
		case 'ArrowRight':
			return clampPage(base + (rtl ? -1 : 1), pageCount);
		case 'ArrowUp':
			return clampPage(base + 1, pageCount);
		case 'ArrowDown':
			return clampPage(base - 1, pageCount);
		case 'Home':
			return 0;
		case 'End':
			return last;
		case 'PageDown':
			return clampPage(base + bigStep, pageCount);
		case 'PageUp':
			return clampPage(base - bigStep, pageCount);
		default:
			return null;
	}
}
