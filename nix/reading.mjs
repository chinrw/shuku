// 用打包后的服务和浏览器验证翻页、后台缓存写入与断网回放。
import assert from 'node:assert/strict';
import { spawn, execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { createInterface } from 'node:readline';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';

const { chromium } = await import(process.argv[2]);

test('打开条漫不写进度，滚动后能离线续读', { timeout: 60_000 }, async (t) => {
	const browser = await chromium.launch();
	t.after(() => browser.close());
	const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true });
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
	const api = async (path) => (await fetch(origin + path)).json();
	const { items } = await api('/api/search?sort=title');
	assert.equal(items.length, 2);
	for (const index of [1, 0]) {
		const path = '/api/archives/' + items[index].id;
		const url = origin + '/a/' + items[index].id + '/read' + (index ? '?page=1' : '');
		await page.goto(url);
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
	assert.equal((await (await saved).json()).progress.finished, true);
	assert.equal((await api(detail)).progress.page, 1);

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
});
