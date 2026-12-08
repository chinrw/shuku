// 设备令牌和登录，接口见 docs/api.md 的“认证”一节。
import { OFFLINE_CACHES } from '../service-worker/routes';
import { ApiError } from './api';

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

/** 通知指定 Service Worker 执行 `'forget'` 并通过 MessageChannel 等待其清理完成。 */
async function notifyWorker(worker: Pick<ServiceWorker, 'postMessage'>): Promise<void> {
	if (typeof MessageChannel === 'undefined') {
		worker.postMessage('forget');
		return;
	}
	await new Promise<void>((resolve) => {
		const channel = new MessageChannel();
		const timer = setTimeout(() => {
			channel.port1.close();
			resolve();
		}, 200);
		channel.port1.onmessage = () => {
			clearTimeout(timer);
			channel.port1.close();
			resolve();
		};
		try {
			worker.postMessage('forget', [channel.port2]);
		} catch {
			clearTimeout(timer);
			channel.port1.close();
			worker.postMessage('forget');
			resolve();
		}
	});
}

/**
 * 清理这台设备上离线缓存的书库数据：
 * - 受 Service Worker 接管时通过消息通知其递增代次并清空缓存（等待其回执）；
 * - 未受接管时（例如 Shift-Reload 绕过 SW）先等待已激活 SW 处理 `'forget'`，避免其他标签页
 *   在途写入抢先重建缓存，再直接删除 `pages-v1`/`thumbnails-v1`/`api-v1` 兜底。
 */
export async function forgetOfflineData(): Promise<void> {
	const sw = typeof navigator !== 'undefined' ? navigator.serviceWorker : undefined;
	if (sw?.controller) {
		await notifyWorker(sw.controller);
		return;
	}
	if (sw?.getRegistration) {
		await sw
			.getRegistration()
			.then((reg) => (reg?.active ? notifyWorker(reg.active) : undefined))
			.catch(() => {});
	}
	if (typeof caches !== 'undefined') {
		await Promise.all(OFFLINE_CACHES.map((name) => caches.delete(name).catch(() => {})));
	}
}

/** 接口返回 401 时清掉离线缓存并转到登录页，登录后回到原来的地址。已经在登录页时不转。 */
export async function redirectToLogin(): Promise<void> {
	await forgetOfflineData();
	if (typeof location === 'undefined' || location.pathname === '/login') return;
	const next = location.pathname + location.search;
	location.assign(`/login?${new URLSearchParams({ next })}`);
}

async function call<T>(path: string, init?: RequestInit): Promise<T> {
	const response = await fetch(path, init);
	if (response.status === 401) await forgetOfflineData();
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
	await call<void>('/api/auth/session', { method: 'DELETE' });
	// 受 SW 接管时 DELETE 已在 SW 内等待 forget() 完成；绕过 SW 时需由页面直接清理缓存。
	if (typeof navigator === 'undefined' || !navigator.serviceWorker?.controller) {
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
