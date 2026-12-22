// Service Worker 按请求的地址决定怎么处理，单独放在这里便于测试。

/**
 * - `navigate`：打开页面，先走网络，离线时用缓存的 index.html。
 * - `page`：原图（含转出的 JPEG），地址带内容指纹，命中缓存就不再请求。
 * - `thumbnail`：封面和页面缩略图，同上，单独一份容量。
 * - `api`：离线时打开书库和阅读器要用的 JSON，先走网络，失败时用上次的结果。
 * - `static`：网页端自己的文件，预缓存过的直接用缓存。
 * - `logout`：退出登录，成功后清掉缓存的书库数据。
 * - `null`：不经过 Service Worker。
 */
export type Route = 'navigate' | 'page' | 'thumbnail' | 'api' | 'static' | 'logout' | 'progress' | null;

const PAGE = /^\/api\/archives\/\d+\/pages\/\d+$/;
const THUMBNAIL = /^\/api\/archives\/\d+(?:\/pages\/\d+)?\/thumbnail$/;
export const DETAIL = /^\/api\/archives\/\d+$/;
/** 存放书库数据的离线缓存名称，登出或 401 时必须一并清空。 */
export const OFFLINE_CACHES = ['pages-v1', 'thumbnails-v1', 'api-v1'] as const;
/** SW 断网回退缓存响应的内部标记头，供页面区分离线旧数据与服务端新鲜响应。 */
export const OFFLINE_HEADER = 'x-shuku-offline';

// Only cache read endpoints used by the library, series page, and reader.
// Console routes, /api/editions*, /api/archives/:id/sources*, auth, server info,
// downloads, and write endpoints stay network-only so stale state is never served
// and writes are never swallowed offline.
const API = [
	/^\/api\/search$/,
	/^\/api\/recent$/,
	/^\/api\/categories$/,
	/^\/api\/saved-tags$/,
	/^\/api\/series\/\d+$/,
	DETAIL,
	/^\/api\/archives\/\d+\/pages$/,
	/^\/api\/archives\/\d+\/similar$/
];

/** 检查 `Cache-Control` 是否含 `no-store` 指令（例如超分降级回退响应，绝不写入离线缓存）。 */
export function isNoStore(cacheControl: string | null): boolean {
	if (!cacheControl) return false;
	return cacheControl
		.split(',')
		.some((part) => part.trim().split('=', 1)[0].trim().toLowerCase() === 'no-store');
}

export function route(
	request: { method: string; mode: string; url: string },
	origin: string
): Route {
	const url = new URL(request.url);
	if (url.origin !== origin) return null;
	if (request.method === 'DELETE' && url.pathname === '/api/auth/session') return 'logout';
	// 写入仍然只走网络；成功后用服务端确认的位置更新已有的离线详情。
	if (request.method === 'PUT' && /^\/api\/archives\/\d+\/(?:progress|finished)$/.test(url.pathname))
		return 'progress';
	if (request.method !== 'GET') return null;
	const path = url.pathname;
	if (path === '/api' || path.startsWith('/api/')) {
		// 图片地址的 `v` 是内容指纹，内容变了地址就变，所以可以一直用缓存。
		const versioned = url.searchParams.has('v');
		if (versioned && PAGE.test(path)) return 'page';
		if (versioned && THUMBNAIL.test(path)) return 'thumbnail';
		if (API.some((pattern) => pattern.test(path))) return 'api';
		return null;
	}
	return request.mode === 'navigate' ? 'navigate' : 'static';
}
