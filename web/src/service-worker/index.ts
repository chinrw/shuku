// Service Worker：缓存网页端自己的文件和最近读过的页面，离线时能打开书库和读过的书。
// 只在 HTTPS（例如 tailscale serve）或 localhost 下生效，局域网 HTTP 下浏览器不提供 Service Worker。
import { self } from '$app/service-worker';
import { immutable, assets } from '$app/manifest';
import { version } from '$app/env';
import { BoundedCache } from './bounded.ts';
import { DETAIL, isNoStore, OFFLINE_CACHES, OFFLINE_HEADER, route } from './routes.ts';

const SHELL = `shell-${version}`;
const SHELL_FILES = ['/index.html', ...[...immutable, ...assets].map(({ path }) => `/${path}`)];

const MiB = 1024 * 1024;

// 浏览器给每个网站的空间差别很大（iOS 上可能只有几百 MB 到几 GB），所以原图最多占配额的
// 四分之一，再封顶 1 GiB，按每页 1 到 3 MB 算大约能留十几本。
let quota: Promise<number> | null = null;
function share(fraction: number, max: number) {
	return async () => {
		// Safari 16 的 Worker 里有 storage 但没有 estimate。
		quota ??= (self.navigator.storage?.estimate?.() ?? Promise.resolve({ quota: undefined })).then(
			(estimate) => estimate.quota ?? Infinity,
			() => Infinity
		);
		return Math.min(max, (await quota) * fraction);
	};
}

// 名字带版本号是为了以后改格式时能整个丢掉；网页端升级时不清这几个缓存。
const pages = new BoundedCache(OFFLINE_CACHES[0], share(0.25, 1024 * MiB));
const thumbnails = new BoundedCache(OFFLINE_CACHES[1], share(0.05, 200 * MiB));
const api = new BoundedCache(OFFLINE_CACHES[2], share(0.02, 30 * MiB));
/** 持久化待清理标记缓存：若登出/401 清理失败后 SW 空闲重启，新进程凭此标记继续屏蔽旧缓存并重试清盘。 */
const PURGE_PENDING = 'shuku-purge-pending';
const KEPT = new Set<string>([SHELL, PURGE_PENDING, ...OFFLINE_CACHES]);

self.addEventListener('install', (event) => {
	event.waitUntil(
		(async () => {
			const cache = await caches.open(SHELL);
			// 绕过 HTTP 缓存，免得把旧的 index.html 当成新版本存进去。
			await cache.addAll(SHELL_FILES.map((path) => new Request(path, { cache: 'reload' })));
			await self.skipWaiting();
		})()
	);
});

self.addEventListener('activate', (event) => {
	event.waitUntil(
		(async () => {
			for (const name of await caches.keys()) if (!KEPT.has(name)) await caches.delete(name);
			await self.clients.claim();
		})()
	);
});

self.addEventListener('fetch', (event) => {
	const kind = route(event.request, self.location.origin);
	switch (kind) {
		case 'navigate':
			event.respondWith(navigate(event.request));
			break;
		case 'static':
			event.respondWith(shellFirst(event.request));
			break;
		case 'page':
			event.respondWith(cacheFirst(event, pages));
			break;
		case 'thumbnail':
			event.respondWith(cacheFirst(event, thumbnails));
			break;
		case 'api':
			event.respondWith(networkFirst(event, api));
			break;
		case 'progress':
			event.respondWith(reportProgress(event));
			break;
		case 'logout':
			event.respondWith(logout(event));
			break;
	}
});

// 退出登录或令牌失效（401）后，这台设备不该再能离线翻看书库，所以清掉缓存的接口结果和图片。
// 网页端自己的文件不含书库数据，留着。请求开始时记下代次，清掉之后才返回的旧请求不再写入。
let generation = 0;
let cleanedGeneration = 0;
type ProgressSnapshot = { page: number; client_time: number };
type RecordedProgress = { progress: ProgressSnapshot; manual: boolean };
// GET 在发出时入队，PUT 在收到确认响应头时入队。只保留尚未写完缓存的操作。
type Pending = { url: string; kind: 'read' | 'write'; stale?: 'progressOnly' | 'discard'; progress?: RecordedProgress };
const pending = new Set<Pending>();
const manualWrites = new Map<string, Promise<Response>>();
/** 最近一次缓存清理的完成信号与在途清理任务；清理失败时保持 `cleanedGeneration < generation` 及持久化标记。 */
let activePurge: Promise<void> | null = null;
let forgetting: Promise<void> = Promise.resolve();
let bootChecked = false;
let bootCheck: Promise<boolean> | null = null;

