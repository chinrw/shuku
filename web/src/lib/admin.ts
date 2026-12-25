// 控制台的接口，格式见仓库的 docs/api.md 的“控制台”一节。
import {
	jsonInit,
	request,
	send,
	type SourceMigrationPreview,
	type SourceReviewFilter,
	type SourceReviewPage,
	type SourceSite,
	type UpscaleMode
} from './api';

export interface ScanReport {
	added: number;
	updated: number;
	moved: number;
	unchanged: number;
	skipped: number;
	failed: number;
}

export interface HashReport {
	hashed: number;
	skipped: number;
	failed: number;
}

interface Task {
	running: boolean;
	/** Unix 毫秒。 */
	started_at: number | null;
	finished_at: number | null;
	total: number;
	error: string | null;
}

export interface ScanTask extends Task {
	processed: number;
	report: ScanReport;
	/** `broken` 是有坏页的本数，存在库里，不随扫描清空。 */
	issues: { failed: number; unreadable: number; missing: number; broken: number };
}

export interface HashTask extends Task {
	report: HashReport;
}

export interface Status {
	server: {
		version: string;
		started_at: number;
		content_dir: string;
		data_dir: string;
		web_dir: string;
		listen: string;
	};
	library: {
		archives: number;
		pages: number;
		bytes: number;
		hashed: number;
		lrr_imported: number;
		lrr_pending: number;
		with_progress: number;
		read_last_week: number;
		categories: number;
		tankoubons: number;
		tags: number;
		namespaces: number;
	};
	storage: {
		database_bytes: number;
		wal_bytes: number;
		cache_bytes: number;
		cache_files: number;
		upscale_cache_bytes: number;
		upscale_cache_files: number;
	};
	upscale?: {
		enabled: boolean;
		mode: UpscaleMode;
		configured_mode: UpscaleMode;
		concurrency: number;
		gpu_available: boolean;
		cpu_available: boolean;
		cpu_threads: number;
		model: string;
		max_edge: number;
	};
	snapshot: { built_at: number; archives: number; read_ms: number; build_ms: number };
	scan: ScanTask;
	hash: HashTask;
}

interface Listed<T> {
	total: number;
	items: T[];
}

export interface Issues {
	scanning: boolean;
	finished_at: number | null;
	failed: Listed<{ path: string; error: string }>;
	unreadable: Listed<{ path: string; error: string }>;
	missing: Listed<{ id: number; path: string; title: string | null }>;
	broken: Listed<{ id: number; path: string; title: string; pages: string[] }>;
}

export interface DuplicateFile {
	id: number;
	path: string;
	title: string;
	file_size: number;
}

export interface NamespaceCount {
	namespace: string;
	tags: number;
	uses: number;
}

export type LogLevel = 'info' | 'warn' | 'error';

export interface LogEntry {
	seq: number;
	time: number;
	level: LogLevel;
	message: string;
}

const call = <T>(path: string, init?: RequestInit) => request<T>(fetch, path, init);
const post = <T>(path: string, body?: unknown) =>
	call<T>(path, body === undefined ? { method: 'POST' } : jsonInit('POST', body));
const put = <T>(path: string, patch: unknown) => call<T>(path, jsonInit('PUT', patch));

/** 扫描设置，存在服务端数据库里，所有设备共用。 */
export interface ScanSettings {
	/** 监视书库目录，有变化时自动扫描。 */
	watch: boolean;
	scan_hidden: boolean;
	/** 0 表示不定时扫描。 */
	scan_interval_hours: number;
	/** 额外跳过的目录或文件名，可以用 `*`。 */
	extra_skip: string[];
	/** 内容目录下每个第一级文件夹是一部作品。 */
	series_from_top_dir: boolean;
}

/** 书库名、条漫判断、超分缓存上限、超分算力模式和允许的主机名。 */
export interface ServerSettings {
	/** 空字符串表示用默认的“书库”。 */
	name: string;
	detect_webtoons: boolean;
	allowed_hosts: string[];
	/** 本地 2x 超分缓存上限（MiB），0 表示不限制。 */
	upscale_cache_max_mb: number;
	/** 本地 2x 超分算力模式：gpu / cpu / hybrid。 */
	upscale_mode?: UpscaleMode;
}

