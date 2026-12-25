// Portrait spread splitting, book/turn direction decoupling, per-book overrides,
// fullscreen bottom scrubber, and interactive top progress scrubber (RTL/LTR/rotated/scroll).
import assert from 'node:assert/strict';
import { join } from 'node:path';
import test, { after, before } from 'node:test';
import {
	loadChromium,
	makePng,
	makeTempDir,
	mobile,
	openContext,
	startLibrary,
	waitCounter,
	writeBook
} from './helpers.mjs';

let browser;
before(async () => {
	const chromium = await loadChromium();
	browser = await chromium.launch();
});
after(async () => {
	await browser?.close();
});

test('手机竖屏拆跨页：比例阈值、书本与翻页方向解耦、单页临时整页与单本覆盖', { timeout: 60_000 }, async (t) => {
	const root = await makeTempDir(t, 'shuku-split-');
	const booksDir = join(root, 'books');
	const portrait = makePng(400, 600);
	const slightlyWide = makePng(440, 400);
	const spread = makePng(800, 500);

	await writeBook(booksDir, 'A_日漫跨页', [portrait, slightlyWide, spread, portrait]);
	await writeBook(booksDir, 'B_另一本跨页', [spread, portrait]);

	const { origin, api } = await startLibrary(t, ['--data-dir', join(root, 'data'), '--content-dir', booksDir]);
	const { items } = await api('/api/search?sort=title');
	assert.equal(items.length, 2);
	const [bookA, bookB] = items;

	const context = await openContext(t, browser, { ...mobile, serviceWorkers: 'block', reducedMotion: 'reduce' });
	const client = await context.newPage();
	const counterText = () => client.locator('.top .counter').innerText();

	await client.goto(`${origin}/a/${bookA.id}/read`);
	await client.locator('.paged').waitFor();
	await waitCounter(client, '1 / 4');
	assert.equal(await client.locator('.split-toggle').count(), 0);

	// 默认书本方向=右→左、翻页方向=跟随：点左侧进入第2页（440x400，宽高比 1.1 < 1.2，不拆跨页）。
	await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await waitCounter(client, '2 / 4');
	assert.equal(await client.locator('.split-toggle').count(), 0);
	assert.equal(await client.locator('img.page.split').count(), 0);

	// 再点左侧进入第3页（800x500，宽高比 1.6 >= 1.2，竖屏自动先拆右半页）。
	await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await waitCounter(client, '3·右 / 4');
	assert.equal(await client.locator('img.page.split.right-half').count(), 1);
	const splitBtn = client.locator('.split-toggle');
	await splitBtn.waitFor();
	assert.equal((await splitBtn.innerText()).trim(), '整页');

	// The panel can fit while the segmented control clips its last button.
	await client.locator('.top [aria-label="阅读设置"]').tap();
	await client.locator('.panel .settings').waitFor();
	await client.setViewportSize({ width: 320, height: 844 });
	await client.evaluate(() => { document.documentElement.style.fontSize = '125%'; });
	const bookSettings = client.locator('section[aria-label="这本书的阅读设置"]');
	const deviceSettings = client.locator('section[aria-label="这台设备的阅读设置"]');
	for (const colorScheme of ['dark', 'light']) {
		await client.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
		await client.waitForFunction((scheme) => {
			if (document.documentElement.style.colorScheme !== scheme) return false;
			const accent = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim();
			const buttons = [...document.querySelectorAll('.settings .segmented button.on')];
			if (!accent || buttons.length === 0) return false;
			const probe = document.createElement('span');
			probe.style.color = accent;
			document.body.append(probe);
			const expected = getComputedStyle(probe).color;
			probe.remove();
			return buttons.every((btn) => getComputedStyle(btn).backgroundColor === expected);
		}, colorScheme);
		const overflow = await client.evaluate(() => {
			const panel = document.querySelector('.panel');
			return panel ? panel.scrollWidth - panel.clientWidth : 999;
		});
		assert.ok(overflow <= 1, `阅读设置窄屏大字号(${colorScheme})出现横向溢出: ${overflow}px`);

		// 「书本方向」说明以日漫 / 国漫、美漫解释，单本区展示实时解析后的「跟随」值，「条漫」与「翻页方向」零溢出。
		const bookDirHint = await bookSettings.getByRole('group', { name: '书本方向' }).locator('..').locator('.setting-hint').innerText();
		assert.match(bookDirHint, /日漫.*右→左.*国漫、美漫.*左→右/);
		assert.match(bookDirHint, /“跟随”当前为右→左/);
		const deviceDirHint = await deviceSettings.getByRole('group', { name: '书本方向' }).locator('..').locator('.setting-hint').innerText();
		assert.match(deviceDirHint, /日漫.*右→左.*国漫、美漫.*左→右/);
		const webtoonGroup = bookSettings.getByRole('group', { name: '条漫' });
		assert.ok(
			await webtoonGroup.evaluate((group) => group.scrollWidth <= group.clientWidth + 1),
			`单本「条漫」分段按钮(${colorScheme})出现横向溢出`
		);
		const turnDirection = client.getByRole('group', { name: '翻页方向' });
		assert.ok(await turnDirection.evaluate((group) => group.scrollWidth <= group.clientWidth + 1));

		// 分段选中态 .segmented button.on 必须与未选中兄弟和底槽有清晰对比度，文字在强调色上可读。
		const contrastCheck = await client.evaluate(() => {
			const toRgba = (css) => {
				const canvas = document.createElement('canvas');
				canvas.width = canvas.height = 1;
				const ctx = canvas.getContext('2d');
				ctx.clearRect(0, 0, 1, 1);
				ctx.fillStyle = css;
				ctx.fillRect(0, 0, 1, 1);
				const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data;
				return [r, g, b, a / 255];
			};
			const lum = ([r, g, b]) => {
				const [R, G, B] = [r, g, b].map((v) => {
					const c = v / 255;
					return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
				});
				return 0.2126 * R + 0.7152 * G + 0.0722 * B;
			};
			const ratio = (a, b) => {
				const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p);
				return (x + 0.05) / (y + 0.05);
			};
			const bad = [];
			for (const group of document.querySelectorAll('.settings .segmented')) {
				const active = group.querySelector('button.on');
				const inactive = group.querySelector('button:not(.on)');
				if (!active || !inactive) continue;
				const activeStyle = getComputedStyle(active);
				const inactiveStyle = getComputedStyle(inactive);
				const groupStyle = getComputedStyle(group);
				const activeBg = toRgba(activeStyle.backgroundColor);
				const activeFg = toRgba(activeStyle.color);
				const inactiveBg = toRgba(inactiveStyle.backgroundColor);
				const trackBg = inactiveBg[3] > 0.5 ? inactiveBg : toRgba(groupStyle.backgroundColor);
				const bgVsTrack = ratio(activeBg, trackBg);
				const fgVsBg = ratio(activeFg, activeBg);
				if (activeBg[3] < 0.99 || activeStyle.backgroundColor === inactiveStyle.backgroundColor || bgVsTrack < 3 || fgVsBg < 3) {
					bad.push({ label: group.getAttribute('aria-label'), bgVsTrack, fgVsBg, active: activeStyle.backgroundColor, inactive: inactiveStyle.backgroundColor });
				}
			}
			return bad;
		});
		assert.deepEqual(contrastCheck, [], `阅读设置分段按钮选中态对比度不足(${colorScheme})`);

		// 滚动 .settings 时，.panel-head 保持固定在面板顶部且关闭按钮可命中。
		const pinned = await client.evaluate(() => {
			const settings = document.querySelector('.panel .settings');
			const head = document.querySelector('.panel .panel-head');
			const closeBtn = head.querySelector('[aria-label="关闭"]');
			const beforeTop = head.getBoundingClientRect().top;
			const scrollable = settings.scrollHeight > settings.clientHeight;
			settings.scrollTop = settings.scrollHeight;
			const scrolled = settings.scrollTop;
			const afterRect = head.getBoundingClientRect();
			const closeRect = closeBtn.getBoundingClientRect();
			const hit = document.elementFromPoint(
				(closeRect.left + closeRect.right) / 2,
				(closeRect.top + closeRect.bottom) / 2
			);
			settings.scrollTop = 0;
			return {
				scrollable,
				scrolled,
				beforeTop,
				afterTop: afterRect.top,
				visible: closeBtn.checkVisibility({ checkOpacity: true }),
				hittable: closeBtn.contains(hit)
			};
		});
		assert.equal(pinned.scrollable, true, `320px/125%(${colorScheme})下设置列表应可滚动`);
		assert.ok(pinned.scrolled > 0);
		assert.ok(pinned.afterTop >= 0 && Math.abs(pinned.afterTop - pinned.beforeTop) <= 1, '滚动设置列表时 .panel-head 未保持固定');
		assert.equal(pinned.visible && pinned.hittable, true, '滚动设置列表后关闭按钮应保持可见可点击');
	}
	// 验证更改设备默认「书本方向」后，单本「这本书」的「跟随」说明实时同步更新。
	await deviceSettings.getByRole('group', { name: '书本方向' }).getByRole('button', { name: '左→右', exact: true }).tap();
	assert.match(
		await bookSettings.getByRole('group', { name: '书本方向' }).locator('..').locator('.setting-hint').innerText(),
		/“跟随”当前为左→右/
	);
	await deviceSettings.getByRole('group', { name: '书本方向' }).getByRole('button', { name: '右→左', exact: true }).tap();
	assert.match(
		await bookSettings.getByRole('group', { name: '书本方向' }).locator('..').locator('.setting-hint').innerText(),
		/“跟随”当前为右→左/
	);
	await client.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' });
	await client.waitForFunction(() => document.documentElement.style.colorScheme === 'dark');

	const turnDirection = client.getByRole('group', { name: '翻页方向' });
	await turnDirection.getByRole('button', { name: '点左侧 / 右滑', exact: true }).waitFor();
	await turnDirection.getByRole('button', { name: '点右侧 / 左滑', exact: true }).tap();
	await client.setViewportSize({ width: 390, height: 844 });
	await client.evaluate(() => { document.documentElement.style.fontSize = '100%'; });

	await client.locator('.panel-head [aria-label="关闭"]').tap();
	await client.locator('.panel').waitFor({ state: 'detached' });

	// 书本方向仍为右→左、翻页方向为左→右：点右侧前进，从 3·右 到 3·左；点左侧退回 3·右。
	await waitCounter(client, '3·右 / 4');
	await client.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await waitCounter(client, '3·左 / 4');
	assert.equal(await client.locator('img.page.split:not(.right-half)').count(), 1);
	await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await waitCounter(client, '3·右 / 4');

	// 单页临时「整页」切换：当前页合回整张，点右侧直接翻到第4页；退回第3页自动恢复拆分。
	await splitBtn.tap();
	await waitCounter(client, '3 / 4');
	assert.equal(await client.locator('img.page.split').count(), 0);
	assert.equal((await splitBtn.innerText()).trim(), '拆开');
	assert.equal(await splitBtn.getAttribute('aria-pressed'), 'true');
	await client.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await waitCounter(client, '4 / 4');
	assert.equal(await splitBtn.count(), 0);
	await client.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await waitCounter(client, '3·左 / 4');
	assert.equal((await splitBtn.innerText()).trim(), '整页');

	// 单本覆盖：把这本书的书本方向改为左→右，验证先左后右；再关掉这本书的竖屏拆跨页，刷新后仍保留且不影响另一本书。
	await client.locator('.top [aria-label="阅读设置"]').tap();
	await bookSettings.getByRole('group', { name: '书本方向' }).getByRole('button', { name: '左→右', exact: true }).tap();
	await client.locator('.panel-head [aria-label="关闭"]').tap();
	await client.locator('.panel').waitFor({ state: 'detached' });
	await waitCounter(client, '3·左 / 4');
	await client.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await waitCounter(client, '3·右 / 4');

	await client.locator('.top [aria-label="阅读设置"]').tap();
	await bookSettings.getByRole('group', { name: '竖屏拆跨页' }).getByRole('button', { name: '关', exact: true }).tap();
	await waitCounter(client, '3 / 4');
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
	await waitCounter(client, '1·右 / 2');
	await client.locator('.paged').tap({ position: { x: 350, y: 300 } });
	await waitCounter(client, '1·左 / 2');

	// 全屏底栏滑块（320px + 125% 浅色主题）：在拆跨页（1·右 / 2）上验证 input 实时预览、拖回原页后
	// pointerup 立刻清除 scrubPage（从 1 / 2 恢复 1·右 / 2）以及 pointercancel 还原滑块，均不卡死后续翻页。
	await client.setViewportSize({ width: 320, height: 844 });
	await client.emulateMedia({ colorScheme: 'light', reducedMotion: 'reduce' });
	await client.goto(`${origin}/a/${bookB.id}/read?page=0`);
	await client.waitForFunction(() => document.documentElement.style.colorScheme === 'light');
	await client.evaluate(() => { document.documentElement.style.fontSize = '125%'; });
	await client.locator('.paged').waitFor();
	await waitCounter(client, '1·右 / 2');
	await client.locator('.top [aria-label="全屏"]').tap();
	await client.locator('.top').waitFor({ state: 'detached' });
	await client.locator('.paged').tap({ position: { x: 160, y: 400 } });
	const bar = client.locator('footer.bar');
	const range = bar.locator('input[type="range"]');
	const barCounter = bar.locator('.counter');
	await range.waitFor();
	assert.equal((await barCounter.innerText()).trim(), '1·右 / 2');
	assert.ok(await bar.evaluate((el) => el.scrollWidth <= el.clientWidth + 1), '全屏底栏在 320px/125% 下出现横向溢出');

	// 1) input 实时预览目标页（不翻页）；拖回 current（0）后松手前显示 1 / 2，pointerup 后立刻清除 scrubPage 恢复 1·右 / 2。
	await range.evaluate((el) => {
		el.value = '1';
		el.dispatchEvent(new Event('input', { bubbles: true }));
	});
	assert.equal((await barCounter.innerText()).trim(), '2 / 2');
	assert.equal(new URL(client.url()).searchParams.get('page'), '0');
	await range.evaluate((el) => {
		el.value = '0';
		el.dispatchEvent(new Event('input', { bubbles: true }));
	});
	assert.equal((await barCounter.innerText()).trim(), '1 / 2', '松手前 scrubPage=0 应覆盖拆跨页标签 1·右');
	await range.evaluate((el) => {
		el.dispatchEvent(new PointerEvent('pointerup', { bubbles: true }));
	});
	assert.equal((await barCounter.innerText()).trim(), '1·右 / 2', '拖回原页后 pointerup 应立刻清除 scrubPage');
	await client.locator('.paged').tap({ position: { x: 280, y: 400 } });
	await client.waitForURL('**?page=0&half=2');
	await client.waitForFunction(() =>
		document.querySelector('footer.bar .counter')?.textContent?.trim() === '1·左 / 2' &&
		document.querySelector('footer.bar input[type="range"]')?.value === '0'
	);

	// 2) input 预览后再触发 pointercancel，清除 scrubPage 并还原滑块，随后翻到第 2 页正常更新。
	await range.evaluate((el) => {
		el.value = '1';
		el.dispatchEvent(new Event('input', { bubbles: true }));
	});
	assert.equal((await barCounter.innerText()).trim(), '2 / 2');
	await range.evaluate((el) => {
		el.dispatchEvent(new PointerEvent('pointercancel', { bubbles: true }));
	});
	assert.equal((await barCounter.innerText()).trim(), '1·左 / 2');
	assert.equal(await range.inputValue(), '0');
	await client.locator('.paged').tap({ position: { x: 280, y: 400 } });
	await client.waitForURL('**?page=1');
	await client.waitForFunction(() =>
		document.querySelector('footer.bar .counter')?.textContent?.trim() === '2 / 2' &&
		document.querySelector('footer.bar input[type="range"]')?.value === '1'
	);
	await bar.locator('[aria-label="退出全屏"]').tap();
	await client.locator('.top').waitFor();
	assert.equal(await bar.count(), 0);
});

