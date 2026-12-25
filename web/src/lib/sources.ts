import {
	ApiError,
	type ArchiveDetail,
	type ArchiveSourceRecord,
	type ArchiveSourceSnapshot,
	type SourceEvidenceKind,
	type SourceReviewAction,
	type SourceReviewFilter,
	type SourceRole,
	type SourceSite,
	type SourceStatus
} from './api';
import { httpUrl } from './url';

export const PLACEHOLDER_NO_EH = 'nogalleryinehentai';

export const SOURCE_ROLES: { value: SourceRole; label: string }[] = [
	{ value: 'current_version', label: '当前版本' },
	{ value: 'repacked_same_pages', label: '同页重打包' },
	{ value: 'other_translation', label: '其他译本' },
	{ value: 'revision_or_historical', label: '修订或历史版本' },
	{ value: 'unverified_lead', label: '待核实线索' }
];

export const SOURCE_SITES: { value: SourceSite; label: string }[] = [
	{ value: 'ehentai', label: 'E-Hentai' },
	{ value: '18comic', label: '18comic' },
	{ value: 'bangumi', label: 'Bangumi' },
	{ value: 'anilist', label: 'AniList' },
	{ value: 'nhentai', label: 'nHentai' },
	{ value: 'url', label: '其他 URL' }
];

export const SOURCE_REVIEW_FILTERS: {
	value: SourceReviewFilter;
	label: string;
	hint: string;
}[] = [
	{
		value: 'needs_review',
		label: '待审核',
		hint: '包含存在来源冲突、历史占位（nogalleryinehentai）、文件版本变动后需重新确认，或仍有未核实来源线索的归档。'
	},
	{
		value: 'conflicts',
		label: '冲突',
		hint: '存在未解决的多来源冲突、冲突 E-Hentai token、历史占位伴随线索或主来源文件版本过期的归档。'
	},
	{
		value: 'placeholders',
		label: '历史占位',
		hint: '旧 source_url 仍为 nogalleryinehentai 的归档。历史占位不是有效 URL，也不能证明没有外部来源。'
	},
	{
		value: 'multi_source',
		label: '多来源',
		hint: '存在两条及以上未拒绝来源记录的归档，可核对各条目与当前本地文件的关系角色。'
	},
	{
		value: 'unverified',
		label: '待核实',
		hint: '包含尚未人工核实的来源线索记录的归档。'
	},
	{
		value: 'stale',
		label: '版本过期',
		hint: '归档文件内容在来源确认后发生变化、需重新核对的归档。'
	},
	{
		value: 'confirmed',
		label: '已确认',
		hint: '至少有一条人工确认来源记录的归档。'
	},
	{
		value: 'rejected',
		label: '已拒绝',
		hint: '包含已拒绝候选中转记录的归档，可按需撤销拒绝恢复为待核实状态。'
	}
];

export function isPlaceholderSource(raw: string | null | undefined): boolean {
	return Boolean(raw && raw.trim().toLowerCase() === PLACEHOLDER_NO_EH);
}

export function roleLabel(role: SourceRole): string {
	return SOURCE_ROLES.find((item) => item.value === role)?.label ?? role;
}

export function statusLabel(status: SourceStatus): string {
	switch (status) {
		case 'confirmed':
			return '已确认';
		case 'rejected':
			return '已拒绝';
		case 'unverified':
			return '待核实';
	}
}

export function siteLabel(site: SourceSite): string {
	switch (site) {
		case 'ehentai':
			return 'E-Hentai';
		case '18comic':
			return '18comic';
		case 'bangumi':
			return 'Bangumi';
		case 'anilist':
			return 'AniList';
		case 'nhentai':
			return 'nHentai';
		case 'url':
			return 'URL';
	}
}

export function evidenceKindLabel(kind: SourceEvidenceKind): string {
	switch (kind) {
		case 'legacy_source_url':
			return '旧主来源字段';
		case 'tag_source':
			return 'source 标签';
		case 'tag_gid':
			return 'gid 标签';
		case 'tag_eh_gid':
			return 'eh_gid 标签';
		case 'lrr_import':
			return 'LRR 导入';
		case 'metadata_fetch':
			return '元数据拉取';
		case 'copy_merge':
			return '精确副本合并';
		case 'human_review':
			return '人工审核';
		case 'external_report':
			return '外部核验记录';
	}
}