async function markPurgePending(): Promise<void> {
	try {
		const marker = await caches.open(PURGE_PENDING);
		await marker.put('/pending', new Response('1'));
	} catch {
		// 即使标记写入失败仍继续执行清盘，内存中的 cleanedGeneration < generation 仍保持屏蔽。
	}
}

async function hasPurgePending(): Promise<boolean> {
	if (typeof caches.has === 'function') return caches.has(PURGE_PENDING);
	return (await caches.keys()).includes(PURGE_PENDING);
}

async function checkBootPurge(): Promise<boolean> {
	if (bootChecked) return true;
	if (bootCheck) return bootCheck;
	const check = (async () => {
		const needsPurge = await hasPurgePending();
		bootChecked = true;
		if (needsPurge && cleanedGeneration >= generation) generation++;
		return true;
	})().catch((error) => {
		console.warn('检查待清理离线缓存标记失败', error);
		return false;
	});
	bootCheck = check;
	try {
		return await check;
	} finally {
		if (bootCheck === check) bootCheck = null;
	}
}

function runPurge(target: number): Promise<void> {
	const previous = activePurge;
	const work = (async () => {
		if (previous) await previous.catch(() => {});
		await markPurgePending();
		await Promise.all([pages, thumbnails, api].map((cache) => cache.clear()));
		if (target === generation) await caches.delete(PURGE_PENDING);
		bootChecked = true;
		if (target > cleanedGeneration) cleanedGeneration = target;
	})();
	const tracked = work.finally(() => {
		if (activePurge === tracked) activePurge = null;
	});
	activePurge = tracked;
	forgetting = tracked.catch(() => {});
	return tracked;
}

function forget(): Promise<void> {
	const target = ++generation;
	pending.clear();
	manualWrites.clear();
	return runPurge(target);
}

/** 供 logout / 401 使用：等待清理但不让本地 Cache Storage 异常吞掉服务端已返回的 204/401。 */
async function safeForget(): Promise<void> {
	try {
		await forget();
	} catch (error) {
		console.warn('清理离线缓存失败，将在后续请求重试', error);
	}
}

/** 若上次清理失败留有脏状态（含 SW 重启后的持久化标记），屏蔽旧缓存并重试清盘。 */
async function ensureClean(): Promise<boolean> {
	if (!(await checkBootPurge())) return false;
	if (cleanedGeneration >= generation) return true;
	try {
		if (activePurge) await activePurge;
		if (cleanedGeneration < generation) await runPurge(generation);
		return cleanedGeneration >= generation;
	} catch (error) {
		console.warn('重试清理离线缓存失败', error);
		return false;
	}
}

/**
 * 同一归档进度的新旧判定：翻页时间更新者胜；同时间戳下只有显式手动标记（`PUT /finished`，
 * 已按归档串行化）能覆盖，普通 `PUT /progress` 绝不覆盖同时间戳的手动标记或更新的详情。
 */
function supersedes(candidate: RecordedProgress, current?: ProgressSnapshot | null): boolean {
	if (!current) return true;
	if (candidate.progress.client_time !== current.client_time) {
		return candidate.progress.client_time > current.client_time;
	}
	return candidate.manual;
}

function applyProgress(archive: { page_count: number; progress: ProgressSnapshot | null }, change: RecordedProgress) {
	if (change.progress.page >= archive.page_count || !supersedes(change, archive.progress)) return false;
	archive.progress = change.progress;
	return true;
}

// 写接口和控制台的请求不经过这里，它们收到 401 时由网页端发来消息（`#lib/auth.ts`）。
self.addEventListener('message', (event) => {
	if (event.data !== 'forget') return;
	const port = event.ports?.[0];
	event.waitUntil(
		forget().then(
			() => port?.postMessage({ ok: true }),
			() => port?.postMessage({ ok: false })
		)
	);
});

