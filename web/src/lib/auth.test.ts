import { afterEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from './api';
import { deviceTokens, login, redirectToLogin } from './auth';

afterEach(() => {
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

describe('auth 401 redirect deduplication and call() handling', () => {
	it('deduplicates concurrent redirectToLogin() calls, preserves hash, and purges SW once', async () => {
		const swGate = Promise.withResolvers<void>();
		const postMessage = vi.fn((msg: unknown, ports?: MessagePort[]) => {
			if (msg === 'forget') void swGate.promise.then(() => ports?.[0]?.postMessage({ ok: true }));
		});
		const replace = vi.fn();
		vi.stubGlobal('navigator', { serviceWorker: { controller: { postMessage } } });
		vi.stubGlobal('location', {
			pathname: '/admin/settings',
			search: '?tab=1',
			hash: '#access',
			replace
		});

		const p1 = redirectToLogin();
		const p2 = redirectToLogin();
		const p3 = redirectToLogin();
		expect(p2).toBe(p1);
		expect(p3).toBe(p1);

		swGate.resolve();
		await Promise.all([p1, p2, p3]);
		expect(postMessage).toHaveBeenCalledOnce();
		expect(replace).toHaveBeenCalledExactlyOnceWith(
			'/login?next=%2Fadmin%2Fsettings%3Ftab%3D1%23access'
		);
	});

	it('triggers redirectToLogin on 401 from auth.ts call() outside /login and skips redirect on /login', async () => {
		const replace = vi.fn();
		vi.stubGlobal('navigator', {});
		vi.stubGlobal('caches', undefined);
		vi.stubGlobal('location', {
			pathname: '/admin/settings',
			search: '',
			hash: '#access',
			replace
		});
		vi.stubGlobal(
			'fetch',
			vi.fn().mockResolvedValue(Response.json({ error: '需要登录' }, { status: 401 }))
		);

		await expect(deviceTokens()).rejects.toBeInstanceOf(ApiError);
		expect(replace).toHaveBeenCalledExactlyOnceWith('/login?next=%2Fadmin%2Fsettings%23access');

		replace.mockClear();
		vi.stubGlobal('location', {
			pathname: '/login',
			search: '?next=%2F',
			hash: '',
			replace
		});
		await expect(login('bad-token')).rejects.toBeInstanceOf(ApiError);
		expect(replace).not.toHaveBeenCalled();
	});
});
