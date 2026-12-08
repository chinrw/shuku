// Service Worker：缓存网页端自己的文件和最近读过的页面，离线时能打开书库和读过的书。
// 只在 HTTPS（例如 tailscale serve）或 localhost 下生效，局域网 HTTP 下浏览器不提供 Service Worker。
import { self } from '$app/service-worker';
import { immutable, assets } from '$app/manifest';
import { version } from '$app/env';
import { BoundedCache } from './bounded.ts';
import { DETAIL, OFFLINE_CACHES, OFFLINE_HEADER, route } from './routes.ts';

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
const KEPT = new Set<string>([SHELL, ...OFFLINE_CACHES]);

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
let opSeq = 0;
// 只在 GET 尚未返回时记住交错的写入和删除，不让慢请求挡住其它读写。
type ProgressSnapshot = { client_time: number; [key: string]: unknown };
type RecordedProgress = { progress: ProgressSnapshot; manual: boolean; seq: number };
type PendingRead = { url: string; startedSeq: number; gone?: boolean; progress?: RecordedProgress };
const reads = new Set<PendingRead>();
const manualWrites = new Map<string, Promise<Response>>();
/** 记录每本归档最近一次本地 `PUT /finished` 完成与最近一次写入缓存的 GET 发起序号。 */
const manualDone = new Map<string, number>();
const latestReadSeq = new Map<string, number>();
/** 最近一次缓存清理的完成信号，确保同代并发 401 都等到清理完成才返回页面。 */
let forgetting: Promise<void> = Promise.resolve();
function forget(): Promise<void> {
	generation++;
	reads.clear();
	manualWrites.clear();
	manualDone.clear();
	latestReadSeq.clear();
	const work = Promise.all([pages, thumbnails, api].map((cache) => cache.clear())).then(() => {});
	forgetting = work.catch(() => {});
	return work;
}

/**
 * 同一归档进度的新旧判定：翻页时间更新者胜；同时间戳下只有显式手动标记（`PUT /finished`，
 * 已按归档串行化）能覆盖，普通 `PUT /progress` 绝不覆盖同时间戳的手动标记或更新的详情。
 */
function supersedes(candidate: RecordedProgress, current?: RecordedProgress): boolean {
	if (!current) return true;
	if (candidate.progress.client_time !== current.progress.client_time) {
		return candidate.progress.client_time > current.progress.client_time;
	}
	return candidate.manual;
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
	if (started === generation) await forget();
	else await forgetting;
}

async function logout(event: FetchEvent): Promise<Response> {
	const response = await fetch(event.request);
	// 等缓存清理完毕再向页面返回，避免返回后紧接着的请求命中旧会话缓存。
	if (response.ok) await forget();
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
	if (started === generation && storable(response)) {
		const completedSeq = ++opSeq;
		if (manual) manualDone.set(detail, completedSeq);
		// 仅对在本次写入完成之前就已发起（在途并发）的 GET 附加覆盖，完成后新发起的 GET 视为更新的服务端状态。
		const pending = [...reads].filter((read) => read.url === detail && read.startedSeq < completedSeq);
		const updated = response.clone().json().then(({ progress }) => {
			if (!progress) return;
			const incoming: RecordedProgress = { progress, manual, seq: completedSeq };
			return api.update(detail, () => generation === started, async (cached) => {
				const archive = cached && await cached.json();
				const cachedState: RecordedProgress | undefined = archive?.progress
					? { progress: archive.progress, manual: false, seq: 0 }
					: undefined;
				const useIncoming = supersedes(incoming, cachedState);
				const confirmed = useIncoming ? incoming : cachedState!;
				for (const read of pending) {
					if (supersedes(confirmed, read.progress)) read.progress = confirmed;
				}
				if (archive && useIncoming) return Response.json({ ...archive, progress });
			});
		}).catch((error) => console.warn('未更新离线阅读位置', error));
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

const storable = (response: Response) => response.status === 200 && response.type === 'basic';

function store(event: FetchEvent, cache: BoundedCache, started: number, response: Response) {
	if (!storable(response)) return;
	const url = event.request.url;
	event.waitUntil(
		cache
			.put(url, response.clone(), () => generation === started)
			.catch((error) => console.warn('没能存进离线缓存', url, error))
	);
}

/** 图片地址带内容指纹，有缓存就直接用。 */
async function cacheFirst(event: FetchEvent, cache: BoundedCache): Promise<Response> {
	const started = generation;
	const cached = await cache.match(event.request.url);
	if (cached && started === generation) return cached;
	// 阅读器翻走时会取消预取，`event.request` 带着它的 signal，取消会一直传到这里的请求。
	const response = await fetch(event.request);
	await forgetOnDenied(response, started);
	store(event, cache, started, response);
	return response;
}

async function saveApiRead(cache: BoundedCache, read: PendingRead, response: Response, started: number) {
	if (started !== generation) return;
	const current = () => generation === started && !read.gone;
	if (response.status === 404 || response.status === 410) {
		for (const other of reads) if (other.url === read.url) other.gone = true;
		manualDone.delete(read.url);
		latestReadSeq.delete(read.url);
		return cache.remove(read.url, () => generation === started);
	}
	if (!storable(response) || read.gone) return;
	if (!DETAIL.test(new URL(read.url).pathname)) return cache.put(read.url, response.clone(), current);
	// 先读完网络响应，再进本地写队列；一份详情下载得慢不妨碍其它书。
	const archive = await response.clone().json();
	await cache.update(read.url, current, async (cached) => {
		// 若已有晚于本请求发起的鲜活 GET 写入了最新详情，本条旧 GET 不可将其回滚。
		const lastRead = latestReadSeq.get(read.url) ?? 0;
		if (read.startedSeq < lastRead) return;
		latestReadSeq.set(read.url, read.startedSeq);
		const lastManual = manualDone.get(read.url);
		if (lastManual !== undefined && read.startedSeq > lastManual) manualDone.delete(read.url);

		const previous = cached && (await cached.json()).progress;
		if (previous && (!archive.progress || previous.client_time > archive.progress.client_time))
			archive.progress = previous;
		const base: RecordedProgress | undefined = archive.progress
			? { progress: archive.progress, manual: false, seq: 0 }
			: undefined;
		if (
			read.progress &&
			(!read.progress.manual || read.startedSeq < read.progress.seq) &&
			supersedes(read.progress, base)
		) {
			archive.progress = read.progress.progress;
		}
		return Response.json(archive);
	});
}

/** JSON 先走网络，只在连不上时用上次的结果；服务端返回错误时照常返回错误。 */
async function networkFirst(event: FetchEvent, cache: BoundedCache): Promise<Response> {
	const started = generation;
	const read: PendingRead = { url: event.request.url, startedSeq: ++opSeq };
	reads.add(read);
	try {
		const response = await fetch(event.request);
		await forgetOnDenied(response, started);
		event.waitUntil(saveApiRead(cache, read, response, started)
			.catch((error) => console.warn('未更新离线缓存', read.url, error))
			.finally(() => reads.delete(read)));
		return response;
	} catch (error) {
		reads.delete(read);
		if (started !== generation) throw error;
		const cached = await cache.matchAfterWrites(read.url);
		if (cached && started === generation) {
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
