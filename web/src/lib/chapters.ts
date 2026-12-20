import type { ArchiveItem, SeriesUnit } from './api';
import { seriesEntryLabel } from './series';

export const CHAPTER_CHUNK_SIZE = 50;
export const CHAPTER_TOOLS_THRESHOLD = 12;
export const CHAPTER_COMPACT_THRESHOLD = 24;

export type ChapterSort = 'asc' | 'desc';
export type SeriesViewMode = 'covers' | 'compact';

export interface ChapterEntry<T extends Pick<ArchiveItem, 'id' | 'title'> = ArchiveItem> {
	item: T;
	/** Zero-based index in canonical ascending order. */
	index: number;
	/** One-based position in canonical ascending order. */
	ordinal: number;
	/** Display label with matching series prefix stripped. */
	label: string;
	/** Parsed chapter or volume number, or null for extras/unnumbered entries. */
	number: number | null;
	/** Canonical string form of `number` for prefix/contains matching. */
	numberText: string | null;
}

export interface ChapterChunk {
	index: number;
	/** Inclusive start index in the currently ordered list. */
	start: number;
	/** Exclusive end index in the currently ordered list. */
	end: number;
	/** One-based canonical ordinal of the first entry in this chunk. */
	from: number;
	/** One-based canonical ordinal of the last entry in this chunk. */
	to: number;
	/** Compact range pill label, e.g. `1–50`, `300–251`, or `51`. */
	label: string;
	firstLabel: string;
	lastLabel: string;
}

