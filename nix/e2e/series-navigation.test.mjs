// Chapter series mobile workflow, long-series quick chapter picker, and previous-chapter navigation.
import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import test, { after, before } from 'node:test';
import {
	loadChromium,
	makePng,
	makeTempDir,
	mobile,
	openContext,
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

test('手机分话系列：最近阅读作品入口、续读、跨话同步、分组切换与单位显示', { timeout: 60_000 }, async (t) => {
	const root = await makeTempDir(t, 'shuku-series-');
	const booksDir = join(root, 'books');
	const png = makePng(400, 600);
	for (let n = 1; n <= 11; n++) await writeRepeatedBook(booksDir, `新作品/第${String(n).padStart(2, '0')}话`, png, 3);
	for (let n = 1; n <= 3; n++) await writeRepeatedBook(booksDir, `姐姐作品/${String(n).padStart(4, '0')}_1.姐姐${n}`, png, 2);
	for (let n = 1; n <= 2; n++) await writeRepeatedBook(booksDir, `真卷作品/VOL_${n}`, png, 2);
	await writeRepeatedBook(booksDir, '独立单本', png, 2);

	const settingsPath = join(root, 'settings.json');
	await writeFile(settingsPath, JSON.stringify({ scan: { series_from_top_dir: true } }));
	const { origin, api } = await startLibrary(t, [
		'--data-dir', join(root, 'data'),
		'--content-dir', booksDir,
		'--settings', settingsPath
	]);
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

	const context = await openContext(t, browser, { ...mobile, serviceWorkers: 'block', reducedMotion: 'reduce' });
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

	// 点最近阅读标题进入系列页：检查「共 11 话，读完 3 话」、封面墙默认展示（不启快速选话工具栏）和「开始阅读 · 第04话」。
	await firstRecent.locator('.title').tap();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	assert.equal(await client.locator('main .meta').innerText(), '共 11 话，读完 3 话');
	assert.equal(await client.locator('main a.primary').innerText(), '开始阅读 · 第04话');
	assert.equal(await client.locator('ol.volumes').count(), 1);
	assert.equal(await client.locator('.chapter-grid').count(), 0);
	assert.equal(await client.locator('.chapter-tools').count(), 0);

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
	await client.locator('.paged').waitFor();
	await client.goBack();
	await client.waitForURL(`**/a/${chItems[5].id}/read`);
	await client.waitForFunction(() => document.querySelector('.top h1')?.textContent?.includes('第06话'));
	await client.locator('.paged').waitFor();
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
	await client.locator('ol.volumes').waitFor();
	// 系列页左上角返回应直接回到带原排序参数的书库页。
	await client.locator('nav.back-nav [aria-label="返回"]').tap();
	await client.waitForURL(origin + '/?sort=title');
	await client.locator('main .card').first().waitFor();

	// 从系列页进阅读器后在详情面板点「查看目录」直接退回原系列页，不制造 /s ↔ read 乒乓环。
	await client.locator('main .card', { hasText: '新作品' }).locator('a.title').tap();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	await client.locator(`a.volume[href="/a/${chItems[5].id}/read"]`).tap();
	await client.waitForURL(`**/a/${chItems[5].id}/read`);
	await client.locator('.paged').waitFor();
	await client.locator('.top [aria-label="详情"]').tap();
	await client.getByRole('tab', { name: '信息', exact: true }).tap();
	await client.getByRole('link', { name: '查看目录', exact: true }).tap();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	await client.locator('ol.volumes').waitFor();
	await client.goBack();
	await client.waitForURL(origin + '/?sort=title');
	await client.locator('main .card').first().waitFor();

	// 从主书库点系列封面直接开看；详情面板点「查看目录」入栈系列页，返回回阅读器（无面板），再点返回直回书库。
	await client.locator('main .card', { hasText: '新作品' }).locator('a.cover').tap();
	await client.waitForURL(/\/a\/\d+\/read$/);
	await client.locator('.paged').waitFor();
	await client.locator('.top [aria-label="详情"]').tap();
	await client.getByRole('tab', { name: '信息', exact: true }).tap();
	await client.getByRole('link', { name: '查看目录', exact: true }).tap();
	await client.waitForURL(`**/s/${chapterSeries.id}`);
	await client.locator('ol.volumes').waitFor();
	await client.goBack();
	await client.waitForURL(/\/a\/\d+\/read/);
	await client.locator('.paged').waitFor();
	assert.equal(await client.locator('.panel').count(), 0);
	await client.locator('.top [aria-label="返回"]').tap();
	await client.waitForURL(origin + '/?sort=title');
	await client.locator('main .card').first().waitFor();

	// 无站内来源页的直达阅读器（depth=0）：点左上角返回原地 replace 回书库，不留下可倒吸回阅读器的历史记录。
	const direct = await context.newPage();
	await direct.goto(`${origin}/a/${chItems[4].id}/read?panel=detail`);
	await direct.locator('.panel').waitFor();
	assert.ok(!new URL(direct.url()).searchParams.has('panel'), 'panel=detail 应作为一次性参数立即从地址剥离');
	await direct.getByRole('tab', { name: '信息', exact: true }).tap();
	await direct.getByRole('link', { name: '相关作品', exact: true }).tap();
	await direct.waitForURL(`**/a/${chItems[4].id}`);
	await direct.locator('main').waitFor();
	await direct.goBack();
	await direct.waitForURL(`**/a/${chItems[4].id}/read`);
	await direct.locator('.paged').waitFor();
	assert.equal(await direct.locator('.panel').count(), 0, '从详情返回后 panel=detail 不应重新弹开面板');
	const beforeDepth = await direct.evaluate(() => history.length);
	await direct.locator('.top [aria-label="返回"]').tap();
	await direct.waitForURL(origin + '/');
	await direct.locator('main .card').first().waitFor();
	assert.equal(await direct.evaluate(() => history.length), beforeDepth, '直达阅读器返回兜底应 replace 而非 push');
});

test('长系列快速选话：系列页紧凑网格、区间跳转、阅读器目录与宽窄屏切换', { timeout: 60_000 }, async (t) => {
	const root = await makeTempDir(t, 'shuku-picker-');
	const booksDir = join(root, 'books');
	const png = makePng(200, 300);

	// 65 话：第0话 + 第01~62话 + 第12.5话 + 番外 温泉回，覆盖 >24 紧凑网格、>50 分段与序号偏移精确跳话。
	const folders = ['长篇作品/第0话', '长篇作品/第12.5话', '长篇作品/番外 温泉回'];
	for (let n = 1; n <= 62; n++) folders.push(`长篇作品/第${String(n).padStart(2, '0')}话`);
	await Promise.all([
		...folders.map((rel) => writeRepeatedBook(booksDir, rel, png, rel.endsWith('第54话') || rel.endsWith('第55话') ? 2 : 1)),
		writeRepeatedBook(booksDir, '独立单本', png, 2)
	]);

	const settingsPath = join(root, 'settings.json');
	await writeFile(settingsPath, JSON.stringify({ scan: { series_from_top_dir: true } }));
	const { origin, api } = await startLibrary(t, [
		'--data-dir', join(root, 'data'),
		'--content-dir', booksDir,
		'--settings', settingsPath
	]);
	const grouped = await api('/api/search?sort=title&group=series');
	const longSeries = grouped.items.find((item) => item.series?.name === '长篇作品').series;
	assert.equal(longSeries.unit, 'chapter');
	const longItems = (await api(`/api/series/${longSeries.id}`)).items;
	assert.equal(longItems.length, 65);
	const solo = grouped.items.find((item) => item.title === '独立单本');
	const findCh = (suffix) => longItems.find((item) => item.title === `长篇作品 ${suffix}`);
	const ch0 = findCh('第0话');
	const ch12 = findCh('第12话');
	const ch54 = findCh('第54话');
	const ch55 = findCh('第55话');
	const ch56 = findCh('第56话');
	const ch58 = findCh('第58话');
	const chLast = findCh('番外 温泉回');
	assert.ok(ch0 && ch12 && ch54 && ch55 && ch56 && ch58 && chLast);

	// 标记第54话已读完，使系列续读落到第二区间（51–65）的第55话。
	await api(`/api/archives/${ch54.id}/progress`, {
		method: 'PUT',
		headers: { 'content-type': 'application/json' },
		body: JSON.stringify({ page: 1, client_time: 1000 })
	});

	// 1. 系列页 /s/[id]：>24 话默认紧凑网格、50 话区间、定位当前、正/倒序、精确跳话、关键词筛选与切回封面墙。
	const mobileCtx = await openContext(t, browser, { ...mobile, serviceWorkers: 'block', reducedMotion: 'reduce' });
	const page = await mobileCtx.newPage();
	await page.goto(`${origin}/s/${longSeries.id}`);
	await page.locator('.chapter-grid').waitFor();
	assert.equal(await page.locator('ol.volumes').count(), 0, '>24 话分话系列应默认使用紧凑网格');
	const viewGroup = page.getByRole('group', { name: '视图方式' });
	assert.equal(await viewGroup.getByRole('button', { name: '紧凑', exact: true }).getAttribute('aria-pressed'), 'true');
	assert.equal(await viewGroup.getByRole('button', { name: '封面', exact: true }).getAttribute('aria-pressed'), 'false');

	const rangeGroup = page.getByRole('group', { name: '区间选择' });
	const pills = rangeGroup.locator('button.range-pill');
	assert.deepEqual(
		(await pills.allInnerTexts()).map((s) => s.trim()),
		['1–50', '51–65']
	);
	assert.equal(await pills.nth(1).getAttribute('aria-pressed'), 'true');
	assert.equal(await page.getByRole('button', { name: '定位当前', exact: true }).count(), 0);
	assert.equal(await page.locator('.chapter-tile').count(), 15);
	assert.equal((await page.locator('.chapter-tile[aria-current="page"]').innerText()).trim(), '第55话');

	// 切到 1–50 区间，验证定位当前出现并能跳回包含第55话的区间。
	await pills.nth(0).tap();
	assert.equal(await pills.nth(0).getAttribute('aria-pressed'), 'true');
	assert.equal(await page.locator('.chapter-tile').count(), 50);
	assert.equal((await page.locator('.chapter-tile').first().innerText()).trim(), '第0话');
	const locateBtn = page.getByRole('button', { name: '定位当前', exact: true });
	await locateBtn.waitFor();
	await locateBtn.tap();
	assert.equal(await pills.nth(1).getAttribute('aria-pressed'), 'true');
	assert.equal(await locateBtn.count(), 0);
	assert.equal((await page.locator('.chapter-tile[aria-current="page"]').innerText()).trim(), '第55话');

	// 切换倒序 / 正序，区间标签与首项随之切换。
	const sortGroup = page.getByRole('group', { name: '排序方式' });
	await sortGroup.getByRole('button', { name: '倒序', exact: true }).tap();
	assert.equal(await sortGroup.getByRole('button', { name: '倒序', exact: true }).getAttribute('aria-pressed'), 'true');
	assert.deepEqual(
		(await pills.allInnerTexts()).map((s) => s.trim()),
		['65–16', '15–1']
	);
	assert.equal((await page.locator('.chapter-tile').first().innerText()).trim(), '番外 温泉回');
	assert.equal((await page.locator('.chapter-tile[aria-current="page"]').innerText()).trim(), '第55话');
	await sortGroup.getByRole('button', { name: '正序', exact: true }).tap();
	assert.deepEqual(
		(await pills.allInnerTexts()).map((s) => s.trim()),
		['1–50', '51–65']
	);
	assert.equal((await page.locator('.chapter-tile').first().innerText()).trim(), '第0话');

	// 关键词筛选、小数话号与数字精确跳话 + Enter（即使第0话使序号偏移，搜 12 仍精确跳第12话而非第11话）。
	const searchInput = page.locator('.chapter-search input');
	await searchInput.fill('温泉');
	assert.equal(await page.locator('.range-row').count(), 0);
	assert.equal(await page.locator('.chapter-tile').count(), 1);
	assert.equal((await page.locator('.chapter-tile').first().innerText()).trim(), '番外 温泉回');
	await page.getByRole('button', { name: '清除搜索', exact: true }).tap();
	assert.equal(await searchInput.inputValue(), '');
	await page.locator('.range-row').waitFor();

	await searchInput.fill('12.5');
	assert.equal((await page.locator('.chapter-tile').first().innerText()).trim(), '第12.5话');
	await searchInput.fill('12');
	assert.equal((await page.locator('.chapter-tile').first().innerText()).trim(), '第12话');
	await searchInput.press('Enter');
	await page.waitForURL(`**/a/${ch12.id}/read`);
	await page.locator('.paged').waitFor();

	// 返回系列页，验证切回「封面」封面墙并可切回「紧凑」。
	await page.goBack();
	await page.waitForURL(`**/s/${longSeries.id}`);
	await page.locator('.chapter-grid').waitFor();
	await viewGroup.getByRole('button', { name: '封面', exact: true }).tap();
	assert.equal(await viewGroup.getByRole('button', { name: '封面', exact: true }).getAttribute('aria-pressed'), 'true');
	await page.locator('ol.volumes').waitFor();
	assert.equal(await page.locator('.chapter-grid').count(), 0);
	assert.equal(await page.locator('ol.volumes a.volume').count(), 15);
	await viewGroup.getByRole('button', { name: '紧凑', exact: true }).tap();
	await page.locator('.chapter-grid').waitFor();

	// 2. 阅读器内独立单本无「目录」页签与视图切换（窄屏 + 宽屏）。
	await page.goto(`${origin}/a/${solo.id}/read`);
	await page.locator('.paged').waitFor();
	await page.locator('.top [aria-label="详情"]').tap();
	await page.locator('.detail-tabs').waitFor();
	assert.deepEqual(
		(await page.locator('.detail-tabs [role="tab"]').allInnerTexts()).map((s) => s.trim()),
		['页面', '信息', '相似']
	);
	assert.equal(await page.locator('.overview-switch').count(), 0);

	// 3. 阅读器内手机 320px + 125% 大字号：4 页签零溢出、目录懒加载、当前话高亮、SPA replace 切话单次返回退出。
	await page.setViewportSize({ width: 320, height: 844 });
	await page.goto(`${origin}/s/${longSeries.id}`);
	await page.evaluate(() => { document.documentElement.style.fontSize = '125%'; });
	await page.locator('.chapter-grid').waitFor();
	await page.locator('.chapter-tile[aria-current="page"]').tap();
	await page.waitForURL(`**/a/${ch55.id}/read`);
	await page.locator('.paged').waitFor();

	let mobileSeriesFetches = 0;
	const onMobileReq = (req) => {
		if (new URL(req.url()).pathname === `/api/series/${longSeries.id}`) mobileSeriesFetches += 1;
	};
	page.on('request', onMobileReq);
	await page.locator('.top [aria-label="详情"]').tap();
	await page.locator('.detail-tabs').waitFor();
	assert.deepEqual(
		(await page.locator('.detail-tabs [role="tab"]').allInnerTexts()).map((s) => s.trim()),
		['页面', '目录', '信息', '相似']
	);
	const tabLayout = await page.evaluate(() => {
		const panel = document.querySelector('.panel');
		const tabs = document.querySelector('.detail-tabs');
		const buttons = [...document.querySelectorAll('.detail-tabs [role="tab"]')];
		const tabsRect = tabs.getBoundingClientRect();
		const clipped = buttons.some((btn) => {
			const r = btn.getBoundingClientRect();
			return r.left < tabsRect.left - 1 || r.right > tabsRect.right + 1 || btn.scrollWidth > btn.clientWidth + 1;
		});
		return {
			panelOverflow: panel.scrollWidth - panel.clientWidth,
			tabsOverflow: tabs.scrollWidth - tabs.clientWidth,
			clipped
		};
	});
	assert.ok(tabLayout.panelOverflow <= 1, `阅读器详情窄屏大字号横向溢出: ${tabLayout.panelOverflow}px`);
	assert.ok(tabLayout.tabsOverflow <= 1, `阅读器详情四页签横向溢出: ${tabLayout.tabsOverflow}px`);
	assert.equal(tabLayout.clipped, false, '阅读器详情四页签按钮被裁切');
	assert.equal(mobileSeriesFetches, 0, '停在「页面」页签时不应提前请求系列目录');

	const tocLoaded = page.waitForResponse(`${origin}/api/series/${longSeries.id}`);
	await page.getByRole('tab', { name: '目录', exact: true }).tap();
	await tocLoaded;
	assert.equal(mobileSeriesFetches, 1);
	await page.locator('.overview-pages .chapter-grid').waitFor();
	assert.equal(
		await page.locator('.overview-pages .range-pill.active').innerText(),
		'51–65'
	);
	const mobileCurrentTile = page.locator('.overview-pages .chapter-tile[aria-current="page"]');
	assert.equal((await mobileCurrentTile.innerText()).trim(), '第55话');
	assert.equal(await mobileCurrentTile.evaluate((el) => el.classList.contains('active')), true);

	// 验证目录顶部「上一话 / 下一话」快捷栏在 320px/125% 深浅色下零溢出、等宽不裁切，且 SPA replace 切话单次返回退出。
	const checkQuickNavLayout = async (client, label) => {
		const stats = await client.evaluate(() => {
			const panel = document.querySelector('.panel');
			const nav = document.querySelector('.overview-pages .chapter-quick-nav');
			const picker = document.querySelector('.overview-pages .chapter-picker');
			const items = [...nav.children];
			const navRect = nav.getBoundingClientRect();
			const pickerRect = picker?.getBoundingClientRect();
			const widths = items.map((el) => el.getBoundingClientRect().width);
			const clipped = items.some((el) => {
				const r = el.getBoundingClientRect();
				return r.left < navRect.left - 1 || r.right > navRect.right + 1 || el.scrollWidth > el.clientWidth + 1;
			});
			const hittable = items.every((el) => {
				if (el.disabled) return true;
				const r = el.getBoundingClientRect();
				const hit = document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2);
				return el.contains(hit);
			});
			return {
				panelOverflow: panel ? panel.scrollWidth - panel.clientWidth : 999,
				navOverflow: nav.scrollWidth - nav.clientWidth,
				abovePicker: !pickerRect || navRect.bottom <= pickerRect.top + 1,
				equalWidth: widths.length === 2 && Math.abs(widths[0] - widths[1]) <= 1.5,
				clipped,
				hittable
			};
		});
		assert.ok(stats.panelOverflow <= 1, `${label}: 面板横向溢出 ${stats.panelOverflow}px`);
		assert.ok(stats.navOverflow <= 1, `${label}: 目录快捷栏横向溢出 ${stats.navOverflow}px`);
		assert.equal(stats.abovePicker, true, `${label}: 目录快捷栏应位于 ChapterPicker 上方`);
		assert.equal(stats.equalWidth, true, `${label}: 上一话与下一话按钮应保持对称等宽`);
		assert.equal(stats.clipped, false, `${label}: 目录快捷栏按钮被裁切`);
		assert.equal(stats.hittable, true, `${label}: 目录快捷栏可用按钮应可直接命中`);
	};
	for (const colorScheme of ['dark', 'light']) {
		await page.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
		await page.waitForFunction((scheme) => document.documentElement.style.colorScheme === scheme, colorScheme);
		await checkQuickNavLayout(page, `手机目录快捷栏(${colorScheme})`);
	}
	await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' });
	const mobileQuickNav = page.locator('.overview-pages .chapter-quick-nav');
	assert.equal(await mobileQuickNav.getByRole('link', { name: '上一话', exact: true }).getAttribute('href'), `/a/${ch54.id}/read`);
	assert.equal(await mobileQuickNav.getByRole('link', { name: '下一话', exact: true }).getAttribute('href'), `/a/${ch56.id}/read`);
	page.off('request', onMobileReq);

	await mobileQuickNav.getByRole('link', { name: '上一话', exact: true }).tap();
	await page.waitForURL(`**/a/${ch54.id}/read`);
	await page.locator('.paged').waitFor();
	assert.equal(await page.locator('.panel').count(), 0);
	await page.locator('.top [aria-label="详情"]').tap();
	await page.getByRole('tab', { name: '目录', exact: true }).tap();
	await page.locator('.overview-pages .chapter-grid').waitFor();
	await mobileQuickNav.getByRole('link', { name: '下一话', exact: true }).tap();
	await page.waitForURL(`**/a/${ch55.id}/read`);
	await page.locator('.paged').waitFor();
	await page.locator('.top [aria-label="详情"]').tap();
	await page.getByRole('tab', { name: '目录', exact: true }).tap();
	await page.locator('.overview-pages .chapter-grid').waitFor();

	await page.locator('.overview-pages .chapter-tile', { hasText: '第58话' }).tap();
	await page.waitForURL(`**/a/${ch58.id}/read`);
	await page.locator('.paged').waitFor();
	assert.equal(await page.locator('.panel').count(), 0);
	await page.goBack();
	await page.waitForURL(`**/s/${longSeries.id}`);

	// 首话与末话边界：不可用方向呈禁用态且两侧仍保持对称零溢出。
	await page.goto(`${origin}/a/${ch0.id}/read`);
	await page.evaluate(() => { document.documentElement.style.fontSize = '125%'; });
	await page.locator('.paged').waitFor();
	await page.locator('.top [aria-label="详情"]').tap();
	await page.getByRole('tab', { name: '目录', exact: true }).tap();
	await page.locator('.overview-pages .chapter-quick-nav').waitFor();
	assert.equal(await mobileQuickNav.getByRole('button', { name: '上一话', exact: true }).isDisabled(), true);
	assert.equal(await mobileQuickNav.getByRole('link', { name: '下一话', exact: true }).count(), 1);
	await checkQuickNavLayout(page, '手机首话目录快捷栏');

	await page.goto(`${origin}/a/${chLast.id}/read`);
	await page.evaluate(() => { document.documentElement.style.fontSize = '125%'; });
	await page.locator('.paged').waitFor();
	await page.locator('.top [aria-label="详情"]').tap();
	await page.getByRole('tab', { name: '目录', exact: true }).tap();
	await page.locator('.overview-pages .chapter-quick-nav').waitFor();
	assert.equal(await mobileQuickNav.getByRole('link', { name: '上一话', exact: true }).count(), 1);
	assert.equal(await mobileQuickNav.getByRole('button', { name: '下一话', exact: true }).isDisabled(), true);
	await checkQuickNavLayout(page, '手机末话目录快捷栏');

	// 4. 宽屏桌面端：独立单本无切换；系列书默认「页面」，切到「目录」懒加载一次，点当前话直接关闭面板。
	const desktopCtx = await openContext(t, browser, {
		viewport: { width: 1280, height: 800 },
		serviceWorkers: 'block',
		reducedMotion: 'reduce'
	});
	const desktop = await desktopCtx.newPage();
	await desktop.goto(`${origin}/a/${solo.id}/read`);
	await desktop.locator('.paged').waitFor();
	await desktop.locator('.top [aria-label="详情"]').click();
	await desktop.locator('.panel').waitFor();
	assert.equal(await desktop.locator('.overview-switch').count(), 0);
	assert.equal(await desktop.getByRole('button', { name: '目录', exact: true }).count(), 0);

	await desktop.goto(`${origin}/s/${longSeries.id}`);
	await desktop.locator('.chapter-grid').waitFor();
	await desktop.locator('.chapter-tile[aria-current="page"]').click();
	await desktop.waitForURL(`**/a/${ch55.id}/read`);
	await desktop.locator('.paged').waitFor();
	let desktopSeriesFetches = 0;
	desktop.on('request', (req) => {
		if (new URL(req.url()).pathname === `/api/series/${longSeries.id}`) desktopSeriesFetches += 1;
	});
	await desktop.locator('.top [aria-label="详情"]').click();
	const switchGroup = desktop.locator('.overview-switch').getByRole('group', { name: '视图切换' });
	await switchGroup.waitFor();
	assert.equal(await switchGroup.getByRole('button', { name: '页面', exact: true }).getAttribute('aria-pressed'), 'true');
	assert.equal(await switchGroup.getByRole('button', { name: '目录', exact: true }).getAttribute('aria-pressed'), 'false');
	assert.equal(await desktop.locator('.overview-pages .chapter-quick-nav').count(), 0);
	assert.equal(desktopSeriesFetches, 0, '宽屏默认「页面」不应提前请求系列目录');

	const desktopToc = desktop.waitForResponse(`${origin}/api/series/${longSeries.id}`);
	await switchGroup.getByRole('button', { name: '目录', exact: true }).click();
	await desktopToc;
	assert.equal(desktopSeriesFetches, 1);
	await desktop.locator('.overview-pages .chapter-grid').waitFor();
	assert.match(await desktop.locator('.overview-switch').innerText(), /共 65 话，读完 1 话/);
	await checkQuickNavLayout(desktop, '桌面目录快捷栏');
	const desktopQuickNav = desktop.locator('.overview-pages .chapter-quick-nav');
	assert.equal(await desktopQuickNav.getByRole('link', { name: '上一话', exact: true }).getAttribute('href'), `/a/${ch54.id}/read`);
	assert.equal(await desktopQuickNav.getByRole('link', { name: '下一话', exact: true }).getAttribute('href'), `/a/${ch56.id}/read`);
	const currentTile = desktop.locator('.overview-pages .chapter-tile[aria-current="page"]');
	assert.equal((await currentTile.innerText()).trim(), '第55话');
	await currentTile.click();
	await desktop.locator('.panel').waitFor({ state: 'detached' });
	assert.equal(new URL(desktop.url()).pathname, `/a/${ch55.id}/read`);

	// 同阅读器实例再次打开详情：复用已加载目录，不重复请求 /api/series/{id}；通过目录快捷「上一话」SPA replace 切话并单次返回退出。
	await desktop.locator('.top [aria-label="详情"]').click();
	await desktop.locator('.overview-pages .chapter-grid').waitFor();
	assert.equal(desktopSeriesFetches, 1);
	await desktopQuickNav.getByRole('link', { name: '上一话', exact: true }).click();
	await desktop.waitForURL(`**/a/${ch54.id}/read`);
	await desktop.locator('.paged').waitFor();
	assert.equal(await desktop.locator('.panel').count(), 0);
	await desktop.goBack();
	await desktop.waitForURL(`**/s/${longSeries.id}`);
});