export function conflictReasonLabel(reason: string): string {
	switch (reason) {
		case 'multiple_eh_gids':
			return '存在多个未确认的 E-Hentai GID';
		case 'conflicting_eh_tokens':
			return '同一 GID 存在冲突 token';
		case 'multiple_urls':
			return '存在多个未确认的来源地址';
		case 'mixed_url_and_eh_gid':
			return '来源 URL 与 E-Hentai GID 混杂且未确认';
		case 'multiple_current_same_site':
			return '同一站点存在多个当前版本来源';
		case 'placeholder_source_url':
			return '旧字段为历史占位（nogalleryinehentai）且存在来源线索';
		case 'unparseable_source_url':
			return '旧来源字段无法解析为有效 URL';
		case 'primary_revision_stale':
			return '文件版本在确认后发生变化，需重新确认';
		case 'unverified_sources_pending':
			return '仍有待核实的来源条目';
		default:
			return reason;
	}
}

export function skipReasonLabel(reason: string): string {
	switch (reason) {
		case 'placeholder_nogalleryinehentai':
			return '历史占位（nogalleryinehentai）';
		case 'invalid_source_url':
			return '无效的旧 source_url';
		case 'invalid_source_tag':
			return '无效的 source/gid 标签';
		case 'already_tracked':
			return '已纳入来源表';
		case 'preserved_reviewed_decision':
			return '保留已审核决定';
		case 'preserved_existing_primary':
			return '保留已有主来源';
		default:
			return reason;
	}
}

export function untouchedFieldLabel(field: string): string {
	switch (field) {
		case 'title':
			return '标题';
		case 'tags':
			return '标签';
		case 'progress':
			return '阅读进度';
		case 'categories':
			return '分类';
		case 'tankoubons':
			return '系列/单行本';
		case 'files':
			return '源文件';
		default:
			return field;
	}
}

/**
 * Only return a safe clickable HTTP(S) href. Placeholders (`nogalleryinehentai`),
 * bare numeric IDs (`12345`), single-label host tokens, and non-HTTP schemes are
 * never turned into clickable external links.
 */
