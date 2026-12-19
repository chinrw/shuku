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

async function startLibrary(t, args) {
	execFileSync('shuku', [...args, 'scan']);
	const server = spawn('shuku', [...args, '--listen', '127.0.0.1:0']);
	t.after(() => server.kill('SIGINT'));
	for await (const line of createInterface({ input: server.stderr })) {
		const match = line.match(/listen=(127\.0\.0\.1:\d+)/);
		if (match) return 'http://' + match[1];
	}
	assert.fail('服务未启动');
}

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
	const origin = await startLibrary(t, args);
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
	await t.test('手机竖屏拆跨页：比例阈值、书本与翻页方向解耦、单页临时整页与单本覆盖', async (t) => {
		await checkPortraitSplitAndDirection(browser, t);
	});
	await t.test('CPU 超分：短页全部可见、离线刷新、拒绝错误倍率', async (t) => {
		await checkUpscale(browser, t);
	});
});

async function checkUpscale(browser, t) {
	const [cpu, models] = process.argv.slice(3);
	const root = await mkdtemp(tmpdir() + '/shuku-upscale-');
	const page = await browser.newPage(mobile);
	t.after(() => page.close());
	// Five images fit in one viewport. There is no scroll event to reveal a missed page.
	const png = await page.evaluate(() => {
		const canvas = document.createElement('canvas');
		canvas.width = 161;
		canvas.height = 64;
		const ctx = canvas.getContext('2d');
		ctx.fillStyle = 'white';
		ctx.fillRect(0, 0, 161, 64);
		ctx.fillStyle = 'black';
		ctx.fillRect(10, 5, 100, 15);
		return canvas.toDataURL().split(',')[1];
	});
	await mkdir(root + '/books/short', { recursive: true });
	for (let i = 0; i < 5; i++) await writeFile(`${root}/books/short/${i}.png`, png, 'base64');
	const bookId = async (origin) => {
		const { items } = await (await fetch(origin + '/api/search')).json();
		return items[0].id;
	};
	const args = ['--content-dir', root + '/books', '--upscale-cpu-bin', cpu];
	const origin = await startLibrary(t, [...args, '--data-dir', root + '/data']);
	await page.goto(origin);
	await page.waitForFunction(() => navigator.serviceWorker.controller !== null);
	await page.evaluate(() => localStorage.setItem('shuku.settings', JSON.stringify({
		mode: 'scroll', upscale: true, upscalePrefetch: 0
	})));
	await page.goto(`${origin}/a/${await bookId(origin)}/read`);
	const allLoaded = () => {
		const images = [...document.querySelectorAll('.scroll-page img')];
		return images.length === 5 && images.every((img) => img.naturalWidth === 322);
	};
	await page.waitForFunction(allLoaded);
	await page.waitForFunction(async () => {
		const images = [...document.querySelectorAll('.scroll-page img')];
		return (await Promise.all(images.map((img) => caches.match(img.src)))).every(Boolean);
	});
	await page.context().setOffline(true);
	await page.reload();
	await page.waitForFunction(allLoaded);

	// A 4x tile must fail before it can be cropped into a plausible 2x JPEG.
	const wrong = await startLibrary(t, [
		...args, '--data-dir', root + '/wrong',
		'--upscale-models-dir', models, '--upscale-model', 'realesr-animevideov3-x4'
	]);
	const manifest = await fetch(`${wrong}/api/archives/${await bookId(wrong)}/pages`);
	const { pages } = await manifest.json();
	const response = await fetch(wrong + pages[0].url + '&upscale=1');
	assert.equal(response.headers.get('x-shuku-upscaled'), 'fallback');
	assert.equal(response.headers.get('cache-control'), 'no-store');
	assert.deepEqual(Buffer.from(await response.arrayBuffer()), Buffer.from(png, 'base64'));
}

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
	const origin = await startLibrary(t, args);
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
	const volSeries = bySeries('真卷作品').series;
	const volItems = (await api(`/api/series/${volSeries.id}`)).items;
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

	// 书库合并卡角标、直接续读封面入口、目录标题入口与分组开关文案
	const badgeOf = (name) => client.locator('main .card', { hasText: name }).locator('.badge.pages').innerText();
	assert.equal(await badgeOf('新作品'), '11 话');
	assert.equal(await badgeOf('姐姐作品'), '3 本');
	assert.equal(await badgeOf('真卷作品'), '2 卷');
	const chapterCard = client.locator('main .card', { hasText: '新作品' });
	assert.equal(await chapterCard.locator('a.title').getAttribute('href'), `/s/${chapterSeries.id}`);
	assert.equal(await chapterCard.locator('a.cover').getAttribute('href'), `/a/${chItems[3].id}/read`);
	assert.equal(await chapterCard.locator('a.cover').getAttribute('data-sveltekit-preload-data'), 'off');
	const volCard = client.locator('main .card', { hasText: '真卷作品' });
	assert.equal(await volCard.locator('a.cover').getAttribute('href'), `/a/${volItems[0].id}/read`);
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
	// 确认阅读器详情面板（手机“信息”页签）用“查看目录”“上一话”“下一话”，且翻页后开关面板不重新请求接口。
	const panelFetches = [];
	const onPanelReq = (r) => {
		const path = new URL(r.url()).pathname;
		if (/^\/api\/archives\/\d+(?:\/pages)?$/.test(path) || path === '/api/categories') {
			panelFetches.push(path);
		}
	};
	client.on('request', onPanelReq);
	await client.locator('.top [aria-label="详情"]').tap();
	await client.getByRole('tab', { name: '信息', exact: true }).tap();
	await client.getByRole('link', { name: '查看目录', exact: true }).waitFor();
	await client.getByRole('link', { name: '上一话', exact: true }).waitFor();
	await client.getByRole('link', { name: '下一话', exact: true }).waitFor();
	const panelPopped = client.evaluate(
		() => new Promise((resolve) => window.addEventListener('popstate', () => resolve(true), { once: true }))
	);
	await client.locator('.panel-head [aria-label="关闭"]').tap();
	await panelPopped;
	await client.locator('.panel').waitFor({ state: 'detached' });
	client.off('request', onPanelReq);
	assert.deepEqual(panelFetches, [], '翻页后开关阅读器浅层面板不应触发整页重新拉取');
	await client.locator('.top [aria-label="返回"]').tap();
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
	await client.locator('.top [aria-label="返回"]').tap();
	await client.waitForURL(origin + '/');

	// 同系列跨话同步：另一设备读完第04话后，peer 的最近阅读和主书库系列封面都自动切到第05话。
	const ch4Detail = await api(`/api/archives/${chItems[3].id}`);
	await putProgress(chItems[3].id, 2, ch4Detail.progress.client_time + 10);
	await peer.waitForFunction((nextHref) => {
		const first = document.querySelector('#recent-heading')?.closest('section')?.querySelector('.book');
		const card = [...document.querySelectorAll('main .card')].find((el) => el.textContent?.includes('新作品'));
		return first?.querySelector('a.cover-box')?.getAttribute('href') === nextHref &&
			first?.textContent?.includes('接着 第05话') &&
			card?.querySelector('a.cover')?.getAttribute('href') === nextHref;
	}, `/a/${chItems[4].id}/read`);

	// 切换分组开关：展开后最近阅读显示 5 本（第04/03/02/01话 + 独立单本），切回合并恢复 2 项。
	await toggle.tap();
	await client.getByRole('button', { name: '按系列合并', exact: true }).waitFor();
	assert.equal(await recentBooks.count(), 5);
	await client.getByRole('button', { name: '按系列合并', exact: true }).tap();
	await client.getByRole('button', { name: '系列已合并，展开全部', exact: true }).waitFor();
	assert.equal(await recentBooks.count(), 2);

	// 连续切话（replace）与返回验证：从带参数的书库进系列页，再进第05话 → 详情面板点下一话到第06话 →
	// 末页浮条点下一话到第07话 → 详情面板点上一话回第06话 → 按一次返回直达系列页，再点系列页返回直回原书库参数。
	await client.goto(origin + '/?sort=title');
	await client.locator('main .card', { hasText: '新作品' }).locator('a.title').tap();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	await client.locator(`a.volume[href="/a/${chItems[4].id}/read"]`).tap();
	await client.waitForURL(`**/a/${chItems[4].id}/read`);
	await client.locator('.paged').waitFor();
	await client.locator('.top [aria-label="详情"]').tap();
	await client.getByRole('tab', { name: '信息', exact: true }).tap();
	await client.getByRole('link', { name: '下一话', exact: true }).tap();
	await client.waitForURL(`**/a/${chItems[5].id}/read`);
	await client.locator('.paged').waitFor();
	assert.equal(await client.locator('.panel').count(), 0, '面板内切话后不应残留打开的面板');
	// P1 回归：面板内切下一话后，点浏览器 Forward 到残留前进槽再 Back，URL、标题与当前书必须始终一致。
	await client.goForward();
	await client.waitForURL(`**/a/${chItems[4].id}/read`);
	await client.waitForFunction(() => document.querySelector('.top h1')?.textContent?.includes('第05话'));
	await client.goBack();
	await client.waitForURL(`**/a/${chItems[5].id}/read`);
	await client.waitForFunction(() => document.querySelector('.top h1')?.textContent?.includes('第06话'));
	// 翻完第06话（3页）触发末页下一话浮条并切到第07话。
	for (let i = 0; i < 3; i++) await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await client.locator('.next-volume a').tap();
	await client.waitForURL(`**/a/${chItems[6].id}/read`);
	await client.locator('.paged').waitFor();
	// 详情面板点上一话回到第06话。
	await client.locator('.top [aria-label="详情"]').tap();
	await client.getByRole('tab', { name: '信息', exact: true }).tap();
	await client.getByRole('link', { name: '上一话', exact: true }).tap();
	await client.waitForURL(`**/a/${chItems[5].id}/read`);
	await client.locator('.paged').waitFor();
	// 仅一次系统返回应直接回到系列目录页，而不是上一话或残留面板。
	await client.goBack();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	// 系列页左上角返回应直接回到带原排序参数的书库页。
	await client.locator('nav.back-nav [aria-label="返回"]').tap();
	await client.waitForURL(origin + '/?sort=title');

	// 从系列页进阅读器后在详情面板点「查看目录」直接退回原系列页，不制造 /s ↔ read 乒乓环。
	await client.locator('main .card', { hasText: '新作品' }).locator('a.title').tap();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	await client.locator(`a.volume[href="/a/${chItems[5].id}/read"]`).tap();
	await client.waitForURL(`**/a/${chItems[5].id}/read`);
	await client.locator('.top [aria-label="详情"]').tap();
	await client.getByRole('tab', { name: '信息', exact: true }).tap();
	await client.getByRole('link', { name: '查看目录', exact: true }).tap();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	await client.goBack();
	await client.waitForURL(origin + '/?sort=title');

	// 从主书库点系列封面直接开看；详情面板点「查看目录」入栈系列页，返回回阅读器（无面板），再点返回直回书库。
	await client.locator('main .card', { hasText: '新作品' }).locator('a.cover').tap();
	await client.waitForURL(/\/a\/\d+\/read$/);
	await client.locator('.paged').waitFor();
	await client.locator('.top [aria-label="详情"]').tap();
	await client.getByRole('tab', { name: '信息', exact: true }).tap();
	await client.getByRole('link', { name: '查看目录', exact: true }).tap();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	await client.goBack();
	await client.waitForURL(/\/a\/\d+\/read/);
	assert.equal(await client.locator('.panel').count(), 0);
	await client.locator('.top [aria-label="返回"]').tap();
	await client.waitForURL(origin + '/?sort=title');

	// 无站内来源页的直达阅读器（depth=0）：点左上角返回原地 replace 回书库，不留下可倒吸回阅读器的历史记录。
	const direct = await context.newPage();
	t.after(() => direct.close());
	await direct.goto(`${origin}/a/${chItems[4].id}/read?panel=detail`);
	await direct.locator('.panel').waitFor();
	assert.ok(!new URL(direct.url()).searchParams.has('panel'), 'panel=detail 应作为一次性参数立即从地址剥离');
	await direct.getByRole('tab', { name: '信息', exact: true }).tap();
	await direct.getByRole('link', { name: '相关作品', exact: true }).tap();
	await direct.waitForURL(`**/a/${chItems[4].id}`);
	await direct.goBack();
	await direct.waitForURL(`**/a/${chItems[4].id}/read`);
	assert.equal(await direct.locator('.panel').count(), 0, '从详情返回后 panel=detail 不应重新弹开面板');
	const beforeDepth = await direct.evaluate(() => history.length);
	await direct.locator('.top [aria-label="返回"]').tap();
	await direct.waitForURL(origin + '/');
	assert.equal(await direct.evaluate(() => history.length), beforeDepth, '直达阅读器返回兜底应 replace 而非 push');
}

