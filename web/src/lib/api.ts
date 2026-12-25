// 接口格式见仓库的 docs/api.md。
import { OFFLINE_HEADER } from '../service-worker/routes';
import { redirectToLogin } from './auth';
import { confirmMember, memberMark, reconcileMembers } from './membership.svelte';

export interface Progress {
	page: number;
	client_time: number;
	/** 读到过最后一页，之后重读到前面也保持为真。 */
	finished: boolean;
}

/** 合并连续翻页时，保留其间到过末页的时刻。 */
export type ProgressReport = Omit<Progress, 'finished'> & { last_page_time?: number };

export type SeriesUnit = 'volume' | 'chapter';

/** 最近阅读按系列合并时，最新一本已读完且有下一本时给出的续读目标。 */
export interface ResumeTarget {
	id: number;
	title: string;
	page_count: number;
	progress: Progress | null;
	cover_url: string;
}

/** Resume target for a folded edition group (most recently read visible member, or primary). */
export interface EditionResumeTarget {
	id: number;
	title: string;
	page_count: number;
	progress: Progress | null;
	cover_url: string;
}

/** Edition-group summary attached to ArchiveItem when the archive belongs to a visible group (>= 2 members). */
export interface EditionGroupBadge {
	group_id: number;
	count: number;
	primary_id: number;
	resume: EditionResumeTarget | null;
}

/** Member entry in EditionGroupDetail, ordered by (sort_order ASC, id ASC). */
export interface EditionMember {
	id: number;
	title: string;
	label: string;
	sort_order: number;
	is_primary: boolean;
	page_count: number;
	file_size: number;
	cover_url: string;
	image_revision: number;
	missing: boolean;
	deletable: boolean;
	progress: Progress | null;
	languages: string[];
	categories: number[];
	source_url: string | null;
}

/** Full parallel edition group payload returned by GET /api/editions/{id} and GET /api/archives/{id}. */
export interface EditionGroupDetail {
	group_id: number;
	primary_id: number;
	created_at: number;
	updated_at: number;
	members: EditionMember[];
}

export interface EditionRevisionExpectation {
	id: number;
	image_revision: number;
}

export interface CreateEditionGroupRequest {
	archive_ids: number[];
	primary_id?: number;
	labels?: Record<number, string>;
	expected_revisions?: EditionRevisionExpectation[];
}

export interface CreateEditionGroupResult {
	group: EditionGroupDetail;
	data_version: number;
}

export interface UpdateEditionGroupRequest {
	primary_id?: number;
	add_archive_ids?: number[];
	remove_archive_ids?: number[];
	labels?: Record<number, string>;
}

export interface UpdateEditionGroupResult {
	dissolved: boolean;
	group: EditionGroupDetail | null;
	data_version: number;
}

export interface DissolveEditionGroupResult {
	deleted: boolean;
	data_version: number;
}

export interface ArchiveItem {
	id: number;
	title: string;
	page_count: number;
	is_new: boolean;
	progress: Progress | null;
	cover_url: string;
	/** Unix 秒。 */
	date_added: number;
	source_url: string | null;
	tags: TagGroup[];
	/** 这本书所在的静态分类的 ID，书签按钮用。 */
	categories: number[];
	/** 所属系列，只有一本的系列不算。 */
	series: SeriesRef | null;
	/** 按系列合并的搜索与最近阅读中，续读目标归档与代表项不同时给出。 */
	resume?: ResumeTarget;
	/** Parallel edition-group summary badge; omitted for standalone books. */
	editions?: EditionGroupBadge;
}

export interface SeriesRef {
	id: number;
	name: string;
	volume: number;
	/** 系列一共几本。 */
	volumes: number;
	/** 明确为按卷或按话时给出，无依据或混杂时为 null。 */
	unit?: SeriesUnit | null;
}

/** 系列页：各归档按序号排列。 */
export interface Series {
	id: number;
	name: string;
	unit?: SeriesUnit | null;
	items: ArchiveItem[];
}

export interface SearchResult {
	reading_revision?: number;
	/** 仅在 Service Worker 断网回退时由客户端设置。 */
	offline?: boolean;
	total: number;
	next_after: number | null;
	degraded: boolean;
	items: ArchiveItem[];
}

export interface TagGroup {
	namespace: string;
	values: string[];
}

export type SourceSite = 'ehentai' | '18comic' | 'bangumi' | 'anilist' | 'nhentai' | 'url';
export type SourceKind = 'eh_gid' | 'url';
export type SourceRole =
	| 'current_version'
	| 'repacked_same_pages'
	| 'other_translation'
	| 'revision_or_historical'
	| 'unverified_lead';
