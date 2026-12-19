import { error } from '@sveltejs/kit';
import {
	ApiError,
	archive,
	categories,
	categorySummary,
	pages,
	search,
	serverInfo,
	type Fetch,
	type UpscaleInfo
} from './api';

const UPSCALE_KEY = 'shuku.upscale';
let lastUpscale: UpscaleInfo | null | undefined;

/** Persist only what the reader needs to reconstruct cached image URLs after a cold start. */
export function rememberUpscale(info: UpscaleInfo | undefined): UpscaleInfo | null {
	lastUpscale = info ?? null;
	try {
		if (info?.enabled) {
			const { max_edge, scale } = info;
			localStorage.setItem(UPSCALE_KEY, JSON.stringify({ max_edge, scale }));
		} else {
			localStorage.removeItem(UPSCALE_KEY);
		}
	} catch {
		// Storage is optional; keep the in-memory capability for this tab.
	}
	return lastUpscale;
}

export function clearRememberedUpscale() {
	rememberUpscale(undefined);
}

function storedUpscale(): UpscaleInfo | null {
	try {
		const { max_edge, scale } = JSON.parse(localStorage.getItem(UPSCALE_KEY) ?? '{}');
		if (Number.isFinite(max_edge) && max_edge > 0 && Number.isFinite(scale) && scale > 0) {
			return { enabled: true, max_edge, scale };
		}
	} catch {
		// Missing or corrupt settings must not block offline reading.
	}
	return null;
}

/** 读取服务端超分能力；`/api/info` 不进离线缓存，断网或失败时绝不阻断阅读器打开。 */
export async function loadUpscale(fetch: Fetch): Promise<UpscaleInfo | null> {
	try {
		return rememberUpscale((await serverInfo(fetch)).upscale);
	} catch (cause) {
		console.warn('读取服务器信息失败', cause);
		return lastUpscale === undefined ? storedUpscale() : lastUpscale;
	}
}

export function parseId(raw: string): number {
	const id = Number(raw);
	if (!/^\d+$/.test(raw) || !Number.isSafeInteger(id) || id <= 0) error(404, '没有这本书');
	return id;
}

/** 详情页和阅读器共用数据，但各自决定旧 ID 和失踪书的跳转目标。 */
export function loadArchive(fetch: Fetch, id: number) {
	return orNotFound(Promise.all([archive(fetch, id), pages(fetch, id), categories(fetch)]));
}

/** 兼容旧服务端和旧缓存。分类请求失败时仍能单独显示新书数。 */
export async function loadLibraryCounts(fetch: Fetch) {
	const summary = await categorySummary(fetch).catch((error) => {
		console.warn('加载分类失败', error);
		return null;
	});
	const newCount = summary?.new_count ?? await search(fetch, {
		q: '', sort: 'title', filters: ['new'], limit: 1
	}).then(
		(result) => result.total,
		(error) => {
			console.warn('统计新书失败', error);
			return null;
		}
	);
	return { categories: summary?.categories ?? null, newCount, readingRevision: summary?.reading_revision };
}

/** 把接口的 404 转成 SvelteKit 的错误页，其他错误原样抛出。 */
export async function orNotFound<T>(request: Promise<T>): Promise<T> {
	try {
		return await request;
	} catch (cause) {
		if (cause instanceof ApiError && cause.status === 404) error(404, '没有这本书');
		throw cause;
	}
}
