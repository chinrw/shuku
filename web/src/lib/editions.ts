import type {
	ArchiveItem,
	EditionGroupBadge,
	EditionGroupDetail,
	EditionMember,
	Progress,
	SeriesRef
} from './api';
import { bytes } from './format';

export interface ReadableTarget {
	id: number;
	title: string;
	page_count: number;
	progress: Progress | null;
	cover_url: string;
}

export type EditionMutationEvent =
	| { kind: 'primary'; group: EditionGroupDetail | null; dissolved: boolean }
	| { kind: 'detached'; removedId: number; group: EditionGroupDetail | null; dissolved: boolean }
	| {
			kind: 'deleted';
			deletedId: number;
			nextId: number | null;
			dissolved: boolean;
			deletedCurrent: boolean;
	  };

const LANGUAGE_LABELS: Record<string, string> = {
	chinese: '中文',
	japanese: '日文',
	english: '英文',
	korean: '韩文',
	translated: '译版',
	rewrite: '改图',
	speechless: '无字',
	'text cleaned': '去字',
	raw: '生肉',
	russian: '俄文',
	spanish: '西班牙文',
	french: '法文',
	german: '德文',
	italian: '意大利文',
	portuguese: '葡萄牙文',
	thai: '泰文',
	vietnamese: '越南文',
	indonesian: '印尼文'
};

/** Return the active edition badge for a card only when edition grouping is enabled and count > 1. */
export function editionBadgeOf(
	item: Pick<ArchiveItem, 'editions'>,
	grouped: boolean
): EditionGroupBadge | null {
	return grouped && item.editions && item.editions.count > 1 ? item.editions : null;
}

/**
 * Pick the cover-click resume target for a library or Recent Reads card:
 * series resume takes precedence when series-grouped, then the edition group's
 * most recently read member, falling back to the representative archive itself.
 */
export function editionReadTarget(
	item: ArchiveItem,
	series: SeriesRef | null,
	editions: EditionGroupBadge | null
): ReadableTarget {
	if (series && item.resume) return item.resume;
	if (editions?.resume) return editions.resume;
	return item;
}

/** Map a normalized language tag value to concise Simplified Chinese display text. */
export function formatLanguage(language: string): string {
	const trimmed = language.trim();
	if (!trimmed) return '';
	return LANGUAGE_LABELS[trimmed.toLowerCase()] ?? trimmed;
}

/** Pick the primary display label for an edition row: explicit label -> languages -> title -> #id. */
export function memberDisplayLabel(
	member: Pick<EditionMember, 'id' | 'title' | 'label' | 'languages'>
): string {
	const explicit = member.label.trim();
	if (explicit) return explicit;
	const langs: string[] = [];
	for (const raw of member.languages) {
		const formatted = formatLanguage(raw);
		if (formatted && !langs.includes(formatted)) langs.push(formatted);
	}
	if (langs.length > 0) return langs.join(' · ');
	const title = member.title.trim();
	return title || `#${member.id}`;
}

/** Format compact metadata (pages, file size, live progress, missing status) for an edition row. */
export function formatEditionMeta(
	member: Pick<EditionMember, 'page_count' | 'file_size' | 'missing'>,
	progress: Progress | null
): string {
	const parts: string[] = [`${member.page_count} 页`];
	if (member.file_size > 0) parts.push(bytes(member.file_size));
	if (progress?.finished) {
		if (member.page_count > 0 && progress.page + 1 < member.page_count) {
			parts.push(`已读完 · 第 ${progress.page + 1} 页`);
		} else {
			parts.push('已读完');
		}
	} else if (progress && member.page_count > 0) {
		const page = Math.min(progress.page + 1, member.page_count);
		parts.push(`第 ${page}/${member.page_count} 页`);
	}
	if (member.missing) parts.push('文件缺失');
	return parts.join(' · ');
}

/**
 * Compute post-deletion selection for hosts (BookDrawer and /a/[id]):
 * keep currentId when deleting a sibling; when deleting the active edition,
 * prefer a surviving non-missing primary, then any surviving non-missing member,
 * then the first remaining member, or null if none survive.
 */
export function postDeleteSelection(
	editions: EditionGroupDetail,
	currentId: number,
	deletedId: number
): { nextId: number | null; dissolved: boolean; deletedCurrent: boolean } {
	const remaining = editions.members.filter((member) => member.id !== deletedId);
	const dissolved = remaining.length < 2;
	const deletedCurrent = currentId === deletedId;
	if (!deletedCurrent) {
		return { nextId: currentId, dissolved, deletedCurrent: false };
	}
	const survivor =
		remaining.find((member) => member.is_primary && !member.missing) ??
		remaining.find((member) => !member.missing) ??
		remaining[0] ??
		null;
	return { nextId: survivor?.id ?? null, dissolved, deletedCurrent: true };
}