export type SourceStatus = 'unverified' | 'confirmed' | 'rejected';
export type SourceEvidenceKind =
	| 'legacy_source_url'
	| 'tag_source'
	| 'tag_gid'
	| 'tag_eh_gid'
	| 'lrr_import'
	| 'metadata_fetch'
	| 'copy_merge'
	| 'human_review'
	| 'external_report';

export interface SourceEvidenceItem {
	id: number;
	kind: SourceEvidenceKind;
	/** Unix 毫秒。 */
	created_at: number;
	image_revision: number | null;
	related_archive_id: number | null;
	ref_label: string | null;
	summary: string | null;
}

export interface ArchiveSourceRecord {
	id: number;
	archive_id: number;
	site: SourceSite;
	kind: SourceKind;
	key: string;
	url: string | null;
	external_id: string | null;
	role: SourceRole;
	status: SourceStatus;
	is_primary: boolean;
	linked_image_revision: number | null;
	stale_revision: boolean;
	note: string;
	/** Unix 毫秒。 */
	created_at: number;
	/** Unix 毫秒。 */
	updated_at: number;
	/** Unix 毫秒。 */
	reviewed_at: number | null;
	evidence: SourceEvidenceItem[];
}

export interface ArchiveSourceSnapshot {
	archive_id: number;
	title: string;
	path: string;
	page_count: number;
	file_size: number;
	missing: boolean;
	rescan_required: boolean;
	image_revision: number;
	source_version: number;
	source_url: string | null;
	source_placeholder: string | null;
	primary_source_id: number | null;
	source_conflict: boolean;
	conflict_reasons: string[];
	sources: ArchiveSourceRecord[];
}

export type SourceReviewAction =
	| {
			type: 'add_source';
			url_or_gid: string;
			role?: SourceRole;
			status?: SourceStatus;
			set_primary?: boolean;
			demote_existing_primary_role?: SourceRole | null;
			demote_existing_primary_status?: SourceStatus | null;
			note?: string | null;
			evidence_kind?: SourceEvidenceKind | null;
			evidence_summary?: string | null;
			evidence_ref?: string | null;
			related_archive_id?: number | null;
	  }
	| {
			type: 'update_source';
			source_id: number;
			role?: SourceRole | null;
			status?: SourceStatus | null;
			set_primary?: boolean | null;
			demote_existing_primary_role?: SourceRole | null;
			demote_existing_primary_status?: SourceStatus | null;
			note?: string | null;
			evidence_summary?: string | null;
	  }
	| {
			type: 'clear_primary';
			demote_role?: SourceRole | null;
			note?: string | null;
	  }
	| {
			type: 'clear_placeholder';
			note?: string | null;
	  };

export interface SourceReviewRequest {
	expected_image_revision: number;
	expected_source_version: number;
	apply: boolean;
	action: SourceReviewAction;
}

export interface SourceReviewDiff {
	source_url_changed: boolean;
	old_source_url: string | null;
	new_source_url: string | null;
	primary_source_changed: boolean;
	old_primary_source_id: number | null;
	new_primary_source_id: number | null;
	changes: string[];
	untouched: string[];
}

export interface SourceReviewResult {
	applied: boolean;
	archive_id: number;
	image_revision: number;
	before: ArchiveSourceSnapshot;
	after: ArchiveSourceSnapshot;
	diff: SourceReviewDiff;
}

export type SourceReviewFilter =
	| 'needs_review'
	| 'conflicts'
	| 'placeholders'
	| 'multi_source'
	| 'unverified'
	| 'stale'
	| 'confirmed'
	| 'rejected';

export interface SourceReviewCounts {
	with_sources: number;
	multi_source: number;
	unverified_leads: number;
	confirmed: number;
	rejected: number;
	placeholders: number;
}

export interface SourceReviewPage {
	data_version: number;
	filter: SourceReviewFilter;
	site?: SourceSite | null;
	conflict_reason?: string | null;
	next_after: number | null;
	more: boolean;
	counts: SourceReviewCounts;
	items: ArchiveSourceSnapshot[];
}

export interface SourceMigrationSample {
	archive_id: number;
	title: string;
	source_placeholder: string | null;
	source_count: number;
	conflict_reasons: string[];
}