async function forgetOnDenied(response: Response, started: number) {
	if (response.status !== 401) return;
	if (started === generation) await safeForget();
	else await forgetting;
}

async function logout(event: FetchEvent): Promise<Response> {
	const response = await fetch(event.request);
	// 等缓存清理完毕再向页面返回；即使本地清理抛错也必须保留并返回服务端原始 204。
	if (response.ok) await safeForget();
	return response;
}

// 只改已经缓存的归档详情。断网时 PUT 仍然失败，不会冒充已经写入服务端。
async function reportProgress(event: FetchEvent): Promise<Response> {
	const started = generation;
	const url = new URL(event.request.url);
	const detail = url.origin + url.pathname.slice(0, url.pathname.lastIndexOf('/'));
	if (!url.pathname.endsWith('/finished')) return sendProgress(event, detail, false, started);

	// 手动标记不改变 client_time，两次相反的标记回包无法按时间排序。
	// 只让同一本书的手动请求依次发出并更新缓存；其它书和普通翻页不等它。
	const previous = manualWrites.get(detail);
	const send = () => {
		if (generation !== started) throw new Error('会话已更换，未发送之前的读完标记');
		return sendProgress(event, detail, true, started);
	};
	const write = previous ? previous.then(send, send) : send();
	manualWrites.set(detail, write);
	try {
		return await write;
	} finally {
		if (manualWrites.get(detail) === write) manualWrites.delete(detail);
	}
}

async function sendProgress(event: FetchEvent, detail: string, manual: boolean, started: number): Promise<Response> {
	const response = await fetch(event.request);
	await forgetOnDenied(response, started);
	if (started === generation && okBasic(response)) {
		const write: Pending = { url: detail, kind: 'write' };
		pending.add(write);
		const current = () => generation === started && cleanedGeneration >= generation && !write.stale;
		const updated = response.clone().json().then(async ({ progress }) => {
			if (!progress || !(await ensureClean()) || !current()) return;
			const change = { progress, manual };
			// 只补发起在本次确认之前、可能尚未读到这笔写入的 GET。
			for (const read of pending) {
				if (read === write) break;
				if (read.kind === 'read' && read.url === detail && supersedes(change, read.progress?.progress)) {
					read.progress = change;
				}
			}
			return api.update(detail, current, async (cached) => {
				if (!cached) return;
				const archive = await cached.json();
				if (applyProgress(archive, change)) return Response.json(archive);
			});
		}).catch((error) => console.warn('未更新离线阅读位置', error))
			.finally(() => pending.delete(write));
		event.waitUntil(updated);
		if (manual) await updated;
	}
	return response;
}

/** 打开页面总是先问服务端，拿到最新的网页端；连不上时用缓存的 index.html，交给客户端路由。 */
async function navigate(request: Request): Promise<Response> {
	try {
		return await fetch(request);
	} catch (error) {
		const cached = await caches.match('/index.html', { cacheName: SHELL });
		if (cached) return cached;
		throw error;
	}
}

async function shellFirst(request: Request): Promise<Response> {
	return (await caches.match(request, { cacheName: SHELL })) ?? fetch(request);
}

function isUpscaleRequest(url: string): boolean {
	try {
		return new URL(url).searchParams.get('upscale') === '1';
	} catch {
		return false;
	}
}

const okBasic = (response: Response) => response.status === 200 && response.type === 'basic';
function storable(response: Response, url?: string): boolean {
	if (!okBasic(response) || isNoStore(response.headers.get('cache-control'))) return false;
	const upscaled = response.headers.get('x-shuku-upscaled')?.trim().toLowerCase();
	if (upscaled === 'skipped' || upscaled === 'fallback') return false;
	if (url && isUpscaleRequest(url) && upscaled !== '1') return false;
	return true;
}

function store(event: FetchEvent, cache: BoundedCache, started: number, response: Response) {
	const url = event.request.url;
	if (started !== generation || !storable(response, url)) return;
	// respondWith 会立即消费原响应，必须在异步检查之前分出缓存用的副本。
	const copy = response.clone();
	event.waitUntil(
		ensureClean()
			.then((clean) =>
				clean
					? cache.put(url, copy, () => generation === started && cleanedGeneration >= generation)
					: undefined
			)
			.catch((error) => console.warn('没能存进离线缓存', url, error))
	);
}