test('上一话便捷跳转：翻页首话提示、滚动顶部上一话栏与目录快捷切话', { timeout: 60_000 }, async (t) => {
	const root = await makeTempDir(t, 'shuku-prev-ch-');
	const booksDir = join(root, 'books');
	const png = makePng(400, 600);
	await Promise.all([
		writeRepeatedBook(booksDir, '回翻作品/第01话', png, 3),
		writeRepeatedBook(booksDir, '回翻作品/第02话', png, 3),
		writeRepeatedBook(booksDir, '回翻作品/第03话', png, 1),
		writeRepeatedBook(booksDir, '独立单本', png, 3)
	]);

	const settingsPath = join(root, 'settings.json');
	await writeFile(settingsPath, JSON.stringify({ scan: { series_from_top_dir: true } }));
	const { origin, api } = await startLibrary(t, [
		'--data-dir', join(root, 'data'),
		'--content-dir', booksDir,
		'--settings', settingsPath
	]);
	const grouped = await api('/api/search?sort=title&group=series');
	const workSeries = grouped.items.find((item) => item.series?.name === '回翻作品').series;
	const [ch1, ch2, ch3] = (await api(`/api/series/${workSeries.id}`)).items;
	const solo = grouped.items.find((item) => item.title === '独立单本');
	assert.ok(ch1 && ch2 && ch3 && solo);

	const context = await openContext(t, browser, { ...mobile, serviceWorkers: 'block', reducedMotion: 'reduce' });
	const page = await context.newPage();

	// 1. 翻页模式：第 2 话首页倒翻弹出对称上一话提示，可关闭或前翻自动收起，点击「上一话」走 SPA replace 单次返回退出。
	await page.goto(`${origin}/s/${workSeries.id}`);
	await page.locator(`a.volume[href="/a/${ch2.id}/read"]`).tap();
	await page.waitForURL(`**/a/${ch2.id}/read`);
	await page.locator('.paged').waitFor();
	assert.equal(await page.locator('.prev-volume').count(), 0);

	// 默认从右往左：轻点右侧三分之一倒翻，在首页触发「已是这一话第一页」+「上一话」。
	await page.locator('.paged').tap({ position: { x: 350, y: 300 } });
	const prevPrompt = page.locator('.prev-volume');
	await prevPrompt.waitFor();
	assert.match(await prevPrompt.innerText(), /已是这一话第一页/);
	assert.equal(await prevPrompt.getByRole('link', { name: '上一话', exact: true }).getAttribute('href'), `/a/${ch1.id}/read`);
	assert.equal(await page.locator('.next-volume').count(), 0);

	// 在 320px / 125% 深浅色下验证首话提示零溢出、按钮完整可见可点击。
	await page.setViewportSize({ width: 320, height: 844 });
	await page.evaluate(() => { document.documentElement.style.fontSize = '125%'; });
	for (const colorScheme of ['dark', 'light']) {
		await page.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
		await page.waitForFunction((scheme) => document.documentElement.style.colorScheme === scheme, colorScheme);
		const fit = await page.evaluate(() => {
			const el = document.querySelector('.prev-volume');
			const r = el.getBoundingClientRect();
			const link = el.querySelector('a');
			const close = el.querySelector('button[aria-label="关闭"]');
			const lr = link.getBoundingClientRect();
			const cr = close.getBoundingClientRect();
			const lHit = document.elementFromPoint((lr.left + lr.right) / 2, (lr.top + lr.bottom) / 2);
			const cHit = document.elementFromPoint((cr.left + cr.right) / 2, (cr.top + cr.bottom) / 2);
			return {
				overflow: el.scrollWidth - el.clientWidth,
				inside: r.left >= -1 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1,
				hittable: link.contains(lHit) && close.contains(cHit)
			};
		});
		assert.ok(fit.overflow <= 1, `翻页首话提示(${colorScheme})横向溢出: ${fit.overflow}px`);
		assert.equal(fit.inside, true, `翻页首话提示(${colorScheme})超出视口`);
		assert.equal(fit.hittable, true, `翻页首话提示(${colorScheme})按钮不可点击`);
	}
	await page.setViewportSize({ width: 390, height: 844 });
	await page.evaluate(() => { document.documentElement.style.fontSize = '100%'; });
	await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' });

	// 点击关闭按钮收起提示。
	await prevPrompt.locator('[aria-label="关闭"]').tap();
	await prevPrompt.waitFor({ state: 'detached' });

	// 再次倒翻弹出提示，向前翻页自动收起。
	await page.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await prevPrompt.waitFor();
	await page.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await page.waitForURL('**?page=1');
	await prevPrompt.waitFor({ state: 'detached' });

	// 退回第 1 页不弹出提示，继续倒翻再次弹出，点击「上一话」SPA replace 切到第 1 话。
	await page.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await page.waitForURL('**?page=0');
	assert.equal(await prevPrompt.count(), 0);
	await page.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await prevPrompt.waitFor();
	await prevPrompt.getByRole('link', { name: '上一话', exact: true }).tap();
	await page.waitForURL(`**/a/${ch1.id}/read`);
	await page.locator('.paged').waitFor();
	// 第 1 话无上一话：首页倒翻不得弹出提示。
	await page.locator('.paged').tap({ position: { x: 350, y: 300 } });
	assert.equal(await prevPrompt.count(), 0);
	// 单次返回直接退出阅读器回到系列页。
	await page.goBack();
	await page.waitForURL(`**/s/${workSeries.id}`);

	// 单页末话：倒翻弹出上一话提示，前翻立即清除上一话提示（不残留）。
	await page.locator(`a.volume[href="/a/${ch3.id}/read"]`).tap();
	await page.waitForURL(`**/a/${ch3.id}/read`);
	await page.locator('.paged').waitFor();
	await page.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await prevPrompt.waitFor();
	await page.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await prevPrompt.waitFor({ state: 'detached' });
	await page.goBack();
	await page.waitForURL(`**/s/${workSeries.id}`);

	// 2. 滚动模式：第 2 话顶部内联 .prev-volume-bar 不盖图、不偏移页码、不产生负进度，滚顶点击 SPA replace 切回第 1 话。
	await page.evaluate(() => localStorage.setItem('shuku.settings', JSON.stringify({ mode: 'scroll' })));
	await page.goto(`${origin}/s/${workSeries.id}`);
	await page.locator(`a.volume[href="/a/${ch2.id}/read"]`).tap();
	await page.waitForURL(`**/a/${ch2.id}/read`);
	await page.locator('.scroll').waitFor();
	await page.locator('.scroll .prev-volume-bar').waitFor();
	const scrollInit = await page.evaluate(() => {
		const scroller = document.querySelector('.scroll');
		const bar = scroller.querySelector(':scope > .prev-volume-bar');
		const slots = [...scroller.querySelectorAll(':scope > .scroll-page')];
		const barRect = bar.getBoundingClientRect();
		const slot0Rect = slots[0].getBoundingClientRect();
		return {
			slotCount: slots.length,
			indices: slots.map((el) => Number(el.dataset.index)),
			barBeforeFirst: bar.nextElementSibling === slots[0],
			noOverlap: barRect.bottom <= slot0Rect.top + 1,
			slot0Offset: slots[0].offsetTop,
			scrollTop: scroller.scrollTop
		};
	});
	assert.equal(scrollInit.slotCount, 3);
	assert.deepEqual(scrollInit.indices, [0, 1, 2]);
	assert.equal(scrollInit.barBeforeFirst, true);
	assert.equal(scrollInit.noOverlap, true, '.prev-volume-bar 不得覆盖第一页图片');
	assert.ok(scrollInit.slot0Offset > 0, '.prev-volume-bar 应位于第一页上方');
	assert.ok(
		Math.abs(scrollInit.scrollTop - scrollInit.slot0Offset) <= 2,
		`初次打开滚动阅读器应精准定位到第一页 (scrollTop=${scrollInit.scrollTop}, slot0=${scrollInit.slot0Offset})`
	);
	assert.equal((await page.locator('.top .counter').innerText()).trim(), '1 / 3');

	// 滚到 scrollTop = 0 露出顶部「上一话」，页码保持 1 / 3 且地址不含负页码。
	await page.evaluate(async () => {
		const scroller = document.querySelector('.scroll');
		scroller.scrollTop = 0;
		scroller.dispatchEvent(new Event('scroll'));
		await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
	});
	assert.equal((await page.locator('.top .counter').innerText()).trim(), '1 / 3');
	assert.ok(!new URL(page.url()).searchParams.get('page')?.startsWith('-'));
	const barLink = page.locator('.prev-volume-bar a');
	assert.equal((await barLink.innerText()).trim(), '上一话');
	assert.equal(await barLink.getAttribute('href'), `/a/${ch1.id}/read`);
	assert.equal(
		await barLink.evaluate((el) => {
			const r = el.getBoundingClientRect();
			const hit = document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2);
			return r.top >= 0 && r.bottom <= innerHeight && el.contains(hit);
		}),
		true,
		'滚到顶部后 .prev-volume-bar 链接应可见且可点击'
	);

	// 点击顶部「上一话」走 SPA replace 切到第 1 话，第 1 话不渲染 .prev-volume-bar，单次返回直回系列页。
	await barLink.tap();
	await page.waitForURL(`**/a/${ch1.id}/read`);
	await page.locator('.scroll').waitFor();
	assert.equal(await page.locator('.prev-volume-bar').count(), 0, '首话滚动模式不应渲染 .prev-volume-bar');
	await page.goBack();
	await page.waitForURL(`**/s/${workSeries.id}`);

	// 独立单本滚动模式不渲染 .prev-volume-bar。
	await page.goto(`${origin}/a/${solo.id}/read`);
	await page.locator('.scroll').waitFor();
	assert.equal(await page.locator('.prev-volume-bar').count(), 0, '独立单本滚动模式不应渲染 .prev-volume-bar');
});