export interface SourceMigrationPreview {
	read_only: boolean;
	data_version: number;
	total_archives: number;
	with_primary_source: number;
	with_multiple_sources: number;
	with_placeholder_source: number;
	with_unverified_leads: number;
	with_confirmed_sources: number;
	with_rejected_sources: number;
	with_conflicts: number;
	missing_primary_with_leads: number;
	would_create_sources: number;
	skipped_reasons: Record<string, number>;
	conflict_samples: SourceMigrationSample[];
}

export interface ArchiveDetail extends Omit<ArchiveItem, 'series' | 'editions'> {
	/** 所属系列和前后两本的 ID，阅读器读完一本时接着打开下一本。 */
	series: {
		id: number;
		name: string;
		previous: number | null;
		next: number | null;
		unit?: SeriesUnit | null;
	} | null;
	/** Parallel edition group detail when this archive belongs to one, or null when standalone. */
	editions?: EditionGroupDetail | null;
	summary: string;
	file_size: number;
	/** 相对内容目录的路径。 */
	path: string;
	files?: { path: string; missing: boolean; deletable: boolean }[];
	/** 文件已经不在内容目录里，记录可以删除。 */
	missing: boolean;
	/** 归档标记为待重新扫描；旧服务端省略时视为 false。 */
	rescan_required?: boolean;
	/** 服务能写原文件所在的目录，可以连文件一起删除。书库只读挂载时为 false。 */
	deletable: boolean;
	image_revision?: number;
	source_version?: number;
	source_placeholder?: string | null;
	primary_source_id?: number | null;
	source_conflict?: boolean;
	conflict_reasons?: string[];
	source_records?: ArchiveSourceRecord[];
}

export interface PageInfo {
	width: number;
	height: number;
	/** 页面损坏（解码失败或 0 字节，服务端返回 422）；旧服务端省略时视为 false。 */
	broken?: boolean;
	/** 页面是动图（GIF、APNG、动画 WebP）；旧服务端省略时视为 false。 */
	animated?: boolean;
	url: string;
	/** 图片文件的字节数。 */
	size: number;
	/** 缩到 500 宽的 JPEG，详情页和阅读器详情面板里的页面缩略图用。 */
	thumbnail_url: string;
}

/** `ns:artist` 这类是按命名空间下的标签值排序。 */
export type Sort = 'title' | 'date' | 'pages' | `ns:${string}`;
export type Order = 'asc' | 'desc';

/** 书库页的快捷筛选，见 docs/api.md 的搜索接口。 */
export type Filter =
	| 'new'
	| 'unread'
	| 'reading'
	| 'finished'
	| 'untagged'
	| 'unfinished'
	| 'missing_source';

export interface Category {
	id: number;
	name: string;
	pinned: boolean;
	/** 动态分类的成员是一条搜索语句的结果。 */
	dynamic: boolean;
	count: number;
	/** 书签按钮对应的分类（LRR 的 Favorites）。 */
	bookmark: boolean;
	/** LRR 查重插件标记的疑似重复，只在控制台的问题页里列出。 */
	duplicates: boolean;
}

/** `tag` 是小写的完整标签名，例如 `artist:某某`。 */
export interface TagCount {
	tag: string;
	count: number;
}

export class ApiError extends Error {
	constructor(
		readonly status: number,
		message: string
	) {
		super(message);
	}
}

export type Fetch = typeof fetch;

export async function send(fetch: Fetch, path: string, init?: RequestInit): Promise<Response> {
	const response = await fetch(path, init);
	// 打开了“网页端也需要令牌”而这台设备没登录，或者令牌被吊销了。
	if (response.status === 401) await redirectToLogin();
	if (!response.ok) {
		// 服务端的错误统一是 {"error": "..."}；代理或网络层的错误可能不是 JSON。
		const body = await response.json().catch(() => null);
		throw new ApiError(response.status, body?.error ?? response.statusText);
	}
	return response;
}

export async function request<T>(fetch: Fetch, path: string, init?: RequestInit): Promise<T> {
	return (await send(fetch, path, init)).json();
}

export const jsonInit = (method: string, body: unknown, extra?: RequestInit): RequestInit => ({
	...extra,
	method,
	headers: { 'content-type': 'application/json', ...extra?.headers },
	body: JSON.stringify(body)
});

