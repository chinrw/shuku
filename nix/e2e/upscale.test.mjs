// Local 2x CPU upscaling: short-page visibility, offline SW reload, 4x rejection,
// progressive original-first scroll mount, strict upscale window, and cross-chapter reuse.
import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import test, { after, before } from 'node:test';
import {
	getEnvConfig,
	loadChromium,
	makeGate,
	makePng,
	makeTempDir,
	makeTracker,
	mobile,
	openContext,
	openPage,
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

test('CPU 超分：短页全部可见、离线刷新、拒绝错误倍率', { timeout: 90_000 }, async (t) => {
	const { upscaleCpu: cpu, upscaleModels: models } = getEnvConfig();
	assert.ok(cpu && models, 'SHUKU_UPSCALE_CPU and SHUKU_UPSCALE_MODELS are required');
	const root = await makeTempDir(t, 'shuku-upscale-');
	const page = await openPage(t, browser, mobile);

	// Five images fit in one viewport. There is no scroll event to reveal a missed page.
	const png = makePng(161, 64, {
		bg: [255, 255, 255],
		rect: { x: 10, y: 5, w: 100, h: 15, color: [0, 0, 0] }
	});
	const booksDir = join(root, 'books');
	await writeRepeatedBook(booksDir, 'short', png, 5);

	const args = ['--content-dir', booksDir, '--upscale-cpu-bin', cpu];
	const { origin, api } = await startLibrary(t, [...args, '--data-dir', join(root, 'data')]);
	const bookId = (await api('/api/search')).items[0].id;

	await page.goto(origin);
	await page.waitForFunction(() => navigator.serviceWorker.controller !== null);
	await page.evaluate(() => localStorage.setItem('shuku.settings', JSON.stringify({
		mode: 'scroll', upscale: true, upscalePrefetch: 0
	})));
	await page.goto(`${origin}/a/${bookId}/read`);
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
		...args, '--data-dir', join(root, 'wrong'),
		'--upscale-models-dir', models, '--upscale-model', 'realesr-animevideov3-x4'
	]);
	const wrongId = (await wrong.api('/api/search')).items[0].id;
	const { pages } = await wrong.api(`/api/archives/${wrongId}/pages`);
	const response = await fetch(wrong.origin + pages[0].url + '&upscale=1');
	assert.equal(response.headers.get('x-shuku-upscaled'), 'fallback');
	assert.equal(response.headers.get('cache-control'), 'no-store');
	assert.deepEqual(Buffer.from(await response.arrayBuffer()), png);
});