// Extra / side-story entries do not claim main chapter numbers so searching "1"
// prioritizes chapter 1 over "番外1" or "Extra 1".
const EXTRA_PREFIX =
	/^(?:番外[篇编編]?|特典|附[录錄]|外[传傳]|特[别別][篇编編]|extra|omake)(?:$|[\s._\-0-9(（\[【:：])/i;
const CJK_ORDINAL_UNIT = /第\s*0*(\d+(?:\.\d+)?)\s*[话話回卷巻册冊章集期]/;
const BARE_UNIT = /^0*(\d+(?:\.\d+)?)\s*[话話回卷巻册冊章集期](?:$|[\s._\-(（\[【:：])/;
const PREFIX_UNIT =
	/(?:^|[\s._\-\[(（【])(?:vol(?:ume)?|ch(?:apter)?|ep(?:isode)?|no\.?|#|v(?=\d))[\s._-]*0*(\d+(?:\.\d+)?)(?=$|[\s_\-\])）】:：/]|\.(?!\d)|[^\x00-\x7f])/i;
const LEADING_NUMBER = /^0*(\d+(?:\.\d+)?)(?=$|[\s_\-~～(（\[【:：]|\.(?!\d))/;
const TRAILING_NUMBER = /(?:^|[\s_\-#])0*(\d+(?:\.\d+)?)$/;

function normalizeDigits(text: string): string {
	return text
		.replace(/[０-９]/g, (ch) => String.fromCharCode(ch.charCodeAt(0) - 0xfee0))
		.replace(/．/g, '.');
}

function parseFinite(raw: string | undefined): number | null {
	if (!raw) return null;
	const value = Number(raw);
	return Number.isFinite(value) ? value : null;
}

/**
 * Parse a chapter or volume number from a display label (typically from `seriesEntryLabel`).
 * Handles `第0话`, `第12.5话`, `第237话`, `Vol. 3`, `Ch.120`, `032`, while returning `null`
 * for unnumbered entries and side-story extras like `番外` or `Extra 1`.
 */
export function parseChapterNumber(label: string): number | null {
	const text = normalizeDigits(label).trim();
	if (!text || EXTRA_PREFIX.test(text)) return null;

	for (const pattern of [CJK_ORDINAL_UNIT, BARE_UNIT, PREFIX_UNIT, LEADING_NUMBER, TRAILING_NUMBER]) {
		const match = pattern.exec(text);
		if (match) return parseFinite(match[1]);
	}
	return null;
}

/** Build canonical ascending chapter entries with parsed labels and numbers. */
export function buildChapterEntries<T extends Pick<ArchiveItem, 'id' | 'title'>>(
	seriesName: string,
	items: readonly T[]
): ChapterEntry<T>[] {
	return items.map((item, index) => {
		const label = seriesEntryLabel(seriesName, item.title);
		const number = parseChapterNumber(label);
		return {
			item,
			index,
			ordinal: index + 1,
			label,
			number,
			numberText: number === null ? null : String(number)
		};
	});
}

/** Return entries in ascending or descending display order without mutating input. */
export function orderChapterEntries<T extends Pick<ArchiveItem, 'id' | 'title'>>(
	entries: readonly ChapterEntry<T>[],
	sort: ChapterSort
): ChapterEntry<T>[] {
	return sort === 'asc' ? [...entries] : [...entries].reverse();
}

/**
 * Filter entries by a jump/search query.
 * - Numeric queries prioritize: exact chapter number, prefix on chapter number,
 *   contains on chapter number or label, then 1-based canonical ordinal fallback
 *   when no exact chapter number matched.
 * - Text queries filter case-insensitively across both label and full title.
 */
export function filterChapterEntries<T extends Pick<ArchiveItem, 'id' | 'title'>>(
	ordered: readonly ChapterEntry<T>[],
	rawQuery: string
): ChapterEntry<T>[] {
	const trimmed = rawQuery.trim();
	if (!trimmed) return [...ordered];

	const normalized = normalizeDigits(trimmed);

	// Partial decimal input while typing, e.g. "12.".
	if (/^\d+\.$/.test(normalized)) {
		const normalizedPrefix = `${Number(normalized.slice(0, -1))}.`;
		const prefix: ChapterEntry<T>[] = [];
		const contains: ChapterEntry<T>[] = [];
		for (const entry of ordered) {
			if (entry.numberText?.startsWith(normalizedPrefix)) {
				prefix.push(entry);
			} else if (entry.label.toLowerCase().includes(normalized)) {
				contains.push(entry);
			}
		}
		return [...prefix, ...contains];
	}

	// Numeric query: prioritize exact chapter number, then prefix, then contains, then 1-based ordinal fallback.
	if (/^\d+(?:\.\d+)?$/.test(normalized)) {
		const target = Number(normalized);
		const numStr = String(target);
		const rawLower = normalized.toLowerCase();
		const exact: ChapterEntry<T>[] = [];
		const prefix: ChapterEntry<T>[] = [];
		const contains: ChapterEntry<T>[] = [];

		for (const entry of ordered) {
			const labelNorm = normalizeDigits(entry.label).toLowerCase();
			if (entry.number !== null && entry.number === target) {
				exact.push(entry);
			} else if (
				(entry.numberText !== null && entry.numberText.startsWith(numStr)) ||
				(rawLower !== numStr && labelNorm.startsWith(rawLower))
			) {
				prefix.push(entry);
			} else if (
				(entry.numberText !== null && entry.numberText.includes(numStr)) ||
				labelNorm.includes(numStr) ||
				(rawLower !== numStr && labelNorm.includes(rawLower))
			) {
				contains.push(entry);
			}
		}

		const result = [...exact, ...prefix, ...contains];
		if (exact.length === 0 && Number.isInteger(target) && target >= 1) {
			const ordinalEntry = ordered.find((entry) => entry.ordinal === target);
			if (ordinalEntry && !result.includes(ordinalEntry)) result.push(ordinalEntry);
		}
		return result;
	}

	// Text query: case-insensitive search across label and full title.
	const needle = trimmed.toLowerCase();
	const normalizedNeedle = normalized.toLowerCase();
	const matches: ChapterEntry<T>[] = [];
	const seen = new Set<number>();

	for (const entry of ordered) {
		const labelLower = entry.label.toLowerCase();
		const titleLower = entry.item.title.toLowerCase();
		if (
			labelLower.includes(needle) ||
			titleLower.includes(needle) ||
			(normalizedNeedle !== needle &&
				(labelLower.includes(normalizedNeedle) || titleLower.includes(normalizedNeedle)))
		) {
			matches.push(entry);
			seen.add(entry.item.id);
		}
	}

	// Also allow formatted queries like "第1话" or "vol 3" to match zero-padded/punctuated equivalents.
	const parsedQueryNum = parseChapterNumber(normalized);
	if (parsedQueryNum !== null) {
		for (const entry of ordered) {
			if (entry.number === parsedQueryNum && !seen.has(entry.item.id)) {
				matches.push(entry);
				seen.add(entry.item.id);
			}
		}
	}

	return matches;
}

/** Resolve the immediate Enter-key jump target for a non-empty query. */
export function resolveJumpTarget<T extends Pick<ArchiveItem, 'id' | 'title'>>(
	ordered: readonly ChapterEntry<T>[],
	rawQuery: string
): ChapterEntry<T> | null {
	if (!rawQuery.trim()) return null;
	return filterChapterEntries(ordered, rawQuery)[0] ?? null;
}

/** Split ordered entries into fixed-size chunks with ordinal range labels (e.g. `1–50` or `300–251`). */
export function buildChapterChunks<T extends Pick<ArchiveItem, 'id' | 'title'>>(
	ordered: readonly ChapterEntry<T>[],
	chunkSize = CHAPTER_CHUNK_SIZE
): ChapterChunk[] {
	if (ordered.length === 0) return [];
	const size = Math.max(1, Math.floor(chunkSize));
	const chunks: ChapterChunk[] = [];
	for (let start = 0; start < ordered.length; start += size) {
		const end = Math.min(start + size, ordered.length);
		const first = ordered[start];
		const last = ordered[end - 1];
		const from = first.ordinal;
		const to = last.ordinal;
		chunks.push({
			index: chunks.length,
			start,
			end,
			from,
			to,
			label: from === to ? String(from) : `${from}–${to}`,
			firstLabel: first.label,
			lastLabel: last.label
		});
	}
	return chunks;
}

/** Return the chunk index containing `activeId`, or `-1` when absent. */
export function findActiveChunkIndex<T extends Pick<ArchiveItem, 'id' | 'title'>>(
	ordered: readonly ChapterEntry<T>[],
	activeId: number | null | undefined,
	chunkSize = CHAPTER_CHUNK_SIZE
): number {
	if (ordered.length === 0 || activeId == null) return -1;
	const pos = ordered.findIndex((entry) => entry.item.id === activeId);
	if (pos < 0) return -1;
	const size = Math.max(1, Math.floor(chunkSize));
	return Math.floor(pos / size);
}

/** Slice only the active chunk from the ordered list. */
export function sliceChapterChunk<T extends Pick<ArchiveItem, 'id' | 'title'>>(
	ordered: readonly ChapterEntry<T>[],
	chunks: readonly ChapterChunk[],
	chunkIndex: number
): ChapterEntry<T>[] {
	if (chunks.length === 0) return [];
	const clamped = Math.min(Math.max(chunkIndex, 0), chunks.length - 1);
	const chunk = chunks[clamped];
	return ordered.slice(chunk.start, chunk.end);
}

/** Series page defaults to compact grid only for chapter series with more than 24 entries. */
export function defaultSeriesView(unit: SeriesUnit | null | undefined, count: number): SeriesViewMode {
	return unit === 'chapter' && count > CHAPTER_COMPACT_THRESHOLD ? 'compact' : 'covers';
}