export async function search(
	fetch: Fetch,
	params: {
		q: string;
		sort: Sort;
		order?: Order | null;
		category?: number | null;
		/** 同时生效的快捷筛选。 */
		filters?: Filter[];
		/** 每个都要完整匹配的标签，书库筛选行上选中的收藏标签。 */
		tags?: string[];
		after?: number;
		/** 跳过前面这么多条，按页码翻页用。 */
		offset?: number;
		limit?: number;
		/** 同一系列只返回一卷，书库页每个系列一张卡。 */
		group?: 'series' | null;
		/** Fold parallel editions of the same work into one card (server defaults to true; sends false when ungrouped). */
		group_editions?: boolean;
	}
): Promise<SearchResult> {
	const query = new URLSearchParams({ q: params.q, sort: params.sort });
	if (params.order != null) query.set('order', params.order);
	if (params.category != null) query.set('category', String(params.category));
	if (params.filters?.length) query.set('filter', params.filters.join(','));
	for (const tag of params.tags ?? []) query.append('tag', tag);
	if (params.after !== undefined) query.set('after', String(params.after));
	if (params.offset) query.set('offset', String(params.offset));
	if (params.limit !== undefined) query.set('limit', String(params.limit));
	if (params.group != null) query.set('group', params.group);
	if (params.group_editions === false) query.set('group_editions', 'false');
	const response = await send(fetch, `/api/search?${query}`);
	const result: SearchResult = await response.json();
	if (response.headers.has(OFFLINE_HEADER)) result.offline = true;
	return result;
}

export type UpscaleMode = 'gpu' | 'cpu' | 'hybrid';

export interface UpscaleInfo {
	enabled: boolean;
	scale: number;
	max_edge: number;
	mode?: UpscaleMode;
	concurrency?: number;
	gpu_available?: boolean;
	cpu_available?: boolean;
}

/** 不需要令牌的服务器信息。 */
export interface ServerInfo {
	/** 控制台设置的书库名，没设置时是“书库”。 */
	name: string;
	version: string;
	archives: number;
	require_token: boolean;
	/** 服务端按需超分能力；旧服务端省略时视为未启用。 */
	upscale?: UpscaleInfo;
}

export function serverInfo(fetch: Fetch): Promise<ServerInfo> {
	return request(fetch, '/api/info');
}

export function series(fetch: Fetch, id: number): Promise<Series> {
	return request(fetch, `/api/series/${id}`);
}

/** 书库页的分类和全库新书数。旧服务器和旧离线缓存只有分类。 */
export function categorySummary(fetch: Fetch) {
	return request<{ categories: Category[]; new_count?: number; reading_revision?: number }>(fetch, '/api/categories');
}

export async function categories(fetch: Fetch): Promise<Category[]> {
	return (await categorySummary(fetch)).categories;
}

/** 新建分类，`search` 为空是静态分类。 */
export function createCategory(name: string, search = '', pinned?: boolean): Promise<{ id: number }> {
	return request(fetch, '/api/categories', jsonInit('POST', { name, search, pinned }));
}

/** 删除分类，书本身不动。 */
export async function deleteCategory(id: number) {
	await send(fetch, `/api/categories/${id}`, { method: 'DELETE' });
}

/** 收藏的标签，所有设备共用，按收藏的先后排列。 */
export async function savedTags(fetch: Fetch): Promise<string[]> {
	return (await request<{ tags: string[] }>(fetch, '/api/saved-tags')).tags;
}

/** 收藏或取消收藏一个标签，返回改完的整个列表。 */
export async function setSavedTag(tag: string, saved: boolean): Promise<string[]> {
	const body = await request<{ tags: string[] }>(
		fetch,
		'/api/saved-tags',
		jsonInit(saved ? 'PUT' : 'DELETE', { tag })
	);
	return body.tags;
}

/** 把归档加进静态分类或移出；写成功后推进本地对账版本，防写前在途旧详情撤销改动。 */
export async function setCategoryMember(category: number, archive: number, member: boolean) {
	await send(fetch, `/api/categories/${category}/archives/${archive}`, {
		method: member ? 'PUT' : 'DELETE'
	});
	confirmMember(archive, category, member);
}

/** 搜索结果里随机的一本，没有结果时返回 `null`。 */
export async function random(params: {
	q: string;
	category: number | null;
	filters: Filter[];
	tags: string[];
}): Promise<number | null> {
	const query = new URLSearchParams({ q: params.q });
	if (params.category !== null) query.set('category', String(params.category));
	if (params.filters.length) query.set('filter', params.filters.join(','));
	for (const tag of params.tags) query.append('tag', tag);
	try {
		return (await request<{ id: number }>(fetch, `/api/random?${query}`)).id;
	} catch (error) {
		if (error instanceof ApiError && error.status === 404) return null;
		throw error;
	}
}

