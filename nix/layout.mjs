import assert from 'node:assert/strict';

// 页面不溢出还不够：控件也可能被父元素裁掉、被其他元素盖住，或根本没渲染。
async function reachable(page, label, selectors) {
	const failures = await page.evaluate(async (selectors) => {
		await document.fonts.ready;
		window.scrollTo(0, 0);
		const bad = [];
		if (document.documentElement.scrollWidth > innerWidth + 1) bad.push('页面横向溢出');
		for (const selector of selectors) {
			const elements = document.querySelectorAll(selector);
			if (!elements.length) bad.push('找不到 ' + selector);
			for (const item of elements) {
				// 卡片可以在首屏下方，最近阅读允许横向滑动。
				const card = item.closest('.card, .book');
				if (card) item.scrollIntoView({ block: 'center', inline: 'nearest' });
				const { left, right, top, bottom } = item.getBoundingClientRect();
				const box = card?.getBoundingClientRect();
				const hit = document.elementFromPoint((left + right) / 2, (top + bottom) / 2);
				const outside = left < -1 || right > innerWidth + 1 || top < -1 || bottom > innerHeight + 1;
				const wider = box && (left < box.left - 1 || right > box.right + 1);
				if (outside || wider || !item.checkVisibility({ checkOpacity: true }) || !item.contains(hit)) {
					bad.push({ selector, name: item.getAttribute('aria-label'), left, right, top, bottom });
				}
			}
		}
		return bad;
	}, selectors);
	assert.deepEqual(failures, [], label);
}

export async function checkLayout(page, id) {
	const card = `main [data-id="${id}"]`;
	const recent = `.strip-row .book:has(a[href="/a/${id}/read"])`;
	const title = await page.locator(card + ' .title').textContent();
	for (const [width, colorScheme, size] of [
		[390, 'light', 100], [390, 'dark', 125],
		[430, 'dark', 100], [430, 'light', 125],
		[320, 'light', 100], [320, 'dark', 125]
	]) {
		await page.setViewportSize({ width, height: 844 });
		await page.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
		await page.waitForFunction((scheme) => document.documentElement.style.colorScheme === scheme, colorScheme);
		await page.evaluate((size) => { document.documentElement.style.fontSize = size + '%'; }, size);
		await reachable(page, `书库 ${width}px / ${colorScheme} / ${size}%`, [
			'.search input', '.admin-link', '.facets a', '.facets button', '.controls select', '.controls button',
			recent + ' a', recent + ' .title', card + ' .title', card + ' .cover', card + ' .tags'
		]);
	}

	// 最窄屏幕、大字号：卡片标题可以截断，详情标题须完整折行且不能挤走关闭和首末页按钮。
	await page.locator(card + ' .cover').tap();
	const detail = page.locator('.top [aria-label="详情"]');
	await detail.waitFor();
	await reachable(page, '阅读器工具栏', [
		'.top [aria-label="第一页"]', '.top [aria-label="最后一页"]', '.top .counter', '.top [aria-label="阅读设置"]'
	]);
	await detail.tap();
	await page.locator('.page-jumps').waitFor();
	const heading = page.locator('.panel-head h2');
	assert.equal(await heading.textContent(), title);
	assert.ok(await heading.evaluate((h) => {
		const text = new Range();
		text.selectNodeContents(h);
		const lines = new Set(Array.from(text.getClientRects(), (rect) => rect.top));
		return lines.size > 1 && h.scrollWidth <= h.clientWidth + 1 && h.scrollHeight <= h.clientHeight + 1;
	}), '阅读器详情的长标题未完整折行');
	await reachable(page, '阅读器详情', [
		'.panel-head [aria-label="关闭"]', '.detail-tabs button',
		'.page-jumps [aria-label="回到第一页"]', '.page-jumps [aria-label="最后一页"]'
	]);
}
