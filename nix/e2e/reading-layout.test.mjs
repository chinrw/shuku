// Core reading flow, offline SW resume, mobile interactions, narrow layout,
// admin missing-delete refresh resilience, and Round-2 UI layout regressions.
import assert from 'node:assert/strict';
import { copyFile, mkdir, rename, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import test, { after, before } from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { checkInteractions } from '../interactions.mjs';
import { checkLayout } from '../layout.mjs';
import {
	loadChromium,
	makePng,
	makeTempDir,
	mobile,
	openContext,
	openPage,
	resolveCssColor,
	runShuku,
	startLibrary,
	writeRepeatedBook
} from './helpers.mjs';

let browser;
before(async () => {
	const chromium = await loadChromium();
	browser = await chromium.launch();
});
after(async () => {
	await browser?.close();
});

test('核心书库：阅读进度、离线续读、触摸交互、小屏布局与控制台删除刷新', { timeout: 60_000 }, async (t) => {
	const root = await makeTempDir(t, 'reading-');
	// 一页比半屏短，初次定位时视口中线落在另一页。
	const pngs = [350, 1600].map((height) => makePng(400, height));
	for (const [index, png] of pngs.entries()) {
		for (const [name, number] of [['A', index], ['B', 1 - index]]) {
			const dir = join(root, 'books', name);
			await mkdir(dir, { recursive: true });
			await writeFile(join(dir, `${number}.png`), png);
		}
	}
	const args = ['--data-dir', join(root, 'data'), '--content-dir', join(root, 'books')];
	// 留一条确实丢失的记录，让控制台走真实的写事务。
	await mkdir(join(root, 'books', 'missing'));
	await copyFile(join(root, 'books', 'A', '0.png'), join(root, 'books', 'missing', '0.png'));
	runShuku([...args, 'scan']);
	await rename(join(root, 'books', 'missing'), join(root, 'removed'));

	const { origin, api } = await startLibrary(t, args);
	const { items } = await api('/api/search?sort=title');
	assert.equal(items.length, 2);

	await t.test('打开条漫不写进度，滚动后立即返回、跨设备刷新和离线续读', async (t) => {
		const page = await openPage(t, browser, mobile);
		// 桌面端模拟局域网直连，请求计数不混入 Service Worker 接管时的补热请求。
		const context = await openContext(t, browser, { serviceWorkers: 'block' });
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
			const client = await openPage(t, browser, { ...mobile, reducedMotion: 'reduce' });
			await client.goto(origin);
			await client.locator(`main [data-id="${id}"]`).waitFor();
			await check(client, id);
		});
	}

	await t.test('删除记录成功后刷新失败，重试只读取列表', async (t) => {
		const admin = await openPage(t, browser, { serviceWorkers: 'block' });
		await checkAdminRefresh(admin, origin);
	});
});