/** 图片地址带内容指纹，有缓存就直接用。 */
async function cacheFirst(event: FetchEvent, cache: BoundedCache): Promise<Response> {
	const started = generation;
	if (await ensureClean()) {
		const cached = await cache.match(event.request.url);
		if (cached && started === generation && cleanedGeneration >= generation) return cached;
	}
	// 阅读器翻走时会取消预取，`event.request` 带着它的 signal，取消会一直传到这里的请求。
	const response = await fetch(event.request);
	await forgetOnDenied(response, started);
	store(event, cache, started, response);
	return response;
}

// 发起顺序不代表服务端提交顺序。同址 200 只阻止先发的读回滚后发的读；
// 404/410 优先于所有在途响应，观察到删除之后重新发起的 GET 才能重建缓存。
function supersedePending(read: Pending, mode: 'delete' | 'replace' | 'merge') {
	for (const other of pending) {
		if (mode !== 'delete' && other === read) break;
		if (other.url !== read.url) continue;
		if (mode === 'merge' && other.kind === 'read') other.stale ??= 'progressOnly';
		else other.stale = 'discard';
	}
}

async function saveApiRead(cache: BoundedCache, read: Pending, response: Response, started: number) {
	if (started !== generation) return;
	const sameSession = () => generation === started && cleanedGeneration >= generation;
	if (response.status === 404 || response.status === 410) {
		supersedePending(read, 'delete');
		if (await ensureClean()) return cache.remove(read.url, sameSession);
		return;
	}
	if (!storable(response) || read.stale === 'discard') return;
	const copy = response.clone();
	if (!(await ensureClean()) || !sameSession()) return;
	// 在写队列里决定是否覆盖。已排在前面的操作仍能先写入其确认的进度。
	const takeTurn = (mergeProgress = false) => {
		if (!sameSession()) return false;
		if (read.stale) return mergeProgress && read.stale === 'progressOnly';
		supersedePending(read, mergeProgress ? 'merge' : 'replace');
		return true;
	};
	if (!DETAIL.test(new URL(read.url).pathname)) return cache.put(read.url, copy, takeTurn);
	const archive = await copy.json();
	// 即使没见过中途重扫为 0 页，也不能从旧缓存补回已清空的进度。
	const canMerge = archive.page_count !== 0 && archive.progress != null;
	if (archive.page_count === 0) archive.progress = null;
	else if (read.progress) applyProgress(archive, read.progress);
	if (!canMerge) return cache.put(read.url, Response.json(archive), takeTurn);
	return cache.update(read.url, () => takeTurn(true), async (cached) => {
		const previous = cached && (await cached.json());
		// 先发的请求可能读到更大的 client_time。仅在内容版本相同且两边进度都非空时取较新的位置，
		// 其余字段始终取后发 GET，旧请求不能撤销同时间戳的新标记。
		const target = read.stale ? previous : archive;
		const source = read.stale ? archive : previous;
		if (
			target?.progress && source?.progress &&
			target.cover_url === source.cover_url &&
			target.page_count === source.page_count &&
			applyProgress(target, { progress: source.progress, manual: false })
		) {
			return Response.json(target);
		}
		if (!read.stale) return Response.json(archive);
	});
}

/** JSON 先走网络，只在连不上时用上次的结果；服务端返回错误时照常返回错误。 */
async function networkFirst(event: FetchEvent, cache: BoundedCache): Promise<Response> {
	const started = generation;
	const read: Pending = { url: event.request.url, kind: 'read' };
	pending.add(read);
	try {
		const response = await fetch(event.request);
		await forgetOnDenied(response, started);
		event.waitUntil(saveApiRead(cache, read, response, started)
			.catch((error) => console.warn('未更新离线缓存', read.url, error))
			.finally(() => pending.delete(read)));
		return response;
	} catch (error) {
		pending.delete(read);
		if (started !== generation || !(await ensureClean())) throw error;
		const cached = await cache.matchAfterWrites(read.url);
		if (cached && started === generation && cleanedGeneration >= generation) {
			const headers = new Headers(cached.headers);
			headers.set(OFFLINE_HEADER, '1');
			return new Response(cached.body, {
				status: cached.status,
				statusText: cached.statusText,
				headers
			});
		}
		throw error;
	}
}