export type MetadataProvider = 'filename' | 'comicinfo' | 'ehentai' | 'bangumi' | 'anilist';

/** 一次元数据查找写入的内容：替换后的标题（不替换时为空）、加上的标签和新记下的来源。 */
export interface FoundMetadata {
	title: string | null;
	summary: string | null;
	tags: { namespace: string; value: string }[];
	source_url: string | null;
}

/** 对一本书运行一个元数据功能并写入。`url` 只对在线来源有效，指定画廊或条目不再搜索。 */
export function fetchMetadata(
	archive: number,
	provider: MetadataProvider,
	url?: string
): Promise<FoundMetadata> {
	return request(
		fetch,
		`/api/archives/${archive}/metadata`,
		jsonInit('POST', url ? { provider, url } : { provider })
	);
}

/** 批量操作要改的书：一串 ID，或者和搜索相同的条件选出的全部结果。 */
export type BatchSelection =
	| { ids: number[] }
	| { search: { q: string; category: number | null; filters: Filter[]; tags: string[] } };

export interface BatchChange {
	add_tags?: string[];
	remove_tags?: string[];
	add_to_category?: number;
	remove_from_category?: number;
	/** 标记读完（true）或取消（false）。 */
	finished?: boolean;
}

/** 一批在一个事务里改完，返回改了几本。 */
export async function batch(selection: BatchSelection, change: BatchChange): Promise<number> {
	const target =
		'ids' in selection
			? selection
			: {
					search: {
						q: selection.search.q,
						category: selection.search.category ?? undefined,
						filter: selection.search.filters.join(','),
						tags: selection.search.tags
					}
				};
	const result = await request<{ archives: number }>(
		fetch,
		'/api/batch',
		jsonInit('POST', { ...target, ...change })
	);
	return result.archives;
}

/** 手动标记读完或取消，返回服务端现在的进度；取消时书没有进度就是 null。 */
export async function setFinished(id: number, finished: boolean): Promise<Progress | null> {
	const result = await request<{ progress: Progress | null }>(
		fetch,
		`/api/archives/${id}/finished`,
		jsonInit('PUT', { finished })
	);
	return result.progress;
}

const limitQuery = (limit?: number) =>
	limit === undefined ? '' : `?${new URLSearchParams({ limit: String(limit) })}`;

/** 最近读过的归档，按翻页时间从新到旧；`group: 'series'` 时按系列合并为作品入口，`groupEditions: false` 时展开版本组。 */
export function recent(
	fetch: Fetch,
	limit?: number,
	group?: 'series' | null,
	groupEditions?: boolean
) {
	const query = new URLSearchParams();
	if (limit !== undefined) query.set('limit', String(limit));
	if (group != null) query.set('group', group);
	if (groupEditions === false) query.set('group_editions', 'false');
	const suffix = query.size ? `?${query}` : '';
	return request<{ items: ArchiveItem[]; reading_revision?: number }>(fetch, `/api/recent${suffix}`);
}

/** 按标签和这本最相似的书，最相似的在前；不含同一系列的其他卷。 */
export async function similar(fetch: Fetch, id: number, limit?: number): Promise<ArchiveItem[]> {
	return (await request<{ items: ArchiveItem[] }>(fetch, `/api/archives/${id}/similar${limitQuery(limit)}`))
		.items;
}

export async function suggestTags(
	prefix: string,
	signal: AbortSignal,
	limit?: number
): Promise<TagCount[]> {
	const query = new URLSearchParams({ prefix });
	if (limit !== undefined) query.set('limit', String(limit));
	return (await request<{ tags: TagCount[] }>(fetch, `/api/tags?${query}`, { signal })).tags;
}

export async function archive(fetch: Fetch, id: number): Promise<ArchiveDetail> {
	const mark = memberMark();
	const response = await send(fetch, `/api/archives/${id}`);
	const detail: ArchiveDetail = await response.json();
	// 仅用来自服务端的新鲜详情对账，跳过 SW 断网回退的离线缓存响应。
	if (!response.headers.has(OFFLINE_HEADER)) {
		reconcileMembers(detail.id, detail.categories, mark);
		if (detail.id !== id) reconcileMembers(id, detail.categories, mark);
	}
	return detail;
}

export interface PageList {
	pages: PageInfo[];
	/** 服务端按页面宽高比判断这本是条漫；服务端关掉判断时总是 false。 */
	webtoon: boolean;
}