async function checkPortraitSplitAndDirection(browser, t) {
	const root = await mkdtemp(tmpdir() + '/shuku-split-');
	const helper = await browser.newPage(mobile);
	const makePng = (width, height) =>
		helper.evaluate(([w, h]) => {
			const canvas = document.createElement('canvas');
			canvas.width = w;
			canvas.height = h;
			return canvas.toDataURL().split(',')[1];
		}, [width, height]);
	const portrait = await makePng(400, 600);
	const slightlyWide = await makePng(440, 400);
	const spread = await makePng(800, 500);
	await helper.close();

	const writeBook = async (name, images) => {
		const dir = `${root}/books/${name}`;
		await mkdir(dir, { recursive: true });
		for (const [i, data] of images.entries()) {
			await writeFile(`${dir}/${i}.png`, data, 'base64');
		}
	};
	await writeBook('A_日漫跨页', [portrait, slightlyWide, spread, portrait]);
	await writeBook('B_另一本跨页', [spread, portrait]);

	const args = ['--data-dir', `${root}/data`, '--content-dir', `${root}/books`];
	const origin = await startLibrary(t, args);
	const api = async (path) => {
		const response = await fetch(origin + path);
		assert.ok(response.ok, `${path}: ${response.status}`);
		return response.json();
	};
	const { items } = await api('/api/search?sort=title');
	assert.equal(items.length, 2);
	const [bookA, bookB] = items;

	const context = await browser.newContext({ ...mobile, serviceWorkers: 'block', reducedMotion: 'reduce' });
	t.after(() => context.close());
	const client = await context.newPage();
	const counterText = () => client.locator('.top .counter').innerText();
	const waitCounter = (expected) =>
		client.waitForFunction(
			(want) => document.querySelector('.top .counter')?.textContent?.trim() === want,
			expected
		);

	await client.goto(`${origin}/a/${bookA.id}/read`);
	await client.locator('.paged').waitFor();
	await waitCounter('1 / 4');
	assert.equal(await client.locator('.split-toggle').count(), 0);

	// 默认书本方向=右→左、翻页方向=跟随：点左侧进入第2页（440x400，宽高比 1.1 < 1.2，不拆跨页）。
	await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await waitCounter('2 / 4');
	assert.equal(await client.locator('.split-toggle').count(), 0);
	assert.equal(await client.locator('img.page.split').count(), 0);

	// 再点左侧进入第3页（800x500，宽高比 1.6 >= 1.2，竖屏自动先拆右半页）。
	await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await waitCounter('3·右 / 4');
	assert.equal(await client.locator('img.page.split.right-half').count(), 1);
	const splitBtn = client.locator('.split-toggle');
	await splitBtn.waitFor();
	assert.equal((await splitBtn.innerText()).trim(), '整页');

	// The panel can fit while the segmented control clips its last button.
	await client.locator('.top [aria-label="阅读设置"]').tap();
	await client.locator('.panel .settings').waitFor();
	await client.setViewportSize({ width: 320, height: 844 });
	await client.evaluate(() => { document.documentElement.style.fontSize = '125%'; });
	const overflow = await client.evaluate(() => {
		const panel = document.querySelector('.panel');
		return panel ? panel.scrollWidth - panel.clientWidth : 999;
	});
	assert.ok(overflow <= 1, `阅读设置窄屏大字号出现横向溢出: ${overflow}px`);
	const turnDirection = client.getByRole('group', { name: '翻页方向' });
	assert.ok(await turnDirection.evaluate((group) => group.scrollWidth <= group.clientWidth + 1));
	await turnDirection.getByRole('button', { name: '点左侧 / 右滑', exact: true }).waitFor();
	await turnDirection.getByRole('button', { name: '点右侧 / 左滑', exact: true }).tap();
	await client.setViewportSize({ width: 390, height: 844 });
	await client.evaluate(() => { document.documentElement.style.fontSize = '100%'; });

	await client.locator('.panel-head [aria-label="关闭"]').tap();
	await client.locator('.panel').waitFor({ state: 'detached' });

	// 书本方向仍为右→左、翻页方向为左→右：点右侧前进，从 3·右 到 3·左；点左侧退回 3·右。
	await waitCounter('3·右 / 4');
	await client.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await waitCounter('3·左 / 4');
	assert.equal(await client.locator('img.page.split:not(.right-half)').count(), 1);
	await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await waitCounter('3·右 / 4');

	// 单页临时「整页」切换：当前页合回整张，点右侧直接翻到第4页；退回第3页自动恢复拆分。
	await splitBtn.tap();
	await waitCounter('3 / 4');
	assert.equal(await client.locator('img.page.split').count(), 0);
	assert.equal((await splitBtn.innerText()).trim(), '拆开');
	assert.equal(await splitBtn.getAttribute('aria-pressed'), 'true');
	await client.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await waitCounter('4 / 4');
	assert.equal(await splitBtn.count(), 0);
	await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await waitCounter('3·左 / 4');
	assert.equal((await splitBtn.innerText()).trim(), '整页');

	// 单本覆盖：把这本书的书本方向改为左→右，验证先左后右；再关掉这本书的竖屏拆跨页，刷新后仍保留且不影响另一本书。
	await client.locator('.top [aria-label="阅读设置"]').tap();
	const bookSettings = client.locator('section[aria-label="这本书的阅读设置"]');
	await bookSettings.getByRole('group', { name: '书本方向' }).getByRole('button', { name: '左→右', exact: true }).tap();
	await client.locator('.panel-head [aria-label="关闭"]').tap();
	await client.locator('.panel').waitFor({ state: 'detached' });
	await waitCounter('3·左 / 4');
	await client.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await waitCounter('3·右 / 4');

	await client.locator('.top [aria-label="阅读设置"]').tap();
	await bookSettings.getByRole('group', { name: '竖屏拆跨页' }).getByRole('button', { name: '关', exact: true }).tap();
	await waitCounter('3 / 4');
	await client.locator('.panel-head [aria-label="关闭"]').tap();
	await client.locator('.panel').waitFor({ state: 'detached' });
	assert.equal(await splitBtn.count(), 0);

	await client.reload();
	await client.locator('.paged').waitFor();
	assert.equal((await counterText()).trim(), '3 / 4');
	assert.equal(await splitBtn.count(), 0);

	// 打开另一本书：遵循设备默认（书本方向=右→左、竖屏拆跨页=自动、翻页方向=左→右）。
	await client.goto(`${origin}/a/${bookB.id}/read`);
	await client.locator('.paged').waitFor();
	await waitCounter('1·右 / 2');
	await client.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await waitCounter('1·左 / 2');
}