export function safeSourceHref(url: string | null | undefined): string | null {
	if (!url) return null;
	const trimmed = url.trim();
	if (!trimmed || isPlaceholderSource(trimmed)) return null;
	if (/^https?:\/\//i.test(trimmed)) return httpUrl(trimmed);
	const hostPart = trimmed.split('/')[0] ?? '';
	if (!hostPart || hostPart.includes(':') || !hostPart.includes('.')) return null;
	return httpUrl(`https://${trimmed}`);
}

export function hasSourceAttention(
	snapshot: Pick<ArchiveSourceSnapshot, 'source_conflict' | 'source_placeholder' | 'sources'>
): boolean {
	if (snapshot.source_conflict || snapshot.source_placeholder) return true;
	return snapshot.sources.some(
		(record) =>
			record.stale_revision ||
			(record.status === 'unverified' && (record.role === 'unverified_lead' || !record.is_primary))
	);
}

/** Build an initial `ArchiveSourceSnapshot` from additive fields on `GET /api/archives/{id}`. */
export function snapshotFromDetail(book: ArchiveDetail): ArchiveSourceSnapshot | null {
	if (
		book.image_revision === undefined ||
		book.source_version === undefined ||
		book.source_records === undefined
	) {
		return null;
	}
	return {
		archive_id: book.id,
		title: book.title,
		path: book.path,
		page_count: book.page_count,
		file_size: book.file_size,
		missing: book.missing,
		rescan_required: book.rescan_required ?? false,
		image_revision: book.image_revision,
		source_version: book.source_version,
		source_url: book.source_url,
		source_placeholder: book.source_placeholder ?? null,
		primary_source_id: book.primary_source_id ?? null,
		source_conflict: book.source_conflict ?? false,
		conflict_reasons: book.conflict_reasons ?? [],
		sources: book.source_records
	};
}

const POSITIVE_INT = /^[1-9]\d*$/;

/**
 * Resolve manual "add source lead" form inputs (URL or site + external_id) into the
 * `url_or_gid` string accepted by `POST /api/archives/{id}/sources/review`.
 */
export function buildAddSourceTarget(input: {
	url: string;
	site: SourceSite;
	externalId: string;
}): { value: string } | { error: string } {
	const rawUrl = input.url.trim();
	const rawId = input.externalId.trim();
	if (rawUrl) {
		if (isPlaceholderSource(rawUrl)) {
			return { error: 'nogalleryinehentai 是历史占位，不能作为有效来源添加' };
		}
		return { value: rawUrl };
	}
	if (!rawId) {
		return { error: '请填写来源 URL，或选择站点并填写外部 ID' };
	}
	if (isPlaceholderSource(rawId)) {
		return { error: 'nogalleryinehentai 是历史占位，不能作为有效来源添加' };
	}
	switch (input.site) {
		case 'ehentai': {
			const stripped = rawId.replace(/^(?:eh_gid:|gid:)/i, '').trim();
			if (!POSITIVE_INT.test(stripped)) {
				return { error: 'E-Hentai 外部 ID 必须是正整数 GID（如 123456）' };
			}
			return { value: `gid:${stripped}` };
		}
		case '18comic':
			if (!POSITIVE_INT.test(rawId)) {
				return { error: '18comic 外部 ID 必须是正整数（如 123456）' };
			}
			return { value: `https://18comic.vip/album/${rawId}` };
		case 'bangumi':
			if (!POSITIVE_INT.test(rawId)) {
				return { error: 'Bangumi 条目 ID 必须是正整数' };
			}
			return { value: `https://bgm.tv/subject/${rawId}` };
		case 'anilist':
			if (!POSITIVE_INT.test(rawId)) {
				return { error: 'AniList 漫画 ID 必须是正整数' };
			}
			return { value: `https://anilist.co/manga/${rawId}` };
		case 'nhentai':
			if (!POSITIVE_INT.test(rawId)) {
				return { error: 'nHentai 画廊 ID 必须是正整数' };
			}
			return { value: `https://nhentai.net/g/${rawId}` };
		case 'url':
			return { error: '“其他 URL”类型请直接填写完整的 HTTP(S) 来源地址' };
	}
}

export function canRoleBePrimary(role: SourceRole): boolean {
	return role === 'current_version' || role === 'repacked_same_pages';
}

export function buildSetPrimaryAction(
	record: Pick<ArchiveSourceRecord, 'id' | 'role'>,
	selectedRole: SourceRole,
	note?: string
): SourceReviewAction {
	const role: SourceRole =
		selectedRole === 'repacked_same_pages' ? 'repacked_same_pages' : 'current_version';
	const cleanNote = note?.trim();
	return {
		type: 'update_source',
		source_id: record.id,
		role,
		status: 'confirmed',
		set_primary: true,
		...(cleanNote ? { note: cleanNote } : {})
	};
}

export function buildConfirmRoleAction(
	record: Pick<ArchiveSourceRecord, 'id' | 'role' | 'status' | 'is_primary'>,
	selectedRole: SourceRole,
	note?: string
): { action: SourceReviewAction } | { error: string } {
	const cleanNote = note?.trim();
	if (selectedRole === 'unverified_lead') {
		if (record.status === 'unverified' && record.role === 'unverified_lead' && !record.is_primary) {
			return { error: '确认关系时请先选择明确角色（不能保持“待核实线索”）' };
		}
		return {
			action: {
				type: 'update_source',
				source_id: record.id,
				role: 'unverified_lead',
				status: 'unverified',
				set_primary: false,
				...(cleanNote ? { note: cleanNote } : {})
			}
		};
	}
	return {
		action: {
			type: 'update_source',
			source_id: record.id,
			role: selectedRole,
			status: 'confirmed',
			...(canRoleBePrimary(selectedRole) ? {} : { set_primary: false }),
			...(cleanNote ? { note: cleanNote } : {})
		}
	};
}

export function buildRejectAction(sourceId: number, note?: string): SourceReviewAction {
	const cleanNote = note?.trim();
	return {
		type: 'update_source',
		source_id: sourceId,
		status: 'rejected',
		set_primary: false,
		...(cleanNote ? { note: cleanNote } : {})
	};
}

export function buildRestoreRejectedAction(sourceId: number, note?: string): SourceReviewAction {
	const cleanNote = note?.trim();
	return {
		type: 'update_source',
		source_id: sourceId,
		status: 'unverified',
		set_primary: false,
		...(cleanNote ? { note: cleanNote } : {})
	};
}

export function buildClearPrimaryAction(note?: string): SourceReviewAction {
	const cleanNote = note?.trim();
	return {
		type: 'clear_primary',
		...(cleanNote ? { note: cleanNote } : {})
	};
}

export function buildClearPlaceholderAction(note?: string): SourceReviewAction {
	const cleanNote = note?.trim();
	return {
		type: 'clear_placeholder',
		...(cleanNote ? { note: cleanNote } : {})
	};
}

export function isConflictError(cause: unknown): cause is ApiError {
	return cause instanceof ApiError && cause.status === 409;
}