test('Round-2 UI 回归：旋转详情面板、手机批量应用、浅色页数角标与 320px 列表', { timeout: 60_000 }, async (t) => {
	const root = await makeTempDir(t, 'shuku-r2-ui-');
	const png = makePng(400, 600);
	const booksDir = join(root, 'books');
	await Promise.all([
		...[1, 2, 3, 4, 5].map((n) => writeRepeatedBook(booksDir, `测试系列/VOL_${n}`, png, 2)),
		writeRepeatedBook(booksDir, 'A_在读单本', png, 4),
		writeRepeatedBook(booksDir, 'B_未读单本', png, 3)
	]);

	const settingsPath = join(root, 'settings.json');
	await writeFile(settingsPath, JSON.stringify({ scan: { series_from_top_dir: true } }));
	const { origin, api } = await startLibrary(t, [
		'--data-dir', join(root, 'data'),
		'--content-dir', booksDir,
		'--settings', settingsPath
	]);
	const grouped = await api('/api/search?sort=title&group=series');
	const readingBook = grouped.items.find((item) => item.title === 'A_在读单本');
	const unreadBook = grouped.items.find((item) => item.title === 'B_未读单本');
	assert.ok(readingBook && unreadBook);
	await api(`/api/archives/${readingBook.id}/progress`, {
		method: 'PUT',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify({ page: 1, client_time: 1000 })
	});

	// 1. P0-1：390×844 触屏下旋转 90° 后打开详情面板，.panel-head 与 .panel-close 须完全在视口内且可点关闭。
	const touchCtx = await openContext(t, browser, {
		...mobile,
		isMobile: true,
		serviceWorkers: 'block',
		reducedMotion: 'reduce'
	});
	const page = await touchCtx.newPage();
	await page.goto(`${origin}/a/${readingBook.id}/read`);
	await page.locator('.paged').waitFor();
	const rotateBtn = page.locator('.top [aria-label="把页面转 90 度"]');
	await rotateBtn.waitFor();
	await rotateBtn.tap();
	await page.locator('.reader.rotated').waitFor();
	await page.locator('.top [aria-label="详情"]').tap();
	await page.locator('.panel.wide').waitFor();
	const rotatedPanel = await page.evaluate(() => {
		const inside = (rect) =>
			rect.width > 0 &&
			rect.height > 0 &&
			rect.left >= -1 &&
			rect.right <= innerWidth + 1 &&
			rect.top >= -1 &&
			rect.bottom <= innerHeight + 1;
		const head = document.querySelector('.panel.wide .panel-head');
		const close = document.querySelector('.panel.wide .panel-close');
		const headRect = head.getBoundingClientRect();
		const closeRect = close.getBoundingClientRect();
		const hit = document.elementFromPoint(
			(closeRect.left + closeRect.right) / 2,
			(closeRect.top + closeRect.bottom) / 2
		);
		return {
			headInside: inside(headRect),
			closeInside: inside(closeRect),
			closeHittable: close.contains(hit),
			headRect: { left: headRect.left, right: headRect.right, top: headRect.top, bottom: headRect.bottom },
			closeRect: { left: closeRect.left, right: closeRect.right, top: closeRect.top, bottom: closeRect.bottom }
		};
	});
	assert.equal(rotatedPanel.headInside, true, `旋转后详情 .panel-head 溢出视口: ${JSON.stringify(rotatedPanel.headRect)}`);
	assert.equal(rotatedPanel.closeInside, true, `旋转后详情 .panel-close 溢出视口: ${JSON.stringify(rotatedPanel.closeRect)}`);
	assert.equal(rotatedPanel.closeHittable, true, '旋转后详情关闭按钮不可点击');
	await page.locator('.panel.wide .panel-close').tap();
	await page.locator('.panel').waitFor({ state: 'detached' });

	// 2. P0-2：手机批量模式下选中书并设置操作后，「应用」按钮背景须为 --accent（非透明）。
	await page.goto(origin);
	await page.locator('main.grid .card').first().waitFor();
	await page.locator('.controls [aria-label="批量操作"]').tap();
	await page.locator('.batch-form .bar.compact').waitFor();
	await page.locator(`main.grid .card[data-id="${unreadBook.id}"]`).tap();
	await page.locator('.batch-form .ops-trigger').tap();
	await page.locator('.batch-sheet').waitFor();
	await page.locator('.batch-sheet select[aria-label="读完标记"]').selectOption('true');
	await page.locator('.batch-sheet [aria-label="关闭操作面板"]').tap();
	await page.locator('.batch-sheet').waitFor({ state: 'detached' });
	const applyBtn = page.locator('.batch-form .bar.compact button[type="submit"]');
	assert.equal(await applyBtn.isDisabled(), false, '设置操作后手机批量「应用」按钮应可用');
	const expectedAccent = await resolveCssColor(page, '--accent');
	// .btn 的 background-color 有 120ms 过渡，等禁用态过渡完成后再校验终态颜色。
	await page.waitForFunction((expected) => {
		const btn = document.querySelector('.batch-form .bar.compact button[type="submit"]');
		return btn && getComputedStyle(btn).backgroundColor === expected;
	}, expectedAccent, { timeout: 3000 });
	const applyBg = await applyBtn.evaluate((btn) => getComputedStyle(btn).backgroundColor);
	assert.notEqual(applyBg, 'rgba(0, 0, 0, 0)', '手机批量「应用」按钮不应透明');
	assert.equal(applyBg, expectedAccent, '手机批量「应用」按钮应使用 --accent 主色填充');
	await page.locator('.batch-form .bar.compact button', { hasText: '取消' }).tap();
	await page.locator('.batch-form').waitFor({ state: 'detached' });

	// 3. P0-3：浅色主题下网格 .badge-cover.pages 为白色且字号等于 .badge-cover，列表 .row > .pages 保持 muted。
	await page.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' });
	await page.waitForFunction(() => document.documentElement.style.colorScheme === 'light');
	await page.locator('main.grid .card .badge-cover.pages').first().waitFor();
	const gridBadge = await page.evaluate(() => {
		const badge = document.querySelector('main.grid .card .badge-cover.pages');
		const probe = document.createElement('span');
		probe.className = 'badge-cover';
		probe.textContent = '0P';
		document.body.append(probe);
		const badgeStyle = getComputedStyle(badge);
		const probeStyle = getComputedStyle(probe);
		const res = {
			color: badgeStyle.color,
			fontSize: badgeStyle.fontSize,
			expectedColor: probeStyle.color,
			expectedFontSize: probeStyle.fontSize
		};
		probe.remove();
		return res;
	});
	assert.equal(gridBadge.color, 'rgb(255, 255, 255)', '浅色主题下网格页数角标须保持白色');
	assert.equal(gridBadge.color, gridBadge.expectedColor);
	assert.equal(gridBadge.fontSize, gridBadge.expectedFontSize, '网格页数角标字号须与 .badge-cover 一致');

	await page.locator('.controls [aria-label="列表视图"]').tap();
	await page.locator('main.list .row > .pages').first().waitFor();
	const expectedMuted = await resolveCssColor(page, '--muted');
	const listPagesColor = await page.locator('main.list .row > .pages').first().evaluate((el) => getComputedStyle(el).color);
	assert.equal(listPagesColor, expectedMuted, '列表视图 .row > .pages 须保持 --muted 颜色');

	// 4. P0-4：320px 列表视图下 .pages、.added、.reading 互不相交且不越出 .row。
	await page.setViewportSize({ width: 320, height: 844 });
	await page.waitForFunction(() => innerWidth === 320);
	const list320 = await page.evaluate(() => {
		const rows = [...document.querySelectorAll('main.list .row')];
		const failures = [];
		const intersects = (a, b) =>
			!(a.right <= b.left + 0.5 || b.right <= a.left + 0.5 || a.bottom <= b.top + 0.5 || b.bottom <= a.top + 0.5);
		let readingChecked = 0;
		for (const row of rows) {
			const rowRect = row.getBoundingClientRect();
			if (row.scrollWidth > row.clientWidth + 1) {
				failures.push({ id: row.dataset.id, issue: 'row-overflow', diff: row.scrollWidth - row.clientWidth });
			}
			const cols = [
				['pages', row.querySelector(':scope > .pages')],
				['added', row.querySelector(':scope > .added')],
				['reading', row.querySelector(':scope > .reading')]
			];
			const boxes = [];
			for (const [name, el] of cols) {
				if (!el) continue;
				const r = el.getBoundingClientRect();
				if (name !== 'reading' && (r.width <= 0 || r.height <= 0)) {
					failures.push({ id: row.dataset.id, issue: `${name}-hidden` });
					continue;
				}
				if (r.width <= 0 || r.height <= 0) continue;
				if (name === 'reading') readingChecked += 1;
				if (
					r.left < rowRect.left - 1 ||
					r.right > rowRect.right + 1 ||
					r.top < rowRect.top - 1 ||
					r.bottom > rowRect.bottom + 1
				) {
					failures.push({ id: row.dataset.id, issue: `${name}-outside-row`, r, rowRect });
				}
				boxes.push([name, r]);
			}
			for (let i = 0; i < boxes.length; i++) {
				for (let j = i + 1; j < boxes.length; j++) {
					if (intersects(boxes[i][1], boxes[j][1])) {
						failures.push({
							id: row.dataset.id,
							issue: `${boxes[i][0]}-intersects-${boxes[j][0]}`,
							a: boxes[i][1],
							b: boxes[j][1]
						});
					}
				}
			}
		}
		return {
			rowCount: rows.length,
			readingChecked,
			pageOverflow: document.documentElement.scrollWidth - innerWidth,
			failures
		};
	});
	assert.equal(list320.rowCount, 3, '应渲染系列行与两本单本行');
	assert.equal(list320.readingChecked, 2, '两本单本行的 .reading 应均参与几何检查');
	assert.ok(list320.pageOverflow <= 1, `320px 列表页面出现横向溢出: ${list320.pageOverflow}px`);
	assert.deepEqual(list320.failures, [], '320px 列表视图列不应重叠或越出 .row');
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
	const show = (client, pageNo) => client.waitForFunction(([href, num]) =>
		document.querySelector('.strip-row a')?.getAttribute('href') === href &&
		document.querySelector('.strip-row .meta')?.textContent.includes(num + '/2') &&
		document.querySelector('.count')?.textContent === '1', [link, pageNo]);
	await Promise.all([show(page, 2), show(desktop, 2)]);
	// 这本书从未读结果里消失，但详情抽屉保持打开，仍然要显示最新进度。
	await card.waitFor({ state: 'detached' });
	await unread.locator('.reading-state .finished-button[aria-pressed="true"]').waitFor();
	assert.match(await unread.locator('.reading-state').innerText(), /读到第 2 页/);
	await unread.close();

	// 不等后台任务就消费响应体，避免测试替 Service Worker 掩盖 clone 时序问题。
	await page.waitForFunction(() => navigator.serviceWorker.controller !== null);
	const paths = [detail, detail + '/pages', (await api(detail + '/pages')).pages[1].url];
	await page.evaluate((urls) => Promise.all(urls.map(async (p) => {
		await (await fetch(p)).arrayBuffer();
	})), paths);
	await page.waitForFunction(async (urls) => {
		const cached = await Promise.all(urls.map((p) => caches.match(p)));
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