export const status = () => call<Status>('/api/admin/status');
export const scanSettings = () => call<ScanSettings>('/api/admin/settings/scan');
export const updateScanSettings = (patch: Partial<ScanSettings>) =>
	put<ScanSettings>('/api/admin/settings/scan', patch);
export const serverSettings = () => call<ServerSettings>('/api/admin/settings/server');
export const updateServerSettings = (patch: Partial<ServerSettings>) =>
	put<ServerSettings>('/api/admin/settings/server', patch);
export interface DuplicateGroup {
	hash: string;
	pending?: boolean;
	files: DuplicateFile[];
}

export interface DuplicatesPage {
	total: number;
	version?: number;
	next_cursor?: string | null;
	more?: boolean;
	groups: DuplicateGroup[];
}

export const issues = () => call<Issues>('/api/admin/issues');
export const duplicates = (limit = 100, cursor?: string) => {
	const query = new URLSearchParams({ limit: String(limit) });
	if (cursor) query.set('cursor', cursor);
	return call<DuplicatesPage>(`/api/admin/duplicates?${query}`);
};
export const mergeDuplicates = (keep: number, others: number[], hash: string) =>
	post<{ id: number }>('/api/admin/duplicates/merge', { keep, others, hash });
export const namespaces = async () =>
	(await call<{ namespaces: NamespaceCount[] }>('/api/admin/namespaces')).namespaces;
/** `started_at` 标识服务端进程，序号每次启动从 1 开始。 */
export const logs = (level: LogLevel, after: number) =>
	call<{ entries: LogEntry[]; started_at: number }>(
		`/api/admin/logs?${new URLSearchParams({ level, after: String(after), limit: '1000' })}`
	);
export const startScan = () => post<{ started: boolean }>('/api/admin/scan');
export const startHash = () => post<{ started: boolean }>('/api/admin/hash');
export const refreshSnapshot = () => post<unknown>('/api/admin/refresh');
export const clearCache = () =>
	call<{ removed_files: number; removed_bytes: number }>('/api/admin/cache', { method: 'DELETE' });
/** 删除文件已经不在的记录，一次最多 1000 条。文件还在的和已经没有的分别列出，不删。 */
export const deleteMissing = (ids: number[]) =>
	post<{ deleted: number[]; present: number[]; not_found: number[] }>('/api/admin/missing/delete', { ids });
/** 标签改名，目标已经存在时合并。返回原来用到这个标签的本数。 */
export const renameTag = (from: string, to: string) =>
	post<{ archives: number }>('/api/admin/tags/rename', { from, to });

/** 元数据功能的设置。cookie 和令牌只写不读，读到的是有没有设置。 */
export interface MetadataSettings {
	replace_title: boolean;
	filename: { auto: boolean; trailing_tags: boolean; keep_all_captures: boolean; regex: string };
	comicinfo: { auto: boolean };
	ehentai: {
		auto: boolean;
		review: boolean;
		exhentai: boolean;
		language: string;
		use_thumbnail: boolean;
		search_gid: boolean;
		japanese_title: boolean;
		extra_tags: boolean;
		expunged: boolean;
		request_interval_secs: number;
		quota_window_minutes: number;
		quota_max_books: number;
		cookies_set: Record<CookieName, boolean>;
	};
	translation: { enabled: boolean; url: string; auto_update: boolean };
	bangumi: {
		auto: boolean;
		review: boolean;
		prefer_chinese: boolean;
		tag_limit: number;
		token_set: boolean;
	};
	anilist: {
		auto: boolean;
		review: boolean;
		title: 'romaji' | 'english' | 'native';
		native_names: boolean;
		min_tag_rank: number;
		spoilers: boolean;
	};
}

export type CookieName = 'ipb_member_id' | 'ipb_pass_hash' | 'star' | 'igneous';
export type OnlineProvider = 'ehentai' | 'bangumi' | 'anilist';

