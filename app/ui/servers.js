// 服务器列表的纯逻辑，不碰 DOM，`servers.test.js` 用 node --test 测。

/** @typedef {{ id: string, name: string, url: string, token: string | null, lastUrl: string | null }} Server */
/** @typedef {{ name: string, version: string, archives: number, require_token: boolean }} ServerInfo */

/**
 * 把用户填的地址整理成源（协议、主机和端口）。没写协议时按 http，局域网里直连的服务器都是 http。
 * @param {string} input
 * @returns {string}
 */
export function normalizeUrl(input) {
	const text = input.trim();
	if (!text) throw new Error('请填服务器地址');
	let url;
	try {
		url = new URL(/^[a-z][a-z0-9+.-]*:\/\//i.test(text) ? text : `http://${text}`);
	} catch {
		throw new Error('地址格式不对');
	}
	if (url.protocol !== 'http:' && url.protocol !== 'https:') {
		throw new Error('地址要以 http:// 或 https:// 开头');
	}
	return url.origin;
}

function splitHash(hash) {
	return hash.startsWith('#') ? hash.slice(1).split('&').filter(Boolean) : [];
}

function stripHashParam(hash, key) {
	const prefix = `${key}=`;
	const kept = splitHash(hash).filter((part) => !part.startsWith(prefix));
	return kept.length ? `#${kept.join('&')}` : '';
}

function readHashParam(hash, key) {
	const prefix = `${key}=`;
	const hit = splitHash(hash).find((part) => part.startsWith(prefix));
	if (!hit) return null;
	try {
		return decodeURIComponent(hit.slice(prefix.length)) || null;
	} catch {
		return null;
	}
}

/**
 * 把当前打开的服务器 ID 绑定到片段上下文，跨记录后退时仍能精准归属，且不污染查询串。
 * @param {string} href
 * @param {string} serverId
 * @returns {string}
 */
export function bindServerContext(href, serverId) {
	const url = new URL(href);
	const base = stripHashParam(url.hash, '_shuku_server').slice(1);
	const entry = `_shuku_server=${encodeURIComponent(serverId)}`;
	url.hash = base ? `${base}&${entry}` : entry;
	return url.href;
}

/**
 * 从回跳参数或页面片段读取显式绑定的服务器 ID。
 * @param {string | null} from
 * @param {string | null} [explicitServerId]
 * @returns {string | null}
 */
export function extractServerContext(from, explicitServerId = null) {
	if (explicitServerId) return explicitServerId;
	if (!from) return null;
	try {
		const page = new URL(from);
		return readHashParam(page.hash, '_shuku_server') ?? (page.searchParams.get('_shuku_server') || null);
	} catch {
		return null;
	}
}

/**
 * 按 ID 优先匹配同源服务器，避免同源多令牌记录混淆；`strict` 为真时只允许匹配显式绑定的 ID。
 * @param {Server[]} servers
 * @param {string} origin
 * @param {string | null} [preferredId]
 * @param {boolean} [strict]
 * @returns {Server | null}
 */
export function findServerByOrigin(servers, origin, preferredId, strict = false) {
	if (strict) {
		return preferredId ? servers.find((server) => server.id === preferredId && server.url === origin) || null : null;
	}
	return (
		(preferredId && servers.find((server) => server.id === preferredId && server.url === origin)) ||
		servers.find((server) => server.url === origin) ||
		null
	);
}

/**
 * Decode a URL pathname the same way SvelteKit routes it; return `null` when percent-encoding
 * is malformed so callers can reject invalid paths instead of bypassing route checks.
 * @param {string} pathname
 * @returns {string | null}
 */
function decodePathname(pathname) {
	try {
		return decodeURIComponent(pathname);
	} catch {
		return null;
	}
}

/**
 * Return true when a pathname points to the web reader (`/a/:id/read`), including percent-encoded
 * forms. Returns false for non-reader paths or malformed encodings (use `sanitizeLastUrl` to
 * reject malformed paths as well).
 * @param {string} pathname
 * @returns {boolean}
 */
export function isReaderPath(pathname) {
	const decoded = decodePathname(pathname);
	return decoded !== null && /^\/a\/[^/]+\/read\/?$/.test(decoded);
}

/**
 * Validate and normalize a saved `lastUrl` for `origin`, dropping cross-origin, malformed,
 * undecodable, or reader URLs and stripping internal handoff parameters.
 * @param {string | null | undefined} lastUrl
 * @param {string} origin
 * @returns {string | null}
 */
export function sanitizeLastUrl(lastUrl, origin) {
	if (!lastUrl) return null;
	let parsed;
	try {
		parsed = new URL(lastUrl);
	} catch {
		return null;
	}
	const decoded = decodePathname(parsed.pathname);
	if (parsed.origin !== origin || decoded === null || /^\/a\/[^/]+\/read\/?$/.test(decoded)) {
		return null;
	}
	if (parsed.searchParams.has('_shuku_open')) parsed.searchParams.delete('_shuku_open');
	parsed.hash = stripHashParam(parsed.hash, '_shuku_server');
	return parsed.href;
}

/**
 * 从服务器的网页端回到列表时，记下当时的页面，切回这个服务器时从这里继续。
 * @param {Server[]} servers
 * @param {string} from
 * @param {string | null} [preferredId]
 * @param {boolean} [strict]
 * @returns {{ servers: Server[], current: string | null }}
 */
export function rememberPage(servers, from, preferredId, strict = false) {
	let page;
	try {
		page = new URL(from);
	} catch {
		return { servers, current: null };
	}
	const boundId = readHashParam(page.hash, '_shuku_server') ?? (page.searchParams.get('_shuku_server') || null);
	const explicit = strict || boundId !== null;
	const targetId = strict ? preferredId : boundId ?? preferredId;
	const match = findServerByOrigin(servers, page.origin, targetId, explicit);
	if (!match) return { servers, current: null };
	const nextLastUrl = sanitizeLastUrl(page.href, match.url) ?? sanitizeLastUrl(match.lastUrl, match.url);
	return {
		servers: servers.map((server) => (server === match ? { ...server, lastUrl: nextLastUrl } : server)),
		current: match.id
	};
}

/**
 * Build a navigation target for a specific same-origin URL on `server` without mutating
 * `server.lastUrl` (used for both normal server opening and offline-return recovery).
 * @param {Server} server
 * @param {string} pageUrl
 * @param {number} [freshAt]
 * @returns {string}
 */
export function openUrlTarget(server, pageUrl, freshAt) {
	let parsed = null;
	try {
		const candidate = new URL(pageUrl);
		if (candidate.origin === server.url && decodePathname(candidate.pathname) !== null) {
			if (candidate.searchParams.has('_shuku_open')) candidate.searchParams.delete('_shuku_open');
			candidate.hash = stripHashParam(candidate.hash, '_shuku_server');
			parsed = candidate;
		}
	} catch {}
	const path = parsed ? parsed.pathname + parsed.search + parsed.hash : '/';
	const target = new URL(server.url + path);
	if (server.token) {
		target.pathname = '/login';
		target.search = new URLSearchParams({ next: path }).toString();
		target.hash = new URLSearchParams({ token: server.token }).toString();
	}
	// 只刷新入口 HTML；图片和带内容指纹的脚本继续用缓存。
	if (freshAt !== undefined) target.searchParams.set('_shuku_open', String(freshAt));
	return target.href;
}

/**
 * 打开服务器时要跳去的地址。有令牌时先经过登录页，令牌放在片段里，不发给服务器的日志；
 * 登录后回到上次的页面。
 * @param {Server} server
 * @param {number} [freshAt] Android 选服时绕过旧版服务器缓存的入口 HTML。
 * @returns {string}
 */
export function openTarget(server, freshAt) {
	const safeLast = sanitizeLastUrl(server.lastUrl, server.url);
	return openUrlTarget(server, safeLast ?? `${server.url}/`, freshAt);
}

/**
 * Parse persisted server entries safely, dropping corrupt JSON or malformed records
 * instead of crashing launcher startup.
 * @param {string | null | undefined} raw
 * @returns {Server[]}
 */
export function parseStoredServers(raw) {
	if (!raw) return [];
	let parsed;
	try {
		parsed = JSON.parse(raw);
	} catch {
		return [];
	}
	if (!Array.isArray(parsed)) return [];
	return parsed
		.filter(
			(item) =>
				item &&
				typeof item === 'object' &&
				typeof item.id === 'string' &&
				item.id.length > 0 &&
				typeof item.url === 'string' &&
				item.url.length > 0
		)
		.map((item) => ({
			id: item.id,
			name: typeof item.name === 'string' && item.name.trim() ? item.name : item.url,
			url: item.url,
			token: typeof item.token === 'string' && item.token ? item.token : null,
			lastUrl: sanitizeLastUrl(typeof item.lastUrl === 'string' ? item.lastUrl : null, item.url)
		}));
}

/**
 * @param {Server[]} servers
 * @param {Server} server
 * @returns {Server[]}
 */
export function upsert(servers, server) {
	return servers.some((item) => item.id === server.id)
		? servers.map((item) => (item.id === server.id ? server : item))
		: [...servers, server];
}

/** Number of distinct hue buckets defined for `.badge[data-tone]` in `style.css`. */
export const BADGE_TONE_COUNT = 12;

/**
 * Deterministic badge color bucket (`0..BADGE_TONE_COUNT - 1`) derived from the server name
 * so multiple servers are distinguishable without inline styles (blocked by strict CSP).
 * @param {string} name
 * @returns {number}
 */
export function serverBadgeTone(name) {
	let hash = 0x811c9dc5;
	for (const char of String(name ?? '').trim()) {
		hash ^= char.codePointAt(0);
		hash = Math.imul(hash, 0x01000193);
	}
	return (hash >>> 0) % BADGE_TONE_COUNT;
}

/**
 * 读 `/api/info`。服务器不在线或者不是 Shuku 时抛出错误，消息给人看。
 * @param {string} origin
 * @param {typeof fetch} [fetcher]
 * @param {(() => Promise<boolean>) | undefined} retryAfterPermission
 * @returns {Promise<ServerInfo>}
 */
export async function fetchInfo(origin, fetcher = fetch, retryAfterPermission) {
	const request = () => fetcher(`${origin}/api/info`, { signal: AbortSignal.timeout(5000) });
	let response;
	try {
		response = await request();
	} catch {
		if (!retryAfterPermission || !(await retryAfterPermission())) throw new Error('连不上这个地址');
		try {
			response = await request();
		} catch {
			throw new Error('连不上这个地址');
		}
	}
	if (!response.ok) throw new Error(`服务器返回 ${response.status}，可能不是 Shuku 或者版本太旧`);
	const info = await response.json().catch(() => null);
	if (!info || typeof info.name !== 'string' || typeof info.require_token !== 'boolean') {
		throw new Error('这个地址不是 Shuku 服务器');
	}
	return info;
}
