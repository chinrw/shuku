// 设备令牌和登录，接口见 docs/api.md 的“认证”一节。
import { OFFLINE_CACHES } from '../service-worker/routes';
import { ApiError } from './api';
import { broadcastCrossTab } from './crossTab';
import { forgetFinished } from './finished.svelte';
import { clearLibraryCache } from './libraryCache';
import { forgetMembers } from './membership.svelte';

export interface Device {
	id: number;
	name: string;
}

export interface AuthStatus {
	/** 网页端和 API 也需要令牌。 */
	require_token: boolean;
	/** 这台设备登录用的令牌；没登录时为 `null`。 */
	device: Device | null;
}

export interface DeviceToken extends Device {
	/** Unix 毫秒。 */
	created_at: number;
	last_used_at: number | null;
}

export type ForgetAck = 'ok' | 'failed' | 'timeout';

/** 通知指定 Service Worker 执行 `'forget'` 并通过 MessageChannel 区分成功/失败/超时。 */
async function notifyWorker(
	worker: Pick<ServiceWorker, 'postMessage'>,
	timeoutMs: number
): Promise<ForgetAck> {
	if (typeof MessageChannel === 'undefined') {
		try {
			worker.postMessage('forget');
		} catch {
			return 'failed';
		}
		return 'timeout';
	}
	return new Promise<ForgetAck>((resolve) => {
		const channel = new MessageChannel();
		const timer = setTimeout(() => {
			channel.port1.close();
			resolve('timeout');
		}, timeoutMs);
		channel.port1.onmessage = (event: MessageEvent) => {
			clearTimeout(timer);
			channel.port1.close();
			resolve(event.data?.ok === true ? 'ok' : 'failed');
		};
		try {
			worker.postMessage('forget', [channel.port2]);
		} catch {
			clearTimeout(timer);
			channel.port1.close();
			resolve('failed');
		}
	});
}

/**
 * 清理这台设备上离线缓存的书库数据与内存壳层缓存：
 * - 存在活跃 Service Worker（`controller` 或 Shift-Reload 下的 `reg.active`）时，活跃 Worker
 *   是唯一清理者，负责同步维护 `#sizes` 与脏标记重试；无论回执为 `'ok'`、`'failed'` 还是 `'timeout'`，
 *   页面侧绝不绕过活跃 Worker 直接调用 `caches.delete`，避免破坏其他标签页新写入的 `#sizes`；
 * - 仅在确认无任何活跃 Service Worker 时，由页面侧直接删除 `pages-v1`/`thumbnails-v1`/`api-v1`。
 */
export async function forgetOfflineData(timeoutMs = 1500): Promise<ForgetAck | 'direct'> {
	clearLibraryCache();
	forgetMembers();
	forgetFinished();
	const sw = typeof navigator !== 'undefined' ? navigator.serviceWorker : undefined;
	let worker: Pick<ServiceWorker, 'postMessage'> | null | undefined = sw?.controller;
	if (!worker && sw?.getRegistration) {
		worker = await sw
			.getRegistration()
			.then((reg) => reg?.active ?? null)
			.catch(() => null);
	}
	if (worker) {
		return notifyWorker(worker, timeoutMs);
	}
	if (typeof caches !== 'undefined') {
		await Promise.all(OFFLINE_CACHES.map((name) => caches.delete(name).catch(() => {})));
	}
	return 'direct';
}

let redirecting: Promise<void> | null = null;

/** 接口返回 401 时清掉离线缓存并转到登录页，登录后回到原来的地址。已经在登录页时不转。 */
export function redirectToLogin(): Promise<void> {
	if (redirecting) return redirecting;
	const work = (async () => {
		await forgetOfflineData();
		if (typeof location === 'undefined' || location.pathname === '/login') return;
		const next = location.pathname + location.search + location.hash;
		location.replace(`/login?${new URLSearchParams({ next })}`);
	})().finally(() => {
		if (redirecting === work) redirecting = null;
	});
	redirecting = work;
	return work;
}

async function call<T>(path: string, init?: RequestInit): Promise<T> {
	const response = await fetch(path, init);
	if (response.status === 401) await redirectToLogin();
	if (!response.ok) {
		const body = await response.json().catch(() => null);
		throw new ApiError(response.status, body?.error ?? response.statusText);
	}
	return response.status === 204 ? (undefined as T) : response.json();
}

const json = (method: string, body: unknown): RequestInit => ({
	method,
	headers: { 'content-type': 'application/json' },
	body: JSON.stringify(body)
});

export const authStatus = () => call<AuthStatus>('/api/auth');
export const setRequireToken = (require_token: boolean) =>
	call<{ require_token: boolean }>('/api/auth', json('PUT', { require_token }));
export const login = (token: string) =>
	call<{ device: Device }>('/api/auth/session', json('POST', { token }));
export async function logout(): Promise<void> {
	// 必须在发出 DELETE 之前记录是否受 SW 接管：若发出时未受控（即便在途被 clients.claim() 接管），
	// SW 未拦截本次 DELETE，返回后必须显式调用 forgetOfflineData() 通知当前活跃 SW 或直删缓存。
	const hadController =
		typeof navigator !== 'undefined' && Boolean(navigator.serviceWorker?.controller);
	await call<void>('/api/auth/session', { method: 'DELETE' });
	clearLibraryCache();
	forgetMembers();
	forgetFinished();
	broadcastCrossTab({ type: 'logout' });
	if (!hadController) {
		await forgetOfflineData();
	}
}
export const deviceTokens = async () =>
	(await call<{ tokens: DeviceToken[] }>('/api/admin/tokens')).tokens;
/** 返回的 `token` 只有这一次能看到。 */
export const createDeviceToken = (name: string) =>
	call<DeviceToken & { token: string }>('/api/admin/tokens', json('POST', { name }));
export const revokeDeviceToken = (id: number) =>
	call<void>(`/api/admin/tokens/${id}`, { method: 'DELETE' });