test('顶部进度条滑块：RTL/LTR 触摸拖动、90° 旋转、滚动条漫、键盘与全屏底栏加固', { timeout: 60_000 }, async (t) => {
	const root = await makeTempDir(t, 'shuku-top-scrub-');
	const booksDir = join(root, 'books');
	const makeColoredPages = (count, width, height) =>
		Array.from({ length: count }, (_, i) =>
			makePng(width, height, {
				bg: [210 - i * 12, 200 + (i % 3) * 15, 195 + (i % 4) * 10],
				rect: { x: 30, y: 40 + i * 20, w: 120, h: 40, color: [30, 30, 30] }
			})
		);

	await writeBook(booksDir, 'A_多页漫画', makeColoredPages(8, 400, 600));
	await writeBook(booksDir, 'B_竖屏条漫', makeColoredPages(6, 400, 1200));
	await writeBook(booksDir, 'C_单页图', makeColoredPages(1, 400, 600));

	const { origin, api } = await startLibrary(t, ['--data-dir', join(root, 'data'), '--content-dir', booksDir]);
	const { items } = await api('/api/search?sort=title');
	const manga = items.find((item) => item.title === 'A_多页漫画');
	const webtoon = items.find((item) => item.title === 'B_竖屏条漫');
	const single = items.find((item) => item.title === 'C_单页图');
	assert.ok(manga && webtoon && single);

	const touchCtx = await openContext(t, browser, {
		...mobile,
		isMobile: true,
		serviceWorkers: 'block',
		reducedMotion: 'reduce'
	});
	const page = await touchCtx.newPage();
	const cdp = await touchCtx.newCDPSession(page);
	let touchClock = Date.now() / 1000;
	const touch = async (type, x, y, id = 1) => {
		// Advance monotonic timestamps so instant move->end doesn't trigger a synthetic Blink fling
		// whose fling-stop gesture swallows the following tap().
		touchClock += type === 'touchEnd' ? 0.25 : 0.08;
		await cdp.send('Input.dispatchTouchEvent', {
			type,
			timestamp: touchClock,
			touchPoints: type === 'touchEnd' || type === 'touchCancel' ? [] : [{ x, y, id }]
		});
	};

	// 1) 单页书保持静态 .top-progress，不渲染交互式滑块。
	await page.goto(`${origin}/a/${single.id}/read`);
	await page.locator('.paged').waitFor();
	assert.equal(await page.locator('.top .top-progress').count(), 1);
	assert.equal(await page.locator('.top .top-scrubber[role="slider"]').count(), 0);

	// 2) 非全屏默认 RTL 翻页模式（390×844）：触摸拖动顶部滑块向左前进，验证实时页码、
	//    .scrub-preview 位于顶栏下方且完全在视口内、150ms 后加载缩略图、pointerup 跳转、pointercancel 取消不跳页。
	await page.goto(`${origin}/a/${manga.id}/read?page=0`);
	await page.locator('.paged').waitFor();
	await waitCounter(page, '1 / 8');

	const topMetrics = await page.evaluate(() => {
		const scrubber = document.querySelector('.top .top-scrubber');
		const header = document.querySelector('header.top');
		const buttons = [...header.querySelectorAll('a.bar-button, button')].filter((el) =>
			el.checkVisibility({ checkOpacity: true })
		);
		const sRect = scrubber.getBoundingClientRect();
		const blocked = [];
		for (const btn of buttons) {
			const r = btn.getBoundingClientRect();
			const hit = document.elementFromPoint((r.left + r.right) / 2, (r.top + r.bottom) / 2);
			if (!btn.contains(hit) || sRect.top < r.bottom - 0.5) {
				blocked.push({ label: btn.getAttribute('aria-label'), btnBottom: r.bottom, scrubTop: sRect.top });
			}
		}
		return {
			touchAction: getComputedStyle(scrubber).touchAction,
			role: scrubber.getAttribute('role'),
			valuemin: scrubber.getAttribute('aria-valuemin'),
			valuemax: scrubber.getAttribute('aria-valuemax'),
			valuenow: scrubber.getAttribute('aria-valuenow'),
			sRect: { left: sRect.left, right: sRect.right, top: sRect.top, bottom: sRect.bottom, width: sRect.width, height: sRect.height },
			hBottom: header.getBoundingClientRect().bottom,
			blocked
		};
	});
	assert.equal(topMetrics.touchAction, 'none');
	assert.equal(topMetrics.role, 'slider');
	assert.equal(topMetrics.valuemin, '1');
	assert.equal(topMetrics.valuemax, '8');
	assert.equal(topMetrics.valuenow, '1');
	assert.deepEqual(topMetrics.blocked, [], '顶部滑块热区不得遮挡或覆盖 .top 内任何按钮');

	const scrubY = topMetrics.sRect.top + topMetrics.sRect.height * 0.6;
	const rtlStartX = topMetrics.sRect.left + topMetrics.sRect.width * 0.92;
	// RTL：x ≈ 2/7 对应 progress = 5/7 -> page index 5（第 6 页）；故意向下偏移手指验证 pointer capture。
	const rtlTargetX = topMetrics.sRect.left + topMetrics.sRect.width * (2 / 7);
	await touch('touchStart', rtlStartX, scrubY);
	await touch('touchMove', rtlTargetX, scrubY + 60);
	await waitCounter(page, '6 / 8');
	assert.equal(new URL(page.url()).searchParams.get('page'), '0', '拖动松手前不得提前跳页');
	await page.locator('.top-scrubber .scrub-preview .scrub-thumb').waitFor();
	const rtlPreview = await page.evaluate(() => {
		const header = document.querySelector('header.top').getBoundingClientRect();
		const preview = document.querySelector('.top-scrubber .scrub-preview');
		const rect = preview.getBoundingClientRect();
		return {
			text: preview.querySelector('.scrub-label')?.textContent?.trim(),
			belowHeader: rect.top >= header.bottom - 1,
			insideViewport:
				rect.left >= 0 && rect.right <= innerWidth && rect.top >= 0 && rect.bottom <= innerHeight,
			rect: { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom }
		};
	});
	assert.equal(rtlPreview.text, '第 6 页');
	assert.equal(rtlPreview.belowHeader, true, `顶部预览泡应在顶栏下方: ${JSON.stringify(rtlPreview.rect)}`);
	assert.equal(rtlPreview.insideViewport, true, `顶部预览泡应完全在视口内: ${JSON.stringify(rtlPreview.rect)}`);
	await touch('touchEnd', rtlTargetX, scrubY + 60);
	await page.waitForURL('**?page=5');
	await waitCounter(page, '6 / 8');
	assert.equal(await page.locator('.top-scrubber .scrub-preview').count(), 0);

	// 2b) pointercancel：拖动到其他页后触发 touchCancel，须清除预览并恢复原页码而不跳转。
	const cancelX = topMetrics.sRect.left + topMetrics.sRect.width * (6 / 7);
	await touch('touchStart', rtlTargetX, scrubY);
	await touch('touchMove', cancelX, scrubY + 30);
	await waitCounter(page, '2 / 8');
	await touch('touchCancel', cancelX, scrubY + 30);
	await waitCounter(page, '6 / 8');
	assert.equal(new URL(page.url()).searchParams.get('page'), '5');
	assert.equal(await page.locator('.top-scrubber .scrub-preview').count(), 0);

	// 2c) 键盘操作：聚焦滑块后按 ArrowLeft（RTL 下为前进 1 页）仅跳 1 页不双跳，Home 回首页，Escape 失焦。
	const slider = page.locator('.top .top-scrubber');
	await slider.focus();
	await page.keyboard.press('ArrowLeft');
	await page.waitForURL('**?page=6');
	await waitCounter(page, '7 / 8');
	await page.keyboard.press('Home');
	await page.waitForURL('**?page=0');
	await waitCounter(page, '1 / 8');
	await page.keyboard.press('Escape');
	assert.equal(await page.evaluate(() => document.activeElement?.classList.contains('top-scrubber')), false);

	// 3) 90° 旋转模式（.reader.rotated）：沿屏幕 Y 轴拖动顶部滑块（RTL 向上滑动前进），预览泡须完整留在视口内。
	await page.locator('.top [aria-label="把页面转 90 度"]').tap();
	await page.locator('.reader.rotated').waitFor();
	const rotRect = await page.locator('.top .top-scrubber').evaluate((el) => {
		const r = el.getBoundingClientRect();
		return { left: r.left, top: r.top, width: r.width, height: r.height };
	});
	assert.ok(rotRect.height > rotRect.width * 5, `旋转后顶部滑块应沿屏幕纵轴排布: ${JSON.stringify(rotRect)}`);
	const rotX = rotRect.left + rotRect.width / 2;
	const rotStartY = rotRect.top + rotRect.height * 0.9;
	// RTL 旋转模式（横屏双页 [0],[1,2],[3,4],[5,6],[7]）：screenY = top + height * (3/7) -> page 4（第 5 页），
	// 松手跳转落到包含第 5 页的对页 [3, 4]（?page=3，显示 4-5 / 8）。
	const rotTargetY = rotRect.top + rotRect.height * (3 / 7);
	await touch('touchStart', rotX, rotStartY);
	await touch('touchMove', rotX - 40, rotTargetY);
	await waitCounter(page, '5 / 8');
	await page.locator('.top-scrubber .scrub-preview .scrub-thumb').waitFor();
	const rotPreview = await page.evaluate(() => {
		const r = document.querySelector('.top-scrubber .scrub-preview').getBoundingClientRect();
		return {
			inside: r.left >= -1 && r.right <= innerWidth + 1 && r.top >= -1 && r.bottom <= innerHeight + 1,
			rect: { left: r.left, right: r.right, top: r.top, bottom: r.bottom }
		};
	});
	assert.equal(rotPreview.inside, true, `旋转模式下顶部预览泡溢出视口: ${JSON.stringify(rotPreview.rect)}`);
	await touch('touchEnd', rotX - 40, rotTargetY);
	await page.waitForURL('**?page=3');
	await waitCounter(page, '4-5 / 8');

	// 3b) 旋转模式下的全屏底栏滑块：沿屏幕 Y 轴拖动并验证 touch-action: none。
	await page.locator('.top [aria-label="全屏"]').tap();
	await page.locator('.top').waitFor({ state: 'detached' });
	await page.locator('.paged').tap();
	const barRange = page.locator('footer.bar input[type="range"]');
	await barRange.waitFor();
	const barMetrics = await page.evaluate(() => {
		const wrap = document.querySelector('footer.bar .scrubber-wrap');
		const input = document.querySelector('footer.bar input[type="range"]');
		const r = input.getBoundingClientRect();
		return {
			wrapTouch: getComputedStyle(wrap).touchAction,
			inputTouch: getComputedStyle(input).touchAction,
			rect: { left: r.left, top: r.top, width: r.width, height: r.height }
		};
	});
	assert.equal(barMetrics.wrapTouch, 'none');
	assert.equal(barMetrics.inputTouch, 'none');
	const barX = barMetrics.rect.left + barMetrics.rect.width / 2;
	// RTL 旋转全屏滑块：raw = 1/7 -> progress = 6/7 -> page 6（第 7 页），落到对页 [5, 6]（?page=5）。
	const barTargetY = barMetrics.rect.top + barMetrics.rect.height * (1 / 7);
	await touch('touchStart', barX, barMetrics.rect.top + barMetrics.rect.height * 0.5);
	await touch('touchMove', barX, barTargetY);
	await page.waitForFunction(() => document.querySelector('footer.bar .counter')?.textContent?.trim() === '7 / 8');
	await touch('touchEnd', barX, barTargetY);
	await page.waitForURL('**?page=5');
	await page.waitForFunction(() => document.querySelector('footer.bar .counter')?.textContent?.trim() === '6-7 / 8');
	await page.locator('footer.bar [aria-label="退出全屏"]').tap();
	await page.locator('.top').waitFor();
	await page.locator('.top [aria-label="把页面转 90 度"]').tap();
	await page.locator('.reader.rotated').waitFor({ state: 'detached' });

	// 4) 切换为 LTR 翻页方向：向右拖动前进，确认页面跳转方向翻转。
	await page.locator('.top [aria-label="阅读设置"]').tap();
	await page.getByRole('group', { name: '翻页方向' }).getByRole('button', { name: '点右侧 / 左滑', exact: true }).tap();
	await page.locator('.panel-head [aria-label="关闭"]').tap();
	await page.locator('.panel').waitFor({ state: 'detached' });
	const ltrRect = await page.locator('.top .top-scrubber').evaluate((el) => {
		const r = el.getBoundingClientRect();
		return { left: r.left, top: r.top, width: r.width, height: r.height };
	});
	const ltrY = ltrRect.top + ltrRect.height * 0.6;
	// LTR：raw = 2/7 -> page 2（第 3 页）
	const ltrTargetX = ltrRect.left + ltrRect.width * (2 / 7);
	await touch('touchStart', ltrRect.left + ltrRect.width * 0.9, ltrY);
	await touch('touchMove', ltrTargetX, ltrY + 40);
	await waitCounter(page, '3 / 8');
	await touch('touchEnd', ltrTargetX, ltrY + 40);
	await page.waitForURL('**?page=2');
	await waitCounter(page, '3 / 8');

	// 5) 滚动（条漫）模式：顶部滑块固定为 LTR，拖动并松手跳转到目标页。
	await page.goto(`${origin}/a/${webtoon.id}/read?page=0`);
	await page.locator('.scroll').waitFor();
	await waitCounter(page, '1 / 6');
	const scrollRect = await page.locator('.top .top-scrubber').evaluate((el) => {
		const r = el.getBoundingClientRect();
		return { left: r.left, top: r.top, width: r.width, height: r.height };
	});
	assert.equal(await page.locator('.top .top-scrubber.rtl').count(), 0, '滚动模式顶部滑块应为 LTR');
	const scrollY = scrollRect.top + scrollRect.height * 0.6;
	// LTR 6 页：raw = 4/5 -> page 4（第 5 页）
	const scrollTargetX = scrollRect.left + scrollRect.width * (4 / 5);
	await touch('touchStart', scrollRect.left + 12, scrollY);
	await touch('touchMove', scrollTargetX, scrollY + 35);
	await waitCounter(page, '5 / 6');
	await touch('touchEnd', scrollTargetX, scrollY + 35);
	await page.waitForURL('**?page=4');
	await waitCounter(page, '5 / 6');
});