export function pages(fetch: Fetch, id: number): Promise<PageList> {
	return request(fetch, `/api/archives/${id}/pages`);
}

export interface PageUrlOptions {
	w?: number;
	upscale?: boolean;
}

/** 在服务端返回的页面图片地址（通常带 `?v=`）上按需追加缩放宽度或超分参数；均未开启时原样返回。 */
export function pageUrl(base: string, options: PageUrlOptions = {}): string {
	const { w, upscale } = options;
	const hasW = w !== undefined && Number.isSafeInteger(w) && w > 0;
	if (!hasW && !upscale) return base;
	const hashIndex = base.indexOf('#');
	const beforeHash = hashIndex === -1 ? base : base.slice(0, hashIndex);
	const hash = hashIndex === -1 ? '' : base.slice(hashIndex);
	const queryIndex = beforeHash.indexOf('?');
	const path = queryIndex === -1 ? beforeHash : beforeHash.slice(0, queryIndex);
	const query = new URLSearchParams(queryIndex === -1 ? '' : beforeHash.slice(queryIndex + 1));
	if (hasW) query.set('w', String(w));
	if (upscale) query.set('upscale', '1');
	const suffix = query.size ? `?${query}` : '';
	return `${path}${suffix}${hash}`;
}

/** 原始归档文件，响应带 `Content-Disposition: attachment`。 */
export function downloadUrl(id: number): string {
	return `/api/archives/${id}/file`;
}

export function putProgress(
	id: number,
	progress: ProgressReport,
	options: { keepalive?: boolean } = {}
): Promise<{ accepted: boolean; progress: Progress }> {
	return request(fetch, `/api/archives/${id}/progress`, jsonInit('PUT', progress, { keepalive: options.keepalive }));
}

/** 改标题、简介、来源或标签，省略的字段不变。`source_url` 为空字符串时清除来源。 */
export interface ArchiveEdit {
	title?: string;
	summary?: string;
	source_url?: string;
	/** 整体替换，写法是 `命名空间:值`。 */
	tags?: string[];
}

export async function editArchive(id: number, edit: ArchiveEdit): Promise<ArchiveDetail> {
	const mark = memberMark();
	const detail = await request<ArchiveDetail>(fetch, `/api/archives/${id}`, jsonInit('PATCH', edit));
	reconcileMembers(detail.id, detail.categories, mark);
	return detail;
}

/** 读取单本归档的完整多来源快照、证据与冲突诊断。 */
export function archiveSources(fetch: Fetch, id: number): Promise<ArchiveSourceSnapshot> {
	return request(fetch, `/api/archives/${id}/sources`);
}

/** 预览（apply: false）或事务性写入（apply: true）单本归档的来源审核操作。 */
export function reviewArchiveSources(
	id: number,
	req: SourceReviewRequest
): Promise<SourceReviewResult> {
	return request(fetch, `/api/archives/${id}/sources/review`, jsonInit('POST', req));
}

/** 删除文件已经不在的记录，文件还在时服务端返回 409。`file` 为真时连原文件一起删除，
 * 书库只读时服务端返回 409。 */
export async function deleteArchive(id: number, { file = false, path }: { file?: boolean; path?: string } = {}) {
	const query = new URLSearchParams();
	if (file) query.set('file', 'true');
	if (path !== undefined) query.set('path', path);
	await send(fetch, `/api/archives/${id}${query.size ? `?${query}` : ''}`, { method: 'DELETE' });
}

/** Fetch a parallel edition group by ID. */
export function editionGroup(fetch: Fetch, groupId: number): Promise<EditionGroupDetail> {
	return request(fetch, `/api/editions/${groupId}`);
}

/** Create an edition group or merge existing groups touched by archive_ids. */
export function createEditionGroup(
	fetch: Fetch,
	body: CreateEditionGroupRequest
): Promise<CreateEditionGroupResult> {
	return request(fetch, '/api/editions', jsonInit('POST', body));
}

/** Update an edition group's primary member, membership, or labels. */
export function updateEditionGroup(
	fetch: Fetch,
	groupId: number,
	body: UpdateEditionGroupRequest
): Promise<UpdateEditionGroupResult> {
	return request(fetch, `/api/editions/${groupId}`, jsonInit('PATCH', body));
}

/** Dissolve an edition group without deleting any archive records or files. */
export function dissolveEditionGroup(
	fetch: Fetch,
	groupId: number
): Promise<DissolveEditionGroupResult> {
	return request(fetch, `/api/editions/${groupId}`, { method: 'DELETE' });
}
