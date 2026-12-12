// 用同一套打包服务和 Chromium，分开验证阅读、手机交互、布局与控制台。
import assert from 'node:assert/strict';
import { spawn, execFileSync } from 'node:child_process';
import { copyFile, mkdir, mkdtemp, rename, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { createInterface } from 'node:readline';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { checkInteractions } from './interactions.mjs';
import { checkLayout } from './layout.mjs';

const { chromium } = await import(process.argv[2]);
const mobile = { viewport: { width: 390, height: 844 }, hasTouch: true };

test('打包版书库', { timeout: 60_000 }, async (t) => {
	const browser = await chromium.launch();
	t.after(() => browser.close());
	const page = await browser.newPage(mobile);
	const root = await mkdtemp(tmpdir() + '/reading-');
	// 一页比半屏短，初次定位时视口中线落在另一页。
	for (const [index, height] of [350, 1600].entries()) {
		const image = await page.evaluate((h) => {
			const canvas = document.createElement('canvas');
			canvas.width = 400;
			canvas.height = h;
			return canvas.toDataURL().split(',')[1];
		}, height);
		for (const [name, number] of [['A', index], ['B', 1 - index]]) {
			const dir = root + '/books/' + name;
			await mkdir(dir, { recursive: true });
			await writeFile(dir + '/' + number + '.png', image, 'base64');
		}
	}
	const args = ['--data-dir', root + '/data', '--content-dir', root + '/books'];
	// 留一条确实丢失的记录，让控制台走真实的写事务。
	await mkdir(root + '/books/missing');
	await copyFile(root + '/books/A/0.png', root + '/books/missing/0.png');
	execFileSync('shuku', [...args, 'scan']);
	await rename(root + '/books/missing', root + '/removed');
	execFileSync('shuku', [...args, 'scan']);
	const server = spawn('shuku', [...args, '--listen', '127.0.0.1:0']);
	t.after(() => server.kill('SIGINT'));
	let origin;
	for await (const line of createInterface({ input: server.stderr })) {
		const match = line.match(/listen=(127\.0\.0\.1:\d+)/);
		if (match) {
			origin = 'http://' + match[1];
			break;
		}
	}
	assert.ok(origin, '服务未启动');
	const api = async (path, init) => {
		const response = await fetch(origin + path, init);
		assert.ok(response.ok, `${path}: ${response.status}`);
		return response.json();
	};
	const { items } = await api('/api/search?sort=title');
	assert.equal(items.length, 2);
	await t.test('打开条漫不写进度，滚动后立即返回、跨设备刷新和离线续读', async (t) => {
		// 桌面端模拟局域网直连，请求计数不混入 Service Worker 接管时的补热请求。
		const context = await browser.newContext({ serviceWorkers: 'block' });
		t.after(() => context.close());
		t.after(() => page.close());
		await checkReading(page, context, origin, api, items);
	});

	const id = items[0].id;
	await api('/api/archives/' + id, {
		method: 'PATCH',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify({ title: '夜間読書錄'.repeat(15) + 'a'.repeat(48), add_tags: ['artist:aurora'] })
	});
	await api('/api/admin/refresh', { method: 'POST' });
	for (const [name, check] of [
		['手机触摸与抽屉焦点', checkInteractions],
		['小屏布局与长书名', checkLayout]
	]) {
		await t.test(name, async (t) => {
			const client = await browser.newPage({ ...mobile, reducedMotion: 'reduce' });
			t.after(() => client.close());
			await client.goto(origin);
			await client.locator(`main [data-id="${id}"]`).waitFor();
			await check(client, id);
		});
	}
	await t.test('删除记录成功后刷新失败，重试只读取列表', async (t) => {
		const admin = await browser.newPage({ serviceWorkers: 'block' });
		t.after(() => admin.close());
		await checkAdminRefresh(admin, origin);
	});
});

async function checkReading(page, context, origin, api, items) {
	// 新上下文不共享 Cookie、Service Worker 或页面内存，只能靠服务端知道另一个设备的进度。
	const desktop = await context.newPage();
	await desktop.goto(origin);
	await desktop.waitForFunction(() => document.querySelector('.count')?.textContent === '2');
	const link = '/a/' + items[0].id + '/read';
	const unread = await context.newPage();
	await unread.goto(origin + '/?f=unread');
	const card = unread.locator(`main [data-id="${items[0].id}"]`);
	await card.locator('button.title').click();
	await unread.locator('.reading-state').waitFor();
	for (const index of [1, 0]) {
		const path = '/api/archives/' + items[index].id;
		const url = origin + '/a/' + items[index].id + '/read' + (index ? '?page=1' : '');
		if (index) {
			await page.goto(url);
		} else {
			await page.goto(origin);
			await page.locator(`main a[href="${link}"]`).click();
		}
		await page.locator('.scroll').waitFor();
		// 等过进度上报的一秒合并窗口，确认没有把布局事件当成翻页。
		await delay(1300);
		assert.equal(page.url(), url);
		assert.equal((await api(path)).progress, null);
	}
	const detail = '/api/archives/' + items[0].id;
	const saved = page.waitForResponse(origin + detail + '/progress');
	await page.mouse.move(190, 400);
	await page.mouse.wheel(0, 180);
	await page.waitForURL('**?page=1');
	await page.goBack();
	const { progress } = await (await saved).json();
	assert.equal(progress.finished, true);
	assert.equal((await api(detail)).progress.page, 1);
	const show = (client, page) => client.waitForFunction(([link, page]) =>
		document.querySelector('.strip-row a')?.getAttribute('href') === link &&
		document.querySelector('.strip-row .meta')?.textContent.includes(page + '/2') &&
		document.querySelector('.count')?.textContent === '1', [link, page]);
	await Promise.all([show(page, 2), show(desktop, 2)]);
	// 这本书从未读结果里消失，但详情抽屉保持打开，仍然要显示最新进度。
	await card.waitFor({ state: 'detached' });
	await unread.locator('.reading-state .finished-button[aria-pressed="true"]').waitFor();
	assert.match(await unread.locator('.reading-state').innerText(), /读到第 2 页/);
	await unread.close();

	// 不等后台任务就消费响应体，避免测试替 Service Worker 掩盖 clone 时序问题。
	await page.waitForFunction(() => navigator.serviceWorker.controller !== null);
	const paths = [detail, detail + '/pages', (await api(detail + '/pages')).pages[1].url];
	await page.evaluate((paths) => Promise.all(paths.map(async (p) => {
		await (await fetch(p)).arrayBuffer();
	})), paths);
	await page.waitForFunction(async (paths) => {
		const cached = await Promise.all(paths.map((p) => caches.match(p)));
		return cached.every(Boolean) && (await cached[0].json()).progress?.page === 1;
	}, paths);
	await page.context().setOffline(true);
	const offline = await page.evaluate(async (path) => {
		const response = await fetch(path);
		return { header: response.headers.get('x-shuku-offline'), book: await response.json() };
	}, detail);
	assert.equal(offline.header, '1');
	assert.equal(offline.book.progress.page, 1);

	// 另一台设备继续翻这本书，电脑只改进度条，不重新请求书库列表。
	const reloads = [];
	desktop.on('request', (r) => {
		const path = new URL(r.url()).pathname;
		if (['/api/search', '/api/recent', '/api/categories'].includes(path)) reloads.push(path);
	});
	const response = await fetch(origin + detail + '/progress', {
		method: 'PUT',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify({ page: 0, client_time: progress.client_time + 1 })
	});
	assert.equal((await response.json()).accepted, true);
	await show(desktop, 1);
	assert.deepEqual(reloads, []);
}

async function checkAdminRefresh(page, origin) {
	await page.goto(origin + '/admin/issues');
	await page.getByRole('tab', { name: /文件丢失/ }).click();
	const remove = page.getByRole('button', { name: '删除', exact: true });
	await remove.waitFor();

	// 只打断删除后的第一次读取。写入和手动刷新都由真实服务处理。
	let writes = 0;
	page.on('request', (request) => {
		if (request.url() === origin + '/api/admin/missing/delete') writes++;
	});
	await page.route(origin + '/api/admin/issues', (route) =>
		route.fulfill({ status: 503, json: { error: '列表暂不可用' } }), { times: 1 });
	page.once('dialog', (dialog) => dialog.accept());
	await remove.click();
	const failure = page.getByText('加载失败：列表暂不可用');
	await failure.or(page.getByText(/^没有删除：/)).waitFor();
	assert.match(await page.getByRole('status').innerText(), /删除了 1 条/, '刷新失败不能覆盖已经提交的删除结果');
	const retry = page.waitForResponse(origin + '/api/admin/issues');
	await page.getByRole('button', { name: '刷新', exact: true }).click();
	assert.equal((await (await retry).json()).missing.total, 0);
	await page.getByText('没有丢失的文件。').waitFor();
	assert.equal(await failure.count(), 0);
	assert.equal(writes, 1);
}
