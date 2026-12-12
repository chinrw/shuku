import assert from 'node:assert/strict';

export async function checkInteractions(page, id) {
	const home = page.url();
	const search = page.getByRole('search').getByRole('combobox');
	await search.fill('auror');
	const option = page.getByRole('listbox').getByRole('option').filter({ hasText: 'artist:aurora' });
	// 曾经按下就收起列表，松手后的 click 会落到下面的控件上。只查输入框文本看不出来。
	const clicks = await option.evaluateHandle((item) => {
		const hits = [];
		item.addEventListener('click', (event) => hits.push(event.pointerType), { once: true });
		return hits;
	});
	await option.tap();
	assert.deepEqual(await clicks.jsonValue(), ['touch'], '触摸产生的 click 应落在原候选项');
	await clicks.dispose();
	await option.waitFor({ state: 'detached' });
	assert.equal(await search.inputValue(), '"artist:aurora", ');
	assert.equal(page.url(), home);
	const drawer = page.locator('dialog');
	assert.equal(await drawer.count(), 0);

	// 两个标题打开同一本书；键盘或触摸关闭，都要把焦点交还原入口。
	const title = page.locator(`main [data-id="${id}"] button.title`);
	const recent = page.getByRole('region', { name: '最近阅读' })
		.getByRole('button', { name: await title.innerText(), exact: true });
	for (const opener of [title, recent]) {
		if (opener === title) await opener.press('Enter');
		else await opener.tap();
		const resume = drawer.getByRole('link', { name: '继续阅读', exact: true });
		assert.equal(await resume.getAttribute('href'), `/a/${id}/read`);
		if (opener === title) await page.keyboard.press('Escape');
		else await drawer.getByRole('button', { name: '关闭详情' }).tap();
		await drawer.waitFor({ state: 'detached' });
		assert.ok(await opener.evaluate((button) => button === document.activeElement), '抽屉关闭后标题应重新获得焦点');
	}
}
