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

/**
 * 按 ID 优先匹配同源服务器，避免同源多令牌记录混淆。
 * @param {Server[]} servers
 * @param {string} origin
 * @param {string | null} [preferredId]
 * @returns {Server | null}
 */
export function findServerByOrigin(servers, origin, preferredId) {
	return (
		(preferredId && servers.find((server) => server.id === preferredId && server.url === origin)) ||
		servers.find((server) => server.url === origin) ||
		null
	);
}

/**
 * 从服务器的网页端回到列表时，记下当时的页面，切回这个服务器时从这里继续。
 * @param {Server[]} servers
 * @param {string} from
 * @param {string | null} [preferredId]
 * @returns {{ servers: Server[], current: string | null }}
 */
export function rememberPage(servers, from, preferredId) {
	let page;
	try {
		page = new URL(from);
	} catch {
		return { servers, current: null };
	}
	const match = findServerByOrigin(servers, page.origin, preferredId);
	if (!match) return { servers, current: null };
	if (page.searchParams.has('_shuku_open')) page.searchParams.delete('_shuku_open');
	return {
		servers: servers.map((server) => (server === match ? { ...server, lastUrl: page.href } : server)),
		current: match.id
	};
}

/**
 * 打开服务器时要跳去的地址。有令牌时先经过登录页，令牌放在片段里，不发给服务器的日志；
 * 登录后回到上次的页面。
 * @param {Server} server
 * @param {number} [freshAt] Android 选服时绕过旧版服务器缓存的入口 HTML。
 * @returns {string}
 */
export function openTarget(server, freshAt) {
	const last = server.lastUrl ? new URL(server.lastUrl) : null;
	const path = last && last.origin === server.url ? last.pathname + last.search + last.hash : '/';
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
 * @param {Server[]} servers
 * @param {Server} server
 * @returns {Server[]}
 */
export function upsert(servers, server) {
	return servers.some((item) => item.id === server.id)
		? servers.map((item) => (item.id === server.id ? server : item))
		: [...servers, server];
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
