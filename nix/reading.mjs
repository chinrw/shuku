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
	await t.test('手机分话系列：最近阅读作品入口、续读、跨话同步、分组切换与单位显示', async (t) => {
		await checkChapterSeriesMobile(browser, t);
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

async function checkChapterSeriesMobile(browser, t) {
	const root = await mkdtemp(tmpdir() + '/shuku-series-');
	const helper = await browser.newPage(mobile);
	const png = await helper.evaluate(() => {
		const canvas = document.createElement('canvas');
		canvas.width = 400;
		canvas.height = 600;
		return canvas.toDataURL().split(',')[1];
	});
	await helper.close();
	const makeFolder = async (rel, pages = 3) => {
		const dir = root + '/books/' + rel;
		await mkdir(dir, { recursive: true });
		for (let i = 0; i < pages; i++) await writeFile(dir + `/${i}.png`, png, 'base64');
	};
	for (let n = 1; n <= 11; n++) await makeFolder(`新作品/第${String(n).padStart(2, '0')}话`, 3);
	for (let n = 1; n <= 3; n++) await makeFolder(`姐姐作品/${String(n).padStart(4, '0')}_1.姐姐${n}`, 2);
	for (let n = 1; n <= 2; n++) await makeFolder(`真卷作品/VOL_${n}`, 2);
	await makeFolder('独立单本', 2);

	const settingsPath = root + '/settings.json';
	await writeFile(settingsPath, JSON.stringify({ scan: { series_from_top_dir: true } }));
	const args = ['--data-dir', root + '/data', '--content-dir', root + '/books', '--settings', settingsPath];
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
	assert.ok(origin, '系列测试服务未启动');
	const api = async (path, init) => {
		const response = await fetch(origin + path, init);
		assert.ok(response.ok, `${path}: ${response.status}`);
		return response.json();
	};
	const grouped = await api('/api/search?sort=title&group=series');
	const bySeries = (name) => grouped.items.find((item) => item.series?.name === name);
	const chapterSeries = bySeries('新作品').series;
	const chItems = (await api(`/api/series/${chapterSeries.id}`)).items;
	assert.equal(chItems.length, 11);
	const solo = grouped.items.find((item) => item.title === '独立单本');
	const putProgress = (id, page, client_time) =>
		api(`/api/archives/${id}/progress`, {
			method: 'PUT',
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify({ page, client_time })
		});
	// 模拟已读完第01/02/03话，更早读过独立单本。
	await putProgress(solo.id, 0, 500);
	await putProgress(chItems[0].id, 2, 1000);
	await putProgress(chItems[1].id, 2, 2000);
	await putProgress(chItems[2].id, 2, 3000);

	const context = await browser.newContext({ ...mobile, serviceWorkers: 'block', reducedMotion: 'reduce' });
	t.after(() => context.close());
	const client = await context.newPage();
	const peer = await context.newPage();
	await client.goto(origin);
	await peer.goto(origin);

	// 书库合并卡角标与分组开关文案
	const badgeOf = (name) => client.locator('main .card', { hasText: name }).locator('.badge.pages').innerText();
	assert.equal(await badgeOf('新作品'), '11 话');
	assert.equal(await badgeOf('姐姐作品'), '3 本');
	assert.equal(await badgeOf('真卷作品'), '2 卷');
	const toggle = client.getByRole('button', { name: '系列已合并，展开全部', exact: true });
	await toggle.waitFor();

	// 最近阅读合并为作品入口：仅 2 张卡（新作品 + 独立单本），主标题不带话号，封面续读第04话。
	const recentSection = client.getByRole('region', { name: '最近阅读' });
	const recentBooks = recentSection.locator('.book');
	assert.equal(await recentBooks.count(), 2);
	const firstRecent = recentBooks.nth(0);
	assert.equal(await firstRecent.locator('.title').innerText(), '新作品');
	assert.equal(await firstRecent.locator('.title').getAttribute('href'), `/s/${chapterSeries.id}`);
	assert.equal(await firstRecent.locator('a.cover-box').getAttribute('href'), `/a/${chItems[3].id}/read`);
	assert.match(await firstRecent.innerText(), /接着 第04话/);
	assert.equal(await recentBooks.nth(1).locator('button.title').innerText(), '独立单本');

	// 点最近阅读标题进入系列页：检查「共 11 话，读完 3 话」和「开始阅读 · 第04话」。
	await firstRecent.locator('.title').tap();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	assert.equal(await client.locator('main .meta').innerText(), '共 11 话，读完 3 话');
	assert.equal(await client.locator('main a.primary').innerText(), '开始阅读 · 第04话');

	// 返回首页点封面直接续读第04话，翻到第2页（未读完）后再返回首页并再点封面回原页。
	await client.goBack();
	await client.waitForURL(origin + '/');
	await firstRecent.locator('a.cover-box').tap();
	await client.waitForURL(`**/a/${chItems[3].id}/read`);
	await client.locator('.paged').waitFor();
	const savedCh4 = client.waitForResponse(`${origin}/api/archives/${chItems[3].id}/progress`);
	// 手机竖屏隐藏顶栏单页按钮，从右往左翻页时轻点左侧三分之一进入下一页。
	await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await client.waitForURL('**?page=1');
	// 确认阅读器详情面板（手机“信息”页签）用“查看目录”和“下一话”。
	await client.locator('.top [aria-label="详情"]').tap();
	await client.getByRole('tab', { name: '信息', exact: true }).tap();
	await client.getByRole('link', { name: '查看目录', exact: true }).waitFor();
	await client.getByRole('link', { name: '下一话', exact: true }).waitFor();
	const panelPopped = client.evaluate(
		() => new Promise((resolve) => window.addEventListener('popstate', () => resolve(true), { once: true }))
	);
	await client.locator('.panel-head [aria-label="关闭"]').tap();
	await panelPopped;
	await client.locator('.panel').waitFor({ state: 'detached' });
	await client.locator('.top [aria-label="返回书库"]').tap();
	await savedCh4;
	await client.waitForURL(origin + '/');
	await client.waitForFunction(() => {
		const first = document.querySelector('#recent-heading')?.closest('section')?.querySelector('.book');
		return first?.textContent?.includes('第04话') && first?.textContent?.includes('2/3');
	});
	// 再次点封面续读回第04话原页（2 / 3）。
	await firstRecent.locator('a.cover-box').tap();
	await client.waitForURL(`**/a/${chItems[3].id}/read`);
	await client.waitForFunction(() => document.querySelector('.top .counter')?.textContent?.trim() === '2 / 3');
	await client.locator('.top [aria-label="返回书库"]').tap();
	await client.waitForURL(origin + '/');

	// 同系列跨话同步：另一设备读完第04话后，peer 的最近阅读自动切到「接着 第05话」。
	const ch4Detail = await api(`/api/archives/${chItems[3].id}`);
	await putProgress(chItems[3].id, 2, ch4Detail.progress.client_time + 10);
	await peer.waitForFunction((nextHref) => {
		const first = document.querySelector('#recent-heading')?.closest('section')?.querySelector('.book');
		return first?.querySelector('a.cover-box')?.getAttribute('href') === nextHref &&
			first?.textContent?.includes('接着 第05话');
	}, `/a/${chItems[4].id}/read`);

	// 切换分组开关：展开后最近阅读显示 5 本（第04/03/02/01话 + 独立单本），切回合并恢复 2 项。
	await toggle.tap();
	await client.getByRole('button', { name: '按系列合并', exact: true }).waitFor();
	assert.equal(await recentBooks.count(), 5);
	await client.getByRole('button', { name: '按系列合并', exact: true }).tap();
	await client.getByRole('button', { name: '系列已合并，展开全部', exact: true }).waitFor();
	assert.equal(await recentBooks.count(), 2);
}