test('超分体验：滚动原图优先无上限挂载、请求严格限窗与跨话预超分复用', { timeout: 90_000 }, async (t) => {
	const { upscaleCpu: cpu } = getEnvConfig();
	assert.ok(cpu, 'SHUKU_UPSCALE_CPU is required');
	const root = await makeTempDir(t, 'shuku-upscale-prog-');
	const png = makePng(100, 115, {
		bg: [255, 255, 255],
		rect: { x: 10, y: 10, w: 70, h: 25, color: [0, 0, 0] }
	});
	const booksDir = join(root, 'books');
	await Promise.all([
		writeRepeatedBook(booksDir, '滚动长本', png, 12),
		writeRepeatedBook(booksDir, '跨话系列/第01话', png, 3),
		writeRepeatedBook(booksDir, '跨话系列/第02话', png, 3)
	]);
	const settingsPath = join(root, 'settings.json');
	await writeFile(settingsPath, JSON.stringify({ scan: { series_from_top_dir: true } }));
	const { origin, api } = await startLibrary(t, [
		'--data-dir', join(root, 'data'),
		'--content-dir', booksDir,
		'--settings', settingsPath,
		'--upscale-cpu-bin', cpu
	]);

	const grouped = await api('/api/search?sort=title&group=series');
	const longBook = grouped.items.find((item) => item.title === '滚动长本');
	const crossSeries = grouped.items.find((item) => item.series?.name === '跨话系列').series;
	const [ch1, ch2] = (await api(`/api/series/${crossSeries.id}`)).items;
	assert.ok(longBook && ch1 && ch2);

	const context = await openContext(t, browser, { ...mobile, serviceWorkers: 'block', reducedMotion: 'reduce' });

	// 1. 滚动模式原图优先 + 不受预超分上限限制的挂载 + ?upscale=1 严格限定于可见页与前向预取。
	const scrollPage = await context.newPage();
	await scrollPage.goto(origin);
	await scrollPage.evaluate(() => localStorage.setItem('shuku.settings', JSON.stringify({
		mode: 'scroll', upscale: true, upscalePrefetch: 1
	})));

	const scrollGate = makeGate(t);
	const scrollTracker = makeTracker();
	const upscaleRequested = new Set();
	const upscaleCompleted = new Set();
	const longPageRe = new RegExp(`^/api/archives/${longBook.id}/pages/(\\d+)$`);
	await scrollPage.route(`**/api/archives/${longBook.id}/pages/*`, async (route) => {
		const url = new URL(route.request().url());
		const match = longPageRe.exec(url.pathname);
		if (match && url.searchParams.get('upscale') === '1') {
			upscaleRequested.add(Number(match[1]));
			scrollTracker.notify();
			await scrollGate.wait();
		}
		await route.continue();
	});
	scrollPage.on('response', (res) => {
		const url = new URL(res.url());
		const match = longPageRe.exec(url.pathname);
		if (match && url.searchParams.get('upscale') === '1' && res.ok()) {
			upscaleCompleted.add(Number(match[1]));
			scrollTracker.notify();
		}
	});

	scrollGate.hold();
	await scrollPage.goto(`${origin}/a/${longBook.id}/read`);
	await scrollPage.locator('.scroll').waitFor();
	// 超分请求尚在排队时，可见页及邻近缓冲立即显示原图（naturalWidth === 100）并提示正在超分。
	await scrollPage.waitForFunction(() => {
		const byIdx = new Map(
			[...document.querySelectorAll('.scroll-page img')].map((img) => [Number(img.dataset.index), img])
		);
		return [0, 1, 2, 3, 4].every((i) => {
			const img = byIdx.get(i);
			return img && img.complete && img.naturalWidth === 100 && !img.src.includes('upscale=1');
		});
	});
	await scrollTracker.waitUntil(() => upscaleRequested.has(0), '首页 ?upscale=1 已发出');
	await scrollPage.locator('.upscale-badge').waitFor();
	assert.match(await scrollPage.locator('.upscale-badge').innerText(), /正在超分 2x/);

	scrollGate.release();
	await scrollPage.waitForFunction(() => {
		const byIdx = new Map(
			[...document.querySelectorAll('.scroll-page img')].map((img) => [Number(img.dataset.index), img])
		);
		return [0, 1].every((i) => {
			const img = byIdx.get(i);
			return img && img.complete && img.naturalWidth === 200 && img.src.includes('upscale=1');
		});
	});
	await scrollPage.locator('.upscale-badge').waitFor({ state: 'detached' });
	await scrollTracker.waitUntil(() => upscaleCompleted.has(2), '第 3 页前向预超分完成');
	assert.ok(
		[...upscaleRequested].every((i) => i <= 2),
		`首页窗口下离屏页不应发起超分，实际请求: ${[...upscaleRequested].join(',')}`
	);

	// 滚到中段第 6 页（index=5）：原图挂载超过旧 5 页上限（达到 7+ 页），且可见页 5/6 先显原图再升 2x。
	scrollGate.hold();
	await scrollPage.evaluate(() => {
		const scroller = document.querySelector('.scroll');
		const slot = scroller.querySelector('.scroll-page[data-index="5"]');
		scroller.scrollTop = slot.offsetTop + 15;
	});
	await scrollPage.waitForURL('**?page=5');
	await scrollPage.waitForFunction(() => {
		const imgs = [...document.querySelectorAll('.scroll-page img')];
		if (imgs.length < 7) return false;
		const byIdx = new Map(imgs.map((img) => [Number(img.dataset.index), img]));
		return [3, 4, 5, 6, 7, 8, 9].every((i) => {
			const img = byIdx.get(i);
			return img && img.complete && img.naturalWidth === 100 && !img.src.includes('upscale=1');
		});
	});
	await scrollTracker.waitUntil(() => upscaleRequested.has(5), '第 6 页 ?upscale=1 已发出');
	await scrollPage.locator('.upscale-badge').waitFor();
	assert.equal(await scrollPage.locator('.scroll-page[data-index="5"] img').evaluate((img) => img.naturalWidth), 100);

	scrollGate.release();
	await scrollPage.waitForFunction(() => {
		const byIdx = new Map(
			[...document.querySelectorAll('.scroll-page img')].map((img) => [Number(img.dataset.index), img])
		);
		return [5, 6].every((i) => {
			const img = byIdx.get(i);
			return img && img.complete && img.naturalWidth === 200 && img.src.includes('upscale=1');
		});
	});
	await scrollPage.locator('.upscale-badge').waitFor({ state: 'detached' });
	await scrollTracker.waitUntil(() => upscaleCompleted.has(7), '第 8 页前向预超分完成');
	for (const forbidden of [3, 4, 8, 9, 10, 11]) {
		assert.equal(
			upscaleRequested.has(forbidden),
			false,
			`离屏页 ${forbidden} 不应触发 ?upscale=1（实际请求: ${[...upscaleRequested].join(',')}）`
		);
	}
	await scrollPage.close();

	// 2. 跨话预超分：懒加载下一话元数据、切话复用已完成与在途超分且无重复请求或误中止。
	const crossPage = await context.newPage();
	await crossPage.goto(origin);
	await crossPage.evaluate(() => localStorage.setItem('shuku.settings', JSON.stringify({
		mode: 'paged', upscale: true, upscalePrefetch: 2
	})));

	const ch2P1Gate = makeGate(t);
	const crossTracker = makeTracker();
	const ch1UpscaleDone = new Set();
	let ch2MetaReqs = 0;
	let ch2PagesReqs = 0;
	const ch2NormalReqs = new Map();
	const ch2UpscaleReqs = new Map();
	const ch2UpscaleDone = new Map();
	const ch2Aborted = [];
	const ch1PageRe = new RegExp(`^/api/archives/${ch1.id}/pages/(\\d+)$`);
	const ch2PageRe = new RegExp(`^/api/archives/${ch2.id}/pages/(\\d+)$`);
	const bump = (map, key) => map.set(key, (map.get(key) ?? 0) + 1);

	await crossPage.route(`**/api/archives/${ch2.id}/pages/1*`, async (route) => {
		const url = new URL(route.request().url());
		if (url.searchParams.get('upscale') === '1') {
			await ch2P1Gate.wait();
		}
		await route.continue();
	});
	crossPage.on('request', (req) => {
		const url = new URL(req.url());
		if (url.pathname === `/api/archives/${ch2.id}`) {
			ch2MetaReqs += 1;
			crossTracker.notify();
		} else if (url.pathname === `/api/archives/${ch2.id}/pages`) {
			ch2PagesReqs += 1;
			crossTracker.notify();
		} else {
			const m2 = ch2PageRe.exec(url.pathname);
			if (m2) {
				const idx = Number(m2[1]);
				if (url.searchParams.get('upscale') === '1') bump(ch2UpscaleReqs, idx);
				else bump(ch2NormalReqs, idx);
				crossTracker.notify();
			}
		}
	});
	crossPage.on('response', (res) => {
		const url = new URL(res.url());
		if (!res.ok() || url.searchParams.get('upscale') !== '1') return;
		const m1 = ch1PageRe.exec(url.pathname);
		if (m1) {
			ch1UpscaleDone.add(Number(m1[1]));
			crossTracker.notify();
		}
		const m2 = ch2PageRe.exec(url.pathname);
		if (m2) {
			bump(ch2UpscaleDone, Number(m2[1]));
			crossTracker.notify();
		}
	});
	crossPage.on('requestfailed', (req) => {
		const url = new URL(req.url());
		if (ch2PageRe.test(url.pathname) && url.searchParams.get('upscale') === '1') {
			ch2Aborted.push(`${url.pathname}${url.search}: ${req.failure()?.errorText}`);
		}
	});

	await crossPage.goto(`${origin}/a/${ch1.id}/read`);
	await crossPage.waitForFunction(() => {
		const img = document.querySelector('img.page[data-index="0"]');
		return img && img.complete && img.naturalWidth === 200 && img.src.includes('upscale=1');
	});
	await crossTracker.waitUntil(() => ch1UpscaleDone.has(1) && ch1UpscaleDone.has(2), '第 1 话后两页预超分完成');
	assert.equal(ch2MetaReqs, 0, '第 1 话剩余页数够填满预超分预算时不应提前拉取第 2 话元数据');
	assert.equal(ch2PagesReqs, 0);
	assert.equal(ch2UpscaleReqs.get(0) ?? 0, 0);

	// 翻到倒数第 2 页（page=1，剩余 1 < 2）：懒加载第 2 话元数据并预超分第 2 话第 1 页。
	ch2P1Gate.hold();
	await crossPage.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await crossPage.waitForURL('**?page=1');
	await crossTracker.waitUntil(
		() => ch2MetaReqs >= 1 && ch2PagesReqs >= 1 && (ch2UpscaleDone.get(0) ?? 0) >= 1,
		'第 2 话元数据与首页预超分完成'
	);
	assert.equal((await api(`/api/archives/${ch2.id}`)).progress, null, '跨话预取不得写入第 2 话进度');

	// 翻到末页（page=2，预算剩 2）：第 2 话第 2 页开始在途预超分（被门控住）；点击下一话切换后复用两项预取。
	await crossPage.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await crossPage.waitForURL('**?page=2');
	await crossTracker.waitUntil(() => (ch2UpscaleReqs.get(1) ?? 0) === 1, '第 2 话第 2 页开始在途预超分');
	await crossPage.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await crossPage.locator('.next-volume a').tap();
	await crossPage.waitForURL(`**/a/${ch2.id}/read`);
	await crossPage.waitForFunction(() => {
		const img = document.querySelector('img.page[data-index="0"]');
		return img && img.complete && img.naturalWidth === 200 && img.src.includes('upscale=1');
	});
	assert.equal(ch2NormalReqs.get(0) ?? 0, 0, '已预超分完成的第 2 话首页应直接渲染 2x，不应回退请求原图');
	assert.equal(ch2UpscaleReqs.get(0), 1, '切话后应复用已预超分的第 2 话首页，不应重复请求');
	assert.deepEqual(ch2Aborted, [], '切话期间不应误中止仍在新窗口内的第 2 话在途预超分');
	assert.equal(ch2UpscaleReqs.get(1), 1, '切话后应复用第 2 话第 2 页的在途预超分，不应重发第二条请求');

	// 放行在途的第 2 话第 2 页；等第 3 页开始预超分（保证第 2 页已 markReady），翻到第 2 页直接出 2x。
	ch2P1Gate.release();
	await crossTracker.waitUntil(
		() => (ch2UpscaleDone.get(1) ?? 0) === 1 && (ch2UpscaleReqs.get(2) ?? 0) >= 1,
		'第 2 话第 2 页在途预超分完成并推进到第 3 页'
	);
	await crossPage.locator('.paged').tap({ position: { x: 40, y: 300 } });
	await crossPage.waitForURL('**?page=1');
	await crossPage.waitForFunction(() => {
		const img = document.querySelector('img.page[data-index="1"]');
		return img && img.complete && img.naturalWidth === 200 && img.src.includes('upscale=1');
	});
	assert.equal(ch2NormalReqs.get(1) ?? 0, 0);
	assert.equal(ch2UpscaleReqs.get(1), 1);
	assert.deepEqual(ch2Aborted, []);

	// 3. 滚动模式 + 超分 + 第 2 话顶部 .prev-volume-bar：验证槽位索引不偏移且可见页正常升级 2x。
	const ch2Scroll = await context.newPage();
	await ch2Scroll.goto(origin);
	await ch2Scroll.evaluate(() => localStorage.setItem('shuku.settings', JSON.stringify({
		mode: 'scroll', upscale: true, upscalePrefetch: 1
	})));
	await ch2Scroll.goto(`${origin}/a/${ch2.id}/read?page=0`);
	await ch2Scroll.locator('.scroll .prev-volume-bar').waitFor();
	await ch2Scroll.waitForFunction(() => {
		const imgs = [...document.querySelectorAll('.scroll-page img')];
		const byIdx = new Map(imgs.map((img) => [Number(img.dataset.index), img]));
		return [0, 1].every((i) => {
			const img = byIdx.get(i);
			return img && img.complete && img.naturalWidth === 200 && img.src.includes('upscale=1');
		});
	});
	await ch2Scroll.close();
});