/** PUT 的补丁：只写要改的字段，cookie 和令牌写成空字符串表示清除。 */
export interface MetadataPatch {
	replace_title?: boolean;
	filename?: Partial<MetadataSettings['filename']>;
	comicinfo?: Partial<MetadataSettings['comicinfo']>;
	ehentai?: Partial<Omit<MetadataSettings['ehentai'], 'cookies_set'>> & {
		cookies?: Partial<Record<CookieName, string>>;
	};
	translation?: Partial<MetadataSettings['translation']>;
	bangumi?: Partial<Omit<MetadataSettings['bangumi'], 'token_set'>> & { token?: string };
	anilist?: Partial<MetadataSettings['anilist']>;
}

export interface ProviderQuota {
	used: number;
	limit: number;
	window_minutes: number;
	/** Unix 毫秒；达到窗口上限时非空，表示最早一条记录滑出窗口、可继续的时间。 */
	reset_at: number | null;
}

export interface ProviderStatus {
	auto: boolean;
	review: boolean;
	queued: number;
	candidates: number;
	current: number | null;
	done: number;
	failed: number;
	last_error: string | null;
	paused: string | null;
	/** Unix 毫秒；下一次允许发起 HTTP 请求的时间（仅在冷却中时非空）。 */
	cooldown_until?: number | null;
	quota?: ProviderQuota;
}

export interface TranslationStatus {
	enabled: boolean;
	url: string;
	auto_update: boolean;
	path: string;
	entries: number | null;
	/** Unix 毫秒；本地 db.text.json 的修改时间。 */
	updated_at: number | null;
	error: string | null;
	last_update_error: string | null;
}

export interface TranslationUpdateResult {
	updated: boolean;
	entries: number;
	size_bytes: number;
	updated_at: number | null;
	source_url: string;
}

export interface TranslationApplySample {
	from: string;
	to: string;
	count: number;
}

export interface TranslationApplyResult {
	dry_run: boolean;
	tags_matched: number;
	archives_affected: number;
	tags_merged: number;
	sample: TranslationApplySample[];
}

export interface MetadataStatus {
	providers: Record<OnlineProvider, ProviderStatus>;
	translation: TranslationStatus;
	cookies: boolean;
}

export const metadataSettings = () => call<MetadataSettings>('/api/admin/settings/metadata');
export const saveMetadataSettings = (patch: MetadataPatch) =>
	put<MetadataSettings>('/api/admin/settings/metadata', patch);
export const metadataStatus = () => call<MetadataStatus>('/api/admin/metadata');
export const updateTranslationDb = () =>
	post<TranslationUpdateResult>('/api/admin/metadata/translation/update');
export const applyTagTranslation = (dry_run = false) =>
	post<TranslationApplyResult>('/api/admin/metadata/translation/apply', { dry_run });
export const resumeMetadataQueue = async (provider: OnlineProvider) => {
	await send(fetch, `/api/admin/metadata/resume?provider=${provider}`, { method: 'POST' });
};
export const clearMetadataQueue = (provider: OnlineProvider) =>
	call<{ removed: number }>(`/api/metadata/queue?provider=${provider}`, { method: 'DELETE' });

export interface SourceReviewQueryOptions {
	site?: SourceSite | null;
	conflictReason?: string | null;
}

/** 控制台来源审核列表，按归档 ID 键集分页。 */
export const sourceReviews = (
	filter: SourceReviewFilter = 'needs_review',
	after = 0,
	limit = 50,
	options?: SourceReviewQueryOptions
) => {
	const query = new URLSearchParams({
		filter,
		after: String(after),
		limit: String(limit)
	});
	if (options?.site) query.set('site', options.site);
	if (options?.conflictReason) query.set('conflict_reason', options.conflictReason);
	return call<SourceReviewPage>(`/api/admin/sources/review?${query}`);
};

/** 只读来源迁移与冲突审计预览，不修改数据库。 */
export const sourceMigrationPreview = (limit = 50) =>
	call<SourceMigrationPreview>(
		`/api/admin/sources/migration-preview?${new URLSearchParams({ limit: String(limit) })}`
	);
