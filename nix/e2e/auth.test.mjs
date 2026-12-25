// Authentication, /login#token= client-handoff boundary (INV-WEB-2),
// authenticated browsing, and logout Service Worker cache purge (INV-SW-2).
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import test, { after, before } from 'node:test';
import {
	apiClient,
	loadChromium,
	makeCbz,
	makePng,
	makeTempDir,
	mobile,
	openContext,
	runShuku,
	startLibrary
} from './helpers.mjs';

let browser;
before(async () => {
	const chromium = await loadChromium();
	browser = await chromium.launch();
});
after(async () => {
	await browser?.close();
});

test('令牌认证：浏览器拒绝 /login#token=、客户端交接剥离片段与登出清盘离线缓存', { timeout: 60_000 }, async (t) => {
	const root = await makeTempDir(t, 'shuku-auth-');
	const booksDir = join(root, 'books');
	const dataDir = join(root, 'data');
	await mkdir(booksDir, { recursive: true });

	const cover = makePng(400, 600, {
		bg: [235, 238, 245],
		rect: { x: 40, y: 60, w: 320, h: 120, color: [40, 65, 110] }
	});
	const page2 = makePng(400, 600, {
		bg: [245, 240, 232],
		rect: { x: 60, y: 120, w: 280, h: 100, color: [120, 60, 40] }
	});
	await writeFile(
		join(booksDir, 'AuthTestBook.cbz'),
		makeCbz([
			{ name: '001.png', data: cover },
			{ name: '002.png', data: page2 }
		])
	);

	const { origin } = await startLibrary(t, ['--data-dir', dataDir, '--content-dir', booksDir]);

	// 通过 CLI 创建真实设备令牌并开启 require_token。
	const token = runShuku(['--data-dir', dataDir, 'token', 'create', '浏览器测试设备']).trim();
	assert.match(token, /^shuku_[0-9a-f]{64}$/);

	const authApi = apiClient(origin, { authorization: `Bearer ${token}` });
	await authApi('/api/auth', {
		method: 'PUT',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify({ require_token: true })
	});

	const unauthSearch = await fetch(origin + '/api/search');
	assert.equal(unauthSearch.status, 401);
	const { items } = await authApi('/api/search');
	assert.equal(items.length, 1);
	const book = items[0];
	const { pages } = await authApi(`/api/archives/${book.id}/pages`);
	assert.equal(pages.length, 2);

	// 1. 普通浏览器（无 window.shukuApp）：访问 / 跳转到 /login，访问 /login#token=... 必须拒绝自动登录（INV-WEB-2）。
	const browserCtx = await openContext(t, browser, { ...mobile, serviceWorkers: 'block' });
	const browserPage = await browserCtx.newPage();

	await browserPage.goto(origin + '/');
	await browserPage.waitForURL((url) => url.pathname === '/login');

	await browserPage.goto(`${origin}/login#token=${token}`);
	await browserPage.getByRole('button', { name: '登录', exact: true }).waitFor();
	const regularAuth = await browserPage.evaluate(async () => (await fetch('/api/auth')).json());
	assert.deepEqual(regularAuth, { require_token: true, device: null }, '普通浏览器不得接受 /login#token= 自动登录');
	assert.equal(await browserPage.getByLabel('设备令牌').inputValue(), '', '普通浏览器不应将 #token= 填入输入框');
	assert.equal(new URL(browserPage.url()).pathname, '/login');
	assert.equal((await browserPage.evaluate(async () => (await fetch('/api/search')).status)), 401);

	// 普通浏览器通过表单手动输入令牌可正常登录并浏览书库。
	await browserPage.getByLabel('设备令牌').fill(token);
	await browserPage.getByRole('button', { name: '登录', exact: true }).click();
	await browserPage.waitForURL(origin + '/');
	await browserPage.locator(`main [data-id="${book.id}"]`).waitFor();

	// 2. 客户端环境（window.shukuApp 存在）：/login#token= 立即剥离片段、无效令牌报错且不残留、有效令牌自动登录。
	const appCtx = await openContext(t, browser, { ...mobile });
	await appCtx.addInitScript(() => {
		window.shukuApp = { home: 'http://tauri.localhost/' };
	});
	const appPage = await appCtx.newPage();

	await appPage.goto(`${origin}/login#token=shuku_invalid_token`);
	await appPage.getByRole('alert').waitFor();
	assert.equal(await appPage.evaluate(() => location.hash), '', '无效客户端交接也必须立即剥离 #token= 片段');
	assert.ok(!appPage.url().includes('shuku_invalid_token'));
	await appPage.getByRole('link', { name: '返回服务器列表', exact: true }).waitFor();

	await appPage.goto(`${origin}/login?next=%2F#token=${token}`);
	await appPage.waitForURL(origin + '/');
	assert.equal(await appPage.evaluate(() => location.hash), '', '客户端自动登录后地址栏不得残留 #token=');
	assert.ok(!appPage.url().includes(token));
	await appPage.locator(`main [data-id="${book.id}"]`).waitFor();

	const signedIn = await appPage.evaluate(async () => (await fetch('/api/auth')).json());
	assert.equal(signedIn.require_token, true);
	assert.equal(signedIn.device?.name, '浏览器测试设备');

	// 3. 登录后浏览并填充 Service Worker 的三类离线缓存（api-v1 / thumbnails-v1 / pages-v1），
	//    通过设置页「退出」后必须彻底清盘离线缓存，断网不再返回缓存数据（INV-SW-2）。
	await appPage.waitForFunction(() => navigator.serviceWorker.controller !== null);
	await appPage.goto(`${origin}/a/${book.id}/read`);
	await appPage.locator('.paged').waitFor();

	const detailPath = `/api/archives/${book.id}`;
	const pagesPath = `/api/archives/${book.id}/pages`;
	const thumbPath = book.cover_url;
	const pagePath = pages[0].url;
	const cachedPaths = [detailPath, pagesPath, thumbPath, pagePath];

	await appPage.evaluate((urls) =>
		Promise.all(urls.map(async (u) => {
			const res = await fetch(u);
			if (!res.ok) throw new Error(`${u}: ${res.status}`);
			await res.arrayBuffer();
		})),
		cachedPaths
	);
	await appPage.waitForFunction(async (urls) => {
		const hits = await Promise.all(urls.map((u) => caches.match(u)));
		const names = await caches.keys();
		return (
			hits.every(Boolean) &&
			['pages-v1', 'thumbnails-v1', 'api-v1'].every((name) => names.includes(name))
		);
	}, cachedPaths);

	// 打开设置页「网络与安全」并点击「退出」（经由活跃 Service Worker 拦截 DELETE /api/auth/session）。
	await appPage.goto(`${origin}/admin/settings#access`);
	const logoutBtn = appPage.getByRole('button', { name: '退出', exact: true });
	await logoutBtn.waitFor();
	const logoutResp = appPage.waitForResponse(
		(res) => res.request().method() === 'DELETE' && new URL(res.url()).pathname === '/api/auth/session'
	);
	await logoutBtn.click();
	assert.equal((await logoutResp).status(), 204);

	// 验证会话已清空且三类书库离线缓存全部清空。
	await appPage.waitForFunction(async (urls) => {
		const hits = await Promise.all(urls.map((u) => caches.match(u)));
		if (hits.some(Boolean)) return false;
		const names = await caches.keys();
		return ['pages-v1', 'thumbnails-v1', 'api-v1'].every((name) => !names.includes(name));
	}, cachedPaths);

	const afterLogout = await appPage.evaluate(async () => (await fetch('/api/auth')).json());
	assert.deepEqual(afterLogout, { require_token: true, device: null });

	// 断网后请求曾缓存过的 API 详情/页表与绕过浏览器 HTTP immutable 缓存的图片请求均必须失败，
	// 证明 Service Worker 的 api-v1 / thumbnails-v1 / pages-v1 已彻底清盘，绝不回退返回离线旧数据。
	await appCtx.setOffline(true);
	const offlineProbe = await appPage.evaluate(async (probes) => {
		const results = [];
		for (const { url, cache } of probes) {
			try {
				const res = await fetch(url, cache ? { cache } : undefined);
				results.push({ url, status: res.status, offline: res.headers.get('x-shuku-offline') });
			} catch {
				results.push({ url, failed: true });
			}
		}
		return results;
	}, [
		{ url: detailPath },
		{ url: pagesPath },
		{ url: thumbPath, cache: 'no-store' },
		{ url: pagePath, cache: 'no-store' }
	]);
	for (const entry of offlineProbe) {
		assert.equal(entry.failed, true, `登出后断网不应命中 SW 离线缓存: ${JSON.stringify(entry)}`);
	}

	// 恢复网络后，带 no-store 的受保护图片返回 401，访问首页重定向回 /login?next=%2F。
	await appCtx.setOffline(false);
	const postLogoutImg = await appPage.evaluate(async (u) => (await fetch(u, { cache: 'no-store' })).status, pagePath);
	assert.equal(postLogoutImg, 401);
	await appPage.goto(origin + '/');
	await appPage.waitForURL((url) => url.pathname === '/login' && url.searchParams.get('next') === '/');
});
